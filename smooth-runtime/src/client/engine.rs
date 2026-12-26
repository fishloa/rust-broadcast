//! [`SmoothClient`]: the sans-IO Smooth Streaming session.

use broadcast_net::failures::{Verdict, verdict};
use std::collections::VecDeque;
use std::time::Duration;

use broadcast_core::damage::{Damage, DamageKind, Severity};
use broadcast_core::error::{LimitExceeded, WireError};
use broadcast_core::ids::TrackId;
use broadcast_smooth::{FourCc, SmoothManifest, SmoothParseError, StreamIndex, StreamType};
use isobmff::smooth::{FragmentState, fragment_state, fragment_track_id};
use transmux::dash::rfc6381_track_codec_string;
use transmux::pipeline::build_init_segment;
use transmux::{TrackSpec, track_spec_from_quality_level};
use url::Url;

use broadcast_core::stage::Instant;
use broadcast_core::timescale::Timescale;
use broadcast_net::url_ref;

use super::action::{Action, FetchFailure, RequestId, StreamId};
use super::config::{SYNTHETIC_MOVIE_TIMESCALE, SmoothClientConfig};
use super::output::{Dropped, ManifestFault, Output, QualityInfo, Retry};
use super::stream::{Chunk, Cursor, HeldFragment, Stream, live_join, position_of};
use super::timeline::Listed;
use crate::demux::SegmentDemux;
use crate::error::SmoothError;
use broadcast_core::units::MICROS_PER_SEC;
use broadcast_net::weighted_queue::WeightedQueue;

const REFRESH_DIVISOR: u64 = 2;
const FIRST_TRACK_ID: TrackId = TrackId::new(1);

/// A wait as whole microseconds, saturating instead of wrapping.
fn micros(d: Duration) -> u64 {
    u64::try_from(d.as_micros()).unwrap_or(u64::MAX)
}

/// The caller's [`Instant`] on this engine's microsecond clock.
fn micros_now(now: Instant) -> u64 {
    now.as_micros()
}

fn codec_family(four_cc: &str) -> String {
    match FourCc::parse(four_cc) {
        Some(
            known @ (FourCc::H264
            | FourCc::Avc1
            | FourCc::H265
            | FourCc::Hevc
            | FourCc::Hvc1
            | FourCc::Hev1),
        ) => known.canonical().name().to_string(),
        _ => four_cc.to_ascii_uppercase(),
    }
}

fn timescale_of(manifest: &SmoothManifest, index: &StreamIndex) -> Timescale {
    index.timescale.unwrap_or(manifest.timescale)
}

fn has_playable_codec(manifest: &SmoothManifest, index: &StreamIndex) -> bool {
    index.qualities.iter().any(|q| {
        track_spec_from_quality_level(
            FIRST_TRACK_ID,
            timescale_of(manifest, index),
            index.stream_type,
            q,
        )
        .is_ok()
    })
}

/// A stream the client plays: its position in the manifest and its chunks.
struct Admitted {
    position: usize,
    chunks: Vec<Chunk>,
    /// Every chunk a live manifest lists, those before the join included.
    listed: Vec<Chunk>,
}

fn saturating_u64(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// Streams left out because the manifest asks for `value` of a `limit`.
fn left_out(what: &'static str, limit: usize, value: u64) -> Damage {
    Damage::new(DamageKind::TrackDropped, Severity::Degraded, what).with_cause(
        WireError::LimitExceeded(LimitExceeded::new(what, saturating_u64(limit), value)),
    )
}

fn output_weight(output: &Output) -> usize {
    match output {
        Output::Sample { sample, .. } => {
            transmux::samples_weight(core::slice::from_ref(sample)).max(1)
        }
        _ => 1,
    }
}

#[derive(Debug, Clone, Copy)]
enum ManifestCursor {
    Idle,
    InFlight(RequestId),
    RetryWait,
}

/// The Smooth Streaming client engine. See the [crate docs](crate).
pub struct SmoothClient {
    config: SmoothClientConfig,
    streams: Vec<Stream>,
    started: bool,
    announced: bool,
    is_live: bool,
    ended: bool,
    fatal: bool,
    video_quality_count: usize,
    /// Sum of `body.len()` over every stream's held fragments.
    held_bytes: usize,
    manifest: ManifestCursor,
    manifest_at: Option<u64>,
    manifest_failures: broadcast_net::failures::Attempts,
    /// Restarts of the live timeline followed so far.
    restarts: u64,
    /// Where the first stream to recover went on, in microseconds, while others are stalled.
    resumed: Option<u128>,
    /// Since when every manifest has listed a stream in the past.
    past_since: Option<u64>,
    next_request: u64,
    actions: VecDeque<Action>,
    outputs: WeightedQueue<Output>,
    /// What each damage report means for this session.
    damage_policy: broadcast_core::damage::DamagePolicy,
}

impl SmoothClient {
    /// A client for the manifest [`SmoothClientConfig::manifest_url`] names
    /// ([`SmoothClientConfig::new`]); the first [`Action`] is its fetch.
    pub fn new(config: SmoothClientConfig) -> Self {
        let damage_policy = config.damage_policy.clone();
        Self {
            config,
            damage_policy,
            streams: Vec::new(),
            started: false,
            announced: false,
            is_live: false,
            ended: false,
            fatal: false,
            video_quality_count: 0,
            held_bytes: 0,
            manifest: ManifestCursor::Idle,
            manifest_at: Some(0),
            manifest_failures: broadcast_net::failures::Attempts::default(),
            restarts: 0,
            resumed: None,
            past_since: None,
            next_request: 0,
            actions: VecDeque::new(),
            outputs: WeightedQueue::new(output_weight),
        }
    }

    /// Re-base relative fragment URLs on `url`, after a redirect of the manifest.
    pub fn set_manifest_url(&mut self, url: Url) {
        self.config.manifest_url = url;
    }

    /// True once a manifest has been accepted and the streams are resolved.
    pub fn is_started(&self) -> bool {
        self.started
    }

    /// True while the presentation is live and the session has not ended.
    pub fn is_live(&self) -> bool {
        self.is_live && !self.ended
    }

    /// True once a static presentation has played to its end.
    pub fn is_ended(&self) -> bool {
        self.ended
    }

    /// True once the session has ended fatally.
    pub fn is_fatal(&self) -> bool {
        self.fatal
    }

    /// How many `QualityLevel`s the first video stream offers (0 before the first manifest).
    pub fn video_quality_count(&self) -> usize {
        self.video_quality_count
    }

    /// Fetch the first video stream's later fragments at `QualityLevel` `index`
    /// (an index into [`Output::Qualities`]); false when there is no such level.
    ///
    /// Fragments already requested keep their level. Once the tracks are
    /// announced, a level of the same codec family is accepted even when its
    /// codec configuration (parameter sets, resolution) differs: the new
    /// configuration is announced as [`Output::TracksChanged`] before the first
    /// sample of the new level. A level of another codec family is refused (false).
    pub fn select_video_quality(&mut self, index: usize) -> bool {
        let Some(si) = self
            .streams
            .iter()
            .position(|s| s.index.stream_type == StreamType::Video)
        else {
            return false;
        };
        let Some(quality) = self.streams[si].index.qualities.get(index).cloned() else {
            return false;
        };
        if self.announced && !self.switchable(si, &quality) {
            return false;
        }
        self.streams[si].quality = quality;
        true
    }

    fn switchable(&self, si: usize, candidate: &broadcast_smooth::QualityLevel) -> bool {
        let stream = &self.streams[si];
        codec_family(&stream.applied.four_cc) == codec_family(&candidate.four_cc)
            && track_spec_from_quality_level(
                FIRST_TRACK_ID,
                stream.timescale,
                stream.index.stream_type,
                candidate,
            )
            .is_ok()
    }

    /// The earliest instant at which [`Self::poll`] has more to do without any new input.
    pub fn next_deadline(&self) -> Option<Instant> {
        if self.fatal || self.ended || self.output_backlogged() {
            return None;
        }
        self.manifest_at.map(Instant::from_micros)
    }

    /// Queued [`Output`] weight: sample bytes, one for every other output.
    pub fn queued_output_bytes(&self) -> usize {
        self.outputs.weight()
    }

    /// Whether the queued output has reached the caller's bound, so [`Self::poll`]
    /// hands out no fetch until [`Self::next_output`] drains it.
    #[must_use]
    pub fn output_backlogged(&self) -> bool {
        self.outputs.is_full(self.config.max_queued_output_bytes)
    }

    /// The next fetch the host should perform, if any.
    pub fn poll(&mut self, now: Instant) -> Option<Action> {
        let now = micros_now(now);
        if !self.fatal && !self.ended {
            if !self.output_backlogged() {
                self.fire_timers(now);
                self.schedule();
            }
            self.advance(now);
        }
        self.actions.pop_front()
    }

    /// The next thing to act on, if any.
    pub fn next_output(&mut self) -> Option<Output> {
        self.outputs.pop_front()
    }

    /// A manifest body arrived for request `id`.
    pub fn on_manifest(&mut self, id: RequestId, bytes: &[u8], now: Instant) {
        let now = micros_now(now);
        if !self.take_manifest(id) {
            return;
        }
        if bytes.len() > self.config.manifest.xml.max_bytes {
            return self.manifest_failed(now, ManifestFault::TooLarge);
        }
        let Ok(text) = std::str::from_utf8(bytes) else {
            return self.manifest_failed(now, ManifestFault::Utf8);
        };
        match SmoothManifest::parse(text, self.config.manifest.clone()) {
            Ok(manifest) if manifest.protection.is_some() => {
                return self.fail(SmoothError::ManifestProtected);
            }
            Ok(manifest) => self.accept_manifest(&manifest, now),
            Err(_) => self.manifest_failed(now, ManifestFault::Parse),
        }
        self.advance(now);
    }

    /// A fragment body arrived for request `id`.
    pub fn on_fragment(&mut self, id: RequestId, bytes: &[u8], now: Instant) {
        let now = micros_now(now);
        let Some((si, chunk)) = self.take_fragment(id) else {
            return;
        };
        if bytes.len() > self.config.max_fragment_bytes {
            return self.fail(SmoothError::FragmentTooLarge {
                stream: StreamId::new(si),
                bytes: bytes.len(),
                max: self.config.max_fragment_bytes,
            });
        }
        match fragment_state(bytes) {
            FragmentState::Clear => {}
            FragmentState::Encrypted => return self.fail(SmoothError::FragmentEncrypted),
            _ => return self.fragment_failed(now, si, chunk, None),
        }
        if self.streams[si].local_track_id.is_none() {
            match fragment_track_id(bytes) {
                Ok(tid) => self.streams[si].local_track_id = Some(TrackId::new(tid.value())),
                Err(_) => return self.fragment_failed(now, si, chunk, None),
            }
        }
        self.streams[si].failures.reset();
        self.streams[si].cursor = Cursor::Idle;
        self.recovered(si, chunk);
        let quality = self.streams[si].fetched.clone();
        if self.announced {
            self.emit_fragment(si, chunk.0, bytes, &quality);
        } else {
            self.streams[si].held.push(HeldFragment {
                start: chunk.0,
                body: bytes.to_vec(),
                quality,
            });
            self.held_bytes = self.held_bytes.saturating_add(bytes.len());
            if self.held_bytes > self.config.max_held_bytes {
                self.abandon_unannounced();
            }
            self.try_announce();
        }
        self.skip_lost(&[]);
        self.advance(now);
    }

    /// The wait [`Output::Retry`] asked for is over: issue the fetch again. A retry that no
    /// longer applies (the session ended, or the request was already reissued) is ignored.
    pub fn retry(&mut self, retry: Retry) {
        if self.fatal || self.ended {
            return;
        }
        match retry {
            Retry::Manifest { .. } => {
                if matches!(self.manifest, ManifestCursor::RetryWait) {
                    self.manifest = ManifestCursor::Idle;
                    self.manifest_at = Some(0);
                }
            }
            Retry::Fragment { stream, attempt } => {
                let si = stream.get();
                let Some(waiting) = self.streams.get_mut(si) else {
                    return;
                };
                let Cursor::RetryWait { chunk } = waiting.cursor else {
                    return;
                };
                if waiting.failures.count() != attempt {
                    return;
                }
                if waiting.lists(chunk) {
                    self.issue_fragment(si, chunk);
                } else {
                    waiting.put_back(chunk);
                }
            }
        }
    }

    /// The fetch for request `id` produced no usable body.
    pub fn on_failure(&mut self, id: RequestId, failure: FetchFailure, now: Instant) {
        let now = micros_now(now);
        if self.take_manifest(id) {
            if failure.is_not_found() {
                self.outputs.push_back(Output::ManifestNotFound);
            }
            return self.manifest_failed(now, ManifestFault::Fetch);
        }
        if let Some((si, chunk)) = self.take_fragment(id) {
            self.fragment_failed(now, si, chunk, failure.status);
            self.advance(now);
        }
    }

    fn mint(&mut self) -> RequestId {
        self.next_request += 1;
        RequestId::new(self.next_request)
    }

    fn fail(&mut self, error: SmoothError) {
        self.fatal = true;
        self.outputs.push_back(Output::Fatal(error));
    }

    fn take_manifest(&mut self, id: RequestId) -> bool {
        if matches!(self.manifest, ManifestCursor::InFlight(m) if m == id) {
            self.manifest = ManifestCursor::Idle;
            return !self.fatal;
        }
        false
    }

    fn take_fragment(&mut self, id: RequestId) -> Option<(usize, Chunk)> {
        if self.fatal {
            return None;
        }
        self.streams
            .iter()
            .position(|s| matches!(s.cursor, Cursor::InFlight { id: i, .. } if i == id))
            .and_then(|si| match self.streams[si].cursor {
                Cursor::InFlight { chunk, .. } => Some((si, chunk)),
                _ => None,
            })
    }

    fn fire_timers(&mut self, now: u64) {
        if self.manifest_at.is_some_and(|t| t <= now)
            && matches!(self.manifest, ManifestCursor::Idle)
        {
            self.manifest_at = None;
            let id = self.mint();
            self.manifest = ManifestCursor::InFlight(id);
            self.actions.push_back(Action::FetchManifest {
                id,
                url: self.config.manifest_url.clone(),
            });
        }
    }

    fn schedule(&mut self) {
        if !self.started {
            return;
        }
        let busy = self
            .streams
            .iter()
            .filter(|s| !matches!(s.cursor, Cursor::Idle))
            .count();
        let free = self
            .config
            .max_inflight_fragments
            .get()
            .saturating_sub(busy);
        let mut idle: Vec<(bool, u128, usize)> = self
            .streams
            .iter()
            .enumerate()
            .filter(|(_, s)| !s.abandoned && matches!(s.cursor, Cursor::Idle))
            .filter_map(|(si, s)| {
                let (start, _) = s.fetchable()?;
                let position = position_of(start, s.timescale);
                Some((s.local_track_id.is_some(), position, si))
            })
            .collect();
        if idle.len() > free {
            idle.sort_unstable();
            idle.truncate(free);
        }
        for (_, _, si) in idle {
            if let Some(chunk) = self.streams[si].plan.pop_front() {
                self.issue_fragment(si, chunk);
            }
        }
    }

    /// Resolve and issue one fragment fetch. The reference is remote input, so it
    /// must resolve to an `http`/`https` URL reached without an `https`->`http`
    /// downgrade ([`url_ref::resolve_http`]); anything else is
    /// [`Dropped::FragmentUrl`] and is never requested.
    fn issue_fragment(&mut self, si: usize, chunk: Chunk) {
        let stream = &self.streams[si];
        let relative = stream.index.resolve_fragment_url(&stream.quality, chunk.0);
        let Ok(url) = url_ref::resolve_http(&self.config.manifest_url, &relative) else {
            self.streams[si].cursor = Cursor::Idle;
            self.outputs
                .push_back(Output::Dropped(Dropped::FragmentUrl {
                    stream: StreamId::new(si),
                }));
            self.publish_damage(
                Dropped::FragmentUrl {
                    stream: StreamId::new(si),
                }
                .damage(),
            );
            return;
        };
        let id = self.mint();
        self.streams[si].fetched = self.streams[si].quality.clone();
        self.streams[si].cursor = Cursor::InFlight { id, chunk };
        self.actions.push_back(Action::FetchFragment {
            id,
            stream: StreamId::new(si),
            start: chunk.0,
            duration: chunk.1,
            url,
        });
    }

    fn manifest_failed(&mut self, _now: u64, fault: ManifestFault) {
        let attempt = self.manifest_failures.bump();
        if verdict(attempt, self.config.max_manifest_failures) == Verdict::GiveUp {
            return self.fail(SmoothError::Manifest(fault));
        }
        self.dropped(Dropped::Manifest(fault));
        for stream in &mut self.streams {
            stream.stalled = true;
        }
        self.manifest_at = None;
        self.manifest = ManifestCursor::RetryWait;
        self.outputs
            .push_back(Output::Retry(Retry::Manifest { attempt }));
    }

    fn fragment_failed(
        &mut self,
        now: u64,
        si: usize,
        chunk: Chunk,
        status: Option<http::StatusCode>,
    ) {
        self.streams[si].stalled = true;
        let attempt = self.streams[si].failures.bump();
        if verdict(attempt, self.config.max_fragment_failures) == Verdict::GiveUp {
            if !self.is_live {
                return self.fail(SmoothError::Fragment { status });
            }
            self.streams[si].failures.reset();
            self.streams[si].cursor = Cursor::Idle;
            if !self.dropped(Dropped::Fragment {
                stream: StreamId::new(si),
                status,
            }) {
                return;
            }
            self.discontinuity(&[si]);
            return self.skip_lost(&[]);
        }
        let missing = FetchFailure { status }.is_not_found();
        if self.is_live && missing && matches!(self.manifest, ManifestCursor::Idle) {
            self.manifest_at = Some(now);
        }
        if !self.streams[si].lists(chunk) {
            self.streams[si].put_back(chunk);
            return self.skip_lost(&[]);
        }
        self.streams[si].cursor = Cursor::RetryWait { chunk };
        self.outputs.push_back(Output::Retry(Retry::Fragment {
            stream: StreamId::new(si),
            attempt,
        }));
    }

    fn accept_manifest(&mut self, manifest: &SmoothManifest, now: u64) {
        self.manifest_failures.reset();
        if self.started {
            return self.refresh_streams(manifest, now);
        }
        match self.build_streams(manifest) {
            Ok(true) => {
                self.started = true;
                self.is_live = manifest.is_live;
                self.offer_qualities(manifest);
            }
            Ok(false) => self.fail(SmoothError::NoUsableStream),
            Err(e) => self.fail(e),
        }
    }

    fn build_streams(&mut self, manifest: &SmoothManifest) -> Result<bool, SmoothError> {
        let mut offered: Vec<usize> = Vec::new();
        for (position, index) in manifest.streams.iter().enumerate() {
            if !matches!(index.stream_type, StreamType::Video | StreamType::Audio) {
                // A stream of another type (text, an unknown one) is not part
                // of what this client plays: reported, so a manifest that is
                // richer than the session is not silently narrowed.
                let damage = Damage::new(
                    DamageKind::MetadataUninterpreted,
                    Severity::Informational,
                    "Smooth stream type",
                );
                if !self.publish_damage(damage) {
                    return Ok(false);
                }
                continue;
            }
            if index.qualities.is_empty() {
                // The manifest names a stream with no quality level this
                // client can play, so the stream is lost.
                let damage = Damage::new(
                    DamageKind::TrackDropped,
                    Severity::Degraded,
                    "Smooth stream (no quality level)",
                );
                if !self.publish_damage(damage) {
                    return Ok(false);
                }
                continue;
            }
            offered.push(position);
        }
        let Some(admitted) = self.admit(manifest, &offered)? else {
            return Ok(false);
        };
        for Admitted {
            position,
            chunks,
            listed,
        } in admitted
        {
            let index = &manifest.streams[position];
            let first_video = index.stream_type == StreamType::Video
                && !self
                    .streams
                    .iter()
                    .any(|s| s.index.stream_type == StreamType::Video);
            let pick = if first_video {
                self.choose_video_quality(manifest, index)
            } else {
                0
            };
            let Some(quality) = index.qualities.get(pick).cloned() else {
                continue;
            };
            let mut stream = Stream::new(index.clone(), timescale_of(manifest, index), quality);
            stream.plan_from(chunks);
            stream.record(&listed, self.config.max_copy_lag, self.config.max_plan_len);
            if manifest.is_live {
                stream.observe(&listed, self.config.max_refresh_misses);
            }
            self.streams.push(stream);
        }
        Ok(!self.streams.is_empty())
    }

    /// The streams of `offered` that fit the caller's limits, in manifest
    /// order. `None` when the caller's policy refused the report of the rest.
    fn admit(
        &mut self,
        manifest: &SmoothManifest,
        offered: &[usize],
    ) -> Result<Option<Vec<Admitted>>, SmoothError> {
        let first = |kind: StreamType| {
            offered.iter().copied().find(|&p| {
                let index = &manifest.streams[p];
                index.stream_type == kind && has_playable_codec(manifest, index)
            })
        };
        let mut order: Vec<usize> = [first(StreamType::Video), first(StreamType::Audio)]
            .into_iter()
            .flatten()
            .collect();
        let preferred = order.len();
        for &position in offered {
            if !order[..preferred].contains(&position) {
                order.push(position);
            }
        }
        let run = self.config.manifest.max_chunk_run;
        let mut room = self.config.max_chunks;
        let mut admitted: Vec<Admitted> = Vec::new();
        let mut unfit: u64 = 0;
        for position in order {
            if admitted.len() == self.config.max_streams {
                break;
            }
            let index = &manifest.streams[position];
            let bound = if manifest.is_live { run } else { run.min(room) };
            let chunks = match index.enumerate_chunks(bound) {
                Ok(chunks) => chunks,
                Err(SmoothParseError::ChunkRunTooLong { count_hint, .. }) if bound < run => {
                    unfit = unfit.saturating_add(count_hint);
                    continue;
                }
                Err(e) => {
                    return Err(SmoothError::Timeline {
                        stream: offered.iter().filter(|&&p| p < position).count(),
                        reason: e.to_string(),
                    });
                }
            };
            let (chunks, listed) = if manifest.is_live {
                let join = live_join(chunks.clone(), manifest, self.config.live_join_fragments);
                (join, chunks)
            } else {
                (chunks, Vec::new())
            };
            if chunks.len() > room {
                unfit = unfit.saturating_add(saturating_u64(chunks.len()));
                continue;
            }
            room -= chunks.len();
            let keep = listed.len().saturating_sub(self.config.max_plan_len);
            admitted.push(Admitted {
                position,
                chunks,
                listed: listed[keep..].to_vec(),
            });
        }
        if offered.len() > self.config.max_streams
            && !self.publish_damage(left_out(
                "Smooth streams",
                self.config.max_streams,
                saturating_u64(offered.len()),
            ))
        {
            return Ok(None);
        }
        if unfit > 0
            && !self.publish_damage(left_out(
                "Smooth chunks",
                self.config.max_chunks,
                unfit.saturating_add(saturating_u64(self.config.max_chunks - room)),
            ))
        {
            return Ok(None);
        }
        admitted.sort_unstable_by_key(|a| a.position);
        Ok(Some(admitted))
    }

    fn quality_infos(manifest: &SmoothManifest, index: &StreamIndex) -> Vec<QualityInfo> {
        let timescale = timescale_of(manifest, index);
        index
            .qualities
            .iter()
            .map(|q| {
                let codecs =
                    track_spec_from_quality_level(FIRST_TRACK_ID, timescale, index.stream_type, q)
                        .ok()
                        .and_then(|spec| rfc6381_track_codec_string(&spec).ok());
                QualityInfo {
                    bitrate: q.bitrate,
                    resolution: q.width.zip(q.height),
                    codecs,
                }
            })
            .collect()
    }

    fn choose_video_quality(&mut self, manifest: &SmoothManifest, index: &StreamIndex) -> usize {
        let infos = Self::quality_infos(manifest, index);
        self.video_quality_count = infos.len();
        self.config.video_quality.choose(&infos)
    }

    fn offer_qualities(&mut self, manifest: &SmoothManifest) {
        let Some(video) = self
            .streams
            .iter()
            .find(|s| s.index.stream_type == StreamType::Video)
        else {
            return;
        };
        let qualities = Self::quality_infos(manifest, &video.index);
        let chosen = self.config.video_quality.choose(&qualities);
        self.outputs
            .push_back(Output::Qualities { qualities, chosen });
    }

    fn refresh_streams(&mut self, manifest: &SmoothManifest, now: u64) {
        self.is_live = manifest.is_live;
        let playing = self
            .streams
            .iter()
            .filter(|s| !s.abandoned)
            .filter_map(Stream::first_position)
            .min();
        let mut gapped = Vec::new();
        for si in 0..self.streams.len() {
            if self.streams[si].abandoned {
                continue;
            }
            let found = manifest
                .streams
                .iter()
                .find(|s| s.same_stream(&self.streams[si].index));
            let Some(found) = found else {
                self.streams[si].refresh_misses += 1;
                if self.streams[si].refresh_misses >= self.config.max_refresh_misses {
                    self.streams[si].abandoned = true;
                    self.streams[si].plan.clear();
                    self.dropped(Dropped::StreamLost {
                        stream: StreamId::new(si),
                    });
                }
                continue;
            };
            self.streams[si].refresh_misses = 0;
            match found.enumerate_chunks(self.config.manifest.max_chunk_run) {
                Ok(chunks) => {
                    let lag = self.config.max_copy_lag;
                    if self.streams[si].judge(&chunks, lag) == Listed::Current {
                        let max_len = self.config.max_plan_len.min(self.room_for(si));
                        let patience = self.config.max_refresh_misses;
                        let stream = &mut self.streams[si];
                        let believed = stream.observe(&chunks, patience) || !manifest.is_live;
                        if stream.known_end == 0 && manifest.is_live {
                            stream.record(&chunks, lag, self.config.max_plan_len);
                            self.join_late(si, chunks, manifest, playing);
                        } else if believed || !stream.starts_past_known_end(&chunks) {
                            stream.record(&chunks, lag, self.config.max_plan_len);
                            if stream.merge_refresh(chunks, max_len) {
                                gapped.push(si);
                            }
                        }
                    }
                }
                Err(_) => {
                    let stream = self.streams[si].index.name.clone();
                    self.dropped(Dropped::Manifest(ManifestFault::Timeline));
                    let damage = Damage::new(
                        DamageKind::TimelineRepaired,
                        Severity::Degraded,
                        "Smooth stream timeline",
                    );
                    self.publish_damage(damage);
                    let _ = stream;
                }
            }
            self.streams[si].index = found.clone();
        }
        if manifest.is_live && self.follow_restart(now) {
            gapped.extend(self.rejoin(manifest));
        }
        self.skip_lost(&gapped);
    }

    /// Plan a stream whose list was empty until now from `playing`, where the others start, or
    /// from its live edge when there is no other.
    fn join_late(
        &mut self,
        si: usize,
        chunks: Vec<Chunk>,
        manifest: &SmoothManifest,
        playing: Option<u128>,
    ) {
        let max_len = self.config.max_plan_len.min(self.room_for(si));
        let mut chunks = match playing {
            Some(_) => chunks,
            None => live_join(chunks, manifest, self.config.live_join_fragments),
        };
        chunks.drain(..chunks.len().saturating_sub(max_len));
        self.streams[si].plan_from(chunks);
        if let Some(position) = playing {
            self.streams[si].resume_at(position);
        }
    }

    /// Stream `si` got `chunk`: it is not stalled any longer.
    fn recovered(&mut self, si: usize, chunk: Chunk) {
        let was_stalled = std::mem::take(&mut self.streams[si].stalled);
        if !self.streams.iter().any(|s| s.stalled && !s.abandoned) {
            self.resumed = None;
        } else if was_stalled && self.resumed.is_none() {
            self.resumed = Some(position_of(chunk.0, self.streams[si].timescale));
        }
    }

    /// Give up the chunks that left the server. A stream that lost its next one joins the live
    /// edge, as at the start, or follows a stream that has recovered already. The `gapped` ones,
    /// whose list moved past what was planned, and the stalled ones resume at the same time as
    /// it, so they stay together.
    fn skip_lost(&mut self, gapped: &[usize]) {
        let is_live = self.is_live;
        let lost: Vec<usize> = (0..self.streams.len())
            .filter(|&si| !self.streams[si].abandoned && self.streams[si].has_lost(is_live))
            .collect();
        if lost.is_empty() && gapped.is_empty() {
            return;
        }
        for &si in &lost {
            self.streams[si].drop_unlisted();
        }
        let look_ahead = self.config.live_join_fragments;
        let edge = lost
            .iter()
            .filter_map(|&si| self.streams[si].edge_position(look_ahead))
            .chain(self.resumed.take())
            .min();
        let moved = || lost.iter().chain(gapped);
        let first = moved()
            .filter_map(|&si| self.streams[si].listed_position())
            .max();
        let resume = edge.max(first);
        let moved: Vec<usize> = moved().copied().collect();
        for si in 0..self.streams.len() {
            let stalled = self.streams[si].stalled && !self.streams[si].abandoned;
            let follows = stalled || moved.contains(&si);
            let gave_up = follows && resume.is_some_and(|at| self.streams[si].resume_at(at));
            if !gave_up && !lost.contains(&si) {
                continue;
            }
            self.drop_held(si);
            let stream = StreamId::new(si);
            let status = None;
            if !self.dropped(Dropped::Fragment { stream, status }) {
                return;
            }
        }
        self.discontinuity(&moved);
    }

    /// Put out a discontinuity for a break in `streams`, unless each of them has had one since
    /// its last sample.
    fn discontinuity(&mut self, streams: &[usize]) {
        if streams.iter().all(|&si| self.streams[si].cut) {
            return;
        }
        for stream in &mut self.streams {
            stream.cut = true;
        }
        self.outputs.push_back(Output::Discontinuity);
    }

    /// How many chunks stream `si` may plan next to the other streams' plans.
    fn room_for(&self, si: usize) -> usize {
        let others: usize = self
            .streams
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != si)
            .map(|(_, s)| s.plan.len())
            .sum();
        self.config.max_chunks.saturating_sub(others)
    }

    /// Whether the manifest is that of a restarted timeline: a stream lists one that has
    /// gained enough chunks to be live, or one restarts late, in a manifest in which another
    /// already plays the new timeline. Lists in the past, copies included, are followed after
    /// [`SmoothClientConfig::max_copy_lag`] without a manifest free of them.
    fn follow_restart(&mut self, now: u64) -> bool {
        let past = |s: &Stream| !s.abandoned && s.listed != Listed::Current;
        if !self.streams.iter().any(past) {
            self.past_since = None;
            return false;
        }
        let since = *self.past_since.get_or_insert(now);
        let expired = now.saturating_sub(since) > micros(self.config.max_copy_lag);
        let live = || self.streams.iter().filter(|s| !s.abandoned);
        let proven = live().any(|s| {
            matches!(s.listed, Listed::Foreign { gained } if gained >= self.config.max_refresh_misses)
        });
        let playing_new =
            live().any(|s| s.listed == Listed::Current && s.restarts == self.restarts);
        let late = playing_new
            && live()
                .any(|s| matches!(s.listed, Listed::Foreign { .. }) && s.restarts < self.restarts);
        if (proven || expired) && !late {
            self.restarts = self.restarts.saturating_add(1);
        }
        let follow = proven || expired || late;
        if follow {
            self.past_since = None;
        }
        follow
    }

    /// The live timeline restarted: every stream it lists in the past joins
    /// its live edge, together, so they stay in step.
    fn rejoin(&mut self, manifest: &SmoothManifest) -> Vec<usize> {
        let mut rejoined = Vec::new();
        for si in 0..self.streams.len() {
            if self.streams[si].abandoned || self.streams[si].listed == Listed::Current {
                continue;
            }
            let Ok(chunks) = self.streams[si]
                .index
                .enumerate_chunks(self.config.manifest.max_chunk_run)
            else {
                continue;
            };
            let listed = chunks.clone();
            let mut chunks = live_join(chunks, manifest, self.config.live_join_fragments);
            let max_len = self.config.max_plan_len.min(self.room_for(si));
            chunks.drain(..chunks.len().saturating_sub(max_len));
            self.streams[si].rejoin(chunks);
            self.streams[si].record(&listed, self.config.max_copy_lag, self.config.max_plan_len);
            self.streams[si].observe(&listed, self.config.max_refresh_misses);
            self.streams[si].restarts = self.restarts;
            self.drop_held(si);
            rejoined.push(si);
        }
        rejoined
    }

    fn drop_held(&mut self, si: usize) {
        for held in std::mem::take(&mut self.streams[si].held) {
            self.held_bytes = self.held_bytes.saturating_sub(held.body.len());
        }
    }

    fn try_announce(&mut self) {
        let live: Vec<usize> = (0..self.streams.len())
            .filter(|&i| !self.streams[i].abandoned)
            .collect();
        if self.announced || live.is_empty() {
            return;
        }
        if live
            .iter()
            .any(|&i| self.streams[i].local_track_id.is_none())
        {
            return;
        }
        let mut specs = Vec::new();
        for (position, &si) in live.iter().enumerate() {
            let global = TrackId::new(
                FIRST_TRACK_ID
                    .value()
                    .saturating_add(u32::try_from(position).unwrap_or(u32::MAX)),
            );
            let local = self.streams[si].local_track_id.unwrap_or(FIRST_TRACK_ID);
            let quality = self.streams[si]
                .held
                .first()
                .map_or_else(|| self.streams[si].quality.clone(), |h| h.quality.clone());
            match self.setup_track(si, local, global, &quality) {
                Ok(spec) => {
                    self.streams[si].track = Some(global);
                    self.streams[si].spec = Some(spec.clone());
                    specs.push(spec);
                }
                Err(reason) => {
                    // The track cannot be described to the host at all. The
                    // report comes first (so a failing policy stops there with
                    // it), then the session ends: the announcement covers every
                    // live stream at once, so it cannot go out without this.
                    let damage =
                        Damage::new(DamageKind::TrackDropped, Severity::Degraded, "Smooth track");
                    if !self.publish_damage(damage) {
                        return;
                    }
                    return self.fail(SmoothError::TrackSetup { reason });
                }
            }
        }
        self.announced = true;
        self.outputs.push_back(Output::Tracks(specs));
        for &si in &live {
            for held in std::mem::take(&mut self.streams[si].held) {
                self.held_bytes = self.held_bytes.saturating_sub(held.body.len());
                self.emit_fragment(si, held.start, &held.body, &held.quality);
            }
        }
    }

    /// `max_held_bytes` is spent while at least one stream has not announced its local
    /// track id: abandon every such stream, so the announcement of the rest can proceed
    /// and their held fragments are released, or fail when there is none left to hold
    /// the session back.
    fn abandon_unannounced(&mut self) {
        let mut abandoned = false;
        for si in 0..self.streams.len() {
            if self.streams[si].abandoned || self.streams[si].local_track_id.is_some() {
                continue;
            }
            self.streams[si].abandoned = true;
            self.streams[si].plan.clear();
            self.streams[si].held.clear();
            abandoned = true;
            self.dropped(Dropped::StreamLost {
                stream: StreamId::new(si),
            });
        }
        if !abandoned || !self.streams.iter().any(|s| !s.abandoned) {
            return self.fail(SmoothError::AnnounceStalled {
                max: self.config.max_held_bytes,
            });
        }
        self.held_bytes = self
            .streams
            .iter()
            .map(|s| s.held.iter().map(|h| h.body.len()).sum::<usize>())
            .sum();
    }

    fn setup_track(
        &mut self,
        si: usize,
        local: TrackId,
        global: TrackId,
        quality: &broadcast_smooth::QualityLevel,
    ) -> Result<TrackSpec, String> {
        let stream = &self.streams[si];
        let mut spec = track_spec_from_quality_level(
            local,
            stream.timescale,
            stream.index.stream_type,
            quality,
        )
        .map_err(|e| e.to_string())?;
        let init = build_init_segment(std::slice::from_ref(&spec), SYNTHETIC_MOVIE_TIMESCALE)
            .map_err(|e| e.to_string())?;
        self.streams[si].demux = Some(
            SegmentDemux::new(&init, self.config.isobmff_limits)
                .map_err(|error| error.to_string())?,
        );
        self.streams[si].applied = quality.clone();
        spec.track_id = global;
        Ok(spec)
    }

    fn emit_fragment(
        &mut self,
        si: usize,
        start: u64,
        body: &[u8],
        quality: &broadcast_smooth::QualityLevel,
    ) {
        if self.streams[si].applied != *quality && !self.reconfigure(si, quality) {
            self.dropped(Dropped::Fragment {
                stream: StreamId::new(si),
                status: None,
            });
            return;
        }
        self.emit_samples(si, start, body);
    }

    fn reconfigure(&mut self, si: usize, quality: &broadcast_smooth::QualityLevel) -> bool {
        let (Some(local), Some(global)) = (self.streams[si].local_track_id, self.streams[si].track)
        else {
            return false;
        };
        let Ok(spec) = self.setup_track(si, local, global, quality) else {
            return false;
        };
        if self.streams[si].spec.as_ref() != Some(&spec) {
            self.streams[si].spec = Some(spec);
            let specs = self.streams.iter().filter_map(|s| s.spec.clone()).collect();
            self.outputs.push_back(Output::TracksChanged(specs));
        }
        true
    }

    fn emit_samples(&mut self, si: usize, start: u64, body: &[u8]) {
        let Some(track) = self.streams[si].track else {
            return;
        };
        let result = self.streams[si].fragment_samples(body, start);
        let damage = self.streams[si].take_damage();
        let reported = !damage.is_empty();
        for report in damage {
            if !self.publish_damage(report) {
                return;
            }
        }
        match result {
            Ok(samples) => {
                self.streams[si].cut &= samples.is_empty();
                for sample in samples {
                    self.outputs.push_back(Output::Sample { track, sample });
                }
            }
            Err(_) if reported => self.dropped_already_reported(Dropped::Fragment {
                stream: StreamId::new(si),
                status: None,
            }),
            Err(_) => {
                self.dropped(Dropped::Fragment {
                    stream: StreamId::new(si),
                    status: None,
                });
            }
        }
    }

    /// Publish one drop and the report it stands for. Returns `false` when the
    /// policy refused the report: the session has ended with it.
    fn dropped(&mut self, dropped: Dropped) -> bool {
        let damage = dropped.damage();
        self.outputs.push_back(Output::Dropped(dropped));
        self.publish_damage(damage)
    }

    /// Publish one drop whose loss the reader has already reported: the
    /// fragment's own demux damage was told first, so the drop adds no second
    /// report for the same content.
    fn dropped_already_reported(&mut self, dropped: Dropped) {
        self.outputs.push_back(Output::Dropped(dropped));
    }

    /// Hand one report to the caller's policy. Returns `false` when the
    /// policy refused it: the session ends with the same report.
    fn publish_damage(&mut self, damage: Damage) -> bool {
        match self.damage_policy.admit(damage) {
            Ok(damage) => {
                self.outputs.push_back(Output::Damage(damage));
                true
            }
            Err(error) => {
                self.fail(SmoothError::Damage(error));
                false
            }
        }
    }

    fn advance(&mut self, now: u64) {
        if self.fatal || self.ended || !self.started {
            return;
        }
        if !self.is_live {
            if self.announced && self.streams.iter().all(Stream::is_drained) {
                self.ended = true;
                self.outputs.push_back(Output::Ended);
            }
            return;
        }
        let mut playing = self.streams.iter().filter(|s| !s.abandoned).peekable();
        let waits =
            playing.peek().is_none() || playing.any(|s| s.waits_for_manifest(self.announced));
        if waits && self.manifest_at.is_none() && matches!(self.manifest, ManifestCursor::Idle) {
            self.manifest_at = Some(now.saturating_add(self.refresh_wait_us()));
        }
    }

    fn refresh_wait_us(&self) -> u64 {
        let mut playing = self.streams.iter().filter(|s| !s.abandoned);
        let last = playing.find_map(|s| {
            s.index
                .enumerate_chunks(self.config.manifest.max_chunk_run)
                .ok()?
                .last()
                .map(|c| (c.1, s.timescale))
        });
        let half = last.map_or(micros(self.config.refresh_max), |(d, ts)| {
            d.saturating_mul(MICROS_PER_SEC) / u64::from(ts) / REFRESH_DIVISOR
        });
        half.clamp(
            micros(self.config.refresh_min),
            micros(self.config.refresh_max),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codec_family_groups_fourccs_by_codec_and_keeps_unknowns_distinct() {
        assert_eq!(codec_family("avc1"), "H264");
        assert_eq!(codec_family("AVC1"), "H264");
        assert_eq!(codec_family("H264"), "H264");
        assert_eq!(codec_family("hvc1"), "H265");
        assert_eq!(codec_family("HEV1"), "H265");
        assert_eq!(codec_family("hevc"), "H265");
        assert_ne!(codec_family("avc1"), codec_family("hvc1"));
        assert_eq!(codec_family("aacl"), "AACL");
        assert_eq!(codec_family("ec-3"), "EC-3");
        assert_ne!(codec_family("aacl"), codec_family("ec-3"));
    }
}
