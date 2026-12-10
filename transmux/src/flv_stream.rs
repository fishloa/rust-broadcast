//! Streaming (incremental) FLV → samples demux for live RTMP ingest (#738),
//! mirroring [`StreamingTsDemux`](crate::ts_demux::StreamingTsDemux) (issue
//! #555) for the FLV container (Adobe FLV v10.1 Annex E — see
//! `private/specs-verified/mpeg/transmux/codec/flv.md` and [`crate::flv`] for the wire layout).
//!
//! A live RTMP publisher delivers
//! FLV tags forever — re-running the one-shot demuxer over an
//! ever-growing buffer on every new tag would grow memory (and CPU) without
//! bound. [`StreamingFlvDemux`] is the incremental analogue, mirroring
//! [`StreamingTsDemux`](crate::ts_demux::StreamingTsDemux)'s pull API
//! exactly so a caller can drive either demuxer with the same drain loop:
//! feed bytes of any size/alignment via [`feed`](StreamingFlvDemux::feed),
//! drain newly-resolved [`DemuxEvent`]s one at a time via
//! [`poll_event`](StreamingFlvDemux::poll_event), and call
//! [`finish`](StreamingFlvDemux::finish) once, at end of input, to flush
//! each track's trailing pending sample (then drain those with `poll_event`
//! too). One difference from `StreamingTsDemux::feed` (which is infallible):
//! FLV's `feed` can return `Err` for a hard structural problem — a bad
//! signature, an implausible header `DataOffset`, or a corrupt codec-config
//! payload — because unlike an MPEG-2 TS bitstream (which resynchronises on
//! `0x47` and simply skips anything it can't parse), a malformed FLV tag
//! header leaves no safe resynchronisation point to skip to.
//!
//! This module adds only the incremental tag-boundary buffering and
//! per-sample duration bookkeeping; it reuses [`crate::flv`]'s tag-header
//! constants and its `AVCDecoderConfigurationRecord`/`AudioSpecificConfig`
//! codec-config parsing verbatim (via `pub(crate)` re-exports) rather than
//! duplicating them, so the two demuxers can never silently drift apart on
//! layout.
//!
//! # Memory
//!
//! Bounded, independent of stream length: [`pending`](StreamingFlvDemux)
//! never holds more than one in-progress tag — a complete tag (header, body,
//! and trailing `PreviousTagSize`) is parsed and drained from the buffer the
//! moment it is fully present, so the buffer's high-water mark is one tag's
//! worth of bytes, not the whole stream — plus one buffered [`Sample`] per
//! track (video/audio), held only until the next same-kind tag's timestamp
//! makes its forward-delta duration knowable (or [`finish`
//! ](StreamingFlvDemux::finish) flushes it at end of stream).
//!
//! # Non-AVC/AAC tracks
//!
//! Unlike the TS demux (which
//! carries every other `stream_type` as an opaque `Data` track so nothing is
//! dropped), a video tag whose `CodecID` isn't AVC, or an audio tag whose
//! `SoundFormat` isn't AAC, is **silently skipped** here too — no track, no
//! error (see the `codec_id_avc()`/`SOUND_FORMAT_AAC` checks in the
//! `process_video_tag`/`process_audio_tag` helpers).
//!
//! # Ordering assumption (encoder conformance)
//!
//! Annex E requires the AVC/AAC sequence-header tag (`AVCPacketType`/
//! `AACPacketType` == 0) to precede that track's media tags. Unlike the
//! a whole-buffer demuxer — which can freely accumulate
//! all of a track's samples before its config is known — a streaming demuxer with
//! *bounded* memory cannot hold an unbounded pre-config backlog waiting for
//! a config that might arrive arbitrarily late (or never). A media tag for a
//! track whose sequence header has not yet been seen is therefore dropped,
//! not buffered — the simplest bounded response, since this demuxer has no
//! byte-capped backlog to fall back on the way
//! [`StreamingTsDemux`](crate::ts_demux::StreamingTsDemux) does. This never
//! affects a conformant encoder's real output (the committed fixture
//! `fixtures/flv/av.flv` included).
//!
//! [`StreamingTsDemux`](crate::ts_demux::StreamingTsDemux) faces the same
//! never-resolves risk for a PMT-listed PID, but chooses differently: it
//! *does* buffer, up to `MAX_PROBE_BACKLOG_BYTES`, and only then abandons the
//! PID (dropping its backlog and raising a `Discontinuity`) — not dropped on
//! arrival like this module's media tag, because a real broadcast capture's
//! parameter sets are expected within the first access unit or two, so the
//! backlog is small in the common case.
//!
//! # No `TracksResolved`
//!
//! [`DemuxEvent::TracksResolved`] is a PMT-driven signal (TS declares its
//! track count up front); FLV has no equivalent binding declaration — the
//! header's `TypeFlags` bits are informational only and the one-shot
//! no FLV demuxer trusts them — so this demuxer never emits it.
//! A consumer that needs a "no more tracks coming" signal should drive that
//! from its own knowledge of the publish (e.g. RTMP `publish` parameters).
//!
//! `no_std` + `alloc`.

use alloc::collections::VecDeque;
use alloc::vec::Vec;
use broadcast_common::modular::{Modulus, Unwrapper};
use broadcast_core::ids::TrackId;
use core::num::{NonZeroU32, NonZeroUsize};

use broadcast_core::Parse;
use broadcast_core::damage::{Damage, DamageKind, DamagePolicy, Severity};
use broadcast_core::range::ByteRange;
use broadcast_core::stage::{Demand, Instant, Stage};
use rtmp_runtime::RtmpError;
use rtmp_runtime::amf0::Amf0Limits;
use rtmp_runtime::flv::{
    AacPacketType, AudioTagHeader, AvcPacketType, CodecId, OnMetadata, SoundFormat, TagType,
    VideoTagHeader,
};

use crate::demux_damage;
use crate::flv::{
    FLV_HEADER_LEN, FLV_TIMESCALE, FlvError, MAX_FLV_HEADER_LEN, PREV_TAG_SIZE_LEN, TAG_HEADER_LEN,
    asc_rate_hz, avc_dimensions, build_aac_esds, tag_type,
};
use crate::ir::{AUDIO_SAMPLE_SIZE_BITS, DemuxEvent, SampleTiming};
use crate::pipeline::{CodecConfig, Sample, TrackSpec};
use broadcast_bitstream::aac_asc::AudioSpecificConfig;
use broadcast_bitstream::annexb::{
    NAL_LENGTH_SIZE, NAL_LENGTH_SIZE_MINUS_ONE, normalise_nal_length_size,
};
use isobmff::avc_config::{AVCConfigurationBox, AVCDecoderConfigurationRecord};

/// One track (video or audio)'s still-in-flight sample: buffered until the
/// next same-kind tag's timestamp makes its forward-delta duration knowable,
/// or [`finish`](StreamingFlvDemux::finish) flushes it at end of stream.
/// Mirrors [`FlvDemux`](crate::flv::FlvDemux)'s two-pass
/// `delta_duration`/`backfill_last_duration` bookkeeping one sample at a
/// time instead of over a fully-buffered `Vec`.
#[derive(Debug)]
struct PendingSample {
    sample: Sample,
    /// This sample's own timing, which always carries its absolute DTS: the
    /// value the *next* same-kind tag's timestamp is subtracted from to get
    /// its duration. Held as the typed timing rather than a separate bare
    /// integer, so a pending sample can never lack the clock its span is
    /// derived from.
    timing: SampleTiming,
}

/// Smallest span a sample can declare, used for a track's only sample.
const MIN_SAMPLE_SPAN: NonZeroU32 = NonZeroU32::MIN;

/// `FrameType` is the high nibble of the first `VIDEODATA` byte (FLV v10.1
/// §E.4.3); value 5 is a video info/command frame, which carries no sample.
const FRAME_TYPE_SHIFT: u32 = 4;
const FRAME_TYPE_VIDEO_INFO: u8 = 5;

/// Offsets of the `F`, `L`, `V` signature bytes in the FLV file header
/// (FLV §E.4.1).
const SIGNATURE_F_OFFSET: usize = 0;
const SIGNATURE_L_OFFSET: usize = 1;
const SIGNATURE_V_OFFSET: usize = 2;

/// Unrolls the 32-bit millisecond FLV tag timestamp (`Instant` +
/// `TimestampExtended`, FLV spec §E.4.1) into a monotonic 64-bit clock: a
/// step of less than half the 32-bit range in either direction is the real
/// delta, so a session running past 2^32 ms continues instead of stepping
/// back to zero.
#[derive(Debug)]
struct TimestampUnroll {
    timeline: Unwrapper,
}

impl Default for TimestampUnroll {
    fn default() -> Self {
        Self {
            timeline: Unwrapper::new(FLV_TIMESTAMP_SPACE),
        }
    }
}

impl TimestampUnroll {
    fn unroll(&mut self, raw: u32) -> i64 {
        i64::try_from(self.timeline.unwrap(u64::from(raw))).unwrap_or(i64::MAX)
    }
}

/// The 32-bit millisecond counter space of an FLV tag timestamp.
const FLV_TIMESTAMP_SPACE: Modulus = Modulus::new::<32>();

/// Per-track (video or audio) streaming state.
#[derive(Debug)]
struct TrackState {
    /// `Some` once this track's codec config has been recovered and
    /// [`DemuxEvent::TrackAdded`] fired for it.
    track_id: Option<TrackId>,
    pending: Option<PendingSample>,
    /// The last computed forward-delta duration, reused for the final
    /// sample's duration at [`finish`](StreamingFlvDemux::finish) (or one tick,
    /// the smallest span a sample can declare, if only one sample was ever
    /// seen) — exactly
    /// [`crate::flv`]'s `backfill_last_duration` tail rule.
    last_duration: NonZeroU32,
    /// The raw codec-config payload (the `avcC` record / the ASC) the track's
    /// current [`TrackSpec`] was built from, so a *re-sent* sequence header can
    /// be compared with it byte-for-byte: an encoder that repeats its headers
    /// on every keyframe would otherwise emit [`DemuxEvent::TrackUpdated`]
    /// hundreds of times a minute, each one telling a consumer to rebuild its
    /// init segment for a config that did not change.
    config_bytes: Vec<u8>,
    /// The NAL length-prefix size (`lengthSizeMinusOne + 1`) of the track's
    /// current `avcC`, so an in-band sample's NAL prefixes can be normalised to
    /// the crate's 4-byte form ([`broadcast_bitstream::annexb::NAL_LENGTH_SIZE`]) before the
    /// sample reaches the pipeline (r04-W43). `None` until a sequence header
    /// resolves the track.
    nal_length_size: Option<usize>,
    /// Whether a timeline fault is refused rather than repaired and reported.
    strict: bool,
}

impl Default for TrackState {
    fn default() -> Self {
        Self {
            track_id: None,
            pending: None,
            last_duration: MIN_SAMPLE_SPAN,
            config_bytes: Vec::new(),
            nal_length_size: None,
            strict: false,
        }
    }
}

impl TrackState {
    /// Advance the pending slot with a newly-decoded tag whose timing is
    /// `timing`, emitting the *previous* pending sample now that its duration
    /// (this tag's DTS minus the previous sample's DTS) is known.
    ///
    /// The span is a tick count, so a tag whose DTS did not move forward inside
    /// one unroll epoch (the FLV clock only unrolls the 32-bit wrap, Annex E
    /// §E.4.1), or moved forward further than a span can state, is refused by a
    /// strict demuxer; a best-effort one reports the repaired timeline, gives
    /// the earlier sample the last span it knew and carries on.
    fn advance(
        &mut self,
        track_id: TrackId,
        sample: Sample,
        timing: SampleTiming,
        events: &mut VecDeque<DemuxEvent>,
    ) -> Result<(), FlvError> {
        if let Some(prev) = self.pending.take() {
            let (Some(previous), Some(dts)) = (prev.timing.dts(), timing.dts()) else {
                return Err(FlvError::TimestampBackwards {
                    previous: prev.timing.dts(),
                    next: timing.dts(),
                });
            };
            let span = dts
                .checked_sub(previous)
                .ok_or(FlvError::TimestampBackwards {
                    previous: Some(previous),
                    next: Some(dts),
                })
                .and_then(
                    |delta| match u32::try_from(delta).ok().and_then(NonZeroU32::new) {
                        Some(duration) => Ok(duration),
                        None if delta <= 0 => Err(FlvError::TimestampBackwards {
                            previous: Some(previous),
                            next: Some(dts),
                        }),
                        None => Err(FlvError::SampleDurationTooLarge { ticks: delta }),
                    },
                );
            let duration = match span {
                Ok(duration) => duration,
                Err(error) if self.strict => return Err(error),
                Err(_) => {
                    events.push_back(DemuxEvent::damage(Damage::new(
                        DamageKind::TimelineRepaired,
                        Severity::Informational,
                        "tag timestamp",
                    )));
                    self.last_duration
                }
            };
            self.last_duration = duration;
            let mut emitted = prev.sample;
            emitted.timing = Some(prev.timing.with_duration(duration));
            events.push_back(DemuxEvent::Sample {
                track_id,
                sample: emitted,
            });
        }
        self.pending = Some(PendingSample { sample, timing });
        Ok(())
    }

    /// Flush a trailing pending sample at end-of-stream, reusing the last
    /// known forward delta (`0` if this track only ever saw one sample).
    fn flush(&mut self, events: &mut VecDeque<DemuxEvent>) {
        let Some(track_id) = self.track_id else {
            return;
        };
        if let Some(prev) = self.pending.take() {
            let mut emitted = prev.sample;
            emitted.timing = Some(prev.timing.with_duration(self.last_duration));
            events.push_back(DemuxEvent::Sample {
                track_id,
                sample: emitted,
            });
        }
    }
}

/// Incremental (streaming) FLV demuxer (issue #738) — the FLV analogue of
/// [`StreamingTsDemux`](crate::ts_demux::StreamingTsDemux). See the
/// module-level docs for the memory bound, the encoder-conformance ordering
/// assumption, and why [`DemuxEvent::TracksResolved`] is never emitted.
#[derive(Debug)]
pub struct StreamingFlvDemux {
    /// Bytes fed but not yet consumed. Before the header is seen: the
    /// growing header prefix (at most `FLV_HEADER_LEN` + a non-standard
    /// `DataOffset` overrun, both tiny and fixed). After: at most one
    /// in-progress tag (see the module `# Memory` note).
    pending: Vec<u8>,
    header_seen: bool,
    video: TrackState,
    audio: TrackState,
    clock: TimestampUnroll,
    next_track_id: TrackId,
    /// Pending events, drained one at a time via
    /// [`poll_event`](Self::poll_event) — mirrors
    /// [`StreamingTsDemux`](crate::ts_demux::StreamingTsDemux)'s internal
    /// queue exactly, so a caller can drive both demuxers with the same
    /// `while let Some(ev) = demux.poll_event()` loop.
    events: VecDeque<DemuxEvent>,
    /// Absolute byte offset of `pending[0]` in the input.
    consumed: u64,
    /// Whether any complete tag has been parsed (even one that carried no
    /// supported track), for the end-of-input diagnosis.
    tags_seen: bool,
    /// Whether any track config was announced (`TrackAdded`), so
    /// `finish` can report `NoSupportedTrack` rather than an empty success.
    announced: bool,
    /// Whether a damaged span was reported; an input that is damaged but had
    /// no complete tag is still diagnosed, not silently accepted.
    damaged: bool,
    /// Strict mode keeps the pre-best-effort contract: a damaged header, a
    /// backwards timestamp or a too-large span is an error instead of a
    /// reported finding. [`StreamingFlvDemux::new`] is best-effort.
    strict: bool,
    /// What each [`Damage`] this demuxer publishes means to the caller.
    damage_policy: DamagePolicy,
    /// How many bytes a damaged header's rescue may examine before this feed
    /// stops looking for a tag chain.
    header_resync_window: NonZeroUsize,
    /// The caller's bounds on decoding an `onMetaData` body.
    amf0_limits: Amf0Limits,
    /// The first `onMetaData` script tag's typed properties, once one has
    /// been read; a later one never replaces it.
    on_metadata: Option<OnMetadata>,
    /// Start and length of a damaged run not yet reported: consecutive skips
    /// (a resync candidate that later fails, then a further skip) are ONE
    /// reported span, not one per attempt.
    damage_start: Option<u64>,
    damage_len: u64,
    /// Whether the input ended inside a tag after at least one complete tag:
    /// observable through [`ended_inside_a_tag`](Self::ended_inside_a_tag).
    ended_inside_a_tag: bool,
    /// Test-only count of bytes memmoved out of `pending` by the drains in
    /// [`feed`](Self::feed), incremented at the drain site itself. A test can
    /// assert it stays O(input) over a whole file (r04-W14): draining once per
    /// *tag* rather than once per `feed` moves the whole remainder every time,
    /// which is quadratic in the tag count and shows up here as a total in the
    /// gigabytes for a few hundred kilobytes of input.
    #[cfg(test)]
    bytes_moved: usize,
}

/// The caller's bounds on one [`StreamingFlvDemux`]. There is no default: the
/// caller states each one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct FlvDemuxLimits {
    /// The bounds an `onMetaData` body is decoded under.
    pub amf0: Amf0Limits,
    /// Most bytes examined per [`feed`](StreamingFlvDemux::feed) while looking
    /// for a tag chain behind a damaged header. It limits the recovery scan
    /// only, never a header's accepted `DataOffset`.
    pub max_resync_bytes: NonZeroUsize,
}

impl StreamingFlvDemux {
    /// Create a new streaming demuxer with empty state, under the caller's
    /// [`FlvDemuxLimits`].
    pub fn new(limits: FlvDemuxLimits) -> Self {
        Self {
            pending: Vec::new(),
            header_seen: false,
            video: TrackState::default(),
            audio: TrackState::default(),
            clock: TimestampUnroll::default(),
            next_track_id: TrackId::new(1),
            events: VecDeque::new(),
            consumed: 0,
            tags_seen: false,
            announced: false,
            damaged: false,
            strict: false,
            damage_policy: DamagePolicy::default(),
            header_resync_window: limits.max_resync_bytes,
            amf0_limits: limits.amf0,
            on_metadata: None,
            damage_start: None,
            damage_len: 0,
            ended_inside_a_tag: false,
            #[cfg(test)]
            bytes_moved: 0,
        }
    }

    /// A demuxer that refuses a damaged header, a backwards timestamp and a
    /// too-large sample span instead of reporting them and carrying on. The
    /// default ([`new`](Self::new)) is best-effort.
    #[must_use]
    pub fn strict(limits: FlvDemuxLimits) -> Self {
        let mut demux = Self::new(limits);
        demux.strict = true;
        demux.video.strict = true;
        demux.audio.strict = true;
        demux
    }

    /// Set what each damage report this demuxer publishes means: the default
    /// reports everything and fails on nothing.
    #[must_use]
    pub fn with_damage_policy(mut self, damage_policy: DamagePolicy) -> Self {
        self.damage_policy = damage_policy;
        self
    }

    /// The offset of the first tag chain a damaged FLV header hides, when the
    /// bytes after the header are a playable tag stream. The scan stops at
    /// `window` bytes (and never looks past `bytes`), so a declared header
    /// length can never make it examine bytes the caller did not supply.
    fn first_tag(bytes: &[u8], at_eof: bool, window: NonZeroUsize) -> Option<usize> {
        use rtmp_runtime::flv::ResyncDecision;
        let (scan, at_eof) = if bytes.len() > window.get() {
            (&bytes[..window.get()], false)
        } else {
            (bytes, at_eof)
        };
        match rtmp_runtime::flv::resync_decision(scan, at_eof) {
            ResyncDecision::Tag => Some(0),
            ResyncDecision::Skip(len) if len > 0 && len < scan.len() => {
                match rtmp_runtime::flv::resync_decision(&scan[len..], at_eof) {
                    ResyncDecision::Tag => Some(len),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Feed the next chunk of FLV bytes — any size, any alignment (the FLV
    /// header must appear at the start of the very first `feed` call; tag
    /// boundaries may land anywhere, including one byte at a time across
    /// many calls). Newly-resolved [`DemuxEvent`]s are enqueued internally;
    /// drain them with [`poll_event`](Self::poll_event). Any partial
    /// trailing tag is retained internally for the next `feed` call (see the
    /// module `# Memory` note).
    ///
    /// A damaged header never fails the stream when a tag chain follows it:
    /// the header bytes are reported as damage and the walk resumes at the
    /// first tag. [`strict`](Self::strict) keeps the refusing contract and
    /// returns [`FlvError::BadSignature`] if the first bytes are not the
    /// `"FLV"` signature, [`FlvError::HeaderTooLarge`] if the header's
    /// `DataOffset` exceeds this crate's maximum accepted header size, or
    /// [`FlvError::Header`] for a `DataOffset` below the fixed header.
    ///
    /// A codec-config parse error ([`FlvError::Codec`]) is still an error.
    /// Never panics on truncated or garbage input.
    pub fn feed(&mut self, input: &[u8]) -> Result<(), FlvError> {
        self.pending.extend_from_slice(input);

        // `pending` is consumed from the front, but only once per `feed`: the
        // loop below works at a moving `cursor` and a single `drain(0..cursor)`
        // at the end moves the remainder at most once. Draining per tag made a
        // `feed` of one large chunk quadratic — 8 MiB of small audio tags
        // (~20 000 of them) memmoved ~80 GB.
        let mut cursor = 0usize;
        let from = self.events.len();
        let result = self.consume(&mut cursor, false);

        if let Err(err) = result {
            // Drain the failed tag with the bytes before it. A tag whose body
            // is structurally broken (a corrupt ASC/avcC) can never be
            // re-parsed into anything else, so leaving it in `pending` made
            // every later `feed` re-read the same bytes and return the same
            // error forever — the ingest could never continue past one bad
            // tag. The bytes are consumed, so the next `feed` resumes at the
            // following tag.
            self.drain_pending(cursor);
            return Err(err);
        }
        self.drain_pending(cursor);
        self.flush_damage();
        demux_damage::admit_new(&self.events, &self.damage_policy, from)
    }

    /// Drop the first `n` consumed bytes from `pending` (one memmove of the
    /// remainder — the reason `feed` keeps a cursor and drains once).
    fn drain_pending(&mut self, n: usize) {
        #[cfg(test)]
        {
            // The bytes actually moved by `Vec::drain` is the remainder.
            self.bytes_moved += self.pending.len() - n;
        }
        self.consumed = self
            .consumed
            .saturating_add(u64::try_from(n).unwrap_or(u64::MAX));
        self.pending.drain(0..n);
    }

    /// The parse half of [`feed`](Self::feed): advance `cursor` past every
    /// complete unit in `self.pending`, appending events, and return on the
    /// first error with `cursor` left at the start of the offending tag (so
    /// the caller can drain it).
    /// The first tag's offset from a valid FLV header, `Ok(None)` while the
    /// declared header has not fully arrived.
    ///
    /// DataOffset (bytes [5:9]) points past the header to the first
    /// PreviousTagSize0. It is validated against `MAX_FLV_HEADER_LEN` *before*
    /// it sizes a skip: a malicious value (e.g. 0xFFFF_FFFF) would otherwise
    /// never satisfy the `pending.len() < skip` check, so every `feed` call
    /// would keep appending to `pending` forever waiting for a "header" that
    /// never completes (#738 T11a review, Important — remote OOM/DoS).
    fn header_offset(&self) -> Result<Option<usize>, FlvError> {
        let declared = match rtmp_runtime::flv::FlvHeader::declared_data_offset(&self.pending) {
            Ok(declared) => declared,
            Err(_) => {
                return Err(FlvError::BadSignature([
                    self.pending[SIGNATURE_F_OFFSET],
                    self.pending[SIGNATURE_L_OFFSET],
                    self.pending[SIGNATURE_V_OFFSET],
                ]));
            }
        };
        if usize::try_from(declared).unwrap_or(usize::MAX) > MAX_FLV_HEADER_LEN {
            return Err(FlvError::HeaderTooLarge {
                declared,
                max: MAX_FLV_HEADER_LEN,
            });
        }
        if usize::try_from(declared).map_or(true, |d| self.pending.len() < d + PREV_TAG_SIZE_LEN) {
            return Ok(None);
        }
        let header = match rtmp_runtime::flv::FlvHeader::parse(&self.pending) {
            Ok(header) => header,
            Err(RtmpError::Malformed {
                what: crate::flv::FLV_DATA_OFFSET,
                ..
            }) => {
                return Err(FlvError::Header(RtmpError::malformed(
                    crate::flv::FLV_DATA_OFFSET,
                )));
            }
            Err(err @ RtmpError::FieldOverflow(_)) => return Err(FlvError::Header(err)),
            Err(_) => {
                return Err(FlvError::BadSignature([
                    self.pending[SIGNATURE_F_OFFSET],
                    self.pending[SIGNATURE_L_OFFSET],
                    self.pending[SIGNATURE_V_OFFSET],
                ]));
            }
        };
        Ok(Some(header.first_tag_offset()))
    }

    fn consume(&mut self, cursor: &mut usize, at_eof: bool) -> Result<(), FlvError> {
        loop {
            if !self.header_seen {
                if self.pending.len() < FLV_HEADER_LEN + PREV_TAG_SIZE_LEN {
                    break; // header (+ PreviousTagSize0) not fully arrived yet
                }
                match self.header_offset() {
                    Ok(Some(skip)) => {
                        if self.pending.len() < skip {
                            break; // a non-standard larger header hasn't fully arrived
                        }
                        *cursor = skip;
                        self.header_seen = true;
                        continue;
                    }
                    Ok(None) => break,
                    Err(error) => {
                        // A damaged header: if a tag chain survives it, the
                        // media is playable, so skip to it and report instead
                        // of refusing the input.
                        if self.strict {
                            return Err(error);
                        }
                        let fixed = FLV_HEADER_LEN.min(self.pending.len());
                        match Self::first_tag(&self.pending, at_eof, self.header_resync_window) {
                            Some(skip) => {
                                self.report_damage(0, skip);
                                *cursor = skip;
                            }
                            None => {
                                // No chain in the bytes so far: the fixed
                                // header is the damaged span, and the tag walk
                                // resumes after it. Nothing waits for the
                                // declared `DataOffset`.
                                self.report_damage(0, fixed);
                                *cursor = fixed;
                            }
                        }
                        self.header_seen = true;
                        continue;
                    }
                }
            }

            let remaining = &self.pending[*cursor..];
            let decision = rtmp_runtime::flv::resync_decision(remaining, at_eof);
            match decision {
                rtmp_runtime::flv::ResyncDecision::Tag => {}
                rtmp_runtime::flv::ResyncDecision::Need(_) => break,
                rtmp_runtime::flv::ResyncDecision::Skip(len) => {
                    if at_eof && !self.tags_seen && !self.damaged && *cursor == 0 {
                        // Nothing complete was ever parsed: the end-of-input
                        // diagnosis reports the missing first tag, not a
                        // silently discarded tail.
                        break;
                    }
                    let len = len.min(remaining.len());
                    self.report_damage(*cursor, len);
                    *cursor += len;
                    continue;
                }
                _ => break,
            }
            self.flush_damage();
            let remaining = &self.pending[*cursor..];
            let Ok(tag_header) = rtmp_runtime::flv::FlvTagHeader::parse(remaining) else {
                break; // partial tag header
            };
            let total = tag_header.total_len();
            if remaining.len() < total {
                break; // tag body / trailing PreviousTagSize not fully arrived
            }
            let tag = match rtmp_runtime::flv::FlvTag::parse(remaining) {
                Ok(tag) => tag,
                Err(_) => {
                    // The framing rule accepted the chain, but the tag's own
                    // trailing size disagrees: skip that one tag and carry on.
                    self.report_damage(*cursor, total);
                    *cursor += total;
                    continue;
                }
            };
            self.tags_seen = true;
            let (tag_type, timestamp) = (tag.tag_type, tag_header.timestamp);
            let body = tag.body;
            // The tag is fully present, so it is consumed either way: advance
            // the cursor *before* parsing, so a structural failure (a corrupt
            // ASC/avcC) is drained along with the bytes before it rather than
            // left in `pending` to be re-parsed — and re-failed — by every
            // later `feed`. The bytes are unusable as anything else, so
            // discarding them is what lets the ingest continue.
            let tag_offset = self.consumed + u64::try_from(*cursor).unwrap_or(u64::MAX);
            *cursor += total;
            let timestamp = match tag_type {
                tag_type::VIDEO | tag_type::AUDIO => self.clock.unroll(timestamp),
                _ => i64::from(timestamp),
            };
            Self::process_tag(
                &mut self.video,
                &mut self.audio,
                &mut self.next_track_id,
                tag_type,
                timestamp,
                body,
                tag_offset,
                total,
                &mut self.on_metadata,
                self.amf0_limits,
                &mut self.events,
                &mut self.announced,
            )?;
        }
        Ok(())
    }

    /// Drain the next pending event, if any (FIFO) — identical shape to
    /// [`StreamingTsDemux::poll_event`](crate::ts_demux::StreamingTsDemux::poll_event).
    pub fn poll_event(&mut self) -> Option<DemuxEvent> {
        self.events.pop_front()
    }

    /// Flush each track's trailing pending sample (end of input — no more
    /// bytes coming) into the event queue, then diagnose anything the input
    /// left incomplete. Drain the queue with [`poll_event`](Self::poll_event).
    ///
    /// A final tag whose **body is complete** but whose trailing 4-byte
    /// `PreviousTagSize` is partly or wholly missing is processed first: that
    /// field is redundant (§E.4.1), so the tag is complete data, not a
    /// truncation. [`ended_inside_a_tag`](Self::ended_inside_a_tag)
    /// distinguishes the two.
    ///
    /// # Errors
    ///
    /// [`FlvError::Codec`] with a `BufferTooShort` describing the bytes the
    /// input ends short of (a header shorter than the 9-byte FLV header, a
    /// `DataOffset` past the input, or an incomplete first tag), or
    /// [`FlvError::NoSupportedTrack`] when the input
    /// was complete but carried no track this demuxer supports. Every event
    /// before the error has already been queued.
    pub fn finish(&mut self) -> Result<(), FlvError> {
        // End of input: the remaining bytes are all the evidence there will
        // ever be, so decide the resync points with the whole buffer (the
        // streaming scan's `Need` answers existed only to wait for more).
        let mut cursor = 0usize;
        let from = self.events.len();
        let result = self.consume(&mut cursor, true);
        self.drain_pending(cursor);
        self.flush_damage();
        result?;
        self.consume_final_body_complete_tag()?;
        self.video.flush(&mut self.events);
        self.audio.flush(&mut self.events);
        self.diagnose_end()?;
        if !self.announced {
            return Err(FlvError::NoSupportedTrack);
        }
        demux_damage::admit_new(&self.events, &self.damage_policy, from)
    }

    /// After [`finish`](Self::finish), whether the input ended inside a tag
    /// after at least one complete tag: the trailing tag was dropped and
    /// everything before it kept. A trailing tag whose body is complete but
    /// whose redundant `PreviousTagSize` is short is not truncation (§E.4.1).
    #[must_use]
    pub fn ended_inside_a_tag(&self) -> bool {
        self.ended_inside_a_tag
    }

    /// The informational properties the file's `onMetaData` tag stated, once
    /// one has been read: the whole-stream facts a caller cannot derive from
    /// the tags alone (the stated duration, frame rate, encoder).
    ///
    /// The tags themselves are not an input to any sample, so this never
    /// changes what the demuxer emits; a script tag that does not parse as
    /// AMF0 leaves this `None` rather than failing the file.
    #[must_use]
    pub fn on_metadata(&self) -> Option<&OnMetadata> {
        self.on_metadata.as_ref()
    }

    /// Record `len` damaged bytes starting at `cursor` (relative to `pending`).
    fn report_damage(&mut self, cursor: usize, len: usize) {
        if len == 0 {
            return;
        }
        self.damaged = true;
        let offset = self.consumed + u64::try_from(cursor).unwrap_or(u64::MAX);
        if self.damage_start.is_none() {
            self.damage_start = Some(offset);
        }
        self.damage_len = self
            .damage_len
            .saturating_add(u64::try_from(len).unwrap_or(u64::MAX));
    }

    /// Report the damaged run accumulated so far as one span.
    fn flush_damage(&mut self) {
        if let Some(offset) = self.damage_start.take() {
            let len = core::mem::take(&mut self.damage_len);
            self.events.push_back(DemuxEvent::damaged_span(offset, len));
            self.events.push_back(DemuxEvent::damage(
                Damage::new(DamageKind::Resynchronised, Severity::Degraded, "FLV tag")
                    .with_byte_range(ByteRange::new(offset, len)),
            ));
        }
    }

    /// Diagnose the bytes left after the last complete tag at end of input.
    fn diagnose_end(&mut self) -> Result<(), FlvError> {
        let have = self.pending.len();
        if !self.header_seen {
            // A `DataOffset` larger than the input: the first tag never started.
            if have >= FLV_HEADER_LEN
                && let Ok(declared) =
                    rtmp_runtime::flv::FlvHeader::declared_data_offset(&self.pending)
                && usize::try_from(declared).is_ok_and(|declared| have < declared)
            {
                return Err(FlvError::Codec(crate::Error::BufferTooShort(
                    broadcast_core::error::BufferTooShort::new(
                        usize::try_from(declared).unwrap_or(have),
                        have,
                        "FLV tag body",
                    ),
                )));
            }
            let need = if have < FLV_HEADER_LEN {
                FLV_HEADER_LEN
            } else {
                FLV_HEADER_LEN.saturating_add(PREV_TAG_SIZE_LEN)
            };
            return Err(FlvError::Codec(crate::Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(need, have, "FLV header"),
            )));
        }
        if have == 0 {
            self.pending.clear();
            return Ok(());
        }
        if have < TAG_HEADER_LEN {
            // A header too short to read is the end of the walk (§E.4.1's tag
            // loop has no tag to report), so only a stream with nothing before
            // it is an error.
            if !self.tags_seen && !self.damaged {
                return Err(FlvError::Codec(crate::Error::BufferTooShort(
                    broadcast_core::error::BufferTooShort::new(
                        TAG_HEADER_LEN,
                        have,
                        "FLV tag header",
                    ),
                )));
            }
            self.ended_inside_a_tag = true;
            self.pending.clear();
            return Ok(());
        }
        let Ok(header) = rtmp_runtime::flv::FlvTagHeader::parse(&self.pending) else {
            self.ended_inside_a_tag = true;
            self.pending.clear();
            return Ok(());
        };
        let body_end =
            TAG_HEADER_LEN.saturating_add(usize::try_from(header.data_size).unwrap_or(usize::MAX));
        if have < body_end {
            if !self.tags_seen && !self.damaged {
                return Err(FlvError::Codec(crate::Error::BufferTooShort(
                    broadcast_core::error::BufferTooShort::new(
                        header.total_len(),
                        have,
                        "FLV tag body",
                    ),
                )));
            }
            self.ended_inside_a_tag = true;
            self.pending.clear();
            return Ok(());
        }
        // Everything at the front is complete, or only the trailing
        // `PreviousTagSize` is short (handled by the caller); anything else is
        // damage dealt with by the resync rule.
        Ok(())
    }

    /// Process the one tag [`consume`](Self::consume) left pending because its
    /// redundant trailing `PreviousTagSize` had not fully arrived, if its body
    /// is complete.
    fn consume_final_body_complete_tag(&mut self) -> Result<(), FlvError> {
        if !self.header_seen {
            return Ok(());
        }
        let Ok(header) = rtmp_runtime::flv::FlvTagHeader::parse(&self.pending) else {
            return Ok(());
        };
        if self.pending.len() >= header.total_len() {
            return Ok(());
        }
        let body_end =
            TAG_HEADER_LEN.saturating_add(usize::try_from(header.data_size).unwrap_or(usize::MAX));
        if self.pending.len() < body_end {
            return Ok(());
        }
        let Ok(tag) = rtmp_runtime::flv::FlvTag::parse(&self.pending) else {
            return Ok(());
        };
        let tag_type = tag.tag_type;
        let timestamp = match tag_type {
            tag_type::VIDEO | tag_type::AUDIO => self.clock.unroll(header.timestamp),
            _ => i64::from(header.timestamp),
        };
        let offset = self.consumed;
        Self::process_tag(
            &mut self.video,
            &mut self.audio,
            &mut self.next_track_id,
            tag_type,
            timestamp,
            tag.body,
            offset,
            header.total_len(),
            &mut self.on_metadata,
            self.amf0_limits,
            &mut self.events,
            &mut self.announced,
        )?;
        self.tags_seen = true;
        self.consumed = self
            .consumed
            .saturating_add(u64::try_from(self.pending.len()).unwrap_or(0));
        self.pending.clear();
        Ok(())
    }

    /// Bytes still missing before the unit [`feed`](Self::feed) is currently
    /// blocked on becomes consumable — the exact complement of each `break`
    /// in `feed`'s loop, in the same order. Backs [`Stage::demand`]'s
    /// `Demand::Next` hint; see that impl for why a constant was wrong.
    ///
    /// Never `0`: a `Demand::Next` hint of `0` means "no particular
    /// preference" rather than "no bytes needed", and this demuxer always
    /// needs at least one more byte to make progress (`feed` drains every
    /// complete tag before returning, so `pending` never already holds one).
    fn bytes_wanted(&self) -> usize {
        let have = self.pending.len();
        if !self.header_seen {
            // The fixed header + PreviousTagSize0 must land before
            // `DataOffset` can even be read.
            let minimum = FLV_HEADER_LEN + PREV_TAG_SIZE_LEN;
            if have < minimum {
                return minimum - have;
            }
            // `DataOffset` (bytes [5:9]) may declare a larger non-standard
            // header. `feed` never trusts a value past `MAX_FLV_HEADER_LEN`:
            // the header is damaged, so the parse below fails and the request
            // falls back to the fixed header instead of the declared length.
            let skip = rtmp_runtime::flv::FlvHeader::parse(&self.pending)
                .map_or(FLV_HEADER_LEN + PREV_TAG_SIZE_LEN, |header| {
                    header.first_tag_offset()
                });
            return skip.saturating_sub(have).max(1);
        }
        if have < TAG_HEADER_LEN {
            return TAG_HEADER_LEN - have;
        }
        // Tag header present: its `DataSize` gives the whole remaining unit —
        // body plus the trailing `PreviousTagSize`. A unit already complete
        // is not consumed until its successor's header arrives (the rule that
        // tells a real tag from one whose declared body runs into the next),
        // so that is what the stage asks for next.
        let total = rtmp_runtime::flv::FlvTagHeader::parse(&self.pending)
            .map_or(TAG_HEADER_LEN, |header| header.total_len());
        if have >= total {
            return total
                .saturating_add(TAG_HEADER_LEN)
                .saturating_sub(have)
                .max(1);
        }
        total.saturating_sub(have).max(1)
    }

    /// Report a complete tag whose payload this demuxer cannot use, and carry
    /// on with the following tags (the batch demuxer's behaviour).
    fn report_tag_damage(
        events: &mut VecDeque<DemuxEvent>,
        offset: u64,
        len: usize,
        kind: DamageKind,
        severity: Severity,
        what: &'static str,
    ) {
        let len = u64::try_from(len).unwrap_or(u64::MAX);
        events.push_back(DemuxEvent::damaged_span(offset, len));
        events.push_back(DemuxEvent::damage(
            Damage::new(kind, severity, what).with_byte_range(ByteRange::new(offset, len)),
        ));
    }

    fn process_tag(
        video: &mut TrackState,
        audio: &mut TrackState,
        next_track_id: &mut TrackId,
        tag_type_byte: TagType,
        timestamp: i64,
        body: &[u8],
        offset: u64,
        tag_len: usize,
        on_metadata: &mut Option<OnMetadata>,
        amf0_limits: Amf0Limits,
        events: &mut VecDeque<DemuxEvent>,
        announced: &mut bool,
    ) -> Result<(), FlvError> {
        match tag_type_byte {
            tag_type::VIDEO => Self::process_video_tag(
                video,
                next_track_id,
                timestamp,
                body,
                offset,
                tag_len,
                events,
                announced,
            ),
            tag_type::AUDIO => Self::process_audio_tag(
                audio,
                next_track_id,
                timestamp,
                body,
                offset,
                tag_len,
                events,
                announced,
            ),
            tag_type::SCRIPT => {
                if on_metadata.is_none() {
                    *on_metadata = OnMetadata::parse_body(body, true, amf0_limits).ok();
                }
                Ok(())
            }
            _ => Ok(()), // unknown tag type — skipped leniently
        }
    }

    fn process_video_tag(
        video: &mut TrackState,
        next_track_id: &mut TrackId,
        timestamp: i64,
        body: &[u8],
        offset: u64,
        tag_len: usize,
        events: &mut VecDeque<DemuxEvent>,
        announced: &mut bool,
    ) -> Result<(), FlvError> {
        // A video info/command frame carries no media unit, whatever its
        // body length: it is not a truncated AVC header.
        if body
            .first()
            .is_some_and(|first| first >> FRAME_TYPE_SHIFT == FRAME_TYPE_VIDEO_INFO)
        {
            return Ok(());
        }
        // A body too short for its packet header is a dropped media unit in
        // the AVC track; any video tag that is not AVC is out of scope.
        let Ok(header) = VideoTagHeader::parse(body) else {
            Self::report_tag_damage(
                events,
                offset,
                tag_len,
                DamageKind::MediaUnitDropped,
                Severity::Degraded,
                "FLV video tag body",
            );
            return Ok(());
        };
        if header.codec_id != CodecId::Avc {
            return Ok(());
        }
        let data = header.data;
        let composition_time = header.composition_time.unwrap_or(0);
        match header.avc_packet_type {
            Some(AvcPacketType::SequenceHeader) if !data.is_empty() => {
                let Ok(mut record) = AVCDecoderConfigurationRecord::parse(data) else {
                    Self::report_tag_damage(
                        events,
                        offset,
                        tag_len,
                        DamageKind::MetadataSkipped,
                        Severity::Informational,
                        "FLV sequence header",
                    );
                    return Ok(());
                };
                if record.require_sps().is_err() {
                    Self::report_tag_damage(
                        events,
                        offset,
                        tag_len,
                        DamageKind::MetadataSkipped,
                        Severity::Informational,
                        "FLV sequence header",
                    );
                    return Ok(());
                }
                let length_size = usize::from(record.length_size_minus_one) + 1;
                // The NALU samples are normalised to 4-byte NAL prefixes below,
                // so the emitted `avcC` must declare that size (r04-W43).
                record.length_size_minus_one = NAL_LENGTH_SIZE_MINUS_ONE;
                let config = AVCConfigurationBox::new(record);
                // A dimension too large for the IR's `u16` is rejected, never
                // truncated (`crate::flv::avc_dimensions`).
                let (width, height) = avc_dimensions(&config)?;
                let codec = CodecConfig::Avc {
                    config,
                    width,
                    height,
                };
                video.nal_length_size = Some(length_size);
                match video.track_id {
                    Some(track_id) => {
                        // A *re-sent* sequence header is routine: OBS, ffmpeg
                        // and every encoder that changes resolution, profile
                        // or level mid-publish sends a fresh one. Ignoring it
                        // left the track labelled with the stale avcC, so the
                        // downstream init segment described the old stream and
                        // players failed to decode. The track keeps its
                        // identity (same `track_id`, so a consumer that
                        // replaces its spec in place keeps its timeline) and
                        // reports the new config.
                        //
                        // Only when the bytes actually differ, though: the same
                        // encoders usually repeat the header on *every*
                        // keyframe, and an unchanged config must not spam a
                        // consumer with init-segment rebuilds.
                        if video.config_bytes != data {
                            video.config_bytes.clear();
                            video.config_bytes.extend_from_slice(data);
                            events.push_back(DemuxEvent::TrackUpdated(TrackSpec::new(
                                track_id,
                                FLV_TIMESCALE,
                                codec,
                            )));
                        }
                    }
                    None => {
                        let track_id = *next_track_id;
                        *next_track_id = crate::ir::following_track_id(track_id)
                            .map_err(|e| FlvError::Codec(crate::Error::FieldOverflow(e)))?;
                        video.track_id = Some(track_id);
                        video.config_bytes.clear();
                        video.config_bytes.extend_from_slice(data);
                        *announced = true;
                        events.push_back(DemuxEvent::TrackAdded(TrackSpec::new(
                            track_id,
                            FLV_TIMESCALE,
                            codec,
                        )));
                    }
                }
            }
            // Dropped (not buffered) if the sequence header hasn't
            // resolved the track yet — see the module `# Ordering
            // assumption` note.
            Some(AvcPacketType::Nalu) => {
                // Absolute dts/pts (media plane step 2c): the FLV tag
                // timestamp is already an absolute wire clock
                // (milliseconds, `FLV_TIMESCALE`); `CompositionTime`
                // (§E.4.3.2) folds directly into `pts`.
                let dts_abs = timestamp;
                let pts_abs = dts_abs + composition_time as i64;
                // The NALU payload's NAL prefixes use the sequence header's
                // `lengthSizeMinusOne` (§E.4.3.1); rewrite them to the crate's
                // 4-byte form so the downstream pipeline reads them right
                // (r04-W43).
                let Ok(data) = normalise_nal_length_size(
                    data,
                    video.nal_length_size.unwrap_or(NAL_LENGTH_SIZE),
                ) else {
                    Self::report_tag_damage(
                        events,
                        offset,
                        tag_len,
                        DamageKind::MediaUnitDropped,
                        Severity::Degraded,
                        "FLV video payload",
                    );
                    return Ok(());
                };
                let sample = Sample {
                    data: match data {
                        alloc::borrow::Cow::Borrowed(tag_bytes) => {
                            bytes::Bytes::copy_from_slice(tag_bytes)
                        }
                        alloc::borrow::Cow::Owned(rewritten) => rewritten.into(),
                    },
                    timing: Some(crate::ir::SampleTiming::timed(dts_abs, pts_abs)),
                    flags: crate::ir::SampleFlags::new(header.frame_type.is_keyframe()),
                    provenance: None,
                    display: None,
                    protection: None,
                    trim: crate::ir::SampleTrim::NONE,
                };
                if let Some(track_id) = video.track_id {
                    video.advance(
                        track_id,
                        sample,
                        SampleTiming::timed(dts_abs, pts_abs),
                        events,
                    )?;
                }
            }
            Some(AvcPacketType::EndOfSequence) => {}
            _ => {}
        }
        Ok(())
    }

    fn process_audio_tag(
        audio: &mut TrackState,
        next_track_id: &mut TrackId,
        timestamp: i64,
        body: &[u8],
        offset: u64,
        tag_len: usize,
        events: &mut VecDeque<DemuxEvent>,
        announced: &mut bool,
    ) -> Result<(), FlvError> {
        // A body too short for its packet header is a dropped media unit in
        // the AAC track; any audio tag that is not AAC is out of scope.
        let Ok(header) = AudioTagHeader::parse(body) else {
            Self::report_tag_damage(
                events,
                offset,
                tag_len,
                DamageKind::MediaUnitDropped,
                Severity::Degraded,
                "FLV audio tag body",
            );
            return Ok(());
        };
        if header.sound_format != SoundFormat::Aac {
            return Ok(());
        }
        let data = header.data;
        match header.aac_packet_type {
            Some(AacPacketType::SequenceHeader) if !data.is_empty() => {
                let Ok(asc) = AudioSpecificConfig::parse(data) else {
                    Self::report_tag_damage(
                        events,
                        offset,
                        tag_len,
                        DamageKind::MetadataSkipped,
                        Severity::Informational,
                        "FLV sequence header",
                    );
                    return Ok(());
                };
                // ISO/IEC 14496-3 Table 1.19: the field is a configuration
                // *index*, not the channel count. In-band (0) and the reserved
                // values yield `AAC_CHANNEL_COUNT_UNKNOWN`, not a fabricated
                // number.
                let channels = broadcast_bitstream::aac_asc::aac_channel_count(&asc);
                let rate = asc_rate_hz(&asc);
                let esds = build_aac_esds(data.to_vec());
                let codec = CodecConfig::Aac {
                    esds,
                    channel_count: channels,
                    sample_rate: rate,
                    sample_size: AUDIO_SAMPLE_SIZE_BITS,
                };
                match audio.track_id {
                    Some(track_id) => {
                        // A re-sent AAC sequence header (the sample rate,
                        // channel count or object type changed mid-publish)
                        // updates the existing track in place — see the
                        // video path above for why this must not be ignored,
                        // and for why an identical re-send emits nothing.
                        if audio.config_bytes != data {
                            audio.config_bytes.clear();
                            audio.config_bytes.extend_from_slice(data);
                            events.push_back(DemuxEvent::TrackUpdated(TrackSpec::new(
                                track_id,
                                FLV_TIMESCALE,
                                codec,
                            )));
                        }
                    }
                    None => {
                        let track_id = *next_track_id;
                        *next_track_id = crate::ir::following_track_id(track_id)
                            .map_err(|e| FlvError::Codec(crate::Error::FieldOverflow(e)))?;
                        audio.track_id = Some(track_id);
                        audio.config_bytes.clear();
                        audio.config_bytes.extend_from_slice(data);
                        *announced = true;
                        events.push_back(DemuxEvent::TrackAdded(TrackSpec::new(
                            track_id,
                            FLV_TIMESCALE,
                            codec,
                        )));
                    }
                }
            }
            // Dropped (not buffered) if the sequence header hasn't resolved
            // the track yet — see the module `# Ordering assumption` note.
            Some(AacPacketType::Raw) => {
                let dts_abs = timestamp;
                let sample = Sample {
                    data: data.to_vec().into(),
                    timing: Some(crate::ir::SampleTiming::timed(dts_abs, dts_abs)),
                    flags: crate::ir::SampleFlags::SYNC,
                    provenance: None,
                    display: None,
                    protection: None,
                    trim: crate::ir::SampleTrim::NONE,
                };
                if let Some(track_id) = audio.track_id {
                    audio.advance(
                        track_id,
                        sample,
                        SampleTiming::timed(dts_abs, dts_abs),
                        events,
                    )?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

/// [`Stage`] adoption (media plane step 2e): delegates straight to the
/// inherent [`feed`](StreamingFlvDemux::feed)/[`poll_event`
/// ](StreamingFlvDemux::poll_event)/[`finish`](StreamingFlvDemux::finish) —
/// which keep working unchanged — so a caller can drive both
/// `StreamingFlvDemux` and [`crate::ts_demux::StreamingTsDemux`] through the
/// exact same generic loop despite the two disagreeing on `feed`'s return
/// type (`Result` vs infallible) before this trait.
impl Stage for StreamingFlvDemux {
    type In<'a> = &'a [u8];
    type Out = DemuxEvent;
    type Error = FlvError;

    /// Fully-qualified inherent calls (`StreamingFlvDemux::feed`, not
    /// `self.feed`): the inherent methods and these trait methods share their
    /// names, and bare method-call syntax picks the inherent one only by
    /// inherent-over-trait precedence. `finish` is the dangerous one — same
    /// name, same arity, and its inherent form returns `()` — so renaming it
    /// would silently retarget `self.finish()` at *this* method: infinite
    /// recursion that still compiles.
    fn feed(&mut self, input: &[u8], _now: Instant) -> Result<(), FlvError> {
        StreamingFlvDemux::feed(self, input)
    }

    fn poll(&mut self) -> Option<Self::Out> {
        self.poll_event()
    }

    fn finish(&mut self) -> Result<(), FlvError> {
        StreamingFlvDemux::finish(self)
    }

    /// The `Demand::Next` hint is the **exact** number of bytes still missing before the
    /// unit [`feed`](StreamingFlvDemux::feed) is currently blocked on can be
    /// consumed: the rest of the FLV header, the rest of a partial tag
    /// header, or the rest of the in-flight tag's body + trailing
    /// `PreviousTagSize` — the same arithmetic `feed`'s loop breaks on.
    ///
    /// It used to be a constant `TAG_HEADER_LEN` (11), even mid-body, so a
    /// driver that sizes its reads by the hint made ~1.5 million `feed`
    /// calls to deliver one 16 MiB tag instead of one.
    ///
    /// `saturated` stays `false`, and that is not a fabrication: `pending`
    /// holds at most one in-flight tag, and a tag's `DataSize` is a 24-bit
    /// field (Adobe FLV v10.1 Annex E), so the buffer is *structurally*
    /// bounded at ~16 MiB — more bytes always make progress, and there is no
    /// state in which this demuxer would rather not be fed. (The pre-header
    /// prefix is capped by `MAX_FLV_HEADER_LEN`; a header declaring more is a
    /// damaged header, reported and abandoned rather than waited for, so no
    /// request derived from it reaches a driver here.)
    fn demand(&self) -> Demand {
        Demand::Next {
            hint: self.bytes_wanted(),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn timestamp_unroll_resolves_the_half_range_tie_forward() {
        let half: u32 = 1 << 31;
        let mut unroll = super::TimestampUnroll::default();
        assert_eq!(unroll.unroll(0), 0);
        assert_eq!(unroll.unroll(half), i64::from(half));
        let mut unroll = super::TimestampUnroll::default();
        unroll.unroll(0);
        assert_eq!(unroll.unroll(half - 1), i64::from(half) - 1);
        let mut unroll = super::TimestampUnroll::default();
        unroll.unroll(0);
        assert_eq!(unroll.unroll(half + 1), i64::from(half) + 1 - (1 << 32));
    }

    use super::*;

    const TEST_AMF0_LIMITS: Amf0Limits = Amf0Limits::for_profile(broadcast_core::Profile::Headend)
        .with_max_depth(32)
        .with_max_values(4096);
    const TEST_FLV_LIMITS: FlvDemuxLimits =
        FlvDemuxLimits::for_profile(broadcast_core::Profile::Headend)
            .with_amf0(TEST_AMF0_LIMITS)
            .with_max_resync_bytes(NonZeroUsize::MAX);
    use alloc::vec;
    use broadcast_core::Serialize;
    use bytes::Bytes;

    // --- Synthetic FLV fixture builder (small + deterministic) --------------
    //
    // A tiny hand-built AVC-only FLV: header, one AVC sequence-header tag
    // (a minimal but structurally valid AVCDecoderConfigurationRecord: no
    // SPS/PPS, which `AVCDecoderConfigurationRecord::parse` accepts), then N
    // NALU tags at deterministic timestamps.

    /// A minimal but structurally valid `AVCDecoderConfigurationRecord`
    /// (§5.2.4.1, avcC): Baseline profile (not a "high profile", so no
    /// extension bytes are required), exactly one (garbage-content, but
    /// length-correct) SPS NAL and zero PPS — enough for
    /// `AVCDecoderConfigurationRecord::parse` to accept, and for
    /// `sps[0]` to be a valid index (this module's tag-boundary tests are
    /// not exercising real SPS decode, just tag framing; `decode_avc_sps`
    /// fails gracefully on the garbage SPS content and falls back to
    /// `(0, 0)` dimensions rather than panicking).
    fn minimal_avcc_bytes() -> Vec<u8> {
        let sps_nal: [u8; 6] = [0x67, 0x42, 0x00, 0x1F, 0x00, 0x00];
        let mut out = vec![
            0x01, // configurationVersion
            0x42, // AVCProfileIndication (Baseline)
            0x00, // profile_compatibility
            0x1F, // AVCLevelIndication
            0xFF, // reserved(6)+lengthSizeMinusOne(2) = 3 (valid)
            0xE1, // reserved(3)+numOfSequenceParameterSets(5) = 1
        ];
        out.extend_from_slice(&(sps_nal.len() as u16).to_be_bytes());
        out.extend_from_slice(&sps_nal);
        out.push(0x00); // numOfPictureParameterSets = 0
        out
    }

    /// `CodecID` 7, AVC (§E.4.3): the fixtures' video tags.
    fn codec_id_avc() -> u8 {
        CodecId::Avc.to_code()
    }

    /// `AVCPacketType` values as the shared codec names them (§E.4.3.2).
    mod avc_packet_type {
        use rtmp_runtime::flv::AvcPacketType;

        /// AVC sequence header.
        pub fn sequence_header() -> u8 {
            AvcPacketType::SequenceHeader.to_code()
        }
        /// One or more length-prefixed NAL units.
        pub fn nalu() -> u8 {
            AvcPacketType::Nalu.to_code()
        }
    }

    /// `AACPacketType` values as the shared codec names them (§E.4.2.2).
    mod aac_packet_type {
        use rtmp_runtime::flv::AacPacketType;

        /// AAC sequence header.
        pub fn sequence_header() -> u8 {
            AacPacketType::SequenceHeader.to_code()
        }
        /// One raw AAC access unit.
        pub fn raw() -> u8 {
            AacPacketType::Raw.to_code()
        }
    }

    fn write_tag(out: &mut Vec<u8>, tag_type: TagType, timestamp: u32, body: &[u8]) {
        let tag = rtmp_runtime::flv::FlvTag::new(tag_type, timestamp, body);
        out.extend_from_slice(&tag.try_to_bytes().expect("tag framing"));
    }

    fn flv_header() -> Vec<u8> {
        header_with_data_offset(FLV_HEADER_LEN as u32)
    }

    /// An FLV header with an explicit (possibly non-conformant) `DataOffset`,
    /// with its trailing `PreviousTagSize0` always zero.
    fn header_with_data_offset(data_offset: u32) -> Vec<u8> {
        let extra_len = usize::try_from(data_offset)
            .unwrap_or(0)
            .saturating_sub(FLV_HEADER_LEN);
        let extra = vec![0u8; extra_len];
        let mut header = rtmp_runtime::flv::FlvHeader::new(false, true);
        header.extra = &extra;
        let mut bytes = header.try_to_bytes().expect("header framing");
        bytes[5..FLV_HEADER_LEN].copy_from_slice(&data_offset.to_be_bytes());
        bytes
    }

    /// The nine fixed header bytes declaring `data_offset`, carrying none of
    /// the bytes it names: the shape a hostile peer sends. Never allocates the
    /// declared length.
    fn header_declaring(data_offset: u32) -> Vec<u8> {
        let header = rtmp_runtime::flv::FlvHeader::new(false, true);
        let mut bytes = header.try_to_bytes().expect("header framing");
        bytes.truncate(FLV_HEADER_LEN);
        bytes[5..FLV_HEADER_LEN].copy_from_slice(&data_offset.to_be_bytes());
        bytes
    }

    /// Feed `input` then drain every event newly queued by it via
    /// `poll_event` — the uniform pull-loop shape a real caller (e.g. an
    /// RTMP `RtmpSource`) drives both `StreamingFlvDemux` and
    /// `StreamingTsDemux` with.
    fn feed_and_drain(
        demux: &mut StreamingFlvDemux,
        input: &[u8],
    ) -> Result<Vec<DemuxEvent>, FlvError> {
        demux.feed(input)?;
        let mut events = Vec::new();
        while let Some(ev) = demux.poll_event() {
            events.push(ev);
        }
        Ok(events)
    }

    /// `finish` then drain the trailing events it queued.
    fn finish_and_drain(demux: &mut StreamingFlvDemux) -> Vec<DemuxEvent> {
        demux.finish().expect("the fixture is complete");
        let mut events = Vec::new();
        while let Some(ev) = demux.poll_event() {
            events.push(ev);
        }
        events
    }

    /// Build a synthetic FLV: header + one AVC sequence-header tag + `n`
    /// AVC NALU tags at timestamps `0, step, 2*step, ...`.
    fn synthetic_avc_flv(n: u32, step: u32) -> Vec<u8> {
        let mut out = flv_header();
        // Sequence header tag.
        let mut seq_body = vec![
            (1u8 << 4) | codec_id_avc(),
            avc_packet_type::sequence_header(),
        ];
        seq_body.extend_from_slice(&[0, 0, 0]); // CompositionTime = 0
        seq_body.extend_from_slice(&minimal_avcc_bytes());
        write_tag(&mut out, tag_type::VIDEO, 0, &seq_body);
        // NALU tags: a distinct 1-byte NAL per tag, prefixed with the 4-byte
        // NAL length `minimal_avcc_bytes` declares — a well-formed access unit,
        // so the demuxer's framing validation accepts it.
        for i in 0..n {
            let ts = i * step;
            let mut body = vec![(1u8 << 4) | codec_id_avc(), avc_packet_type::nalu()];
            body.extend_from_slice(&[0, 0, 0]); // CompositionTime = 0
            body.extend_from_slice(&1u32.to_be_bytes()); // NAL length = 1
            body.push(i as u8); // the 1-byte NAL, tags the sample
            write_tag(&mut out, tag_type::VIDEO, ts, &body);
        }
        out
    }

    /// An `avcC` body declaring a 2-byte NAL length prefix
    /// (`lengthSizeMinusOne = 1`, ISO/IEC 14496-15:2017 §5.3.3.1.3) — legal but
    /// not what this crate's pipeline assumes.
    fn avcc_bytes_length_size_2() -> Vec<u8> {
        let sps_nal: [u8; 6] = [0x67, 0x42, 0x00, 0x1F, 0x00, 0x00];
        let mut out = vec![
            0x01, // configurationVersion
            0x42, // AVCProfileIndication (Baseline)
            0x00, // profile_compatibility
            0x1F, // AVCLevelIndication
            0xFD, // reserved(6)+lengthSizeMinusOne(2) = 1 → 2-byte lengths
            0xE1, // reserved(3)+numOfSequenceParameterSets(5) = 1
        ];
        out.extend_from_slice(&(sps_nal.len() as u16).to_be_bytes());
        out.extend_from_slice(&sps_nal);
        out.push(0x00); // numOfPictureParameterSets = 0
        out
    }

    /// Build a synthetic FLV whose `avcC` declares 2-byte NAL lengths and whose
    /// NALU tags carry 2-byte-length-prefixed NALs, then assert the emitted
    /// samples are 4-byte-length-prefixed (r04-W43). Without the normalisation
    /// the sample bytes are passed through verbatim and every downstream
    /// reader sees garbage lengths.
    #[test]
    fn two_byte_nal_lengths_are_normalised_to_four() {
        let mut out = flv_header();
        let mut seq_body = vec![
            (1u8 << 4) | codec_id_avc(),
            avc_packet_type::sequence_header(),
        ];
        seq_body.extend_from_slice(&[0, 0, 0]);
        seq_body.extend_from_slice(&avcc_bytes_length_size_2());
        write_tag(&mut out, tag_type::VIDEO, 0, &seq_body);
        // One NALU tag carrying two 2-byte-length-prefixed NALs.
        let mut body = vec![(1u8 << 4) | codec_id_avc(), avc_packet_type::nalu()];
        body.extend_from_slice(&[0, 0, 0]); // CompositionTime = 0
        body.extend_from_slice(&[0x00, 0x03, 0xAA, 0xBB, 0xCC]); // NAL: len 3
        body.extend_from_slice(&[0x00, 0x02, 0xDD, 0xEE]); // NAL: len 2
        write_tag(&mut out, tag_type::VIDEO, 0, &body);

        let mut demux = StreamingFlvDemux::new(TEST_FLV_LIMITS);
        let mut events = feed_and_drain(&mut demux, &out).unwrap();
        events.extend(finish_and_drain(&mut demux));

        let samples = video_samples(&events);
        assert_eq!(samples.len(), 1, "one NALU tag -> one sample");
        assert_eq!(
            samples[0].1.as_ref(),
            [
                0x00, 0x00, 0x00, 0x03, 0xAA, 0xBB, 0xCC, // NAL 1, now 4-byte prefix
                0x00, 0x00, 0x00, 0x02, 0xDD, 0xEE, // NAL 2
            ],
            "2-byte NAL lengths must be rewritten to 4-byte"
        );
        // The emitted config must declare the same 4-byte size as the samples.
        let config = events
            .iter()
            .find_map(|e| match e {
                DemuxEvent::TrackAdded(spec) => Some(spec.config.clone()),
                _ => None,
            })
            .expect("a TrackAdded event");
        let CodecConfig::Avc { config, .. } = config else {
            panic!("expected CodecConfig::Avc");
        };
        assert_eq!(
            config.config.length_size_minus_one, NAL_LENGTH_SIZE_MINUS_ONE,
            "the emitted avcC must declare the 4-byte length size"
        );
    }

    /// A hostile NALU tag that declares a 2-byte length running past the tag
    /// body is an `Err`, never a panic or a corrupt sample.
    #[test]
    fn two_byte_nal_length_past_tag_is_error_not_panic() {
        let mut out = flv_header();
        let mut seq_body = vec![
            (1u8 << 4) | codec_id_avc(),
            avc_packet_type::sequence_header(),
        ];
        seq_body.extend_from_slice(&[0, 0, 0]);
        seq_body.extend_from_slice(&avcc_bytes_length_size_2());
        write_tag(&mut out, tag_type::VIDEO, 0, &seq_body);
        let mut body = vec![(1u8 << 4) | codec_id_avc(), avc_packet_type::nalu()];
        body.extend_from_slice(&[0, 0, 0]);
        body.extend_from_slice(&[0xFF, 0xFF, 0xAA]); // length 65535, 1 byte present
        write_tag(&mut out, tag_type::VIDEO, 0, &body);
        write_tag(&mut out, tag_type::SCRIPT, 1, &[0, 0, 0, 0]);

        let mut demux = StreamingFlvDemux::new(TEST_FLV_LIMITS);
        let events = feed_and_drain(&mut demux, &out)
            .expect("a NAL length past the tag is damage, not a fatal error");
        assert!(
            events
                .iter()
                .any(|ev| matches!(ev, DemuxEvent::DamagedSpan { .. })),
            "the overrunning NAL length is reported: {events:?}"
        );
    }

    /// Collect every `Sample` for the (single) video track across all
    /// events, in emission order.
    fn video_samples(events: &[DemuxEvent]) -> Vec<(Option<u32>, Bytes)> {
        events
            .iter()
            .filter_map(|e| match e {
                DemuxEvent::Sample { sample, .. } => Some((
                    sample.timing.and_then(|t| t.duration()),
                    sample.data.clone(),
                )),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn whole_buffer_one_feed_call_matches_one_shot_shape() {
        let flv = synthetic_avc_flv(4, 100);
        let mut demux = StreamingFlvDemux::new(TEST_FLV_LIMITS);
        let mut events = feed_and_drain(&mut demux, &flv).unwrap();
        events.extend(finish_and_drain(&mut demux));

        let added = events
            .iter()
            .filter(|e| matches!(e, DemuxEvent::TrackAdded(_)))
            .count();
        assert_eq!(added, 1, "exactly one TrackAdded (video only)");

        let samples = video_samples(&events);
        assert_eq!(samples.len(), 4, "4 NALU tags -> 4 samples");
        // Forward-delta durations: 100,100,100, then repeat 100 for the last.
        assert_eq!(
            samples.iter().map(|(d, _)| *d).collect::<Vec<_>>(),
            vec![Some(100), Some(100), Some(100), Some(100)]
        );
        // Payload preserved in order: byte 4 is the NAL the helper tags the
        // sample with (bytes 0..4 are its 4-byte NAL length prefix).
        assert_eq!(
            samples.iter().map(|(_, b)| b[4]).collect::<Vec<_>>(),
            vec![0, 1, 2, 3]
        );
    }

    #[test]
    fn chunked_feed_matches_whole_buffer_feed() {
        let flv = synthetic_avc_flv(6, 33);

        let mut whole = StreamingFlvDemux::new(TEST_FLV_LIMITS);
        let mut whole_events = feed_and_drain(&mut whole, &flv).unwrap();
        whole_events.extend(finish_and_drain(&mut whole));
        let whole_samples = video_samples(&whole_events);

        // Feed in arbitrary small chunks that don't align to tag boundaries.
        let mut chunked = StreamingFlvDemux::new(TEST_FLV_LIMITS);
        let mut chunked_events = Vec::new();
        for chunk in flv.chunks(7) {
            chunked_events.extend(feed_and_drain(&mut chunked, chunk).unwrap());
        }
        chunked_events.extend(finish_and_drain(&mut chunked));
        let chunked_samples = video_samples(&chunked_events);

        assert_eq!(
            whole_samples, chunked_samples,
            "7-byte chunking must reproduce the whole-buffer result exactly"
        );
    }

    #[test]
    fn byte_at_a_time_feed_matches_whole_buffer_feed() {
        let flv = synthetic_avc_flv(5, 40);

        let mut whole = StreamingFlvDemux::new(TEST_FLV_LIMITS);
        let mut whole_events = feed_and_drain(&mut whole, &flv).unwrap();
        whole_events.extend(finish_and_drain(&mut whole));
        let whole_samples = video_samples(&whole_events);

        let mut byte_demux = StreamingFlvDemux::new(TEST_FLV_LIMITS);
        let mut byte_events = Vec::new();
        for b in &flv {
            byte_events.extend(feed_and_drain(&mut byte_demux, core::slice::from_ref(b)).unwrap());
        }
        byte_events.extend(finish_and_drain(&mut byte_demux));
        let byte_samples = video_samples(&byte_events);

        assert_eq!(
            whole_samples, byte_samples,
            "byte-at-a-time feed must reproduce the whole-buffer result exactly"
        );
    }

    #[test]
    fn pending_buffer_stays_bounded_at_tag_boundaries() {
        // A generously large synthetic stream; if `pending` retained every
        // fed byte instead of draining completed tags, this would fail.
        let flv = synthetic_avc_flv(200, 10);
        let mut demux = StreamingFlvDemux::new(TEST_FLV_LIMITS);

        // Feed everything except the final tag's bytes, so we land exactly
        // on a tag boundary (no partial tag outstanding).
        let last_tag_len = TAG_HEADER_LEN + 2 + 3 + 4 + 1 + PREV_TAG_SIZE_LEN; // NALU tag shape
        let split = flv.len() - last_tag_len;
        demux.feed(&flv[..split]).unwrap();

        // At a clean tag boundary, nothing partial should remain buffered.
        assert_eq!(
            demux.pending.len(),
            0,
            "pending must be empty at a clean tag boundary, not accumulate the whole stream"
        );

        // Now feed one byte of the final tag: pending must hold only that
        // one byte, never the whole stream so far.
        demux.feed(&flv[split..split + 1]).unwrap();
        assert_eq!(
            demux.pending.len(),
            1,
            "pending must hold only the in-progress partial tag"
        );
        assert!(
            demux.pending.len() < last_tag_len,
            "pending must never grow to hold a whole stream's worth of tags"
        );
    }

    #[test]
    fn bad_signature_is_an_error_not_a_panic() {
        let mut bad = flv_header();
        bad[0] = b'X'; // corrupt the "FLV" signature
        let mut demux = StreamingFlvDemux::strict(TEST_FLV_LIMITS);
        let err = demux.feed(&bad).unwrap_err();
        assert!(matches!(err, FlvError::BadSignature(_)));
    }

    #[test]
    fn truncated_header_waits_without_erroring_or_panicking() {
        let flv = synthetic_avc_flv(2, 10);
        let mut demux = StreamingFlvDemux::new(TEST_FLV_LIMITS);
        // Fewer bytes than the header needs: must not error, must not panic.
        demux.feed(&flv[..5]).unwrap();
        assert!(demux.poll_event().is_none());
    }

    #[test]
    fn a_truncated_avc_tag_body_is_damage_not_a_silent_drop() {
        let mut out = flv_header();
        let mut seq_body = vec![
            (1u8 << 4) | codec_id_avc(),
            avc_packet_type::sequence_header(),
        ];
        seq_body.extend_from_slice(&[0, 0, 0]);
        seq_body.extend_from_slice(&minimal_avcc_bytes());
        write_tag(&mut out, tag_type::VIDEO, 0, &seq_body);
        let short_body = [(1u8 << 4) | codec_id_avc(), avc_packet_type::nalu()];
        write_tag(&mut out, tag_type::VIDEO, 1, &short_body);
        let body_at = out
            .windows(short_body.len())
            .position(|w| w == short_body)
            .expect("the truncated body is in the FLV");
        let tag_offset = (body_at - TAG_HEADER_LEN) as u64;

        let mut demux = StreamingFlvDemux::new(TEST_FLV_LIMITS);
        let events = feed_and_drain(&mut demux, &out).expect("a short body is not fatal");
        assert!(
            events.iter().any(|ev| matches!(
                ev,
                DemuxEvent::Damage(damage)
                    if damage.kind() == DamageKind::MediaUnitDropped
                        && damage.location().byte_range().is_some_and(|r| r.offset() == tag_offset)
            )),
            "the truncated AVC tag must be reported at its offset: {events:?}"
        );
    }

    #[test]
    fn corrupt_sequence_header_is_a_codec_error_not_a_panic() {
        let mut out = flv_header();
        // AVCPacketType=0 (sequence header) with a single garbage byte body
        // that is not a valid AVCDecoderConfigurationRecord (needs >= 6
        // bytes; configurationVersion must be 1).
        let mut seq_body = vec![
            (1u8 << 4) | codec_id_avc(),
            avc_packet_type::sequence_header(),
        ];
        seq_body.extend_from_slice(&[0, 0, 0]); // CompositionTime
        seq_body.push(0xFF); // garbage avcC byte — too short to parse
        write_tag(&mut out, tag_type::VIDEO, 0, &seq_body);
        write_tag(&mut out, tag_type::SCRIPT, 1, &[0, 0, 0, 0]);

        let mut demux = StreamingFlvDemux::new(TEST_FLV_LIMITS);
        let events = feed_and_drain(&mut demux, &out).expect("a corrupt avcC is damage");
        assert!(
            events
                .iter()
                .any(|ev| matches!(ev, DemuxEvent::DamagedSpan { .. })),
            "the corrupt sequence header is reported: {events:?}"
        );
    }

    /// A structurally valid-but-hostile `AVCDecoderConfigurationRecord`
    /// declaring **0 SPS** (`numOfSequenceParameterSets = 0`).
    fn zero_sps_avcc_bytes() -> Vec<u8> {
        vec![
            0x01, // configurationVersion
            0x42, // AVCProfileIndication (Baseline)
            0x00, // profile_compatibility
            0x1F, // AVCLevelIndication
            0xFF, // reserved(6)+lengthSizeMinusOne(2) = 3
            0xE0, // reserved(3)+numOfSequenceParameterSets(5) = 0
            0x00, // numOfPictureParameterSets = 0
        ]
    }

    #[test]
    fn zero_sps_avcc_is_an_error_not_a_panic() {
        // #738 T11a review (Critical): a malicious RTMP publisher's sequence
        // header declaring 0 SPS must error `feed`, not panic at
        // `config.sps[0]`; `AVCDecoderConfigurationRecord::parse` accepts 0 SPS
        // (ISO/IEC 14496-15:2017 §5.3.3.1.1), so the FLV path enforces it with
        // `require_sps`; this proves it surfaces as a clean `Err`, with no
        // index-panic reachable through `feed`.
        let mut out = flv_header();
        let mut seq_body = vec![
            (1u8 << 4) | codec_id_avc(),
            avc_packet_type::sequence_header(),
        ];
        seq_body.extend_from_slice(&[0, 0, 0]); // CompositionTime = 0
        seq_body.extend_from_slice(&zero_sps_avcc_bytes());
        write_tag(&mut out, tag_type::VIDEO, 0, &seq_body);
        write_tag(&mut out, tag_type::SCRIPT, 1, &[0, 0, 0, 0]);

        let mut demux = StreamingFlvDemux::new(TEST_FLV_LIMITS);
        let events = feed_and_drain(&mut demux, &out).expect("a 0-SPS avcC is damage");
        assert!(
            events
                .iter()
                .any(|ev| matches!(ev, DemuxEvent::DamagedSpan { .. })),
            "the 0-SPS avcC is reported, never indexed: {events:?}"
        );
    }

    #[test]
    fn absurd_data_offset_is_rejected_immediately_buffer_stays_small() {
        // #738 T11a review (Important): a malicious `DataOffset` (here
        // claiming a ~4 GiB header) must be rejected the moment enough
        // bytes have arrived to read it, not silently buffered while `feed`
        // waits forever for a "header" that will never complete — the
        // remote-OOM/DoS this guards against. `strict` keeps that contract;
        // the default reports the header as damage instead (see the
        // reported-and-recovered test below).
        let mut header = header_declaring(0xFFFF_FFFF);
        header.extend_from_slice(&[0, 0, 0, 0]); // "and a little data" per the brief
        let fed_len = header.len();
        assert_eq!(fed_len, FLV_HEADER_LEN + PREV_TAG_SIZE_LEN);

        let mut demux = StreamingFlvDemux::strict(TEST_FLV_LIMITS);
        let err = demux.feed(&header).unwrap_err();
        assert!(
            matches!(
                err,
                FlvError::HeaderTooLarge { declared, max }
                    if declared == 0xFFFF_FFFF && max == MAX_FLV_HEADER_LEN
            ),
            "expected HeaderTooLarge, got {err:?}"
        );
        assert_eq!(
            demux.pending.len(),
            fed_len,
            "pending must hold only what was actually fed ({fed_len} bytes) — the demux \
             must not attempt to wait for the malicious DataOffset's implied ~4 GiB header"
        );
    }

    /// The tolerant contract for the same header: the declared offset is never
    /// waited for, the fixed header is reported as damage, and a tag chain
    /// that follows it plays.
    #[test]
    fn absurd_data_offset_is_reported_and_the_following_tag_plays() {
        let mut out = header_declaring(0xFFFF_FFFF);
        write_tag(&mut out, tag_type::SCRIPT, 0, &[0, 0, 0, 0]);

        let mut demux = StreamingFlvDemux::new(TEST_FLV_LIMITS);
        let events = feed_and_drain(&mut demux, &out).expect("a damaged header is not fatal");
        assert!(
            events.iter().any(|ev| matches!(
                ev,
                DemuxEvent::Damage(damage)
                    if damage.kind() == DamageKind::Resynchronised
                        && damage.location().byte_range().map(|range| range.offset())
                            == Some(0)
            )),
            "the damaged header must be reported: {events:?}"
        );
        assert!(demux.tags_seen, "the tag after the damaged header plays");
        assert_eq!(
            demux.pending.len(),
            0,
            "nothing is retained: work was bounded by the bytes fed"
        );
    }

    /// A caller-supplied resync window bounds the search behind a damaged
    /// header: a tag past the window is found by a later feed, not scanned for
    /// in this one.
    #[test]
    fn a_resync_window_bounds_the_search_behind_a_damaged_header() {
        let mut out = header_declaring(0xFFFF_FFFF);
        out.extend_from_slice(&[0xAAu8; 32]);
        let window = out.len();
        write_tag(&mut out, tag_type::SCRIPT, 0, &[0, 0, 0, 0]);
        write_tag(&mut out, tag_type::SCRIPT, 0, &[0, 0, 0, 0]);

        let mut demux = StreamingFlvDemux::new(
            FlvDemuxLimits::for_profile(broadcast_core::Profile::Headend)
                .with_amf0(TEST_AMF0_LIMITS)
                .with_max_resync_bytes(NonZeroUsize::new(window).expect("a non-zero window")),
        );
        let events = feed_and_drain(&mut demux, &out[..window]).expect("a damaged header");
        assert!(
            events.iter().any(|ev| matches!(ev, DemuxEvent::Damage(_))),
            "the damaged header must be reported: {events:?}"
        );
        assert_eq!(
            demux.pending.len(),
            window - FLV_HEADER_LEN,
            "the walk examined only the window and retained only what followed the header"
        );
        assert!(!demux.tags_seen, "the tag is past the window");

        feed_and_drain(&mut demux, &out[window..]).expect("a later feed finds the tags");
        assert!(demux.tags_seen, "the tags after the window play");
        assert_eq!(demux.pending.len(), 0);
    }

    /// The recovery scan looks at no more than the caller's window: the same
    /// bytes hold a tag chain when the window covers it and none when the
    /// window ends before it.
    #[test]
    fn the_header_rescue_scan_stops_at_the_callers_window() {
        let mut out = header_declaring(0xFFFF_FFFF);
        out.extend_from_slice(&[0xAAu8; 32]);
        let tag_at = out.len();
        write_tag(&mut out, tag_type::SCRIPT, 0, &[0, 0, 0, 0]);
        write_tag(&mut out, tag_type::SCRIPT, 0, &[0, 0, 0, 0]);

        let covering = NonZeroUsize::new(out.len()).expect("a non-zero window");
        assert_eq!(
            StreamingFlvDemux::first_tag(&out, true, covering),
            Some(tag_at)
        );
        let short = NonZeroUsize::new(tag_at).expect("a non-zero window");
        assert_eq!(StreamingFlvDemux::first_tag(&out, true, short), None);
    }

    /// A tag header declaring the largest 24-bit body may not make the demuxer
    /// buffer anything beyond the bytes supplied while it waits.
    #[test]
    fn a_tag_declaring_a_huge_body_retains_only_the_bytes_supplied() {
        let mut out = flv_header();
        let tag = rtmp_runtime::flv::FlvTag::new(tag_type::SCRIPT, 0, &[]);
        let mut header = tag.try_to_bytes().expect("tag framing");
        header.truncate(TAG_HEADER_LEN);
        header[1..4].copy_from_slice(&[0xFF, 0xFF, 0xFF]); // DataSize = 0xFFFFFF
        out.extend_from_slice(&header);
        assert_eq!(
            out.len(),
            FLV_HEADER_LEN + PREV_TAG_SIZE_LEN + TAG_HEADER_LEN
        );

        let mut demux = StreamingFlvDemux::new(TEST_FLV_LIMITS);
        demux.feed(&out).expect("a declared body is not an error");
        assert_eq!(
            demux.pending.len(),
            TAG_HEADER_LEN,
            "pending holds exactly the {TAG_HEADER_LEN} tag-header bytes fed, never the \
             declared body"
        );
    }

    #[test]
    fn unknown_tag_type_is_skipped_leniently() {
        let mut out = flv_header();
        // An unrecognised tag type (not 8/9/18) with an arbitrary body.
        write_tag(&mut out, TagType::Reserved(0xAA), 0, &[1, 2, 3]);
        let mut demux = StreamingFlvDemux::new(TEST_FLV_LIMITS);
        demux.feed(&out).unwrap();
        assert!(
            demux.poll_event().is_none(),
            "unknown tag types must be skipped, not error"
        );
    }

    #[test]
    fn timestamps_past_2_pow_32_ms_keep_stepping_forward() {
        let mut out = flv_header();
        let mut seq_body = vec![
            (1u8 << 4) | codec_id_avc(),
            avc_packet_type::sequence_header(),
        ];
        seq_body.extend_from_slice(&[0, 0, 0]);
        seq_body.extend_from_slice(&minimal_avcc_bytes());
        let start = u32::MAX - 31;
        write_tag(&mut out, tag_type::VIDEO, start, &seq_body);
        for i in 0..3u32 {
            let mut body = vec![(1u8 << 4) | codec_id_avc(), avc_packet_type::nalu()];
            body.extend_from_slice(&[0, 0, 0]);
            body.extend_from_slice(&1u32.to_be_bytes());
            body.push(i as u8);
            write_tag(&mut out, tag_type::VIDEO, start.wrapping_add(i * 40), &body);
        }
        let mut demux = StreamingFlvDemux::new(TEST_FLV_LIMITS);
        let mut events = feed_and_drain(&mut demux, &out).unwrap();
        events.extend(finish_and_drain(&mut demux));
        let stamps: Vec<(Option<i64>, Option<u32>)> = events
            .iter()
            .filter_map(|e| match e {
                DemuxEvent::Sample { sample, .. } => Some((
                    sample.timing.and_then(|t| t.dts()),
                    sample.timing.and_then(|t| t.duration()),
                )),
                _ => None,
            })
            .collect();
        let start = i64::from(start);
        assert_eq!(
            stamps,
            vec![
                (Some(start), Some(40)),
                (Some(start + 40), Some(40)),
                (Some(start + 80), Some(40)),
            ]
        );
    }

    #[test]
    fn header_is_only_consumed_once() {
        // Feed the header a single byte at a time, then the rest of a
        // 2-sample stream in one go. If header parsing re-ran on every
        // `feed` call instead of latching `header_seen`, this would
        // mis-parse the first tag's bytes as another header attempt.
        let flv = synthetic_avc_flv(2, 25);
        let mut demux = StreamingFlvDemux::new(TEST_FLV_LIMITS);
        let mut events = Vec::new();
        for b in &flv[..FLV_HEADER_LEN + PREV_TAG_SIZE_LEN] {
            events.extend(feed_and_drain(&mut demux, core::slice::from_ref(b)).unwrap());
        }
        events.extend(
            feed_and_drain(&mut demux, &flv[FLV_HEADER_LEN + PREV_TAG_SIZE_LEN..]).unwrap(),
        );
        events.extend(finish_and_drain(&mut demux));

        let samples = video_samples(&events);
        assert_eq!(samples.len(), 2);
        assert_eq!(samples[0].1[4], 0); // byte 4 = the NAL (0..4 is its length)
        assert_eq!(samples[1].1[4], 1);
    }

    /// r04-W14, behaviourally: over a whole file the bytes `feed` memmoves out
    /// of `pending` stay **linear** in the input. Draining once per tag instead
    /// of once per `feed` moves the entire remainder every time, so a
    /// ~500 KB file of ~3 300 tags moves ~860 MB (measured: see the assertion
    /// for the real bound) — quadratic, and the reason an 8 MiB chunk of small
    /// audio tags moved ~80 GB.
    #[test]
    fn feed_moves_a_linear_number_of_bytes_over_a_whole_file() {
        // One big file, many small tags.
        // ~20 bytes of tag framing per 1-byte payload.
        let flv = synthetic_avc_flv(6_000, 25);
        assert!(flv.len() > 100_000, "fixture is over 100 KB");

        // (a) Everything in one `feed` call.
        let mut demux = StreamingFlvDemux::new(TEST_FLV_LIMITS);
        demux.feed(&flv).unwrap();
        while demux.poll_event().is_some() {}
        let one_shot = demux.bytes_moved;
        // Bites: draining per tag moves ~O(tags × len) ≈ 10^9 bytes here; the
        // single-drain form moves the (empty) remainder once.
        assert!(
            one_shot <= 2 * flv.len(),
            "one feed moved {one_shot} bytes for a {}-byte file",
            flv.len()
        );

        // (b) One byte at a time — the same linear bound must hold.
        let mut demux = StreamingFlvDemux::new(TEST_FLV_LIMITS);
        for b in &flv {
            demux.feed(core::slice::from_ref(b)).unwrap();
            while demux.poll_event().is_some() {}
        }
        demux.finish().expect("the fixture is complete");
        while demux.poll_event().is_some() {}
        let byte_at_a_time = demux.bytes_moved;
        // One byte per call means `pending` never holds more than the tag in
        // flight, so each call moves at most `MAX_TAG_LEN` bytes and the total
        // is O(len × MAX_TAG_LEN) — still linear in the input, and *not* the
        // O(tags × len) of the per-tag drain. Bites: the old form moved the
        // whole remainder per tag *per call*, ~10^9 bytes here.
        const MAX_TAG_LEN: usize = TAG_HEADER_LEN + (1 << 24) + PREV_TAG_SIZE_LEN;
        let bound = flv.len().saturating_mul(MAX_TAG_LEN);
        assert!(
            byte_at_a_time <= bound,
            "byte-at-a-time feeding moved {byte_at_a_time} bytes for a {}-byte file",
            flv.len()
        );
        // ...and in practice it is a small constant multiple of the input.
        assert!(
            byte_at_a_time <= 32 * flv.len(),
            "byte-at-a-time feeding moved {byte_at_a_time} bytes for a {}-byte file",
            flv.len()
        );
    }

    /// The same property at a size where the old quadratic form is not merely
    /// over the bound but absurd: 64 KiB of one-byte tags (one `feed` call)
    /// must move O(n), not O(n²).
    #[test]
    fn feed_bytes_moved_is_not_quadratic_in_the_tag_count() {
        let flv = synthetic_avc_flv(4_000, 1);
        let mut demux = StreamingFlvDemux::new(TEST_FLV_LIMITS);
        demux.feed(&flv).unwrap();
        while demux.poll_event().is_some() {}
        let moved = demux.bytes_moved;
        // Reintroducing a per-tag `drain(0..total)` inside `consume` moves
        // ~sum(remainder) ≈ 4 000 × (flv.len()/2) ≈ 10^8 bytes here.
        assert!(
            moved <= 2 * flv.len(),
            "moved {moved} bytes for a {}-byte file ({} tags)",
            flv.len(),
            4_000
        );
    }

    /// The truncation-safety property the single-drain rewrite must keep: a
    /// tag split across many `feed` calls is still reassembled, and the buffer
    /// holds at most the one in-progress tag (never the whole stream).
    #[test]
    fn split_tags_still_reassemble_after_the_single_drain_rewrite() {
        let flv = synthetic_avc_flv(30, 25);
        let mut demux = StreamingFlvDemux::new(TEST_FLV_LIMITS);
        let mut events = Vec::new();
        let mut peak_pending = 0usize;
        for chunk in flv.chunks(7) {
            demux.feed(chunk).unwrap();
            peak_pending = peak_pending.max(demux.pending.len());
            while let Some(ev) = demux.poll_event() {
                events.push(ev);
            }
        }
        demux.finish().expect("the fixture is complete");
        while let Some(ev) = demux.poll_event() {
            events.push(ev);
        }
        assert_eq!(video_samples(&events).len(), 30, "every sample survived");
        // One in-progress tag plus one 7-byte chunk, so well under the file.
        assert!(
            peak_pending < flv.len() / 4,
            "pending stayed at one in-progress tag (peak {peak_pending}, file {})",
            flv.len()
        );
    }
    #[test]
    fn bad_previous_tag_size_is_a_typed_error_and_stays_bounded() {
        let mut flv = flv_header();
        write_tag(&mut flv, tag_type::SCRIPT, 0, &[]);
        write_tag(&mut flv, tag_type::SCRIPT, 1, &[]);
        let trailer = flv.len() - 4;
        flv[trailer..trailer + 4].copy_from_slice(&0xDEAD_BEEFu32.to_be_bytes());
        flv.extend_from_slice(&vec![0u8; 1024]);
        let mut demux = StreamingFlvDemux::new(TEST_FLV_LIMITS);
        demux
            .feed(&flv)
            .expect("a bad PreviousTagSize is framing damage, not a fatal error");
        let mut events = Vec::new();
        while let Some(ev) = demux.poll_event() {
            events.push(ev);
        }
        assert!(
            matches!(
                events.first(),
                Some(DemuxEvent::DamagedSpan {
                    offset: 28,
                    dropped_bytes: 15,
                    ..
                })
            ),
            "the mistagged span starts at the corrupt tag: {events:?}"
        );
        assert!(
            demux.pending.len() <= 1024,
            "the bad tag is consumed, so only the trailing bytes stay pending"
        );
    }

    #[test]
    fn a_tag_split_across_feeds_waits_without_error() {
        let mut flv = flv_header();
        write_tag(&mut flv, tag_type::SCRIPT, 0, &[]);
        let mut demux = StreamingFlvDemux::new(TEST_FLV_LIMITS);
        // feed only part of the (single) tag body region: header + a few bytes
        let partial = &flv[..flv.len().min(FLV_HEADER_LEN + 3)];
        assert!(demux.feed(partial).is_ok());
    }

    /// Issue #2720: a backwards tag timestamp is a typed error, never a
    /// silently zero-length span (and never a subtract that can panic).
    ///
    /// `PendingSample` also holds its timing itself, so the duration path has
    /// no "no timing" branch left to fabricate `dts = pts = 0` from.
    fn flv_with_video_timestamps(stamps: &[u32]) -> Vec<u8> {
        let mut out = flv_header();
        let mut seq_body = vec![
            (1u8 << 4) | codec_id_avc(),
            avc_packet_type::sequence_header(),
        ];
        seq_body.extend_from_slice(&[0, 0, 0]);
        seq_body.extend_from_slice(&minimal_avcc_bytes());
        write_tag(&mut out, tag_type::VIDEO, 0, &seq_body);
        for (i, ts) in stamps.iter().enumerate() {
            let mut body = vec![(1u8 << 4) | codec_id_avc(), avc_packet_type::nalu()];
            body.extend_from_slice(&[0, 0, 0]);
            body.extend_from_slice(&1u32.to_be_bytes());
            body.push(i as u8);
            write_tag(&mut out, tag_type::VIDEO, *ts, &body);
        }
        write_tag(&mut out, tag_type::SCRIPT, 2, &[0, 0, 0, 0]);
        out
    }

    #[test]
    fn a_backwards_tag_timestamp_is_a_typed_error_in_strict_mode() {
        let out = flv_with_video_timestamps(&[1, 0]);
        let mut demux = StreamingFlvDemux::strict(TEST_FLV_LIMITS);
        assert_eq!(
            demux.feed(&out),
            Err(FlvError::TimestampBackwards {
                previous: Some(1),
                next: Some(0),
            }),
            "a rewind is reported, not emitted as a zero-length sample"
        );
    }

    #[test]
    fn a_best_effort_demuxer_repairs_a_backwards_or_repeated_timestamp() {
        let out = flv_with_video_timestamps(&[1, 0, 0, 40, 80]);
        let mut demux = StreamingFlvDemux::new(TEST_FLV_LIMITS);
        demux.feed(&out).expect("a rewind does not end the stream");
        demux.finish().expect("finish");
        let mut samples = 0;
        let mut repaired = 0;
        while let Some(event) = demux.poll_event() {
            match event {
                DemuxEvent::Sample { .. } => samples += 1,
                DemuxEvent::Damage(damage) if damage.kind() == DamageKind::TimelineRepaired => {
                    repaired += 1;
                }
                _ => {}
            }
        }
        assert_eq!(samples, 5, "every tag still yields its sample");
        assert_eq!(repaired, 2, "the rewind and the repeat are each reported");
    }

    /// A buffered sample keeps its own clock all the way out, instead of
    /// being emitted with a fabricated `dts = pts = 0`.
    #[test]
    fn a_pending_sample_always_carries_its_timing() {
        let mut track = TrackState {
            track_id: Some(TrackId::new(1)),
            ..TrackState::default()
        };
        let mut events = VecDeque::new();
        let sample = Sample {
            data: alloc::vec![0u8].into(),
            timing: Some(SampleTiming::timed(7, 9)),
            flags: crate::ir::SampleFlags::SYNC,
            provenance: None,
            display: None,
            protection: None,
            trim: crate::ir::SampleTrim::NONE,
        };
        track
            .advance(
                TrackId::new(1),
                sample,
                SampleTiming::timed(7, 9),
                &mut events,
            )
            .expect("a first sample has no predecessor to subtract");
        track.flush(&mut events);
        let Some(DemuxEvent::Sample { sample, .. }) = events.pop_front() else {
            panic!("the flushed sample is delivered");
        };
        let timing = sample.timing.expect("the sample keeps its timing");
        assert_eq!((timing.dts(), timing.pts()), (Some(7), Some(9)));
    }

    /// The bytes `feed` memmoves are exactly the partial trailing unit it
    /// keeps: a counter stuck at 0 or one that over-counts would both leave the
    /// linear-memmove bound unbitten.
    #[test]
    fn bytes_moved_is_exactly_the_partial_tag_remainder() {
        let mut flv = synthetic_avc_flv(4, 25);
        let mut tail = Vec::new();
        write_tag(&mut tail, tag_type::SCRIPT, 0, &[0xAA; 8]);
        let partial = &tail[..TAG_HEADER_LEN + 5];
        assert_eq!(partial.len(), 16);
        flv.extend_from_slice(partial);

        let mut demux = StreamingFlvDemux::new(TEST_FLV_LIMITS);
        demux.feed(&flv).expect("a trailing partial tag is fine");
        while demux.poll_event().is_some() {}
        assert_eq!(
            demux.bytes_moved, 16,
            "only the 16-byte partial tag is left to move"
        );
    }

    /// §E.2: `DataOffset` may be larger than the 9-byte fixed header, and the
    /// bound on it is inclusive.
    #[test]
    fn a_header_at_the_maximum_data_offset_is_accepted() {
        let mut flv = header_with_data_offset(u32::try_from(MAX_FLV_HEADER_LEN).unwrap());
        write_tag(&mut flv, tag_type::SCRIPT, 0, &[]);
        let mut demux = StreamingFlvDemux::new(TEST_FLV_LIMITS);
        demux.feed(&flv).expect("a 1024-byte header is legal");
        assert!(demux.header_seen, "the maximum-size header is consumed");
    }

    #[test]
    fn a_header_past_the_maximum_data_offset_is_refused() {
        let flv = header_with_data_offset(u32::try_from(MAX_FLV_HEADER_LEN + 1).unwrap());
        let mut demux = StreamingFlvDemux::strict(TEST_FLV_LIMITS);
        let err = demux.feed(&flv).expect_err("1025 bytes is past the bound");
        assert!(
            matches!(
                err,
                FlvError::HeaderTooLarge {
                    declared: 1025,
                    max: 1024
                }
            ),
            "got {err:?}"
        );
    }

    /// A header that has fully arrived is consumed in the same `feed`, leaving
    /// nothing pending: 9 fixed bytes + `PreviousTagSize0` = 13.
    #[test]
    fn a_header_of_exactly_the_minimum_is_consumed() {
        let flv = flv_header();
        let head = &flv[..FLV_HEADER_LEN + PREV_TAG_SIZE_LEN];
        assert_eq!(head.len(), 13);
        let mut demux = StreamingFlvDemux::new(TEST_FLV_LIMITS);
        demux.feed(head).expect("13 bytes is a whole header");
        assert_eq!(demux.pending.len(), 0, "the header must not stall");
        assert_eq!(
            Stage::demand(&demux),
            Demand::Next {
                hint: TAG_HEADER_LEN
            }
        );

        let mut tag = Vec::new();
        write_tag(&mut tag, tag_type::SCRIPT, 0, &[0, 0, 0, 0]);
        demux.feed(&tag).expect("one complete tag");
        assert_eq!(demux.pending.len(), 0, "a complete tag is consumed");
    }

    /// A non-standard `DataOffset` is consumed at exactly its first tag offset
    /// (the declared header plus `PreviousTagSize0`): 20 + 4 = 24 bytes.
    #[test]
    fn a_non_standard_header_is_consumed_at_its_first_tag_offset() {
        let flv = header_with_data_offset(20);
        assert_eq!(flv.len(), 24, "20-byte header + PreviousTagSize0");
        let mut demux = StreamingFlvDemux::new(TEST_FLV_LIMITS);
        demux.feed(&flv).expect("a conformant 20-byte header");
        assert_eq!(demux.pending.len(), 0);
        assert!(demux.header_seen);
    }

    /// The hint is the exact complement of each wait: 13 bytes for a fresh
    /// header, then the tag header, then the rest of the tag (body plus the
    /// trailing `PreviousTagSize`), and never 0.
    #[test]
    fn bytes_wanted_tracks_the_exact_missing_bytes() {
        let mut demux = StreamingFlvDemux::new(TEST_FLV_LIMITS);
        assert_eq!(
            Stage::demand(&demux),
            Demand::Next { hint: 13 },
            "fresh header"
        );

        demux.feed(&[b'F', b'L', b'V', 1, 0]).expect("5 bytes");
        assert_eq!(Stage::demand(&demux), Demand::Next { hint: 8 }, "13 - 5");

        let flv = flv_header();
        demux.feed(&flv[5..]).expect("the rest of the header");
        assert_eq!(
            Stage::demand(&demux),
            Demand::Next { hint: 11 },
            "a tag header"
        );

        // A tag whose `DataSize` is 10: 11 header + 10 body + 4 prev = 25.
        let mut tag = Vec::new();
        write_tag(&mut tag, tag_type::SCRIPT, 0, &[0u8; 10]);
        assert_eq!(tag.len(), 25);
        demux.feed(&tag[..4]).expect("4 bytes of a tag header");
        assert_eq!(Stage::demand(&demux), Demand::Next { hint: 7 }, "11 - 4");
        demux.feed(&tag[4..11]).expect("the whole tag header");
        assert_eq!(
            Stage::demand(&demux),
            Demand::Next { hint: 14 },
            "10 body + 4 prev size"
        );
        demux.feed(&tag[11..11 + 3]).expect("3 body bytes");
        assert_eq!(
            Stage::demand(&demux),
            Demand::Next { hint: 11 },
            "10 + 4 - 3"
        );
        demux.feed(&tag[11 + 3..24]).expect("all but the last byte");
        assert_eq!(
            Stage::demand(&demux),
            Demand::Next { hint: 1 },
            "one byte left"
        );
        demux.feed(&tag[24..]).expect("the last byte");
        assert_eq!(
            Stage::demand(&demux),
            Demand::Next { hint: 11 },
            "the next tag header"
        );
    }

    /// A non-standard header's demand is the bytes its declared offset still
    /// needs, never 0.
    #[test]
    fn bytes_wanted_for_a_non_standard_header_is_never_zero() {
        let flv = header_with_data_offset(20);
        let mut demux = StreamingFlvDemux::new(TEST_FLV_LIMITS);
        demux.feed(&flv[..13]).expect("13 of 24 header bytes");
        // The declared `DataOffset` cannot be trusted yet, so the demand falls
        // back to the honest minimum: at least one more byte, never 0.
        assert_eq!(Stage::demand(&demux), Demand::Next { hint: 1 });
        demux.feed(&flv[13..20]).expect("20 header bytes");
        // Now the 20-byte declared offset is readable: 20 + 4 - 20 = 4.
        assert_eq!(Stage::demand(&demux), Demand::Next { hint: 4 });
        demux
            .feed(&flv[20..])
            .expect("the trailing PreviousTagSize0");
        assert!(demux.header_seen, "24 bytes consume the 20-byte header");
        assert_eq!(
            Stage::demand(&demux),
            Demand::Next { hint: 11 },
            "the first tag header"
        );
    }

    /// A video tag body too short to hold `AVCVIDEOPACKET` (§E.4.3.2) is a
    /// dropped media unit, reported at the tag's offset.
    #[test]
    fn short_video_tag_bodies_are_reported() {
        for len in [0usize, 1, 2, 4] {
            let mut out = flv_header();
            write_tag(&mut out, tag_type::VIDEO, 0, &vec![0x17u8; len]);
            let mut demux = StreamingFlvDemux::new(TEST_FLV_LIMITS);
            let events = feed_and_drain(&mut demux, &out).expect("a short body is not fatal");
            assert!(
                events.iter().any(|ev| matches!(
                    ev,
                    DemuxEvent::Damage(damage)
                        if damage.kind() == DamageKind::MediaUnitDropped
                            && damage.location().byte_range().is_some_and(|r| {
                                r.offset()
                                    == u64::try_from(FLV_HEADER_LEN + PREV_TAG_SIZE_LEN)
                                        .expect("a small FLV offset")
                            })
                )),
                "len {len} must report the dropped video unit: {events:?}"
            );
            assert_eq!(demux.pending.len(), 0, "len {len}");
        }
    }

    /// A video info/command frame (FrameType 5, FLV v10.1 §E.4.3) is not a
    /// media unit: a legal two-byte body is not damage.
    #[test]
    fn a_video_info_frame_is_not_damage() {
        let mut out = flv_header();
        write_tag(&mut out, tag_type::VIDEO, 0, &[0x57, 0x00]);
        let mut demux = StreamingFlvDemux::new(TEST_FLV_LIMITS);
        let events = feed_and_drain(&mut demux, &out).expect("a video info frame is legal");
        assert!(
            !events.iter().any(|ev| matches!(ev, DemuxEvent::Damage(_))),
            "a command frame leaves no media unit out: {events:?}"
        );
    }

    /// An empty AVC sequence header is ignored, not parsed as an `avcC`.
    #[test]
    fn an_empty_avc_sequence_header_is_ignored() {
        let mut out = flv_header();
        write_tag(&mut out, tag_type::VIDEO, 0, &[0x17, 0x00, 0, 0, 0]);
        let mut demux = StreamingFlvDemux::new(TEST_FLV_LIMITS);
        let events = feed_and_drain(&mut demux, &out).expect("ignored, not an error");
        assert!(events.is_empty(), "no TrackAdded from an empty header");
    }

    /// A NALU tag whose body is exactly the 5-byte packet header still carries
    /// its (empty) access unit.
    #[test]
    fn a_five_byte_nalu_body_still_carries_its_access_unit() {
        let mut out = flv_header();
        let mut seq = vec![0x17u8, 0x00, 0, 0, 0];
        seq.extend_from_slice(&minimal_avcc_bytes());
        write_tag(&mut out, tag_type::VIDEO, 0, &seq);
        write_tag(&mut out, tag_type::VIDEO, 0, &[0x17, 0x01, 0, 0, 0]);

        let mut demux = StreamingFlvDemux::new(TEST_FLV_LIMITS);
        let mut events = feed_and_drain(&mut demux, &out).expect("a 5-byte body is legal");
        events.extend(finish_and_drain(&mut demux));
        assert_eq!(
            video_samples(&events).len(),
            1,
            "the empty access unit is still a sample"
        );
    }

    /// An audio tag body too short for `AudioTagHeader`+`AACPacketType`
    /// (§E.4.2) is a dropped media unit; an AAC raw tag with no data still
    /// counts as one.
    #[test]
    fn short_audio_tag_bodies_are_reported_and_empty_raw_still_counts() {
        for len in [0usize, 1] {
            let mut out = flv_header();
            write_tag(&mut out, tag_type::AUDIO, 0, &vec![0xAFu8; len]);
            let mut demux = StreamingFlvDemux::new(TEST_FLV_LIMITS);
            let events = feed_and_drain(&mut demux, &out).expect("a short body is not fatal");
            assert!(
                events.iter().any(|ev| matches!(
                    ev,
                    DemuxEvent::Damage(damage)
                        if damage.kind() == DamageKind::MediaUnitDropped
                )),
                "len {len} must report the dropped audio unit: {events:?}"
            );
        }

        // A real sequence header, then an AAC raw tag with no payload.
        let mut out = flv_header();
        let mut seq = vec![0xAFu8, aac_packet_type::sequence_header()];
        seq.extend_from_slice(&[0x12, 0x10]); // AAC-LC, 44.1 kHz, stereo ASC
        write_tag(&mut out, tag_type::AUDIO, 0, &seq);
        write_tag(
            &mut out,
            tag_type::AUDIO,
            0,
            &[0xAF, aac_packet_type::raw()],
        );

        let mut demux = StreamingFlvDemux::new(TEST_FLV_LIMITS);
        let mut events = feed_and_drain(&mut demux, &out).expect("an empty AAC raw tag");
        events.extend(finish_and_drain(&mut demux));
        let samples = events
            .iter()
            .filter(|e| matches!(e, DemuxEvent::Sample { .. }))
            .count();
        assert_eq!(samples, 1, "the empty access unit is still a sample");
    }

    /// An AAC sequence header whose `AudioSpecificConfig` does not parse is
    /// skipped metadata, not a track and not an error.
    #[test]
    fn an_unreadable_aac_sequence_header_is_reported_metadata() {
        let mut out = flv_header();
        write_tag(
            &mut out,
            tag_type::AUDIO,
            0,
            &[0xAF, aac_packet_type::sequence_header(), 0xF8],
        );
        let mut demux = StreamingFlvDemux::new(TEST_FLV_LIMITS);
        let events = feed_and_drain(&mut demux, &out).expect("not fatal");
        assert!(
            events.iter().any(|ev| matches!(
                ev,
                DemuxEvent::Damage(damage) if damage.kind() == DamageKind::MetadataSkipped
            )),
            "{events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|ev| matches!(ev, DemuxEvent::TrackAdded(_))),
            "{events:?}"
        );
    }

    /// An AVC end-of-sequence tag carries no media unit and is not damage.
    #[test]
    fn an_avc_end_of_sequence_is_silent() {
        let mut out = synthetic_avc_flv(1, 40);
        write_tag(&mut out, tag_type::VIDEO, 80, &[0x17, 0x02, 0, 0, 0]);
        let mut demux = StreamingFlvDemux::new(TEST_FLV_LIMITS);
        let mut events = feed_and_drain(&mut demux, &out).expect("legal");
        events.extend(finish_and_drain(&mut demux));
        assert_eq!(video_samples(&events).len(), 1);
        assert!(
            !events.iter().any(|ev| matches!(ev, DemuxEvent::Damage(_))),
            "{events:?}"
        );
    }

    /// A legacy audio tag of a `SoundFormat` other than AAC adds no track.
    #[test]
    fn a_legacy_non_aac_audio_tag_adds_no_track() {
        let mut out = flv_header();
        write_tag(&mut out, tag_type::AUDIO, 0, &[0x2F, 0xFF, 0xFB]);
        let mut demux = StreamingFlvDemux::new(TEST_FLV_LIMITS);
        let events = feed_and_drain(&mut demux, &out).expect("legal");
        assert!(
            !events
                .iter()
                .any(|ev| matches!(ev, DemuxEvent::TrackAdded(_))),
            "{events:?}"
        );
    }
}

/// Embedded: 16 levels and 1024 values, a small encoder's onMetaData. Measured (#4834): exercised on a real fixture by the Embedded harness.
const FLV_DEMUX_AMF0_EMBEDDED: Amf0Limits =
    Amf0Limits::for_profile(broadcast_core::Profile::Embedded)
        .with_max_depth(16)
        .with_max_values(1024);
/// Device: 32 levels and 4096 values, above any encoder's onMetaData.
const FLV_DEMUX_AMF0_DEVICE: Amf0Limits = Amf0Limits::for_profile(broadcast_core::Profile::Device)
    .with_max_depth(32)
    .with_max_values(4096);
/// Server: 32 levels and 4096 values, the origin's RTMP values.
const FLV_DEMUX_AMF0_SERVER: Amf0Limits = Amf0Limits::for_profile(broadcast_core::Profile::Server)
    .with_max_depth(32)
    .with_max_values(4096);
/// Headend: 32 levels and 4096 values, the packager's values.
const FLV_DEMUX_AMF0_HEADEND: Amf0Limits =
    Amf0Limits::for_profile(broadcast_core::Profile::Headend)
        .with_max_depth(32)
        .with_max_values(4096);
/// Embedded: 256 KiB scanned per feed behind a damaged header. Measured (#4834): exercised on a real fixture by the Embedded harness.
const FLV_DEMUX_MAX_RESYNC_BYTES_EMBEDDED: core::num::NonZeroUsize =
    crate::units::non_zero(256 * 1024);
/// Device: 1 MiB scanned per feed behind a damaged header.
const FLV_DEMUX_MAX_RESYNC_BYTES_DEVICE: core::num::NonZeroUsize =
    crate::units::non_zero(crate::units::BYTES_PER_MIB);
/// Server: 1 MiB, the origin's resync window.
const FLV_DEMUX_MAX_RESYNC_BYTES_SERVER: core::num::NonZeroUsize =
    crate::units::non_zero(crate::units::BYTES_PER_MIB);
/// Headend: 1 MiB, the packager's resync window.
const FLV_DEMUX_MAX_RESYNC_BYTES_HEADEND: core::num::NonZeroUsize =
    crate::units::non_zero(crate::units::BYTES_PER_MIB);

impl FlvDemuxLimits {
    /// The [`broadcast_core::Profile`] preset: every field is a documented constant of
    /// this module, replaceable through its `with_*` setter.
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            amf0: profile.select(
                FLV_DEMUX_AMF0_EMBEDDED,
                FLV_DEMUX_AMF0_DEVICE,
                FLV_DEMUX_AMF0_SERVER,
                FLV_DEMUX_AMF0_HEADEND,
            ),
            max_resync_bytes: profile.select(
                FLV_DEMUX_MAX_RESYNC_BYTES_EMBEDDED,
                FLV_DEMUX_MAX_RESYNC_BYTES_DEVICE,
                FLV_DEMUX_MAX_RESYNC_BYTES_SERVER,
                FLV_DEMUX_MAX_RESYNC_BYTES_HEADEND,
            ),
        }
    }

    /// Replace [`Self::amf0`].
    #[must_use]
    pub const fn with_amf0(mut self, amf0: Amf0Limits) -> Self {
        self.amf0 = amf0;
        self
    }

    /// Replace [`Self::max_resync_bytes`].
    #[must_use]
    pub const fn with_max_resync_bytes(
        mut self,
        max_resync_bytes: core::num::NonZeroUsize,
    ) -> Self {
        self.max_resync_bytes = max_resync_bytes;
        self
    }
}

#[cfg(test)]
mod flv_demux_limits_presets {
    use super::*;
    use broadcast_core::Profile;

    #[test]
    fn every_field_is_its_named_constant() {
        {
            let limits = FlvDemuxLimits::for_profile(Profile::Embedded);
            assert_eq!(limits.amf0, FLV_DEMUX_AMF0_EMBEDDED, "amf0");
            assert_eq!(
                limits.max_resync_bytes, FLV_DEMUX_MAX_RESYNC_BYTES_EMBEDDED,
                "max_resync_bytes"
            );
        }
        {
            let limits = FlvDemuxLimits::for_profile(Profile::Device);
            assert_eq!(limits.amf0, FLV_DEMUX_AMF0_DEVICE, "amf0");
            assert_eq!(
                limits.max_resync_bytes, FLV_DEMUX_MAX_RESYNC_BYTES_DEVICE,
                "max_resync_bytes"
            );
        }
        {
            let limits = FlvDemuxLimits::for_profile(Profile::Server);
            assert_eq!(limits.amf0, FLV_DEMUX_AMF0_SERVER, "amf0");
            assert_eq!(
                limits.max_resync_bytes, FLV_DEMUX_MAX_RESYNC_BYTES_SERVER,
                "max_resync_bytes"
            );
        }
        {
            let limits = FlvDemuxLimits::for_profile(Profile::Headend);
            assert_eq!(limits.amf0, FLV_DEMUX_AMF0_HEADEND, "amf0");
            assert_eq!(
                limits.max_resync_bytes, FLV_DEMUX_MAX_RESYNC_BYTES_HEADEND,
                "max_resync_bytes"
            );
        }
    }

    #[test]
    fn capacities_grow_with_the_profile() {
        let v = Profile::ALL.map(|p| FlvDemuxLimits::for_profile(p).amf0.max_depth);
        assert!(v.windows(2).all(|w| w[0] <= w[1]), "amf0.max_depth: {v:?}");
        let v = Profile::ALL.map(|p| FlvDemuxLimits::for_profile(p).amf0.max_values);
        assert!(v.windows(2).all(|w| w[0] <= w[1]), "amf0.max_values: {v:?}");
        let v = Profile::ALL.map(|p| FlvDemuxLimits::for_profile(p).max_resync_bytes);
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "max_resync_bytes: {v:?}"
        );
    }

    #[test]
    fn each_setter_changes_only_its_field() {
        {
            let base = FlvDemuxLimits::for_profile(Profile::Server);
            let value = Amf0Limits::for_profile(broadcast_core::Profile::Headend)
                .with_max_depth(1)
                .with_max_values(1);
            let changed = base.with_amf0(value);
            assert_eq!(changed.amf0, value);
            assert_eq!(
                changed.max_resync_bytes, base.max_resync_bytes,
                "max_resync_bytes"
            );
        }
        {
            let base = FlvDemuxLimits::for_profile(Profile::Server);
            let value = crate::units::non_zero(1);
            let changed = base.with_max_resync_bytes(value);
            assert_eq!(changed.max_resync_bytes, value);
            assert_eq!(changed.amf0, base.amf0, "amf0");
        }
    }
}
