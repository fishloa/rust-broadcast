//! Which IR track each FLV audio and video tag feeds, and what it becomes: a
//! track announcement from a sequence header or sequence start, a sample from
//! coded frames, or a damage report.
//!
//! A legacy Annex E tag (AVC `CodecID` 7, AAC `SoundFormat` 10) and an
//! Enhanced RTMP v2 message (Veovera "Enhanced RTMP (V2)",
//! `private/specs-verified/rtmp/enhanced/enhanced-rtmp-v2-normative.md`,
//! "Enhanced Video", "Enhanced Audio", "Multitrack") address the same tracks:
//! a legacy tag is track 0 of its media type, the default track an E-RTMP
//! message without the multitrack signal also addresses. Each multitrack
//! `trackId` is its own IR track, announced at its first sequence start, up to
//! the caller's [`FlvDemuxLimits::max_tracks`](super::FlvDemuxLimits).
//!
//! A track takes frames of the codec it was configured for only: a frame of
//! another codec, or before any configuration, is a dropped unit. A `ModEx`
//! `TimestampOffsetNano` is applied at the stream's millisecond clock
//! (rounded to the nearest millisecond). `MPEG2TSSequenceStart` and reserved
//! packet types are reported; `SequenceEnd`, a `Metadata` frame and a
//! `MultichannelConfig` carry nothing a sample or a track configuration holds
//! (the channel count is the codec configuration's).

use alloc::collections::VecDeque;
use alloc::vec::Vec;
use core::num::NonZeroUsize;

use broadcast_bitstream::annexb::normalise_nal_length_size;
use broadcast_core::Parse;
use broadcast_core::damage::{Damage, DamageKind, Severity};
use broadcast_core::ids::TrackId;
use broadcast_core::range::ByteRange;
use rtmp_runtime::amf0::Amf0Limits;
use rtmp_runtime::amf0::Amf0Value;
use rtmp_runtime::flv::{
    AacPacketType, AudioFourCc, AudioPacketType, AudioTag, AvcPacketType, COLOR_INFO, CodecId,
    ColorInfo, ExAudioTag, ExTrackId, ExVideoBody, ExVideoTag, ExVideoTrack, FrameType, ModEx,
    OnMetadata, SoundFormat, VideoFourCc, VideoPacketType, VideoTag,
};

use super::TrackState;
use crate::flv::{FLV_TIMESCALE, FlvError};
use crate::flv_codec::{self, ConfigError};
use crate::ir::{DemuxEvent, SampleFlags, SampleTiming, SampleTrim};
use crate::pipeline::{CodecConfig, Sample, TrackSpec};

/// `IsExVideoHeader` (E-RTMP v2 "Enhanced Video"): the top bit of the first
/// video byte.
const IS_EX_VIDEO_HEADER: u8 = 0x80;
/// Shift of the legacy 4-bit `FrameType` in the first video byte (§E.4.3).
const FRAME_TYPE_SHIFT: u32 = 4;
/// The largest `TimestampOffsetNano` ("storing values up to 999,999 ns",
/// `private/specs-verified/rtmp/enhanced/enhanced-rtmp-v2-normative.md`,
/// "Enhanced Video" `ModEx`).
const MAX_TIMESTAMP_OFFSET_NANOS: u32 = 999_999;
/// Nanoseconds per millisecond, the stream clock's unit.
const NANOS_PER_MILLI: u32 = 1_000_000;
/// The offset at or past which a part millisecond rounds up.
const ROUNDING_NANOS: u32 = 500_000;
/// The `onMetaData` per-track maps ("Enhancing onMetaData").
const VIDEO_TRACK_INFO_MAP: &str = "videoTrackIdInfoMap";
/// The `width` property of the top level and of a per-track entry.
const META_WIDTH: &str = "width";
/// The `height` property of the top level and of a per-track entry.
const META_HEIGHT: &str = "height";

/// One FLV track: its media type and multitrack id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TrackKey {
    video: bool,
    id: ExTrackId,
}

/// Where one tag sits in the input, for its damage reports.
#[derive(Debug, Clone, Copy)]
pub(super) struct TagSpan {
    pub(super) offset: u64,
    pub(super) len: usize,
}

/// The tracks of one FLV stream and the routing of its media tags.
#[derive(Debug)]
pub(super) struct TagRouter {
    tracks: Vec<(TrackKey, TrackState)>,
    /// The first `onMetaData` script tag's typed properties, once one has
    /// been read; a later one never replaces it.
    on_metadata: Option<OnMetadata>,
    /// The caller's bounds on decoding an `onMetaData` body.
    amf0_limits: Amf0Limits,
    /// The caller's bounds on reading an AV1 sequence header.
    av1_limits: broadcast_bitstream::Av1Limits,
    /// The caller's bound on how many tracks one stream may announce.
    max_tracks: NonZeroUsize,
    next_track_id: TrackId,
    announced: bool,
    strict: bool,
    /// Tracks refused for `max_tracks`, so a repeated sequence header does
    /// not report the same refusal again.
    dropped: Vec<TrackKey>,
    /// A `colorInfo` sent before its track's sequence start ("the metadata
    /// MUST be sent prior to the video sequence [...] that it affects").
    pending_color: Vec<(TrackKey, Option<ColorInfo>)>,
}

impl TagRouter {
    pub(super) fn new(
        amf0_limits: Amf0Limits,
        max_tracks: NonZeroUsize,
        av1_limits: broadcast_bitstream::Av1Limits,
    ) -> Self {
        Self {
            tracks: Vec::new(),
            on_metadata: None,
            amf0_limits,
            av1_limits,
            max_tracks,
            next_track_id: TrackId::new(1),
            announced: false,
            strict: false,
            dropped: Vec::new(),
            pending_color: Vec::new(),
        }
    }

    /// Refuse a timeline fault on every track instead of repairing it.
    pub(super) fn set_strict(&mut self) {
        self.strict = true;
        for (_, state) in &mut self.tracks {
            state.strict = true;
        }
    }

    /// Read the first `onMetaData` script tag; later ones and bodies that are
    /// not `onMetaData` change nothing.
    pub(super) fn script(&mut self, body: &[u8]) {
        if self.on_metadata.is_none() {
            self.on_metadata = OnMetadata::parse_body(body, true, self.amf0_limits).ok();
        }
    }

    /// The first `onMetaData` script tag's typed properties.
    pub(super) fn on_metadata(&self) -> Option<&OnMetadata> {
        self.on_metadata.as_ref()
    }

    /// Whether any track was announced.
    pub(super) fn announced(&self) -> bool {
        self.announced
    }

    /// Flush every track's pending sample, in track order.
    pub(super) fn flush(&mut self, events: &mut VecDeque<DemuxEvent>) {
        for (_, state) in &mut self.tracks {
            state.flush(events);
        }
    }

    /// Route one video tag body.
    pub(super) fn video(
        &mut self,
        timestamp: i64,
        body: &[u8],
        span: TagSpan,
        events: &mut VecDeque<DemuxEvent>,
    ) -> Result<(), FlvError> {
        if body.first().is_some_and(|first| {
            first & IS_EX_VIDEO_HEADER == 0
                && first >> FRAME_TYPE_SHIFT == FrameType::VideoInfo.to_code()
        }) {
            return Ok(());
        }
        let Ok(tag) = VideoTag::parse(body) else {
            report(
                events,
                span,
                DamageKind::MediaUnitDropped,
                Severity::Degraded,
                "FLV video tag body",
            );
            return Ok(());
        };
        match tag {
            VideoTag::Legacy(header) => {
                if header.codec_id != CodecId::Avc {
                    return Ok(());
                }
                let key = TrackKey {
                    video: true,
                    id: ExTrackId::DEFAULT,
                };
                match header.avc_packet_type {
                    Some(AvcPacketType::SequenceHeader) if !header.data.is_empty() => {
                        self.configure_video(key, VideoFourCc::Avc, header.data, span, events)
                    }
                    Some(AvcPacketType::Nalu) => {
                        if !self.takes(key, Fourcc::Video(VideoFourCc::Avc), span, events) {
                            return Ok(());
                        }
                        let pts = timestamp + i64::from(header.composition_time.unwrap_or(0));
                        self.sample(
                            key,
                            header.data,
                            SampleTiming::timed(timestamp, pts),
                            header.frame_type.is_keyframe(),
                            span,
                            events,
                        )
                    }
                    _ => Ok(()),
                }
            }
            VideoTag::Enhanced(tag) => self.enhanced_video(&tag, timestamp, span, events),
            _ => Ok(()),
        }
    }

    fn enhanced_video(
        &mut self,
        tag: &ExVideoTag<'_>,
        timestamp: i64,
        span: TagSpan,
        events: &mut VecDeque<DemuxEvent>,
    ) -> Result<(), FlvError> {
        if let ExVideoBody::Command(_) = tag.body {
            return Ok(());
        }
        let timestamp = timestamp + nano_offset_ms(&tag.mod_ex, span, events);
        for track in tag.tracks() {
            let key = TrackKey {
                video: true,
                id: track.track_id,
            };
            match tag.packet_type {
                VideoPacketType::SequenceStart if !track.data.is_empty() => {
                    self.configure_video(key, track.fourcc, track.data, span, events)?;
                }
                VideoPacketType::CodedFrames | VideoPacketType::CodedFramesX => {
                    if !self.takes(key, Fourcc::Video(track.fourcc), span, events) {
                        continue;
                    }
                    let pts = timestamp + i64::from(track.composition_time.unwrap_or(0));
                    self.sample(
                        key,
                        track.data,
                        SampleTiming::timed(timestamp, pts),
                        tag.frame_type.is_keyframe(),
                        span,
                        events,
                    )?;
                }
                VideoPacketType::Metadata => self.metadata(key, track, span, events),
                VideoPacketType::Mpeg2TsSequenceStart => report(
                    events,
                    span,
                    DamageKind::MetadataUninterpreted,
                    Severity::Degraded,
                    "E-RTMP MPEG2TSSequenceStart (no track is configured from it)",
                ),
                VideoPacketType::Reserved(_) => report(
                    events,
                    span,
                    DamageKind::MetadataUninterpreted,
                    Severity::Informational,
                    "E-RTMP reserved VideoPacketType",
                ),
                _ => {}
            }
        }
        Ok(())
    }

    /// Route one audio tag body.
    pub(super) fn audio(
        &mut self,
        timestamp: i64,
        body: &[u8],
        span: TagSpan,
        events: &mut VecDeque<DemuxEvent>,
    ) -> Result<(), FlvError> {
        let Ok(tag) = AudioTag::parse(body) else {
            report(
                events,
                span,
                DamageKind::MediaUnitDropped,
                Severity::Degraded,
                "FLV audio tag body",
            );
            return Ok(());
        };
        let key = TrackKey {
            video: false,
            id: ExTrackId::DEFAULT,
        };
        match tag {
            AudioTag::Legacy(header) if header.sound_format == SoundFormat::Aac => {
                match header.aac_packet_type {
                    Some(AacPacketType::SequenceHeader) if !header.data.is_empty() => {
                        self.configure_audio(key, AudioFourCc::Aac, header.data, span, events)
                    }
                    Some(AacPacketType::Raw) => {
                        self.frames(key, AudioFourCc::Aac, header.data, timestamp, span, events)
                    }
                    _ => Ok(()),
                }
            }
            AudioTag::Legacy(header) if header.sound_format == SoundFormat::Mp3 => {
                self.frames(key, AudioFourCc::Mp3, header.data, timestamp, span, events)
            }
            AudioTag::Enhanced(tag) => self.enhanced_audio(&tag, timestamp, span, events),
            _ => Ok(()),
        }
    }

    fn enhanced_audio(
        &mut self,
        tag: &ExAudioTag<'_>,
        timestamp: i64,
        span: TagSpan,
        events: &mut VecDeque<DemuxEvent>,
    ) -> Result<(), FlvError> {
        let timestamp = timestamp + nano_offset_ms(&tag.mod_ex, span, events);
        for track in tag.tracks.iter() {
            let key = TrackKey {
                video: false,
                id: track.track_id,
            };
            match tag.packet_type {
                AudioPacketType::SequenceStart if !track.data.is_empty() => {
                    self.configure_audio(key, track.fourcc, track.data, span, events)?;
                }
                AudioPacketType::CodedFrames => {
                    self.frames(key, track.fourcc, track.data, timestamp, span, events)?;
                }
                AudioPacketType::Reserved(_) => report(
                    events,
                    span,
                    DamageKind::MetadataUninterpreted,
                    Severity::Informational,
                    "E-RTMP reserved AudioPacketType",
                ),
                _ => {}
            }
        }
        Ok(())
    }

    /// One audio unit of `fourcc`: a codec whose configuration only its frames
    /// carry (AC-3, E-AC-3, MP3) is configured from the first one.
    fn frames(
        &mut self,
        key: TrackKey,
        fourcc: AudioFourCc,
        data: &[u8],
        timestamp: i64,
        span: TagSpan,
        events: &mut VecDeque<DemuxEvent>,
    ) -> Result<(), FlvError> {
        let wanted = Fourcc::Audio(fourcc);
        if self.find(key).and_then(|state| state.fourcc) != Some(wanted)
            && flv_codec::configured_by_frames(fourcc)
        {
            self.configure_from_frame(key, fourcc, data, span, events)?;
        }
        if !self.takes(key, wanted, span, events) {
            return Ok(());
        }
        self.sample(
            key,
            data,
            SampleTiming::timed(timestamp, timestamp),
            true,
            span,
            events,
        )
    }

    fn find(&self, key: TrackKey) -> Option<&TrackState> {
        self.tracks
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, state)| state)
    }

    fn find_mut(&mut self, key: TrackKey) -> Option<&mut TrackState> {
        self.tracks
            .iter_mut()
            .find(|(k, _)| *k == key)
            .map(|(_, state)| state)
    }

    /// Whether the track `key` was configured for `fourcc`; a frame for an
    /// unconfigured track or one of another codec is reported as dropped.
    fn takes(
        &self,
        key: TrackKey,
        fourcc: Fourcc,
        span: TagSpan,
        events: &mut VecDeque<DemuxEvent>,
    ) -> bool {
        let fits = self
            .find(key)
            .is_some_and(|state| state.track_id.is_some() && state.fourcc == Some(fourcc));
        if !fits {
            report(
                events,
                span,
                DamageKind::MediaUnitDropped,
                Severity::Degraded,
                "FLV frames without a sequence header of their codec",
            );
        }
        fits
    }

    fn configure_video(
        &mut self,
        key: TrackKey,
        fourcc: VideoFourCc,
        record: &[u8],
        span: TagSpan,
        events: &mut VecDeque<DemuxEvent>,
    ) -> Result<(), FlvError> {
        let fallback = metadata_size(self.on_metadata.as_ref(), key);
        let mut findings = broadcast_bitstream::Findings::new();
        let config =
            flv_codec::video_config(fourcc, record, fallback, &self.av1_limits, &mut findings);
        for finding in findings.items() {
            events.push_back(DemuxEvent::Damage(finding.clone().into()));
        }
        match config {
            Ok(Some(codec)) => self.announce(
                key,
                Fourcc::Video(fourcc),
                codec.config,
                record,
                codec.nal_length_size,
                span,
                events,
            ),
            Ok(None) => {
                unsupported(events, span, "E-RTMP video FourCC");
                Ok(())
            }
            Err(ConfigError::Unreadable) => {
                skipped(events, span);
                Ok(())
            }
            Err(ConfigError::Hard(error)) => Err(error),
        }
    }

    fn configure_audio(
        &mut self,
        key: TrackKey,
        fourcc: AudioFourCc,
        record: &[u8],
        span: TagSpan,
        events: &mut VecDeque<DemuxEvent>,
    ) -> Result<(), FlvError> {
        match flv_codec::audio_config(fourcc, record) {
            Ok(Some(config)) => self.announce(
                key,
                Fourcc::Audio(fourcc),
                config,
                record,
                None,
                span,
                events,
            ),
            Ok(None) => {
                if !flv_codec::configured_by_frames(fourcc) {
                    unsupported(events, span, "E-RTMP audio FourCC");
                }
                Ok(())
            }
            Err(ConfigError::Unreadable) => {
                skipped(events, span);
                Ok(())
            }
            Err(ConfigError::Hard(error)) => Err(error),
        }
    }

    /// Announce a track whose configuration only its first frame carries
    /// (AC-3, E-AC-3, MP3).
    fn configure_from_frame(
        &mut self,
        key: TrackKey,
        fourcc: AudioFourCc,
        frame: &[u8],
        span: TagSpan,
        events: &mut VecDeque<DemuxEvent>,
    ) -> Result<(), FlvError> {
        match flv_codec::audio_config_from_frame(fourcc, frame) {
            Ok(Some(config)) => {
                self.announce(key, Fourcc::Audio(fourcc), config, &[], None, span, events)
            }
            Ok(None) => Ok(()),
            Err(ConfigError::Unreadable) => {
                skipped(events, span);
                Ok(())
            }
            Err(ConfigError::Hard(error)) => Err(error),
        }
    }

    /// Add the track, or update it when a re-sent configuration differs
    /// from the one it was built from. An encoder that repeats its headers on
    /// every keyframe updates nothing.
    ///
    /// A new track past the caller's `max_tracks` is dropped and reported
    /// once, even if its sequence header is resent; its frames are then
    /// reported as dropped units, and the stream goes on.
    fn announce(
        &mut self,
        key: TrackKey,
        fourcc: Fourcc,
        config: CodecConfig,
        record: &[u8],
        nal_length_size: Option<usize>,
        span: TagSpan,
        events: &mut VecDeque<DemuxEvent>,
    ) -> Result<(), FlvError> {
        if self.find(key).is_none() {
            if self.tracks.len() >= self.max_tracks.get() {
                if !self.dropped.contains(&key) {
                    self.dropped.push(key);
                    report(
                        events,
                        span,
                        DamageKind::TrackDropped,
                        Severity::Degraded,
                        "FLV track past the caller's max_tracks",
                    );
                }
                return Ok(());
            }
            let state = TrackState {
                strict: self.strict,
                ..TrackState::default()
            };
            self.tracks.push((key, state));
        }
        let next = self.next_track_id;
        let Some(state) = self.find_mut(key) else {
            return Ok(());
        };
        let (track_id, added) = match state.track_id {
            Some(track_id) => {
                if state.config_bytes == record && state.fourcc == Some(fourcc) {
                    return Ok(());
                }
                (track_id, false)
            }
            None => (next, true),
        };
        state.track_id = Some(track_id);
        state.fourcc = Some(fourcc);
        state.config_bytes.clear();
        state.config_bytes.extend_from_slice(record);
        state.nal_length_size = nal_length_size;
        let base = TrackSpec::new(track_id, FLV_TIMESCALE, config);
        if added && let Some(at) = self.pending_color.iter().position(|(k, _)| *k == key) {
            let (_, color) = self.pending_color.swap_remove(at);
            if let Some(state) = self.find_mut(key) {
                state.color = color;
            }
        }
        let Some(state) = self.find_mut(key) else {
            return Ok(());
        };
        let spec = with_color(&base, state.color.as_ref(), span, events);
        state.base = Some(base);
        if added {
            self.next_track_id = crate::ir::following_track_id(track_id)
                .map_err(|e| FlvError::Codec(crate::Error::FieldOverflow(e)))?;
            self.announced = true;
            events.push_back(DemuxEvent::TrackAdded(spec));
        } else {
            events.push_back(DemuxEvent::TrackUpdated(spec));
        }
        Ok(())
    }

    /// A `Metadata` frame ("Metadata Frame"): `colorInfo` replaces the
    /// track's colour metadata (an `Undefined` or empty one resets it) and
    /// re-announces a configured track whose spec it changes; any other
    /// name is reported.
    fn metadata(
        &mut self,
        key: TrackKey,
        track: &ExVideoTrack<'_>,
        span: TagSpan,
        events: &mut VecDeque<DemuxEvent>,
    ) {
        let Ok(values) = track.metadata(self.amf0_limits) else {
            report(
                events,
                span,
                DamageKind::MetadataUninterpreted,
                Severity::Degraded,
                "E-RTMP Metadata frame body",
            );
            return;
        };
        if !values
            .iter()
            .any(|v| matches!(v, Amf0Value::String(name) if name == COLOR_INFO))
        {
            report(
                events,
                span,
                DamageKind::MetadataUninterpreted,
                Severity::Informational,
                "E-RTMP Metadata frame without colorInfo",
            );
            return;
        }
        let color = ColorInfo::from_values(&values).filter(|info| *info != ColorInfo::default());
        let Some(state) = self.find_mut(key) else {
            match self.pending_color.iter_mut().find(|(k, _)| *k == key) {
                Some((_, pending)) => *pending = color,
                None => self.pending_color.push((key, color)),
            }
            return;
        };
        if state.color == color {
            return;
        }
        state.color = color;
        if let Some(base) = state.base.as_ref() {
            let spec = with_color(base, state.color.as_ref(), span, events);
            events.push_back(DemuxEvent::TrackUpdated(spec));
        }
    }

    /// One coded unit of a configured track ([`Self::takes`] checked it).
    /// Length-prefixed NAL units are rewritten to the crate's 4-byte prefixes.
    fn sample(
        &mut self,
        key: TrackKey,
        data: &[u8],
        timing: SampleTiming,
        sync: bool,
        span: TagSpan,
        events: &mut VecDeque<DemuxEvent>,
    ) -> Result<(), FlvError> {
        let Some(state) = self.find_mut(key) else {
            return Ok(());
        };
        let Some(track_id) = state.track_id else {
            return Ok(());
        };
        let data = match state.nal_length_size {
            Some(length) => match normalise_nal_length_size(data, length) {
                Ok(alloc::borrow::Cow::Borrowed(bytes)) => bytes::Bytes::copy_from_slice(bytes),
                Ok(alloc::borrow::Cow::Owned(rewritten)) => rewritten.into(),
                Err(_) => {
                    report(
                        events,
                        span,
                        DamageKind::MediaUnitDropped,
                        Severity::Degraded,
                        "FLV video payload",
                    );
                    return Ok(());
                }
            },
            None => bytes::Bytes::copy_from_slice(data),
        };
        let sample = Sample {
            data,
            timing: Some(timing),
            flags: SampleFlags::new(sync),
            provenance: None,
            display: None,
            protection: None,
            trim: SampleTrim::NONE,
        };
        state.advance(track_id, sample, timing, events)
    }
}

/// The codec a track was configured for, so frames of another codec on the
/// same track are not read with the wrong configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Fourcc {
    Video(VideoFourCc),
    Audio(AudioFourCc),
}

/// `base` with `color` applied ([`crate::flv_color`]): each stated HDR part
/// merges into the track's metadata, leaving the codec's other part alone,
/// and the colour description is used where the codec signalled none. A
/// colour description or HDR value the IR cannot hold (no display geometry,
/// an incomplete or out-of-range value, or one the codec contradicts) is
/// reported.
fn with_color(
    base: &TrackSpec,
    color: Option<&ColorInfo>,
    span: TagSpan,
    events: &mut VecDeque<DemuxEvent>,
) -> TrackSpec {
    let mut spec = base.clone();
    let Some(info) = color else {
        return spec;
    };
    let merged = crate::flv_color::merged_hdr_of(info, spec.hdr.as_ref());
    spec.hdr = merged;
    if crate::flv_color::hdr_refused(info) {
        report(
            events,
            span,
            DamageKind::MetadataUninterpreted,
            Severity::Informational,
            "E-RTMP colorInfo HDR value out of range or incomplete",
        );
    }
    let applied = crate::flv_color::colour_of(info)
        .is_some_and(|colour| crate::flv_color::apply_colour(&mut spec, colour));
    if !applied && crate::flv_color::states_colour(info) {
        report(
            events,
            span,
            DamageKind::MetadataUninterpreted,
            Severity::Informational,
            "E-RTMP colorInfo colorConfig the track's colour description cannot hold",
        );
    }
    spec
}

/// The `TimestampOffsetNano` of a message's `ModEx` signals, at the stream's
/// millisecond clock: rounded to the nearest millisecond. The offset is a
/// part of one millisecond ("storing values up to 999,999 ns"), so a message
/// has one: the first valid signal is applied, and each further one, like an
/// offset past 999 999 ns, is reported and not applied, so a hostile tag
/// cannot move its sample past the next one.
fn nano_offset_ms(mod_ex: &[ModEx<'_>], span: TagSpan, events: &mut VecDeque<DemuxEvent>) -> i64 {
    let mut applied = None;
    for nanos in mod_ex.iter().filter_map(ModEx::timestamp_offset_nanos) {
        let refusal = if nanos > MAX_TIMESTAMP_OFFSET_NANOS {
            "E-RTMP TimestampOffsetNano past 999 999 ns"
        } else if applied.is_some() {
            "E-RTMP TimestampOffsetNano repeated in one message"
        } else {
            applied = Some(i64::from((nanos + ROUNDING_NANOS) / NANOS_PER_MILLI));
            continue;
        };
        report(
            events,
            span,
            DamageKind::MetadataUninterpreted,
            Severity::Informational,
            refusal,
        );
    }
    applied.unwrap_or(0)
}

/// The coded size `onMetaData` states for a track: the top-level `width` and
/// `height` for track 0, the `videoTrackIdInfoMap` entry for another, used
/// for a codec whose configuration record carries none.
fn metadata_size(metadata: Option<&OnMetadata>, key: TrackKey) -> (u16, u16) {
    let Some(metadata) = metadata else {
        return (0, 0);
    };
    if key.id == ExTrackId::DEFAULT {
        return (
            metadata.width().unwrap_or(0),
            metadata.height().unwrap_or(0),
        );
    }
    let entry = match metadata.property(VIDEO_TRACK_INFO_MAP) {
        Some(Amf0Value::Object(pairs) | Amf0Value::EcmaArray(pairs)) => pairs
            .iter()
            .find(|(id, _)| id.parse::<u8>().ok() == Some(key.id.get()))
            .and_then(|(_, value)| match value {
                Amf0Value::Object(entry) | Amf0Value::EcmaArray(entry) => Some(entry),
                _ => None,
            }),
        _ => None,
    };
    let dimension = |name: &str| {
        entry
            .and_then(|pairs| pairs.iter().find(|(k, _)| k == name))
            .and_then(|(_, value)| match value {
                Amf0Value::Number(n) if *n >= 0.0 && *n <= f64::from(u16::MAX) => Some(*n as u16),
                _ => None,
            })
            .unwrap_or(0)
    };
    (dimension(META_WIDTH), dimension(META_HEIGHT))
}

/// Report a complete tag whose payload this demuxer cannot use, and carry on
/// with the following tags.
pub(super) fn report(
    events: &mut VecDeque<DemuxEvent>,
    span: TagSpan,
    kind: DamageKind,
    severity: Severity,
    what: &'static str,
) {
    let len = u64::try_from(span.len).unwrap_or(u64::MAX);
    events.push_back(DemuxEvent::damaged_span(span.offset, len));
    events.push_back(DemuxEvent::damage(
        Damage::new(kind, severity, what).with_byte_range(ByteRange::new(span.offset, len)),
    ));
}

fn skipped(events: &mut VecDeque<DemuxEvent>, span: TagSpan) {
    report(
        events,
        span,
        DamageKind::MetadataSkipped,
        Severity::Informational,
        "FLV sequence header",
    );
}

fn unsupported(events: &mut VecDeque<DemuxEvent>, span: TagSpan, what: &'static str) {
    report(
        events,
        span,
        DamageKind::MetadataUninterpreted,
        Severity::Degraded,
        what,
    );
}

#[cfg(test)]
#[path = "flv_route_tests.rs"]
mod tests;
