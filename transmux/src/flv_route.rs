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
//! `trackId` is its own IR track, announced at its first sequence start.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use broadcast_bitstream::annexb::normalise_nal_length_size;
use broadcast_core::Parse;
use broadcast_core::damage::{Damage, DamageKind, Severity};
use broadcast_core::ids::TrackId;
use broadcast_core::range::ByteRange;
use rtmp_runtime::amf0::Amf0Limits;
use rtmp_runtime::flv::{
    AacPacketType, AudioFourCc, AudioPacketType, AudioTag, AvcPacketType, CodecId, ExAudioTag,
    ExTrackId, ExVideoBody, ExVideoTag, FrameType, OnMetadata, SoundFormat, VideoFourCc,
    VideoPacketType, VideoTag,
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
    next_track_id: TrackId,
    announced: bool,
    strict: bool,
}

impl TagRouter {
    pub(super) fn new(amf0_limits: Amf0Limits) -> Self {
        Self {
            tracks: Vec::new(),
            on_metadata: None,
            amf0_limits,
            next_track_id: TrackId::new(1),
            announced: false,
            strict: false,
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
                if header.frame_type == FrameType::VideoInfo || header.codec_id != CodecId::Avc {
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
                        let dts = timestamp;
                        let pts = dts + i64::from(header.composition_time.unwrap_or(0));
                        self.sample(
                            key,
                            header.data,
                            SampleTiming::timed(dts, pts),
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
                    if self.state(key).fourcc != Some(Fourcc::Video(track.fourcc)) {
                        report(
                            events,
                            span,
                            DamageKind::MediaUnitDropped,
                            Severity::Degraded,
                            "E-RTMP video frames without a matching sequence start",
                        );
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
        let tag = match AudioTag::parse(body) {
            Ok(tag) => tag,
            Err(_) => {
                report(
                    events,
                    span,
                    DamageKind::MediaUnitDropped,
                    Severity::Degraded,
                    "FLV audio tag body",
                );
                return Ok(());
            }
        };
        match tag {
            AudioTag::Legacy(header) => {
                if header.sound_format != SoundFormat::Aac {
                    return Ok(());
                }
                let key = TrackKey {
                    video: false,
                    id: ExTrackId::DEFAULT,
                };
                match header.aac_packet_type {
                    Some(AacPacketType::SequenceHeader) if !header.data.is_empty() => {
                        self.configure_audio(key, AudioFourCc::Aac, header.data, span, events)
                    }
                    Some(AacPacketType::Raw) => self.sample(
                        key,
                        header.data,
                        SampleTiming::timed(timestamp, timestamp),
                        true,
                        span,
                        events,
                    ),
                    _ => Ok(()),
                }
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
                    if self.state(key).fourcc != Some(Fourcc::Audio(track.fourcc)) {
                        self.configure_from_frame(key, track.fourcc, track.data, span, events)?;
                    }
                    if self.state(key).fourcc != Some(Fourcc::Audio(track.fourcc)) {
                        continue;
                    }
                    self.sample(
                        key,
                        track.data,
                        SampleTiming::timed(timestamp, timestamp),
                        true,
                        span,
                        events,
                    )?;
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

    fn state(&mut self, key: TrackKey) -> &mut TrackState {
        let index = match self.tracks.iter().position(|(k, _)| *k == key) {
            Some(index) => index,
            None => {
                let state = TrackState {
                    strict: self.strict,
                    ..TrackState::default()
                };
                self.tracks.push((key, state));
                self.tracks.len() - 1
            }
        };
        &mut self.tracks[index].1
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
        match flv_codec::video_config(fourcc, record, fallback) {
            Ok(Some(codec)) => self.announce(
                key,
                Fourcc::Video(fourcc),
                codec.config,
                record,
                codec.nal_length_size,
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
            Ok(Some(config)) => {
                self.announce(key, Fourcc::Audio(fourcc), config, record, None, events)
            }
            Ok(None) => {
                unsupported(events, span, "E-RTMP audio FourCC");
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
                self.announce(key, Fourcc::Audio(fourcc), config, &[], None, events)
            }
            Ok(None) => {
                report(
                    events,
                    span,
                    DamageKind::MediaUnitDropped,
                    Severity::Degraded,
                    "E-RTMP audio frames without a matching sequence start",
                );
                Ok(())
            }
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
    fn announce(
        &mut self,
        key: TrackKey,
        fourcc: Fourcc,
        config: CodecConfig,
        record: &[u8],
        nal_length_size: Option<usize>,
        events: &mut VecDeque<DemuxEvent>,
    ) -> Result<(), FlvError> {
        let next = self.next_track_id;
        let state = self.state(key);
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
        let spec = TrackSpec::new(track_id, FLV_TIMESCALE, config);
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

    /// One coded unit of a configured track; dropped (not buffered) when the
    /// track's configuration has not arrived (see the `flv_stream` module's
    /// ordering note). Length-prefixed NAL units are rewritten to the crate's
    /// 4-byte prefixes.
    fn sample(
        &mut self,
        key: TrackKey,
        data: &[u8],
        timing: SampleTiming,
        sync: bool,
        span: TagSpan,
        events: &mut VecDeque<DemuxEvent>,
    ) -> Result<(), FlvError> {
        let state = self.state(key);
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

/// The coded size `onMetaData` states for the default video track, used for
/// a codec whose configuration record carries none.
fn metadata_size(metadata: Option<&OnMetadata>, key: TrackKey) -> (u16, u16) {
    match metadata {
        Some(metadata) if key.id == ExTrackId::DEFAULT => (
            metadata.width().unwrap_or(0),
            metadata.height().unwrap_or(0),
        ),
        _ => (0, 0),
    }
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
