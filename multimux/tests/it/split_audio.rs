//! Split-audio (separate audio renditions) end to end (issue #1428 slice 2b).
//!
//! Every test drives the REAL production path — `ProgramSegmenter::pump` over
//! a `Trunk` fed with demuxed fixture samples — and reads the result back over
//! the axum router the way a player would.

use multimux::route::RouteConfig;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use broadcast_hls::{MediaPlaylist, MediaSequence, PartIndex};
use hls_runtime::server::AudioRenditionDecl;
use media_plane::ProgramId;
use media_plane::trunk::{RetentionClass, Trunk};
use tower::ServiceExt;
use transmux::pipeline::{CodecConfig, Sample, TrackSpec};
use transmux::validate::{SegmentOrigin, Severity, validate_init_segment, validate_media_segment};

use crate::support::shared;

use crate::support::shared_it::nz;
use media_plane::segmenter::ProgramSegmenter;
use multimux::config::Config;
use multimux::origin::{AppState, router};
use multimux::output::Output;
use multimux::output::hls::HlsOutput;
use multimux::route::RouteHandle;
use transmux::audio_profile::AudioTrackSelector;

const TARGET_DURATION: Duration = Duration::from_secs(1);
const PART_TARGET_MS: u32 = 200;
const WINDOW_SEGMENTS: usize = 64;
const RING: usize = 1 << 16;
const VIDEO_LEAD_SECS: f64 = 0.5;
const PUMP_EVERY: usize = 64;
const STREAM: &str = "cam";

struct Source {
    spec: TrackSpec,
    samples: Vec<Sample>,
}

impl Source {
    fn is_video(&self) -> bool {
        matches!(self.spec.config, CodecConfig::Avc { .. })
    }
    fn is_audio(&self) -> bool {
        !self.is_video() && self.spec.config.is_muxable_in_bmff()
    }
    fn secs(&self, ticks: i64) -> f64 {
        ticks as f64 / f64::from(self.spec.timescale.get())
    }
    fn max_frame_secs(&self) -> f64 {
        self.samples
            .iter()
            .filter_map(|s| s.timing.and_then(|t| t.duration()))
            .map(|d| f64::from(d) / f64::from(self.spec.timescale.get()))
            .fold(0.0, f64::max)
    }
}

fn load(fixture: &str) -> Vec<Source> {
    let bytes = test_fixtures::read(fixture);
    let media = test_harness::collect::media_from_ts(&bytes).expect("demux fixture");
    media
        .tracks
        .into_iter()
        .map(|t| Source {
            spec: t.spec,
            samples: t
                .samples
                .into_iter()
                .map(|mut s| {
                    if let Some(t) = s.timing.as_mut()
                        && t.dts() == Some(0)
                    {
                        t.shift(t.pts().unwrap_or(0));
                    }
                    s
                })
                .collect(),
        })
        .collect()
}

fn decls(languages: &[&str]) -> Vec<AudioRenditionDecl> {
    languages
        .iter()
        .enumerate()
        .map(|(i, lang)| AudioRenditionDecl {
            group_id: "aud".into(),
            name: format!("Audio {i}"),
            language: (*lang).into(),
            default: i == 0,
            autoselect: true,
            channels: None,
            uri: format!("audio/a{i}.m3u8"),
            characteristics: Vec::new(),
        })
        .collect()
}

fn index_selectors(n: u32) -> Vec<AudioTrackSelector> {
    (0..n).map(AudioTrackSelector::Index).collect()
}

fn new_trunk() -> Arc<Trunk> {
    Trunk::new(
        test_harness::plane::trunk_config()
            .with_timed_capacity(nz(RING))
            .with_sparse_capacity(nz(64))
            .with_segment_capacity(nz(WINDOWS_USIZE))
            .with_event_capacity(nz(64))
            .with_part_capacity(nz(RING)),
    )
}

const WINDOWS_USIZE: usize = WINDOW_SEGMENTS;

/// Publish `plan` samples (`(time key, track index)` order) into `trunk`,
/// pumping every [`PUMP_EVERY`] samples, then flush.
fn feed(
    trunk: &Arc<Trunk>,
    writer: &media_plane::trunk::TrunkWriter,
    route: &RouteHandle,
    segmenter: &mut ProgramSegmenter,
    sources: &[&Source],
    lead_secs: f64,
    keep: &dyn Fn(usize, &Sample) -> bool,
) {
    let mut order: Vec<(f64, usize, usize)> = Vec::new();
    for (ti, src) in sources.iter().enumerate() {
        if !src.is_video() && !src.is_audio() {
            continue;
        }
        for (si, s) in src.samples.iter().enumerate() {
            if !keep(ti, s) {
                continue;
            }
            let dts = s.timing.and_then(|t| t.dts()).unwrap_or(0);
            let lead = if src.is_video() { lead_secs } else { 0.0 };
            order.push((src.secs(dts) - lead, ti, si));
        }
    }
    order.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (n, (_, ti, si)) in order.into_iter().enumerate() {
        writer.publish(
            sources[ti].spec.track_id,
            RetentionClass::Timed,
            sources[ti].samples[si].clone(),
        );
        if n % PUMP_EVERY == 0 {
            multimux::source::segment::pump_segmenter(
                segmenter,
                ProgramId::new(0),
                trunk,
                route,
                broadcast_core::stage::Instant::ZERO,
            );
        }
    }
    multimux::source::segment::pump_segmenter(
        segmenter,
        ProgramId::new(0),
        trunk,
        route,
        broadcast_core::stage::Instant::ZERO,
    );
}

fn publish_interleaved(
    trunk: &Arc<Trunk>,
    writer: &media_plane::trunk::TrunkWriter,
    route: &RouteHandle,
    segmenter: &mut ProgramSegmenter,
    sources: &[&Source],
    keep: &dyn Fn(usize, &Sample) -> bool,
) {
    feed(
        trunk,
        writer,
        route,
        segmenter,
        sources,
        VIDEO_LEAD_SECS,
        keep,
    );
    segmenter.flush(broadcast_core::stage::Instant::ZERO);
}

struct Live {
    trunk: Arc<Trunk>,
    writer: media_plane::trunk::TrunkWriter,
    route: Arc<RouteHandle>,
    segmenter: std::sync::Mutex<ProgramSegmenter>,
    lead_secs: f64,
}

struct Rig {
    app: Router,
    live: Option<Live>,
}

impl Rig {
    fn publish_more(&self, sources: &[Source], keep: &dyn Fn(usize, &Sample) -> bool) {
        let live = self.live.as_ref().expect("live rig");
        let refs: Vec<&Source> = sources.iter().collect();
        let mut segmenter = live.segmenter.lock().expect("segmenter");
        feed(
            &live.trunk,
            &live.writer,
            &live.route,
            &mut segmenter,
            &refs,
            live.lead_secs,
            keep,
        );
    }
}

fn rig(
    sources: &[Source],
    renditions: Vec<AudioRenditionDecl>,
    selectors: Vec<AudioTrackSelector>,
    keep: &dyn Fn(usize, &Sample) -> bool,
) -> Rig {
    rig_declared(sources, renditions, selectors, Some(DECLARED_BPS), keep)
}

const DECLARED_BPS: u64 = 16_000_000;

fn rig_declared(
    sources: &[Source],
    renditions: Vec<AudioRenditionDecl>,
    selectors: Vec<AudioTrackSelector>,
    declared: Option<u64>,
    keep: &dyn Fn(usize, &Sample) -> bool,
) -> Rig {
    build_rig(sources, renditions, selectors, declared, keep, None)
}

fn rig_live(
    sources: &[Source],
    renditions: Vec<AudioRenditionDecl>,
    selectors: Vec<AudioTrackSelector>,
    keep: &dyn Fn(usize, &Sample) -> bool,
) -> Rig {
    build_rig(
        sources,
        renditions,
        selectors,
        Some(DECLARED_BPS),
        keep,
        Some(VIDEO_LEAD_SECS),
    )
}

fn rig_live_aligned(
    sources: &[Source],
    renditions: Vec<AudioRenditionDecl>,
    selectors: Vec<AudioTrackSelector>,
    keep: &dyn Fn(usize, &Sample) -> bool,
) -> Rig {
    build_rig(
        sources,
        renditions,
        selectors,
        Some(DECLARED_BPS),
        keep,
        Some(0.0),
    )
}

fn build_rig(
    sources: &[Source],
    renditions: Vec<AudioRenditionDecl>,
    selectors: Vec<AudioTrackSelector>,
    declared: Option<u64>,
    keep: &dyn Fn(usize, &Sample) -> bool,
    live_lead_secs: Option<f64>,
) -> Rig {
    let trunk = new_trunk();
    let writer = trunk.writer().expect("trunk writer");
    writer.set_tracks(sources.iter().map(|s| s.spec.clone()).collect());
    let route = Arc::new(
        RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(TARGET_DURATION)
                .with_part_target(std::time::Duration::from_millis(u64::from(PART_TARGET_MS)))
                .with_window_segments(WINDOW_SEGMENTS),
        )
        .with_hold_cold_playlist(false)
        .with_declared_bandwidth_bps(declared)
        .with_audio_renditions(renditions)
        .with_audio_rendition_sources(selectors),
    );
    route.publish_program(ProgramId::new(0), Arc::clone(&trunk));
    route.set_track_specs(ProgramId::new(0), trunk.tracks().to_vec());
    let mut segmenter = ProgramSegmenter::try_new_with_siblings(
        &trunk,
        route.segmenter_config(),
        route.as_ref(),
        broadcast_core::stage::Instant::ZERO,
    )
    .0
    .expect("segmenter");
    if let Some(init) = segmenter.init_segment() {
        route.set_init(ProgramId::new(0), init);
    }
    let refs: Vec<&Source> = sources.iter().collect();
    let Some(lead_secs) = live_lead_secs else {
        publish_interleaved(&trunk, &writer, &route, &mut segmenter, &refs, keep);
        return Rig {
            app: app_for(route),
            live: None,
        };
    };
    feed(
        &trunk,
        &writer,
        &route,
        &mut segmenter,
        &refs,
        lead_secs,
        keep,
    );
    Rig {
        app: app_for(Arc::clone(&route)),
        live: Some(Live {
            trunk,
            writer,
            route,
            segmenter: std::sync::Mutex::new(segmenter),
            lead_secs,
        }),
    }
}

fn app_for(route: Arc<RouteHandle>) -> Router {
    let mut streams = HashMap::new();
    streams.insert(
        STREAM.to_string(),
        (
            route,
            vec![Arc::new(HlsOutput::default()) as Arc<dyn Output>],
        ),
    );
    router(Arc::new(AppState::new(streams)))
}

impl Rig {
    async fn get(&self, path: &str) -> (StatusCode, Vec<u8>) {
        let path = path.trim_start_matches("../");
        let resp = self
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/{STREAM}/{path}"))
                    .body(Body::empty())
                    .expect("request"),
            )
            .await
            .expect("response");
        let status = resp.status();
        let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .expect("body")
            .to_vec();
        (status, body)
    }

    async fn ok(&self, path: &str) -> Vec<u8> {
        let (status, body) = self.get(path).await;
        assert_eq!(status, StatusCode::OK, "GET {path}");
        body
    }

    async fn playlist(&self, path: &str) -> MediaPlaylist {
        let text = String::from_utf8(self.ok(path).await).expect("utf8 playlist");
        MediaPlaylist::parse(&text, &test_harness::limits::hls())
            .unwrap_or_else(|e| panic!("{path} must parse: {e}\n{text}"))
    }
}

fn be32(b: &[u8], at: usize) -> usize {
    u32::from_be_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]) as usize
}

fn child<'a>(bytes: &'a [u8], kind: &[u8; 4]) -> Option<&'a [u8]> {
    let mut at = 0;
    while at + 8 <= bytes.len() {
        let size = be32(bytes, at);
        if size < 8 || at + size > bytes.len() {
            return None;
        }
        if &bytes[at + 4..at + 8] == kind {
            return Some(&bytes[at + 8..at + size]);
        }
        at += size;
    }
    None
}

fn first_tfdt(segment: &[u8]) -> (u32, u64) {
    let moof = child(segment, b"moof").expect("moof");
    let moof = isobmff::movie_fragment::MovieFragmentBox::parse_body_budgeted(moof, &mut {
        test_harness::isobmff_limits().max_zero_width_trun_samples
    })
    .expect("moof parses");
    let traf = moof.traf.first().expect("traf");
    let tfdt = traf.tfdt.as_ref().expect("tfdt").base_media_decode_time();
    (traf.tfhd.track_id.value(), tfdt)
}

fn trak_count(init: &[u8]) -> usize {
    let moov = child(init, b"moov").expect("moov");
    let mut count = 0;
    let mut at = 0;
    while at + 8 <= moov.len() {
        let size = be32(moov, at);
        if size < 8 {
            break;
        }
        if &moov[at + 4..at + 8] == b"trak" {
            count += 1;
        }
        at += size;
    }
    count
}

fn seq_of(uri: &str) -> u32 {
    let stem = uri.strip_suffix(".m4s").expect("segment uri");
    stem.rsplit('-').next().expect("seq").parse().expect("seq")
}

fn assert_clean(what: &str, issues: Vec<transmux::validate::ConformanceIssue>) {
    let errors: Vec<_> = issues
        .iter()
        .filter(|i| i.severity == Severity::Error)
        .collect();
    assert!(errors.is_empty(), "{what}: {errors:?}");
}

/// Checks one audio rendition against the video playlist: same MEDIA-SEQUENCE
/// and MSN set, tfdt aligned within one audio frame, one audio trak in the
/// init, and every segment and part conformant. Returns the gap MSNs.
async fn check_rendition(
    rig: &Rig,
    video: &MediaPlaylist,
    video_src: &Source,
    audio: &Source,
    uri: &str,
) -> Vec<u32> {
    let video_ts = video_src.spec.timescale;
    let playlist = rig.playlist(uri).await;
    assert_eq!(playlist.msn, video.msn, "{uri}: MEDIA-SEQUENCE");
    let video_seqs: Vec<u32> = video.segments.iter().map(|s| seq_of(&s.uri)).collect();
    let audio_seqs: Vec<u32> = playlist.segments.iter().map(|s| seq_of(&s.uri)).collect();
    assert_eq!(audio_seqs, video_seqs, "{uri}: MSN set");

    let map = playlist.segments[0].map.as_ref();
    let init_uri = map.expect("audio playlist has EXT-X-MAP").uri.clone();
    let init = rig.ok(&init_uri).await;
    assert_eq!(trak_count(&init), 1, "{uri}: audio init has one trak");
    assert!(
        init.windows(4).any(|w| w == b"soun"),
        "{uri}: init is an audio track"
    );
    assert_clean(&format!("{uri} init"), validate_init_segment(&init));

    // A follower cuts at the leader's part boundaries; its parts stay within
    // its own PART-TARGET, which covers the leader's, and add up to each
    // EXTINF (#4982), wherever the leader's own parts keep theirs.
    let leader_fits = video
        .low_latency
        .as_ref()
        .and_then(|l| l.part_target)
        .is_some_and(|t| {
            video
                .segments
                .iter()
                .flat_map(|s| &s.parts)
                .all(|p| p.duration.get() <= t.get() + 1e-9)
        });
    if leader_fits {
        test_harness::ll_hls::assert_playlist_parts_fit(
            uri,
            &String::from_utf8(rig.ok(uri).await).expect("utf8"),
        );
    }
    let tolerance = audio.max_frame_secs() + 0.001;
    let audio_ts = f64::from(audio.spec.timescale.get());
    let mut gaps = Vec::new();
    let origin = video_src
        .samples
        .iter()
        .find(|s| s.flags.is_sync)
        .and_then(|s| s.timing.and_then(|t| t.dts()))
        .map(|d| video_src.secs(d))
        .expect("video sync sample");
    let first_audio_rel = audio
        .samples
        .iter()
        .filter_map(|s| s.timing.and_then(|t| t.dts()))
        .map(|d| audio.secs(d))
        .find(|t| *t >= origin)
        .map_or(0.0, |t| t - origin);
    for (idx, (v, a)) in video.segments.iter().zip(&playlist.segments).enumerate() {
        let seq = seq_of(&a.uri);
        if a.gap {
            gaps.push(seq);
            continue;
        }
        let vbytes = rig.ok(&v.uri).await;
        let abytes = rig.ok(&a.uri).await;
        let (_, vt) = first_tfdt(&vbytes);
        let (atrack, at) = first_tfdt(&abytes);
        assert_eq!(atrack, audio.spec.track_id.value(), "{uri}: traf track id");
        let video_secs = vt as f64 / f64::from(u32::from(video_ts));
        let expected = if idx == 0 {
            video_secs.max(first_audio_rel)
        } else {
            video_secs
        };
        let delta = (at as f64 / audio_ts - expected).abs();
        assert!(
            delta <= tolerance,
            "{uri} MSN {seq}: audio tfdt {:.4}s vs video {expected:.4}s (delta {delta:.4}s > {tolerance:.4}s)",
            at as f64 / audio_ts,
        );
        assert_clean(
            &format!("{uri} seg {seq}"),
            validate_media_segment(
                &abytes,
                SegmentOrigin::FromIr,
                &test_harness::isobmff_limits(),
            ),
        );
        for part in &a.parts {
            let (status, pbytes) = rig.get(&part.uri).await;
            assert_eq!(status, StatusCode::OK, "{uri}: part {}", part.uri);
            assert_clean(
                &format!("{uri} part {}", part.uri),
                validate_media_segment(
                    &pbytes,
                    SegmentOrigin::FromIr,
                    &test_harness::isobmff_limits(),
                ),
            );
        }
    }
    assert!(
        gaps.len() < playlist.segments.len(),
        "{uri}: at least one real audio segment"
    );
    gaps
}

fn by_role(mut sources: Vec<Source>) -> Vec<Source> {
    sources.sort_by_key(|s| (!s.is_video(), !s.is_audio()));
    sources
}

fn france2() -> &'static [Source] {
    shared::shared("sources:france2", || by_role(load("ts/france2.ts")))
}

fn h264_aac() -> &'static [Source] {
    shared::shared("sources:h264_aac", || by_role(load("ts/h264-aac.ts")))
}

/// A static (non-live, keep-everything) rig built once per distinct
/// (sources, declarations, selectors, declared bandwidth) and shared by every
/// read-only test that asks for it.
fn shared_rig(
    sources: &'static [Source],
    renditions: Vec<AudioRenditionDecl>,
    selectors: Vec<AudioTrackSelector>,
    declared: Option<u64>,
) -> &'static Rig {
    let key = format!(
        "rig:{:p}:{renditions:?}:{selectors:?}:{declared:?}",
        sources.as_ptr()
    );
    shared::shared(&key, || {
        rig_declared(sources, renditions, selectors, declared, &|_, _| true)
    })
}

async fn assert_part_timing(rig: &Rig, uris: &[&str]) {
    let mut server_controls = Vec::new();
    let mut hold_backs = Vec::new();
    let mut target_durations: Vec<String> = Vec::new();
    let mut max_target = 0.0f64;
    for uri in uris {
        let text = String::from_utf8(rig.ok(uri).await).expect("utf8 playlist");
        server_controls.push(
            text.lines()
                .find(|l| l.starts_with("#EXT-X-SERVER-CONTROL:"))
                .unwrap_or_else(|| panic!("{uri}: no SERVER-CONTROL"))
                .to_string(),
        );
        target_durations.push(
            text.lines()
                .find(|l| l.starts_with("#EXT-X-TARGETDURATION:"))
                .unwrap_or_else(|| panic!("{uri}: no TARGETDURATION"))
                .to_string(),
        );
        let playlist = rig.playlist(uri).await;
        let low = playlist.low_latency.expect("low-latency playlist");
        let target = low.part_target.expect("PART-TARGET").get();
        max_target = max_target.max(target);
        hold_backs.push(low.part_hold_back.expect("PART-HOLD-BACK").get());
        let mut checked = 0;
        for seg in &playlist.segments {
            let last = seg.parts.len().saturating_sub(1);
            for (i, part) in seg.parts.iter().enumerate() {
                let d = part.duration.get();
                assert!(
                    d <= target + 1e-9,
                    "{uri}: part {d} exceeds PART-TARGET {target}"
                );
                if i < last && !part.gap && !part.independent {
                    assert!(
                        d >= 0.85 * target - 1e-9,
                        "{uri}: non-terminal part {d} below 85% of PART-TARGET {target}"
                    );
                    checked += 1;
                }
            }
        }
        assert!(
            checked > 0 || *uri != "media.m3u8",
            "{uri}: no non-terminal part was checked"
        );
    }
    assert!(
        target_durations.iter().all(|t| *t == target_durations[0]),
        "TARGETDURATION must be identical: {target_durations:?}"
    );
    for control in &server_controls {
        assert_eq!(
            control, &server_controls[0],
            "SERVER-CONTROL must be identical"
        );
    }
    for hold in hold_backs {
        assert!(
            hold >= 3.0 * max_target - 1e-9,
            "PART-HOLD-BACK {hold} below 3x the largest PART-TARGET {max_target}"
        );
    }
}

#[tokio::test]
async fn an_unmatched_first_selector_keeps_each_renditions_part_target() {
    let sources = france2();
    let rig = rig(
        sources,
        decls(&["fre", "qad", "qaa"]),
        vec![
            AudioTrackSelector::Index(9),
            AudioTrackSelector::Index(1),
            AudioTrackSelector::Index(2),
        ],
        &|_, _| true,
    );
    assert_part_timing(&rig, &["media.m3u8", "audio/a1.m3u8", "audio/a2.m3u8"]).await;
}

#[tokio::test]
async fn split_audio_france2_three_renditions_align_with_video() {
    let sources = france2();
    let audio: Vec<&Source> = sources.iter().filter(|s| s.is_audio()).collect();
    assert_eq!(audio.len(), 3, "france2 carries three audio tracks");
    let video = &sources[0];
    let rig = shared_rig(
        sources,
        decls(&["fre", "qad", "qaa"]),
        index_selectors(3),
        Some(DECLARED_BPS),
    );

    let master = String::from_utf8(rig.ok("master.m3u8").await).expect("utf8");
    assert_eq!(
        master.matches("#EXT-X-MEDIA:TYPE=AUDIO").count(),
        3,
        "{master}"
    );

    let video_playlist = rig.playlist("media.m3u8").await;
    assert!(
        video_playlist.segments.len() >= 2,
        "enough video segments to be meaningful: {}",
        video_playlist.segments.len()
    );
    let video_init = rig
        .ok(&video_playlist.segments[0].map.as_ref().expect("map").uri)
        .await;
    assert_eq!(trak_count(&video_init), 1, "primary init is video only");
    assert!(video_init.windows(4).any(|w| w == b"vide"));

    assert_part_timing(
        rig,
        &[
            "media.m3u8",
            "audio/a0.m3u8",
            "audio/a1.m3u8",
            "audio/a2.m3u8",
        ],
    )
    .await;

    for (i, a) in audio.iter().enumerate() {
        let gaps =
            check_rendition(rig, &video_playlist, video, a, &format!("audio/a{i}.m3u8")).await;
        assert!(
            gaps.len() <= 1,
            "continuous audio must not gap more than a trailing segment: {gaps:?}"
        );
    }
}

#[tokio::test]
async fn split_audio_parts_at_23_976_fps_keep_the_85_percent_floor() {
    let Some(hevc) =
        test_fixtures::require_bytes("video/hdr10plus/tos-256x144-hdr10plus.ts", "split_audio")
    else {
        return;
    };
    let media = test_harness::collect::media_from_ts(&hevc).expect("demux fixture");
    let video = media
        .tracks
        .into_iter()
        .find(|t| t.spec.config.is_video())
        .map(|t| Source {
            spec: t.spec,
            samples: t
                .samples
                .into_iter()
                .map(|mut s| {
                    if let Some(t) = s.timing.as_mut()
                        && t.dts() == Some(0)
                    {
                        t.shift(t.pts().unwrap_or(0));
                    }
                    s
                })
                .collect(),
        })
        .expect("video track");
    let mut audio = by_role(load("ts/h264-aac.ts"))
        .into_iter()
        .find(Source::is_audio)
        .expect("audio track");
    let video_start = video
        .samples
        .iter()
        .filter_map(|s| s.timing.and_then(|t| t.dts()))
        .min()
        .expect("dts");
    let audio_start = audio
        .samples
        .iter()
        .filter_map(|s| s.timing.and_then(|t| t.dts()))
        .min()
        .expect("dts");
    let shift = video_start * i64::from(audio.spec.timescale.get())
        / i64::from(video.spec.timescale.get())
        - audio_start;
    for s in &mut audio.samples {
        if let Some(t) = s.timing.as_mut() {
            t.shift(shift);
        }
    }
    audio.spec.track_id = broadcast_core::ids::TrackId::new(video.spec.track_id.value() + 1);
    let sources = vec![video, audio];
    let rig = rig(&sources, decls(&["eng"]), index_selectors(1), &|_, _| true);
    assert_part_timing(&rig, &["media.m3u8", "audio/a0.m3u8"]).await;
}

#[tokio::test]
async fn split_audio_h264_aac_track_id_selector() {
    let sources = h264_aac();
    let aac = &sources[1];
    let rig = shared_rig(
        sources,
        decls(&["eng"]),
        vec![AudioTrackSelector::TrackId(aac.spec.track_id.value())],
        Some(DECLARED_BPS),
    );
    let video = rig.playlist("media.m3u8").await;
    let gaps = check_rendition(rig, &video, &sources[0], aac, "audio/a0.m3u8").await;
    assert!(gaps.len() <= 1, "{gaps:?}");
}

#[tokio::test]
async fn split_audio_silent_stretch_becomes_gap_with_contiguous_msns() {
    let sources = by_role(load("ts/h264-aac-40s.ts"));
    let baseline = rig(&sources, decls(&["eng"]), index_selectors(1), &|_, _| true);
    let video = baseline.playlist("media.m3u8").await;
    assert!(video.segments.len() >= 6, "need six segments");

    let first_sync = sources[0]
        .samples
        .iter()
        .find(|s| s.flags.is_sync)
        .and_then(|s| s.timing.and_then(|t| t.dts()))
        .expect("video sync sample");
    let origin = sources[0].secs(first_sync);
    let mut starts = vec![0.0f64];
    for seg in &video.segments {
        let last = *starts.last().expect("start");
        starts.push(last + seg.duration.get());
    }
    let (from, to) = (origin + starts[2], origin + starts[4]);
    let audio_ts = f64::from(sources[1].spec.timescale.get());
    let rig = rig(&sources, decls(&["eng"]), index_selectors(1), &|ti, s| {
        let t = s.timing.and_then(|t| t.dts()).unwrap_or(0) as f64 / audio_ts;
        !(ti == 1 && t >= from && t < to)
    });

    let video = rig.playlist("media.m3u8").await;
    let gaps = check_rendition(&rig, &video, &sources[0], &sources[1], "audio/a0.m3u8").await;
    let expected = [
        seq_of(&video.segments[2].uri),
        seq_of(&video.segments[3].uri),
    ];
    for want in &expected {
        assert!(gaps.contains(want), "MSN {want} must be a gap: {gaps:?}");
    }
    let text = String::from_utf8(rig.ok("audio/a0.m3u8").await).expect("utf8");
    assert!(text.contains("#EXT-X-GAP"), "{text}");
    let audio = rig.playlist("audio/a0.m3u8").await;
    for (v, a) in video.segments.iter().zip(&audio.segments) {
        assert!(!v.gap, "video never gaps");
        if a.gap {
            assert!(
                (a.duration.get() - v.duration.get()).abs() < 1e-3,
                "a gap segment carries the leader's duration"
            );
        }
    }
}

#[tokio::test]
async fn split_audio_resources_route_to_their_own_rendition() {
    let sources = france2();
    let rig = shared_rig(
        sources,
        decls(&["fre", "qad", "qaa"]),
        index_selectors(3),
        Some(DECLARED_BPS),
    );
    let video = rig.playlist("media.m3u8").await;
    let video_seg = rig.ok(&video.segments[0].uri).await;
    let (video_track, _) = first_tfdt(&video_seg);
    assert_eq!(video_track, sources[0].spec.track_id.value());

    let mut seen_tracks = Vec::new();
    for i in 0..3 {
        let audio = rig.playlist(&format!("audio/a{i}.m3u8")).await;
        let seg = rig.ok(&audio.segments[0].uri).await;
        let (track, _) = first_tfdt(&seg);
        assert_eq!(
            track,
            sources[1 + i].spec.track_id.value(),
            "rendition {i} serves its own source track"
        );
        seen_tracks.push(track);
        let init = rig
            .ok(&audio.segments[0].map.as_ref().expect("map").uri)
            .await;
        assert!(init.windows(4).any(|w| w == b"soun"), "rendition {i} init");
    }
    seen_tracks.sort_unstable();
    seen_tracks.dedup();
    assert_eq!(seen_tracks.len(), 3, "three distinct renditions");
}

#[tokio::test]
async fn split_audio_off_leaves_default_route_byte_identical() {
    let sources = h264_aac();
    let plain = shared_rig(sources, Vec::new(), Vec::new(), Some(DECLARED_BPS));
    let declared_only = shared_rig(sources, decls(&["eng"]), Vec::new(), Some(DECLARED_BPS));

    let a = String::from_utf8(plain.ok("media.m3u8").await).expect("utf8");
    let b = String::from_utf8(declared_only.ok("media.m3u8").await).expect("utf8");
    let (pa, pb) = (
        MediaPlaylist::parse(&a, &test_harness::limits::hls()).expect("plain parses"),
        MediaPlaylist::parse(&b, &test_harness::limits::hls()).expect("declared parses"),
    );
    assert_eq!(pa.segments.len(), pb.segments.len());
    for (x, y) in pa.segments.iter().zip(&pb.segments) {
        let (xb, yb) = (plain.ok(&x.uri).await, declared_only.ok(&y.uri).await);
        assert_eq!(xb, yb, "segment bytes with split off");
        assert_eq!(x.duration.get(), y.duration.get());
    }
    let ia = plain
        .ok(&pa.segments[0].map.as_ref().expect("map").uri)
        .await;
    let ib = declared_only
        .ok(&pb.segments[0].map.as_ref().expect("map").uri)
        .await;
    assert_eq!(ia, ib, "init bytes with split off");
    assert!(
        trak_count(&ia) == 2,
        "with split off the primary stays muxed (video + audio)"
    );
    let (status, _) = declared_only.get("audio/a0.m3u8").await;
    assert_eq!(
        status,
        StatusCode::NOT_FOUND,
        "no audio playlist unless split is enabled"
    );
    let master = String::from_utf8(plain.ok("master.m3u8").await).expect("utf8");
    assert!(!master.contains("EXT-X-MEDIA"), "{master}");
}

#[tokio::test]
async fn split_audio_track_appearing_mid_stream_starts_at_next_cut() {
    let mut sources = by_role(load("ts/h264-aac-40s.ts"));
    let second = Source {
        spec: {
            let mut spec = sources[1].spec.clone();
            spec.track_id = broadcast_core::ids::TrackId::new(99);
            spec
        },
        samples: sources[1].samples.clone(),
    };
    sources.push(second);
    let early_video = &sources[0];
    let a0 = &sources[1];
    let a1 = &sources[2];

    let trunk = new_trunk();
    let writer = trunk.writer().expect("writer");
    writer.set_tracks(vec![early_video.spec.clone(), a0.spec.clone()]);
    let route = Arc::new(
        RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(TARGET_DURATION)
                .with_part_target(std::time::Duration::from_millis(u64::from(PART_TARGET_MS)))
                .with_window_segments(WINDOW_SEGMENTS),
        )
        .with_declared_bandwidth_bps(8_000_000)
        .with_audio_renditions(decls(&["fre", "qad"]))
        .with_audio_rendition_sources(vec![
            AudioTrackSelector::Index(0),
            AudioTrackSelector::TrackId(a1.spec.track_id.value()),
        ]),
    );
    route.publish_program(ProgramId::new(0), Arc::clone(&trunk));
    let mut segmenter = ProgramSegmenter::try_new_with_siblings(
        &trunk,
        route.segmenter_config(),
        route.as_ref(),
        broadcast_core::stage::Instant::ZERO,
    )
    .0
    .expect("segmenter");
    if let Some(init) = segmenter.init_segment() {
        route.set_init(ProgramId::new(0), init);
    }

    let half = |s: &Source| s.samples.len() / 2;
    let publish = |src: &Source, range: std::ops::Range<usize>| {
        for s in &src.samples[range] {
            writer.publish(src.spec.track_id, RetentionClass::Timed, s.clone());
        }
    };
    publish(early_video, 0..half(early_video));
    publish(a0, 0..half(a0));
    multimux::source::segment::pump_segmenter(
        &mut segmenter,
        ProgramId::new(0),
        &trunk,
        &route,
        broadcast_core::stage::Instant::ZERO,
    );

    writer.set_tracks(vec![
        early_video.spec.clone(),
        a0.spec.clone(),
        a1.spec.clone(),
    ]);
    publish(early_video, half(early_video)..early_video.samples.len());
    publish(a0, half(a0)..a0.samples.len());
    publish(a1, half(a1)..a1.samples.len());
    multimux::source::segment::pump_segmenter(
        &mut segmenter,
        ProgramId::new(0),
        &trunk,
        &route,
        broadcast_core::stage::Instant::ZERO,
    );
    segmenter.flush(broadcast_core::stage::Instant::ZERO);

    let rig = Rig {
        app: app_for(route),
        live: None,
    };
    let video = rig.playlist("media.m3u8").await;
    let late = rig.playlist("audio/a1.m3u8").await;
    assert!(
        late.segments.iter().any(|s| !s.gap),
        "the late track produces real segments after it appears"
    );
    let first = rig.playlist("audio/a0.m3u8").await;
    assert_eq!(first.segments.len(), video.segments.len());
    assert_eq!(first.msn, video.msn);
}

#[test]
fn split_audio_config_validates_rendition_sources() {
    fn config(extra: &str, outputs: &str) -> String {
        format!(
            r#"{{"routes":[{{"name":"cam","input":{{"type":"rtsp","url":"rtsp://host/s1"}},
            "outputs":{outputs},
            "audio_renditions":[
              {{"group_id":"aud","name":"A","language":"fr","default":true,"autoselect":true,"channels":"2","uri":"audio/a.m3u8","characteristics":[]}},
              {{"group_id":"aud","name":"B","language":"en","default":false,"autoselect":true,"channels":"2","uri":"audio/b.m3u8","characteristics":[]}}
            ]{extra}}}]}}"#
        )
    }
    let check = |extra: &str, outputs: &str| {
        let cfg: Config = serde_json::from_str(&config(extra, outputs)).expect("config parses");
        cfg.validate()
    };
    check(
        r#","audio_rendition_sources":[{"index":0},{"track_id":258}]"#,
        r#"["llhls"]"#,
    )
    .expect("valid split config");
    check("", r#"["llhls"]"#).expect("declared-only config still valid");
    assert!(matches!(
        check(
            r#","audio_rendition_sources":[{"index":0}]"#,
            r#"["llhls"]"#
        ),
        Err(multimux::error::MultimuxError::ConfigInvalid { .. })
    ));
    assert!(matches!(
        check(
            r#","audio_rendition_sources":[{"index":0},{"index":0}]"#,
            r#"["llhls"]"#
        ),
        Err(multimux::error::MultimuxError::ConfigInvalid { .. })
    ));
    assert!(matches!(
        check(
            r#","audio_rendition_sources":[{"index":0},{"index":1}]"#,
            r#"["llhls","dash"]"#
        ),
        Err(multimux::error::MultimuxError::ConfigInvalid { .. })
    ));
}

fn resolve_against(playlist: &str, uri: &str) -> String {
    let mut dir: Vec<&str> = playlist
        .rsplit_once('/')
        .map_or("", |(d, _)| d)
        .split('/')
        .filter(|s| !s.is_empty())
        .collect();
    let mut rest = uri;
    while let Some(up) = rest.strip_prefix("../") {
        dir.pop();
        rest = up;
    }
    dir.push(rest);
    dir.join("/")
}

/// Mirrors every playlist and resource of `rig` into a temp dir and runs
/// Apple's `mediastreamvalidator` over its `master.m3u8`; returns the
/// level-1 (MUST) findings as `(path, message)`.
async fn validator_must_findings(rig: &Rig, audio_renditions: usize) -> Vec<(String, String)> {
    use std::fs;
    use std::time::Duration;

    let scratch =
        test_fixtures::process::scratch_dir(&format!("split-audio-validator-{audio_renditions}"));
    let _ = fs::remove_dir_all(&scratch);
    fs::create_dir_all(scratch.join("audio")).expect("scratch");

    let mut names = vec![
        "master.m3u8".to_string(),
        "media.m3u8".to_string(),
        "iframe.m3u8".to_string(),
    ];
    names.extend((0..audio_renditions).map(|i| format!("audio/a{i}.m3u8")));
    let mut uris = std::collections::BTreeSet::new();
    for name in &names {
        let body = rig.ok(name).await;
        fs::write(scratch.join(name), &body).expect("write playlist");
        if name.ends_with("master.m3u8") {
            continue;
        }
        let resolve = |uri: &str| resolve_against(name, uri);
        for line in String::from_utf8(body).expect("utf8").lines() {
            if let Some(start) = line.find("URI=\"") {
                let rest = &line[start + 5..];
                if let Some(end) = rest.find('"') {
                    uris.insert(resolve(&rest[..end]));
                }
            }
            let t = line.trim();
            if !t.is_empty() && !t.starts_with('#') {
                uris.insert(resolve(t));
            }
        }
    }
    for uri in &uris {
        let (status, body) = rig.get(uri).await;
        if status == StatusCode::OK {
            fs::write(scratch.join(uri), body).expect("write resource");
        }
    }

    let json =
        test_fixtures::process::msv::run_report(&scratch, "master.m3u8", Duration::from_secs(60));
    eprintln!("SCRATCH={}", scratch.display());
    let findings = test_fixtures::process::msv::findings(&json);
    for f in &findings {
        eprintln!(
            "VALIDATOR[{audio_renditions}]: {} level={} {}",
            f.0, f.1, f.2
        );
    }
    assert!(
        !findings.iter().any(|f| f.2.contains("exceeds PART-TARGET")),
        "a Partial Segment exceeds its PART-TARGET (issue #1603)"
    );
    findings
        .into_iter()
        .filter(|f| f.1 <= 1)
        .map(|f| (f.0, f.2))
        .collect()
}

const FIXTURE_INTERLACED: &str = "Interlaced video detected - Must be progressive";

/// Level-1 validator messages the france2 split route is known to produce,
/// each with the issue or fixture property behind it. Every entry must still
/// be reported (the assertion below), so a fixed one cannot linger here.
const TOLERATED: &[(&str, &str)] = &[
    (
        FIXTURE_INTERLACED,
        "france2 is an interlaced 1080i capture; no issue",
    ),
    (
        "Missing server control attribute",
        "#1594: reported on the I-frame playlist for any server-control value, cleared only by dropping the tag (RFC 8216bis 6.2.4 requires it) or adding a part (4.4.4.9 says I-frame playlists SHOULD NOT have parts)",
    ),
    (
        "Playlist vs partial segment duration mismatch",
        "#1602: validator measures part duration from presentation times of a B-frame stream",
    ),
    (
        "Framerate change without discontinuity tag detected",
        "#5355: a part cut inside a reorder group presents a span other than the sum of its samples",
    ),
];

#[tokio::test]
async fn split_audio_validator_findings() {
    if !test_fixtures::process::msv::available() {
        eprintln!("SKIP split_audio_validator_findings: `mediastreamvalidator` not on PATH");
        return;
    }
    let sources = france2();
    let split = rig(
        sources,
        decls(&["fr", "qad", "qaa"]),
        index_selectors(3),
        &|_, _| true,
    );
    let split_findings = validator_must_findings(&split, 3).await;

    let unexpected: Vec<_> = split_findings
        .iter()
        .filter(|(_, m)| !TOLERATED.iter().any(|(known, _)| known == m))
        .collect();
    assert!(
        unexpected.is_empty(),
        "level-1 findings outside the tolerated list: {unexpected:?}"
    );
    for (known, why) in TOLERATED {
        assert!(
            split_findings.iter().any(|(_, m)| m == known),
            "tolerated finding {known:?} ({why}) no longer reported: remove it from TOLERATED"
        );
    }
    for (path, message) in &split_findings {
        assert!(
            !path.contains("variants[2]")
                && !path.contains("variants[3]")
                && !path.contains("variants[4]"),
            "audio playlist finding {message:?} at {path}"
        );
    }
}

/// Apple's validator finds nothing in an output with two segments of video
/// missing that it does not find in the output of the same source with all
/// its video, with the sound in the video's segments and in a rendition of
/// its own (#5267).
#[tokio::test]
async fn a_video_gap_adds_no_validator_finding() {
    if !test_fixtures::process::msv::available() {
        eprintln!("SKIP a_video_gap_adds_no_validator_finding: `mediastreamvalidator` not on PATH");
        return;
    }
    let sources = by_role(load("ts/h264-aac-40s.ts"));
    let first_sync = sources[0]
        .samples
        .iter()
        .find(|s| s.flags.is_sync)
        .and_then(|s| s.timing.and_then(|t| t.dts()))
        .expect("video sync sample");
    let origin = sources[0].secs(first_sync);
    let whole = rig(&sources, decls(&["eng"]), index_selectors(1), &|_, _| true);
    let video = whole.playlist("media.m3u8").await;
    let starts: Vec<f64> = video
        .segments
        .iter()
        .scan(origin, |at, seg| {
            *at += seg.duration.get();
            Some(*at)
        })
        .collect();
    let (from, to) = (starts[1], starts[3]);
    let video_ts = f64::from(sources[0].spec.timescale.get());
    let lost = |ti: usize, s: &Sample| {
        let t = s.timing.and_then(|t| t.dts()).unwrap_or(0) as f64 / video_ts;
        ti == 0 && t >= from && t < to
    };
    let held = held_through(&sources, &lost);
    for renditions in [0, 1] {
        let build_of = |sources: &[Source], keep: &dyn Fn(usize, &Sample) -> bool| match renditions
        {
            0 => rig(sources, Vec::new(), Vec::new(), keep),
            _ => rig(sources, decls(&["eng"]), index_selectors(1), keep),
        };
        let build = |keep: &dyn Fn(usize, &Sample) -> bool| build_of(&sources, keep);
        let kinds = |findings: Vec<(String, String)>| -> std::collections::BTreeSet<String> {
            findings.into_iter().map(|(_, message)| message).collect()
        };
        let whole = build(&|_, _| true);
        let without = kinds(validator_must_findings(&whole, renditions).await);
        let gapped = build(&|ti, s| !lost(ti, s));
        let with = kinds(validator_must_findings(&gapped, renditions).await);
        eprintln!("KINDS[{renditions}] gap {with:?} whole {without:?}");
        let new: Vec<_> = with.difference(&without).collect();
        assert!(
            new.is_empty(),
            "{renditions} audio renditions: findings that the gap adds: {new:?}"
        );
        let held = build_of(&held, &|_, _| true);
        let with = kinds(validator_must_findings(&held, renditions).await);
        let new: Vec<_> = with.difference(&without).collect();
        assert!(
            new.is_empty(),
            "{renditions} audio renditions: findings that a picture held through the gap adds: {new:?}"
        );
    }
}

/// `sources` without the samples that are `lost`, as a demuxer hands them
/// over that states a sample's duration as the distance to the next one: the
/// last sample before a loss lasts through it.
fn held_through(sources: &[Source], lost: &dyn Fn(usize, &Sample) -> bool) -> Vec<Source> {
    let dts = |s: &Sample| s.timing.and_then(|t| t.dts()).expect("timed");
    let kept = |(index, source): (usize, &Source)| {
        let mut samples: Vec<Sample> = source.samples.clone();
        samples.retain(|s| !lost(index, s));
        for at in 1..samples.len() {
            let distance = u32::try_from(dts(&samples[at]) - dts(&samples[at - 1])).ok();
            let timing = samples[at - 1].timing.as_mut().expect("timed");
            if let Some(distance) = distance.and_then(std::num::NonZeroU32::new)
                && source.is_video()
            {
                *timing = timing.with_duration(distance);
            }
        }
        Source {
            spec: source.spec.clone(),
            samples,
        }
    };
    sources.iter().enumerate().map(kept).collect()
}

fn derived_decls(n: usize) -> Vec<AudioRenditionDecl> {
    (0..n)
        .map(|i| AudioRenditionDecl {
            group_id: "aud".into(),
            default: i == 0,
            autoselect: true,
            uri: format!("audio/a{i}.m3u8"),
            ..AudioRenditionDecl::default()
        })
        .collect()
}

async fn master_of(rig: &Rig) -> (String, broadcast_hls::MasterPlaylist) {
    let text = String::from_utf8(rig.ok("master.m3u8").await).expect("utf8");
    let parsed = broadcast_hls::MasterPlaylist::parse(&text, &test_harness::limits::hls())
        .unwrap_or_else(|e| panic!("master must parse: {e}\n{text}"));
    (text, parsed)
}

fn peak_bps(segments: &[(usize, f64)]) -> u64 {
    segments
        .iter()
        .map(|(len, dur)| (*len as f64 * 8.0 / dur).ceil() as u64)
        .max()
        .expect("segments")
}

fn mean_bps(segments: &[(usize, f64)]) -> u64 {
    let bytes: usize = segments.iter().map(|(l, _)| *l).sum();
    let secs: f64 = segments.iter().map(|(_, d)| *d).sum();
    (bytes as f64 * 8.0 / secs).round() as u64
}

async fn served_segments(rig: &Rig, uri: &str) -> Vec<(usize, f64)> {
    let playlist = rig.playlist(uri).await;
    assert!(
        playlist.segments.len() < WINDOW_SEGMENTS,
        "no segment evicted, so the origin's cumulative totals equal the served window"
    );
    let mut out = Vec::new();
    for seg in &playlist.segments {
        if seg.gap {
            continue;
        }
        out.push((rig.ok(&seg.uri).await.len(), seg.duration.get()));
    }
    out
}

fn within(actual: u64, expected: u64, what: &str) {
    let tolerance = expected / 200;
    assert!(
        actual.abs_diff(expected) <= tolerance,
        "{what}: {actual} vs independently computed {expected} (tolerance {tolerance})"
    );
}

#[tokio::test]
async fn split_master_parses_round_trips_and_lists_one_variant_per_group() {
    let sources = france2();
    let rig = shared_rig(sources, derived_decls(3), index_selectors(3), None);
    let (text, master) = master_of(rig).await;
    assert_eq!(master.media.len(), 3, "{text}");
    assert_eq!(master.variants.len(), 1, "{text}");
    assert_eq!(master.variants[0].audio.as_deref(), Some("aud"));
    let again = master.to_m3u8().expect("serialize");
    assert_eq!(
        broadcast_hls::MasterPlaylist::parse(&again, &test_harness::limits::hls())
            .expect("reparse"),
        master,
        "parse -> serialize -> parse"
    );
}

#[tokio::test]
async fn split_master_codecs_carry_video_and_audio_codec() {
    let sources = france2();
    let rig = shared_rig(sources, derived_decls(3), index_selectors(3), None);
    let (text, master) = master_of(rig).await;
    let codecs = master.variants[0].codecs.clone().expect("CODECS");
    let parts: Vec<&str> = codecs.split(',').collect();
    assert_eq!(parts.len(), 2, "video + one distinct audio codec: {text}");
    assert!(parts[0].starts_with("avc1."), "{text}");
    assert_eq!(parts[1], "ec-3", "{text}");
}

#[tokio::test]
async fn split_master_bandwidth_is_video_peak_plus_max_audio_peak() {
    let sources = france2();
    let rig = shared_rig(sources, derived_decls(3), index_selectors(3), None);
    let (text, master) = master_of(rig).await;
    let video = served_segments(rig, "media.m3u8").await;
    let mut audio_peak = 0;
    let mut audio_mean = 0;
    for i in 0..3 {
        let segs = served_segments(rig, &format!("audio/a{i}.m3u8")).await;
        audio_peak = audio_peak.max(peak_bps(&segs));
        audio_mean = audio_mean.max(mean_bps(&segs));
    }
    let variant = &master.variants[0];
    within(
        u64::from(variant.bandwidth),
        peak_bps(&video) + audio_peak,
        &format!("BANDWIDTH {text}"),
    );
    within(
        u64::from(variant.average_bandwidth.expect("AVERAGE-BANDWIDTH")),
        mean_bps(&video) + audio_mean,
        &format!("AVERAGE-BANDWIDTH {text}"),
    );
    assert!(
        u64::from(variant.bandwidth) > peak_bps(&video) + audio_peak / 2,
        "audio is counted, not just video"
    );
}

#[tokio::test]
async fn split_master_declared_bandwidth_floors_the_video_part_only() {
    let sources = france2();
    let rig = shared_rig(
        sources,
        derived_decls(3),
        index_selectors(3),
        Some(DECLARED_BPS),
    );
    let (text, master) = master_of(rig).await;
    let video = served_segments(rig, "media.m3u8").await;
    assert!(
        peak_bps(&video) < DECLARED_BPS,
        "fixture peak under the override"
    );
    let mut audio_peak = 0;
    for i in 0..3 {
        let segs = served_segments(rig, &format!("audio/a{i}.m3u8")).await;
        audio_peak = audio_peak.max(peak_bps(&segs));
    }
    within(
        u64::from(master.variants[0].bandwidth),
        DECLARED_BPS + audio_peak,
        &format!("BANDWIDTH {text}"),
    );
}

#[tokio::test]
async fn split_master_derives_language_name_and_audio_description_from_the_pmt() {
    let sources = france2();
    let audio: Vec<&Source> = sources.iter().filter(|s| s.is_audio()).collect();
    let rig = shared_rig(sources, derived_decls(3), index_selectors(3), None);
    let (text, master) = master_of(rig).await;
    for (i, a) in audio.iter().enumerate() {
        let meta = a.spec.audio_metadata();
        let lang = meta.languages[0].language.clone();
        let expected_language =
            broadcast_common::bcp47_language(&lang).unwrap_or_else(|| lang.clone());
        let media = &master.media[i];
        assert_eq!(
            media.language.as_deref(),
            Some(expected_language.as_str()),
            "{text}"
        );
        let ad = meta.role == transmux::AudioRole::AudioDescription;
        assert_eq!(
            media
                .characteristics
                .contains(&"public.accessibility.describes-video".to_string()),
            ad,
            "{text}"
        );
        let expected_name = if ad {
            format!("{lang} (AD)")
        } else {
            lang.clone()
        };
        assert_eq!(media.name, expected_name, "{text}");
        assert!(media.channels.is_some(), "CHANNELS derived: {text}");
    }
    let languages: Vec<String> = master
        .media
        .iter()
        .map(|m| m.language.clone().expect("language"))
        .collect();
    assert_eq!(
        languages,
        ["fr", "qad", "qaa"],
        "france2 PMT languages: {text}"
    );
    assert_eq!(
        master.media[1].characteristics,
        ["public.accessibility.describes-video"],
        "qad is the audio-description track: {text}"
    );
    assert!(master.media[0].characteristics.is_empty(), "{text}");
    assert!(master.media[2].characteristics.is_empty(), "{text}");
    let names: std::collections::BTreeSet<&str> =
        master.media.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names.len(), 3, "NAME unique within the group: {text}");
}

#[tokio::test]
async fn split_master_config_values_win_over_derived() {
    let sources = france2();
    let mut declared = derived_decls(3);
    declared[1].language = "de".into();
    declared[1].name = "Deutsch".into();
    declared[1].characteristics = vec!["public.accessibility.transcribes-spoken-dialog".into()];
    declared[1].channels = Some("6".into());
    let rig = shared_rig(sources, declared, index_selectors(3), None);
    let (text, master) = master_of(rig).await;
    let m = &master.media[1];
    assert_eq!(m.language.as_deref(), Some("de"), "{text}");
    assert_eq!(m.name, "Deutsch", "{text}");
    assert_eq!(
        m.characteristics,
        ["public.accessibility.transcribes-spoken-dialog"],
        "{text}"
    );
    assert_eq!(m.channels.as_deref(), Some("6"), "{text}");
    assert_eq!(master.media[0].language.as_deref(), Some("fr"), "{text}");
}

#[tokio::test]
async fn split_master_duplicate_derived_names_are_made_unique() {
    let sources = france2();
    let selectors = vec![AudioTrackSelector::Index(0), AudioTrackSelector::Index(0)];
    let rig = shared_rig(sources, derived_decls(2), selectors, None);
    let (text, master) = master_of(rig).await;
    assert_ne!(master.media[0].name, master.media[1].name, "{text}");
}

#[tokio::test]
async fn non_split_master_is_unchanged() {
    let sources = h264_aac();
    let plain = shared_rig(sources, Vec::new(), Vec::new(), Some(DECLARED_BPS));
    let (text, master) = master_of(plain).await;
    assert!(master.media.is_empty(), "{text}");
    assert_eq!(master.variants.len(), 1, "{text}");
    let v = &master.variants[0];
    assert_eq!(u64::from(v.bandwidth), DECLARED_BPS, "{text}");
    assert!(v.audio.is_none(), "{text}");
    let codecs = v.codecs.clone().expect("CODECS");
    assert!(
        codecs.starts_with("avc1.") && codecs.ends_with(",mp4a.40.2"),
        "muxed CODECS is the one the route always carried: {text}"
    );

    let declared_only = shared_rig(sources, decls(&["eng"]), Vec::new(), Some(DECLARED_BPS));
    let (text2, master2) = master_of(declared_only).await;
    assert_eq!(master2.media.len(), 1, "{text2}");
    assert_eq!(master2.media[0].name, "Audio 0", "{text2}");
    assert_eq!(master2.variants[0].bandwidth, v.bandwidth, "{text2}");
    assert_eq!(master2.variants[0].codecs, v.codecs, "{text2}");
}

#[tokio::test]
async fn split_audio_each_playlist_carries_rendition_reports() {
    let sources = france2();
    let rig = shared_rig(
        sources,
        decls(&["fre", "qad", "qaa"]),
        index_selectors(3),
        Some(DECLARED_BPS),
    );
    let n_audio = 3usize;
    let n_reports = n_audio; // video + n_audio renditions -> n_audio reports
    // video playlist
    let pl = rig.playlist("media.m3u8").await;
    assert_eq!(pl.rendition_reports.len(), n_reports);
    let uris: std::collections::BTreeSet<String> =
        pl.rendition_reports.iter().map(|r| r.uri.clone()).collect();
    assert_eq!(
        uris,
        ["audio/a0.m3u8", "audio/a1.m3u8", "audio/a2.m3u8"]
            .iter()
            .map(|s| s.to_string())
            .collect()
    );
    // each audio playlist
    for i in 0..n_audio {
        let path = format!("audio/a{i}.m3u8");
        let pl = rig.playlist(&path).await;
        assert_eq!(pl.rendition_reports.len(), n_reports, "{path}");
        let uris: std::collections::BTreeSet<String> =
            pl.rendition_reports.iter().map(|r| r.uri.clone()).collect();
        let mut expected = std::collections::BTreeSet::new();
        expected.insert("../media.m3u8".to_string());
        for j in 0..n_audio {
            if j != i {
                expected.insert(format!("a{j}.m3u8"));
            }
        }
        assert_eq!(uris, expected, "{path}");
    }
}

fn served_edge(pl: &MediaPlaylist) -> (MediaSequence, Option<PartIndex>) {
    let closed = MediaSequence::new(pl.msn.value() + pl.segments.len() as u64);
    match &pl.open_segment {
        Some(open) if !open.parts.is_empty() => (
            closed,
            Some(PartIndex::new(
                u32::try_from(open.parts.len() - 1).unwrap_or(u32::MAX),
            )),
        ),
        _ => {
            let last_parts = pl.segments.last().map_or(0, |s| s.parts.len());
            (
                MediaSequence::new(closed.value() - 1),
                (last_parts > 0)
                    .then(|| PartIndex::new(u32::try_from(last_parts - 1).unwrap_or(u32::MAX))),
            )
        }
    }
}

fn cut_secs(sources: &[Source], nth_sync: usize) -> f64 {
    let video = &sources[0];
    let s = video
        .samples
        .iter()
        .filter(|s| s.flags.is_sync)
        .nth(nth_sync)
        .expect("enough video keyframes");
    video.secs(s.timing.and_then(|t| t.dts()).unwrap_or(0))
}

async fn assert_reports_match_served_edges(rig: &Rig, n_audio: usize) {
    let mut paths = vec!["media.m3u8".to_string()];
    paths.extend((0..n_audio).map(|i| format!("audio/a{i}.m3u8")));
    let mut edges = Vec::new();
    for path in &paths {
        edges.push(served_edge(&rig.playlist(path).await));
    }
    for (i, path) in paths.iter().enumerate() {
        let pl = rig.playlist(path).await;
        assert_eq!(pl.rendition_reports.len(), paths.len() - 1, "{path}");
        for (j, other) in paths.iter().enumerate() {
            if i == j {
                continue;
            }
            let from = path.rfind('/').map_or("", |k| &path[..=k]);
            let want_uri = other
                .strip_prefix(from)
                .unwrap_or(&format!("../{other}"))
                .to_string();
            let report = pl
                .rendition_reports
                .iter()
                .find(|r| r.uri == want_uri)
                .unwrap_or_else(|| panic!("{path} lacks report for {want_uri}"));
            assert_eq!(
                (report.last_msn, report.last_part),
                edges[j],
                "{path} reports {other}'s edge"
            );
        }
    }
}

#[tokio::test]
async fn split_audio_rendition_report_matches_sibling_live_edge() {
    let sources = france2();
    let cut = cut_secs(sources, 1);
    let rig = rig_live(
        sources,
        decls(&["fre", "qad", "qaa"]),
        index_selectors(3),
        &|ti, s| sources[ti].secs(s.timing.and_then(|t| t.dts()).unwrap_or(0)) < cut,
    );
    assert_reports_match_served_edges(&rig, 3).await;
    let before = served_edge(&rig.playlist("media.m3u8").await);

    rig.publish_more(sources, &|ti, s| {
        sources[ti].secs(s.timing.and_then(|t| t.dts()).unwrap_or(0)) >= cut
    });
    let after = served_edge(&rig.playlist("media.m3u8").await);
    assert_ne!(before, after, "publishing more moved the video live edge");
    assert_reports_match_served_edges(&rig, 3).await;
    let pl = rig.playlist("audio/a0.m3u8").await;
    let video_report = pl
        .rendition_reports
        .iter()
        .find(|r| r.uri == "../media.m3u8")
        .expect("video report");
    assert_eq!((video_report.last_msn, video_report.last_part), after);
}

#[tokio::test]
async fn split_audio_delta_playlist_keeps_rendition_reports() {
    let sources = france2();
    let rig = shared_rig(
        sources,
        decls(&["fre", "qad", "qaa"]),
        index_selectors(3),
        Some(DECLARED_BPS),
    );
    let text = String::from_utf8(rig.ok("media.m3u8?_HLS_skip=YES").await).expect("utf8");
    let pl = MediaPlaylist::parse(&text, &test_harness::limits::hls()).expect("parse delta");
    assert!(
        pl.skip.is_none(),
        "france2 is shorter than the Skip Boundary, the answer is whole: {text}"
    );
    assert_eq!(pl.rendition_reports.len(), 3, "{text}");
}

#[tokio::test]
async fn split_audio_blocking_reload_audio_reports_current() {
    let sources = france2();
    let rig = shared_rig(
        sources,
        decls(&["fre", "qad", "qaa"]),
        index_selectors(3),
        Some(DECLARED_BPS),
    );
    let (status, body) = rig.get("audio/a0.m3u8?_HLS_msn=2").await;
    assert_eq!(status, axum::http::StatusCode::OK);
    let text = String::from_utf8(body).expect("utf8");
    let pl = MediaPlaylist::parse(&text, &test_harness::limits::hls()).expect("parse");
    assert_eq!(pl.rendition_reports.len(), 3, "{text}");
    let video = served_edge(&rig.playlist("media.m3u8").await);
    let report = pl
        .rendition_reports
        .iter()
        .find(|r| r.uri == "../media.m3u8")
        .expect("video report");
    assert_eq!((report.last_msn, report.last_part), video, "{text}");
}

/// Issue #1595. RFC 8216bis Appendix B.1: a Media Playlist reports every
/// other Media Playlist except those with EXT-X-I-FRAMES-ONLY, so on a plain
/// route (one media playlist, one I-frame playlist) the media playlist carries
/// no report, and the I-frame playlist (itself a Media Playlist) carries
/// exactly the report for the media playlist, at the media playlist's own live
/// edge with LAST-PART (section 4.4.5.4). Reporting the I-frame playlist from
/// the media playlist is only a SHOULD, and Apple's validator rejects it as an
/// unknown rendition report.
#[tokio::test]
async fn non_split_route_reports_follow_appendix_b1() {
    let sources = by_role(load("ts/h264-aac-40s.ts"));
    let (start, end) = media_range_secs(&sources);
    let mut at = start + 4.0;
    let rig = rig_live_aligned(
        &sources,
        Vec::new(),
        Vec::new(),
        &window(&sources, f64::MIN, at),
    );
    let mut checked = 0;
    while at < end - 1.0 && checked < 12 {
        let media = rig.playlist("media.m3u8").await;
        assert!(media.rendition_reports.is_empty(), "{media:?}");
        let iframe = rig.playlist("iframe.m3u8").await;
        assert_eq!(iframe.rendition_reports.len(), 1, "{iframe:?}");
        let report = &iframe.rendition_reports[0];
        assert_eq!(report.uri, "media.m3u8");
        let edge = served_edge(&media);
        assert_eq!((report.last_msn, report.last_part), edge, "at {at:.2}s");
        assert!(
            report.last_part.is_some(),
            "the media playlist carries partial segments, so LAST-PART is required"
        );
        checked += 1;
        let next = at + 0.7;
        rig.publish_more(&sources, &window(&sources, at, next));
        at = next;
    }
    assert!(checked >= 10, "only {checked} checkpoints");
}

const CHECKPOINT_STEP_SECS: f64 = 0.5;
const BLOCKING_STEP_SECS: f64 = 0.1;
const BLOCKING_POLL: std::time::Duration = std::time::Duration::from_millis(50);
const MAX_PART_LAG: usize = 1;
const TARGET_PART: u64 = 1;
const WARMUP_SEGMENTS: usize = 2;
const MIN_CHECKPOINTS: usize = 40;

fn media_range_secs(sources: &[Source]) -> (f64, f64) {
    let times = sources
        .iter()
        .filter(|s| s.is_video() || s.is_audio())
        .flat_map(|s| {
            s.samples
                .iter()
                .map(|x| s.secs(x.timing.and_then(|t| t.dts()).unwrap_or(0)))
        });
    times.fold((f64::MAX, f64::MIN), |(lo, hi), t| (lo.min(t), hi.max(t)))
}

fn parts_of(pl: &MediaPlaylist) -> Vec<(u64, u64)> {
    let closed = pl.segments.iter().map(|s| s.parts.len());
    let open = pl.open_segment.iter().map(|o| o.parts.len());
    closed
        .chain(open)
        .enumerate()
        .flat_map(|(i, n)| (0..n as u64).map(move |p| (pl.msn.value() + i as u64, p)))
        .collect()
}

fn window(sources: &[Source], from: f64, to: f64) -> impl Fn(usize, &Sample) -> bool + '_ {
    move |ti, s| {
        let t = sources[ti].secs(s.timing.and_then(|t| t.dts()).unwrap_or(0));
        t >= from && t < to
    }
}

fn aac_rig_live(sources: &[Source], until: f64) -> Rig {
    let aac = sources.iter().find(|s| s.is_audio()).expect("audio track");
    rig_live_aligned(
        sources,
        decls(&["eng"]),
        vec![AudioTrackSelector::TrackId(aac.spec.track_id.value())],
        &window(sources, f64::MIN, until),
    )
}

#[tokio::test]
async fn split_audio_live_edge_tracks_video_within_one_part_while_publishing() {
    let sources = by_role(load("ts/h264-aac-40s.ts"));
    let (start, end) = media_range_secs(&sources);
    let mut at = start + CHECKPOINT_STEP_SECS;
    let rig = aac_rig_live(&sources, at);
    let mut checkpoints = 0;
    let mut hinted = 0;
    while at < end {
        let video = rig.playlist("media.m3u8").await;
        let audio = rig.playlist("audio/a0.m3u8").await;
        let video_parts = parts_of(&video);
        if video.segments.len() >= WARMUP_SEGMENTS {
            let audio_edge = *parts_of(&audio)
                .last()
                .unwrap_or_else(|| panic!("audio playlist has no part at {at:.2}s"));
            let audio_at = video_parts
                .iter()
                .position(|p| *p == audio_edge)
                .unwrap_or_else(|| panic!("audio edge {audio_edge:?} is not a video part"));
            let lag = video_parts.len() - 1 - audio_at;
            assert!(
                lag <= MAX_PART_LAG,
                "at {at:.2}s audio edge {audio_edge:?} trails video edge {:?} by {lag} parts",
                video_parts.last()
            );
            if audio
                .open_segment
                .as_ref()
                .is_some_and(|o| !o.parts.is_empty())
            {
                let hint = audio
                    .low_latency
                    .as_ref()
                    .and_then(|ll| ll.preload_hint_part.as_deref())
                    .unwrap_or_else(|| panic!("audio playlist has no PRELOAD-HINT at {at:.2}s"));
                let listed = audio.open_segment.iter().flat_map(|o| &o.parts);
                assert!(
                    listed.into_iter().all(|p| p.uri != hint),
                    "PRELOAD-HINT {hint} names a part already listed"
                );
                hinted += 1;
            }
            checkpoints += 1;
        }
        let next = at + CHECKPOINT_STEP_SECS;
        rig.publish_more(&sources, &window(&sources, at, next));
        at = next;
    }
    assert!(
        checkpoints >= MIN_CHECKPOINTS,
        "only {checkpoints} checkpoints compared"
    );
    assert!(
        hinted > 0,
        "no checkpoint had an open audio segment to hint"
    );
}

#[tokio::test]
async fn split_audio_blocking_reload_returns_when_the_matching_audio_part_exists() {
    let sources = by_role(load("ts/h264-aac-40s.ts"));
    let (start, end) = media_range_secs(&sources);
    let mut at = start + BLOCKING_STEP_SECS;
    let rig = aac_rig_live(&sources, at);
    let target = loop {
        assert!(at < end, "video never reached part 1 of a later segment");
        let video = rig.playlist("media.m3u8").await;
        if let Some(&(msn, TARGET_PART)) = parts_of(&video).last()
            && msn > video.msn.value()
        {
            break (msn, TARGET_PART);
        }
        let next = at + BLOCKING_STEP_SECS;
        rig.publish_more(&sources, &window(&sources, at, next));
        at = next;
    };

    let reload_path = format!("audio/a0.m3u8?_HLS_msn={}&_HLS_part={}", target.0, target.1);
    let reload = rig.get(&reload_path);
    tokio::pin!(reload);
    assert!(
        tokio::time::timeout(BLOCKING_POLL, &mut reload)
            .await
            .is_err(),
        "reload for a part that does not exist yet must block"
    );

    let (status, body) = loop {
        assert!(at < end, "blocked reload never returned");
        let next = at + BLOCKING_STEP_SECS;
        rig.publish_more(&sources, &window(&sources, at, next));
        at = next;
        if let Ok(done) = tokio::time::timeout(BLOCKING_POLL, &mut reload).await {
            break done;
        }
    };
    assert_eq!(status, StatusCode::OK);
    let text = String::from_utf8(body).expect("utf8");
    let audio = MediaPlaylist::parse(&text, &test_harness::limits::hls()).expect("parse");
    let audio_parts = parts_of(&audio);
    assert!(audio_parts.contains(&target), "{text}");

    let video = rig.playlist("media.m3u8").await;
    let video_parts = parts_of(&video);
    let target_at = video_parts
        .iter()
        .position(|p| *p == target)
        .expect("target is a video part");
    let video_lead = video_parts.len() - 1 - target_at;
    assert_eq!(
        video_parts.last().map(|p| p.0),
        Some(target.0),
        "reload returned only after the video moved on to the next segment"
    );
    assert!(
        video_lead <= 2 * MAX_PART_LAG,
        "reload returned with video {video_lead} parts past the matching part: the audio part \
         was held back until a later boundary"
    );

    rig.publish_more(&sources, &window(&sources, at, end + 1.0));
    let finished = rig.playlist("media.m3u8").await;
    let segment = &finished.segments[(target.0 - finished.msn.value()) as usize];
    let remaining_parts_secs = (target.1 + 3) as f64 * f64::from(PART_TARGET_MS) / 1000.0;
    assert!(
        segment.duration.get() >= remaining_parts_secs,
        "segment {} lasts {}s, too short to tell part-level from segment-level following",
        target.0,
        segment.duration.get()
    );
}

// Issue #1597: the former 18 parts included one `DURATION=0` part per segment
// (the audio left at each cut), which is now merged into the part before it.
const NON_SPLIT_PARTS: usize = 15;
const NON_SPLIT_SEGMENTS: usize = 3;
// Re-pinned for #4651: `h264-aac.ts` carries B-frames, so its parts are now cut on
// reorder-closed boundaries, a segment's tail is now cut into closed parts rather
// than one remainder, and the part count is 18 (the segment count is unchanged).
// Re-pinned for #4970: segments are the parts' concatenation, changing the
// served init+parts+segment digest without changing the part/segment counts.
// Re-pinned for #5339: the sound of `h264-aac.ts` starts 57 ms after the picture's
// first decode time, and is now served there.
// Re-pinned for #5355: parts are cut inside a reorder group, so they last 85% to
// 100% of the part target and there are fewer of them.
const NON_SPLIT_DIGEST: u32 = 1_443_805_638;

#[tokio::test]
async fn non_split_route_output_is_unchanged() {
    let sources = h264_aac();
    let rig = shared_rig(sources, Vec::new(), Vec::new(), Some(DECLARED_BPS));
    let pl = rig.playlist("media.m3u8").await;
    let mut bytes = rig.ok(&pl.segments[0].map.as_ref().expect("map").uri).await;
    let mut parts = 0;
    for seg in &pl.segments {
        for part in &seg.parts {
            bytes.extend(rig.ok(&part.uri).await);
            parts += 1;
        }
        bytes.extend(rig.ok(&seg.uri).await);
    }
    assert_eq!(
        (
            parts,
            pl.segments.len(),
            broadcast_common::crc32_mpeg2::compute(&bytes)
        ),
        (NON_SPLIT_PARTS, NON_SPLIT_SEGMENTS, NON_SPLIT_DIGEST)
    );
}

fn all_parts(pl: &MediaPlaylist) -> Vec<&broadcast_hls::PartSpec> {
    pl.segments
        .iter()
        .flat_map(|s| s.parts.iter())
        .chain(pl.open_segment.iter().flat_map(|o| o.parts.iter()))
        .collect()
}

/// Issue #1597 and #1577 on a split-audio route. RFC 8216bis section 4.4.4.9:
/// every EXT-X-PART has a positive DURATION; Appendix B.1: a playlist with an
/// EXT-X-PART and no EXT-X-ENDLIST has an EXT-X-PRELOAD-HINT. Checked on the
/// video and the audio playlist at every step of a live feed.
#[tokio::test]
async fn split_audio_playlists_never_list_a_zero_duration_part_and_always_hint() {
    let sources = by_role(load("ts/h264-aac-40s.ts"));
    let (start, end) = media_range_secs(&sources);
    let mut at = start + BLOCKING_STEP_SECS;
    let rig = aac_rig_live(&sources, at);
    let mut polls = 0usize;
    while at < end {
        for name in ["media.m3u8", "audio/a0.m3u8"] {
            let pl = rig.playlist(name).await;
            let parts = all_parts(&pl);
            for part in &parts {
                assert!(
                    part.duration.get() > 0.0,
                    "{name} lists {} with zero duration at {at:.2}s",
                    part.uri
                );
            }
            if !parts.is_empty() {
                assert!(
                    pl.low_latency
                        .as_ref()
                        .is_some_and(|ll| ll.preload_hint_part.is_some()),
                    "{name} has EXT-X-PART but no EXT-X-PRELOAD-HINT at {at:.2}s"
                );
            }
        }
        polls += 1;
        let next = at + BLOCKING_STEP_SECS;
        rig.publish_more(&sources, &window(&sources, at, next));
        at = next;
    }
    assert!(polls > 200, "only {polls} polls");
}

#[tokio::test]
async fn audio_playlist_resource_uris_resolve_from_the_playlist_directory() {
    let sources = france2();
    let rig = shared_rig(
        sources,
        decls(&["fr", "qad", "qaa"]),
        index_selectors(3),
        Some(DECLARED_BPS),
    );
    for i in 0..3 {
        let playlist_uri = format!("audio/a{i}.m3u8");
        let text = String::from_utf8(rig.ok(&playlist_uri).await).expect("utf8");
        let mut checked = 0;
        let mut after_gap = false;
        for line in text.lines() {
            if line.starts_with("#EXT-X-PRELOAD-HINT") {
                continue;
            }
            let gap_marker = line == "#EXT-X-GAP";
            let uri = if let Some(at) = line.find("URI=\"") {
                let rest = &line[at + 5..];
                &rest[..rest.find('"').expect("closing quote")]
            } else if !line.starts_with('#') && !line.is_empty() {
                line
            } else {
                after_gap |= gap_marker;
                continue;
            };
            let gap_segment = after_gap && !line.starts_with('#');
            if !line.starts_with('#') {
                after_gap = false;
            }
            if uri.ends_with(".m3u8") {
                continue;
            }
            let resolved = resolve_against(&playlist_uri, uri);
            assert!(
                !resolved.starts_with("audio/"),
                "{playlist_uri}: {uri} resolves under audio/, where nothing is served"
            );
            let (status, _) = rig.get(&resolved).await;
            assert!(
                status == StatusCode::OK || (gap_segment && status == StatusCode::NOT_FOUND),
                "{playlist_uri}: {uri} -> {resolved} is {status}"
            );
            checked += 1;
        }
        assert!(
            checked > 5,
            "{playlist_uri}: only {checked} resources checked"
        );
    }
}

fn directive(text: &str, tag: &str) -> Option<String> {
    text.lines()
        .find(|l| l.starts_with(tag))
        .map(|l| l.to_string())
}

/// RFC 8216bis section 6.2.4: every Media Playlist of a Multivariant Playlist
/// has the same Target Duration, and if any carries EXT-X-SERVER-CONTROL all
/// carry the same attributes and values. Checked at every step of a live feed.
#[tokio::test]
async fn split_audio_playlists_share_target_duration_and_server_control_while_publishing() {
    let sources = by_role(load("ts/h264-aac-40s.ts"));
    let (start, end) = media_range_secs(&sources);
    let mut at = start + BLOCKING_STEP_SECS;
    let rig = aac_rig_live(&sources, at);
    let mut compared = 0usize;
    while at < end {
        let media = String::from_utf8(rig.ok("media.m3u8").await).expect("utf8");
        let mut others = vec![(
            "audio/a0.m3u8",
            String::from_utf8(rig.ok("audio/a0.m3u8").await).expect("utf8"),
        )];
        let (status, body) = rig.get("iframe.m3u8").await;
        if status == StatusCode::OK {
            others.push(("iframe.m3u8", String::from_utf8(body).expect("utf8")));
        }
        for (name, text) in &others {
            for tag in ["#EXT-X-TARGETDURATION", "#EXT-X-SERVER-CONTROL"] {
                assert_eq!(
                    directive(&media, tag),
                    directive(text, tag),
                    "{name} differs from media.m3u8 in {tag} at {at:.2}s"
                );
            }
            compared += 1;
        }
        let next = at + BLOCKING_STEP_SECS;
        rig.publish_more(&sources, &window(&sources, at, next));
        at = next;
    }
    assert!(compared > 300, "only {compared} comparisons");
}

fn attr_secs(text: &str, tag: &str, attr: &str) -> f64 {
    let line = directive(text, tag).unwrap_or_else(|| panic!("no {tag}"));
    let key = format!("{attr}=");
    let value = line
        .split([':', ','])
        .find_map(|f| f.strip_prefix(key.as_str()))
        .unwrap_or_else(|| panic!("no {attr} in {line}"));
    value.parse().expect("decimal seconds")
}

/// RFC 8216bis section 4.4.4.9: a Partial Segment lasts at most the Part
/// Target Duration; section 4.4.3.8: with differing Part Target Durations
/// PART-HOLD-BACK is at least three times the maximum; section 6.2.4: every
/// Media Playlist carries the same EXT-X-SERVER-CONTROL. Audio frames do not
/// divide the video part target, so the audio playlists carry their own
/// PART-TARGET (a whole number of frames) and the hold-back follows the
/// largest. Issue #1603.
#[tokio::test]
async fn every_part_is_within_its_own_playlists_part_target() {
    let sources = france2();
    let rig = shared_rig(
        sources,
        decls(&["fr", "qad", "qaa"]),
        index_selectors(3),
        Some(DECLARED_BPS),
    );
    let mut names = vec!["media.m3u8".to_string()];
    names.extend((0..3).map(|i| format!("audio/a{i}.m3u8")));
    let mut texts = Vec::new();
    for name in &names {
        texts.push(String::from_utf8(rig.ok(name).await).expect("utf8"));
    }
    let targets: Vec<f64> = texts
        .iter()
        .map(|t| attr_secs(t, "#EXT-X-PART-INF", "PART-TARGET"))
        .collect();
    let largest = targets.iter().copied().fold(0.0, f64::max);
    assert!(
        targets[1..].iter().all(|t| *t > targets[0]),
        "audio part targets {targets:?} should exceed the video's"
    );
    for (i, name) in names.iter().enumerate() {
        let pl = rig.playlist(name).await;
        let parts = all_parts(&pl);
        assert!(parts.len() > 5, "{name}: {} parts", parts.len());
        for part in parts {
            assert!(
                part.duration.get() <= targets[i] + 1e-9,
                "{name}: {} lasts {}s, over its PART-TARGET {}s",
                part.uri,
                part.duration.get(),
                targets[i]
            );
        }
        let hold = attr_secs(&texts[i], "#EXT-X-SERVER-CONTROL", "PART-HOLD-BACK");
        assert!(
            hold + 1e-9 >= 3.0 * largest,
            "{name}: PART-HOLD-BACK {hold} under 3 x {largest}"
        );
        assert_eq!(
            directive(&texts[0], "#EXT-X-SERVER-CONTROL"),
            directive(&texts[i], "#EXT-X-SERVER-CONTROL"),
            "{name}: EXT-X-SERVER-CONTROL differs from media.m3u8"
        );
    }
}

fn trun_secs(part: &[u8], timescale: f64) -> f64 {
    let moof = child(part, b"moof").expect("moof");
    let moof = isobmff::movie_fragment::MovieFragmentBox::parse_body_budgeted(moof, &mut {
        test_harness::isobmff_limits().max_zero_width_trun_samples
    })
    .expect("moof parses");
    let traf = moof.traf.first().expect("traf");
    let default = traf.tfhd.default_sample_duration;
    let ticks: u64 = traf
        .trun
        .iter()
        .flat_map(|t| t.samples.iter())
        .map(|s| u64::from(s.sample_duration.or(default).expect("sample duration")))
        .sum();
    ticks as f64 / timescale
}

/// Pins the premise of issue #1602: each declared video part DURATION is the
/// sum of its trun sample durations, and the parts of a segment sum to its
/// EXTINF, so the validator's part-duration finding is not a playlist error.
#[tokio::test]
async fn declared_video_part_durations_equal_the_trun_sums() {
    let sources = france2();
    let rig = shared_rig(sources, Vec::new(), Vec::new(), Some(DECLARED_BPS));
    let pl = rig.playlist("media.m3u8").await;
    let mut checked = 0;
    for seg in &pl.segments {
        let mut declared = 0.0;
        for part in &seg.parts {
            let bytes = rig.ok(&part.uri).await;
            let actual = trun_secs(&bytes, 90_000.0);
            assert!(
                (actual - part.duration.get()).abs() < 1e-6,
                "{}: declared {} but trun sums to {actual}",
                part.uri,
                part.duration.get()
            );
            declared += part.duration.get();
            checked += 1;
        }
        assert!(
            (declared - seg.duration.get()).abs() < 1e-6,
            "{}: parts sum to {declared}, EXTINF {}",
            seg.uri,
            seg.duration.get()
        );
    }
    assert!(checked >= 10, "only {checked} parts checked");
}

const FIRST_REQUEST_PATHS: &[&str] = &[
    "master.m3u8",
    "media.m3u8",
    "audio/a0.m3u8",
    "audio/a1.m3u8",
    "audio/a2.m3u8",
];
const CONCURRENT_FIRST_REQUESTS: usize = 16;
const FIRST_REQUEST_ROUNDS: usize = 4;

fn without_epoch_tokens(body: &[u8]) -> String {
    let text = String::from_utf8_lossy(body);
    text.split('-')
        .filter(|part| !(part.len() == 13 && part.bytes().all(|b| b.is_ascii_digit())))
        .collect::<Vec<_>>()
        .join("-")
}

fn fresh_france2_rig() -> Rig {
    rig_declared(
        france2(),
        decls(&["fre", "qad", "qaa"]),
        index_selectors(3),
        Some(DECLARED_BPS),
        &|_, _| true,
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn concurrent_first_requests_to_a_fresh_route_see_complete_playlists() {
    for round in 0..FIRST_REQUEST_ROUNDS {
        let reference = fresh_france2_rig();
        let mut expected = HashMap::new();
        for path in FIRST_REQUEST_PATHS {
            expected.insert(*path, reference.ok(path).await);
        }
        let media = String::from_utf8(expected["media.m3u8"].clone()).expect("utf8");
        assert!(media.contains("#EXTINF"), "reference media has segments");

        let rig = fresh_france2_rig();
        let barrier = Arc::new(tokio::sync::Barrier::new(CONCURRENT_FIRST_REQUESTS));
        let tasks: Vec<_> = (0..CONCURRENT_FIRST_REQUESTS)
            .map(|i| {
                let path = FIRST_REQUEST_PATHS[i % FIRST_REQUEST_PATHS.len()];
                let app = rig.app.clone();
                let barrier = Arc::clone(&barrier);
                tokio::spawn(async move {
                    barrier.wait().await;
                    let resp = app
                        .oneshot(
                            Request::builder()
                                .uri(format!("/{STREAM}/{path}"))
                                .body(Body::empty())
                                .expect("request"),
                        )
                        .await
                        .expect("response");
                    let status = resp.status();
                    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
                        .await
                        .expect("body")
                        .to_vec();
                    (path, status, body)
                })
            })
            .collect();
        for task in tasks {
            let (path, status, body) = task.await.expect("request task");
            assert_eq!(status, StatusCode::OK, "round {round}: GET {path}");
            assert_eq!(
                without_epoch_tokens(&body),
                without_epoch_tokens(&expected[path]),
                "round {round}: concurrent first GET {path} differs from the sequential first GET"
            );
        }
    }
}

async fn run_on(route: &Arc<RouteHandle>, trunk: &Arc<Trunk>, sources: &[Source]) {
    let writer = trunk.writer().expect("trunk writer");
    writer.set_tracks(sources.iter().map(|s| s.spec.clone()).collect());
    route.publish_program(ProgramId::new(0), Arc::clone(trunk));
    route.set_track_specs(ProgramId::new(0), trunk.tracks().to_vec());
    let mut segmenter = ProgramSegmenter::try_new_with_siblings(
        trunk,
        route.segmenter_config(),
        route.as_ref(),
        broadcast_core::stage::Instant::ZERO,
    )
    .0
    .expect("segmenter");
    segmenter.continue_after_reconnect(
        route
            .epoch(ProgramId::new(0))
            .map(|e| std::time::Duration::from_nanos(e.media_start_ns))
            .unwrap_or(std::time::Duration::ZERO),
    );
    if let Some(init) = segmenter.init_segment() {
        route.set_init(ProgramId::new(0), init);
    }
    let refs: Vec<&Source> = sources.iter().collect();
    publish_interleaved(trunk, &writer, route, &mut segmenter, &refs, &|_, _| true);
}

/// After a source reconnect the video's first segment starts at the time its
/// number derives (`(N - 1)` target durations), and the audio rendition's
/// first segment starts within one audio frame of it.
#[tokio::test]
async fn split_audio_after_a_source_reconnect_starts_at_the_number_derived_time() {
    let sources = h264_aac();
    let aac = &sources[1];
    let route = Arc::new(
        RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(TARGET_DURATION)
                .with_part_target(std::time::Duration::from_millis(u64::from(PART_TARGET_MS)))
                .with_window_segments(WINDOW_SEGMENTS),
        )
        .with_hold_cold_playlist(false)
        .with_declared_bandwidth_bps(Some(DECLARED_BPS))
        .with_audio_renditions(decls(&["eng"]))
        .with_audio_rendition_sources(vec![AudioTrackSelector::TrackId(aac.spec.track_id.value())]),
    );
    let first = new_trunk();
    run_on(&route, &first, sources).await;
    route.release_program(ProgramId::new(0), &first);
    run_on(&route, &new_trunk(), sources).await;
    let rig = Rig {
        app: app_for(route),
        live: None,
    };

    let video = rig.playlist("media.m3u8").await;
    let audio = rig.playlist("audio/a0.m3u8").await;
    let video_uri = &video.segments[0].uri;
    let number = u64::from(seq_of(video_uri));
    assert!(number > 1, "the run continues the earlier numbering");
    let (_, video_tfdt) = first_tfdt(&rig.ok(video_uri).await);
    let video_ts = f64::from(sources[0].spec.timescale.get());
    let derived = (number - 1) as f64 * TARGET_DURATION.as_secs_f64();
    assert!(
        (video_tfdt as f64 / video_ts - derived).abs() < 1.0 / video_ts,
        "video tfdt {video_tfdt} is not the derived {derived} s"
    );
    let (_, audio_tfdt) = first_tfdt(&rig.ok(&audio.segments[0].uri).await);
    let audio_secs = audio_tfdt as f64 / f64::from(aac.spec.timescale.get());
    let origin = sources[0]
        .samples
        .iter()
        .find(|s| s.flags.is_sync)
        .and_then(|s| s.timing.and_then(|t| t.dts()))
        .map(|d| sources[0].secs(d))
        .expect("video sync sample");
    let first_audio_rel = aac
        .samples
        .iter()
        .filter_map(|s| s.timing.and_then(|t| t.dts()))
        .map(|d| aac.secs(d))
        .find(|t| *t >= origin)
        .map_or(0.0, |t| t - origin);
    let video_secs = video_tfdt as f64 / video_ts;
    let tolerance = aac.max_frame_secs() + 0.001;
    assert!(
        (audio_secs - video_secs.max(first_audio_rel)).abs() <= tolerance,
        "audio {audio_secs:.6} s is not aligned with video {video_secs:.6} s"
    );
    let (_, video_next) = first_tfdt(&rig.ok(&video.segments[1].uri).await);
    let (_, audio_next) = first_tfdt(&rig.ok(&audio.segments[1].uri).await);
    assert!(
        (audio_next as f64 / f64::from(aac.spec.timescale.get()) - video_next as f64 / video_ts)
            .abs()
            <= tolerance,
        "the second segment drifted"
    );
}

#[test]
fn sibling_trunk_carries_trunk_config_capacities() {
    use std::num::NonZeroUsize;
    let trunk_config = test_harness::plane::trunk_config()
        .with_timed_capacity(NonZeroUsize::new(7).unwrap())
        .with_sparse_capacity(NonZeroUsize::new(11).unwrap())
        .with_segment_capacity(NonZeroUsize::new(13).unwrap())
        .with_event_capacity(NonZeroUsize::new(17).unwrap())
        .with_part_capacity(NonZeroUsize::new(19).unwrap());
    let trunk = new_trunk();
    let writer = trunk.writer().expect("trunk writer");
    writer.set_tracks(Vec::new());
    let route = Arc::new(
        RouteHandle::new(
            RouteConfig::default()
                .with_target_duration(TARGET_DURATION)
                .with_part_target(std::time::Duration::from_millis(u64::from(PART_TARGET_MS)))
                .with_window_segments(WINDOW_SEGMENTS),
        )
        .with_audio_renditions(vec![hls_runtime::server::AudioRenditionDecl {
            uri: "audio.m3u8".into(),
            characteristics: Vec::new(),
            group_id: "audio".into(),
            name: "audio".into(),
            language: "und".into(),
            channels: None,
            default: true,
            autoselect: true,
        }])
        .with_audio_rendition_sources(vec![transmux::audio_profile::AudioTrackSelector::Index(0)])
        .with_trunk_config(trunk_config),
    );
    route.publish_program(ProgramId::new(0), Arc::clone(&trunk));
    route.set_track_specs(ProgramId::new(0), Vec::new());
    let serving = route.audio_servings(ProgramId::new(0));
    assert!(!serving.is_empty(), "expected a sibling serving");
    let sibling = &serving[0].trunk;
    assert_eq!(sibling.config().timed_capacity, trunk_config.timed_capacity);
    assert_eq!(
        sibling.config().sparse_capacity,
        trunk_config.sparse_capacity
    );
    assert_eq!(
        sibling.config().segment_capacity,
        trunk_config.segment_capacity
    );
    assert_eq!(sibling.config().event_capacity, trunk_config.event_capacity);
    assert_eq!(sibling.config().part_capacity, trunk_config.part_capacity);
}

/// What a playlist says about one media sequence number: whether a
/// discontinuity stands before it, how many stand before it in all, and its
/// date.
#[derive(Debug, Clone, PartialEq)]
struct Stated {
    discontinuous: bool,
    discontinuities: u64,
    date: Option<String>,
}

/// One `#EXT-X-PART` line.
struct ListedPart {
    lasts: f64,
    /// The number of the segment in its URI.
    of: u64,
    independent: bool,
    gap: bool,
}

/// One segment as a playlist lists it: closed, or the next one when the
/// playlist has parts or a hint for it.
struct Listed {
    number: u64,
    said: Stated,
    lasts: Option<f64>,
    parts: Vec<ListedPart>,
}

fn listed(playlist: &str) -> Vec<Listed> {
    let value = |tag: &str| {
        let line = playlist.lines().find_map(|line| line.strip_prefix(tag));
        line.and_then(|v| v.trim().parse::<u64>().ok()).unwrap_or(0)
    };
    let mut number = value("#EXT-X-MEDIA-SEQUENCE:");
    let mut discontinuities = value("#EXT-X-DISCONTINUITY-SEQUENCE:");
    let mut all = Vec::new();
    let (mut discontinuous, mut date, mut open) = (false, None, false);
    let (mut lasts, mut parts) = (None, Vec::new());
    for line in playlist.lines() {
        if line == "#EXT-X-DISCONTINUITY" {
            discontinuous = true;
            discontinuities += 1;
        } else if let Some(at) = line.strip_prefix("#EXT-X-PROGRAM-DATE-TIME:") {
            date = Some(at.to_owned());
        } else if let Some(part) = line.strip_prefix("#EXT-X-PART:DURATION=") {
            open = true;
            let seconds = part.split(',').next().and_then(|d| d.parse().ok());
            let uri = part
                .split("URI=\"")
                .nth(1)
                .and_then(|u| u.split('"').next());
            let name = uri.and_then(|uri| uri.rsplit('/').next()).unwrap_or("");
            let mut part_then_segment = name.rsplit(['-', '.']).filter_map(|n| n.parse().ok());
            parts.push(ListedPart {
                of: part_then_segment.nth(1).expect("a segment number"),
                lasts: seconds.expect("a part's duration"),
                independent: part.contains("INDEPENDENT=YES"),
                gap: part.contains("GAP=YES"),
            });
        } else if line.starts_with("#EXT-X-PRELOAD-HINT:") {
            open = true;
        } else if let Some(seconds) = line.strip_prefix("#EXTINF:") {
            lasts = seconds.split(',').next().and_then(|d| d.parse().ok());
        } else if !line.starts_with('#') && !line.is_empty() {
            let said = Stated {
                discontinuous,
                discontinuities,
                date: date.take(),
            };
            all.push(Listed {
                number,
                said,
                lasts: lasts.take(),
                parts: std::mem::take(&mut parts),
            });
            number += 1;
            (discontinuous, open) = (false, false);
        }
    }
    if open {
        let said = Stated {
            discontinuous,
            discontinuities,
            date,
        };
        all.push(Listed {
            number,
            said,
            lasts: None,
            parts,
        });
    }
    all
}

/// What a playlist says about a segment stays what it said first, from the
/// hint of its first part on: whether a discontinuity stands before it, the
/// count of discontinuities and, once it has one, its date. A client keeps
/// what it saw first (hls.js 1.6 does for the discontinuity), so a statement
/// that comes later is one it never takes (#5267). The date after a loss of
/// every track is later by the loss.
///
/// A part that another part follows lasts 85% to 100% of the part target,
/// unless it is independent or without media (RFC 8216bis §4.4.4.9;
/// AVPlayer stops on a shorter one).
///
/// A segment has the same date in the picture's playlist and the sound's, to
/// within a frame of sound: a client aligns the two by their dates.
///
/// Each loss begins inside a segment: one that begins right after a segment
/// has closed is only known when the hint of the next one is out.
#[tokio::test]
async fn what_a_playlist_says_about_a_segment_never_changes() {
    const LOST_S: f64 = 3.0;
    const PLAYED_S: i64 = 16;
    const LOOPED_FRAMES: usize = 75;
    const SOUND_FRAME_S: f64 = 0.024;
    let looped = |source: &Source| {
        let scale = source.spec.timescale.get();
        let step = match source.spec.config.audio_sample_rate() {
            Some(rate) => 1024 * scale / rate,
            None => scale / 25,
        };
        let count = PLAYED_S * i64::from(scale) / i64::from(step);
        let frames = source.samples.iter().take(LOOPED_FRAMES).cycle();
        let timed = |(n, sample): (i64, &Sample)| {
            let timing = sample.timing.expect("timed");
            let dts = n * i64::from(step);
            let shown = timing.pts().unwrap_or(0) - timing.dts().unwrap_or(0);
            let shown = if source.is_video() { shown } else { 0 };
            let at = Sample::new(vec![0], Some(dts), Some(dts + shown), Some(step), true);
            let mut sample = sample.clone();
            sample.timing = at.expect("valid timing").timing;
            sample
        };
        Source {
            spec: source.spec.clone(),
            samples: (0..count).zip(frames).map(timed).collect(),
        }
    };
    let sources: Vec<Source> = h264_aac().iter().map(looped).collect();
    let sources = &sources[..];
    let seconds =
        |ti: usize, s: &Sample| sources[ti].secs(s.timing.and_then(|t| t.dts()).unwrap_or(0));
    let lost_from = [2.4, 8.4];
    let in_a_loss = |at: f64| {
        lost_from
            .iter()
            .any(|from| (*from..*from + LOST_S).contains(&at))
    };
    let part_target = f64::from(PART_TARGET_MS) / 1000.0;

    // (the case, the picture is lost, the sound is lost)
    let cases = [
        ("nothing lost", false, false),
        ("picture and sound lost", true, true),
        ("the picture lost", true, false),
        ("the sound lost", false, true),
    ];
    let mut broken = Vec::new();
    for (case, picture_lost, sound_lost) in cases {
        let lost = |ti: usize, at: f64| {
            let its_track = if sources[ti].is_video() {
                picture_lost
            } else {
                sound_lost
            };
            its_track && in_a_loss(at)
        };
        let both = picture_lost && sound_lost;
        let breaks_each = if both { lost_from.len() } else { 0 };

        let trunk = new_trunk();
        let writer = trunk.writer().expect("trunk writer");
        writer.set_tracks(sources.iter().map(|s| s.spec.clone()).collect());
        let config = RouteConfig::default()
            .with_target_duration(TARGET_DURATION)
            .with_part_target(Duration::from_millis(u64::from(PART_TARGET_MS)))
            .with_window_segments(WINDOW_SEGMENTS);
        let route = Arc::new(
            RouteHandle::new(config)
                .with_hold_cold_playlist(false)
                .with_live_multiplex(true)
                .with_program_date_time(multimux::config::ProgramDateTimeSource::Arrival)
                .with_audio_renditions(decls(&["und"]))
                .with_audio_rendition_sources(index_selectors(1)),
        );
        let program = ProgramId::new(0);
        route.publish_program(program, Arc::clone(&trunk));
        route.set_track_specs(program, trunk.tracks().to_vec());
        let at = |s: f64| broadcast_core::stage::Instant::from_nanos((s * 1e9) as u64);
        let (segmenter, _) = ProgramSegmenter::try_new_with_siblings(
            &trunk,
            route.segmenter_config(),
            route.as_ref(),
            at(0.0),
        );
        let mut segmenter = segmenter.expect("segmenter");
        if let Some(init) = segmenter.init_segment() {
            route.set_init(program, init);
        }
        let rig = Rig {
            app: app_for(Arc::clone(&route)),
            live: None,
        };

        let mut order: Vec<(f64, usize, &Sample)> = Vec::new();
        for (ti, source) in sources.iter().enumerate() {
            let media = source.is_video() || source.is_audio();
            let kept = source.samples.iter();
            let kept = kept.filter(|s| media && !lost(ti, seconds(ti, s)));
            order.extend(kept.map(|s| (seconds(ti, s), ti, s)));
        }
        order.sort_by(|a, b| a.0.total_cmp(&b.0));

        let mut said: HashMap<(&str, u64), Stated> = HashMap::new();
        let mut lasting: HashMap<(&str, u64), f64> = HashMap::new();
        let mut short: std::collections::BTreeSet<String> = Default::default();
        let mut breaks = 0;
        for (arrives, ti, sample) in order {
            writer.publish(
                sources[ti].spec.track_id,
                RetentionClass::Timed,
                sample.clone(),
            );
            multimux::source::segment::pump_segmenter(
                &mut segmenter,
                program,
                &trunk,
                &route,
                at(arrives),
            );
            for name in ["media.m3u8", "audio/a0.m3u8"] {
                let (status, body) = rig.get(name).await;
                if status != StatusCode::OK {
                    continue;
                }
                let playlist = String::from_utf8(body).expect("utf8 playlist");
                for segment in listed(&playlist) {
                    let (number, now) = (segment.number, segment.said);
                    if let Some(part) = segment.parts.iter().find(|p| p.of != number) {
                        broken.push(format!(
                            "{case}: {name} at {arrives:.2} s: a part of segment {} where {number} is",
                            part.of
                        ));
                    }
                    if let Some(lasts) = segment.lasts {
                        lasting.insert((name, number), lasts);
                    }
                    // The picture lost alone once more is taken for a still one, which one part
                    // states (#5408).
                    let again = picture_lost && !sound_lost && arrives >= lost_from[1];
                    let still = again && segment.parts.iter().any(|p| p.lasts >= LOST_S);
                    let followed = segment.parts.len().saturating_sub(1);
                    let followed = if still { 0 } else { followed };
                    for (index, part) in segment.parts.iter().take(followed).enumerate() {
                        let whole = (0.85 * part_target..=part_target).contains(&part.lasts);
                        if !whole && !part.independent && !part.gap {
                            short.insert(format!(
                                "{case}: {name} {number}.{index} lasts {} s",
                                part.lasts
                            ));
                        }
                    }
                    let Some(before) = said.get_mut(&(name, number)) else {
                        breaks += usize::from(now.discontinuous);
                        said.insert((name, number), now);
                        continue;
                    };
                    let dated = before.date.is_none() || before.date == now.date;
                    if before.discontinuous != now.discontinuous
                        || before.discontinuities != now.discontinuities
                        || !dated
                    {
                        broken.push(format!(
                            "{case}: {name} {number} at {arrives:.2} s: {before:?} then {now:?}"
                        ));
                    }
                    before.date = before.date.take().or(now.date);
                }
            }
        }
        broken.extend(short);
        let dated = |name: &str, number: u64| {
            let date = said.get(&(name, number)).and_then(|s| s.date.as_deref());
            let date = date.and_then(|date| date.parse::<jiff::Timestamp>().ok());
            date.map(|date| date.as_millisecond() as f64 / 1000.0)
        };
        for ((name, number), stated) in &said {
            let before = number.checked_sub(1);
            let before = before.and_then(|n| dated(name, n).zip(lasting.get(&(*name, n))));
            let Some((at, (before, lasted))) = dated(name, *number).zip(before) else {
                continue;
            };
            let lost = if stated.discontinuous { LOST_S } else { 0.0 };
            let since = at - before;
            if (since - lasted - lost).abs() > part_target {
                broken.push(format!(
                    "{case}: {name} {number} is dated {since:.3} s after a segment of {lasted} s, discontinuous {}",
                    stated.discontinuous
                ));
            }
        }
        for (name, number) in said.keys() {
            let apart = dated(name, *number).zip(dated("audio/a0.m3u8", *number));
            let apart = apart.map_or(0.0, |(picture, sound)| sound - picture);
            if apart.abs() > SOUND_FRAME_S {
                broken.push(format!(
                    "{case}: segment {number} is dated {apart:.3} s later in the sound's playlist"
                ));
            }
        }
        if breaks != 2 * breaks_each {
            broken.push(format!("{case}: {breaks} breaks in the two playlists"));
        }
    }
    assert!(broken.is_empty(), "{}", broken.join("\n"));
}
