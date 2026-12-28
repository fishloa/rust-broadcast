//! FLV (Flash Video) container spoke — Adobe Flash Video File Format
//! Specification **v10.1, Annex E**; see `private/specs-verified/mpeg/transmux/codec/flv.md`.
//!
//! FLV is a hub spoke like [`StreamingTsDemux`](crate::StreamingTsDemux) /
//! [`MatroskaDemux`](crate::MatroskaDemux): the incremental
//! [`StreamingFlvDemux`](crate::flv_stream::StreamingFlvDemux) parses an FLV
//! byte stream into events on the neutral IR, and [`FlvMuxStage`]
//! ([`Stage`]) muxes its tracks and samples back into FLV incrementally.
//! transmux carries H.264/AVC video and AAC audio in the Annex E layout
//! (§E.4.3.2 / §E.4.2.2), and HEVC, VVC, AV1, VP9, VP8, Opus, FLAC, AC-3,
//! E-AC-3 and MP3 as Enhanced RTMP v2 FourCC bodies (Veovera "Enhanced RTMP
//! (V2)", `private/specs-verified/rtmp/enhanced/enhanced-rtmp-v2-normative.md`);
//! the codec mapping both ways is `flv_codec`.
//!
//! A legacy video tag whose `CodecID` isn't AVC, or a legacy audio tag whose
//! `SoundFormat` isn't AAC, adds no track; an E-RTMP message of a FourCC this
//! crate does not map is reported as damage.
//!
//! # Layout (Adobe FLV v10.1 Annex E)
//!
//! - **Header** (§E.2, 9 bytes) + first `PreviousTagSize0` (4 bytes, = 0):
//!   `"FLV"` signature, version, `TypeFlags` (bit0 audio, bit2 video), and the
//!   `DataOffset`. All fields are **big-endian**.
//! - **Tags** (§E.4.1): repeated `[Tag][PreviousTagSize]`. A tag is an 11-byte
//!   header (`TagType` UI8, `DataSize` UI24, `Instant` UI24 ms +
//!   `TimestampExtended` UI8 high byte, `StreamID` UI24 = 0) then `DataSize`
//!   body bytes; the trailing `PreviousTagSize` UI32 is the whole tag size
//!   (11 + `DataSize`).
//! - **Video tag** (§E.4.3): `VideoTagHeader` = `FrameType` (`UB[4]`) +
//!   `CodecID` (`UB[4]`). For `CodecID == 7` (AVC) the body is an
//!   **AVCVIDEOPACKET** (§E.4.3.2): `AVCPacketType` UI8 (0 = sequence header /
//!   `avcC`, 1 = NALU, 2 = end of sequence) + `CompositionTime` SI24 +
//!   payload. Tag `Instant` is the **DTS**; `PTS = DTS + CompositionTime`.
//! - **Audio tag** (§E.4.2): `AudioTagHeader` packs `SoundFormat` (4 bits) +
//!   `SoundRate` (2 bits) + `SoundSize` (1 bit) + `SoundType` (1 bit). For
//!   `SoundFormat == 10` (AAC) the body is **AACAUDIODATA** (§E.4.2.2):
//!   `AACPacketType` UI8 (0 = `AudioSpecificConfig`, 1 = raw AAC frame) +
//!   payload.
//! - **Script data** (§E.4.1, `TagType == 18`): `onMetaData`; informational,
//!   parsed leniently (skipped) on demux and emitted minimally on mux.
//!
//! The tag *body* syntax itself — `VideoTagHeader`/`AVCVIDEOPACKET`,
//! `AudioTagHeader`/`AACAUDIODATA`, the signed 24-bit `CompositionTime` and the
//! `onMetaData` body — is [`rtmp_runtime::flv`]'s (issue #4237). This module is
//! the IR bridge: which tag a track's sample becomes, and how the sample's own
//! timescale is rescaled into FLV's millisecond clock.
//!
//! # Timeline discontinuity
//!
//! FLV has one monotonic millisecond `Instant` per tag (§E.4.1) and no
//! discontinuity marker. [`MuxInput::Discontinuity`] is therefore expressed by
//! rebasing: the tags already held are written at their own times, and the
//! first tag after the break continues from the last written timestamp plus
//! the triggering track's last duration, with every later tag keeping its
//! spacing from it. This is a lossless-for-playback mapping (nothing is
//! dropped or reordered), and the track set is fixed for the stage's life, so
//! no sequence header is re-sent
//! (`private/specs-verified/mpeg/transmux/codec/flv.md` §E.4.1).
//!
//! `no_std` + `alloc`.

use alloc::collections::VecDeque;
use alloc::vec;
use alloc::vec::Vec;
#[cfg(test)]
use broadcast_core::Parse;
use broadcast_core::error::BufferTooShort;
use broadcast_core::ids::TrackId;
#[cfg(test)]
use broadcast_core::len::need_in;
use rtmp_runtime::RtmpError;
use rtmp_runtime::flv::FlvTag as RtmpFlvTag;
use rtmp_runtime::flv::{
    AacPacketType, AudioFourCc, AudioPacketType, AudioTagHeader, AvMultitrackType, AvcPacketType,
    CodecId, ExAudioTag, ExAudioTrack, ExTrackId, ExTracks, ExVideoBody, ExVideoTag, ExVideoTrack,
    FlvHeader, FrameType, OnMetadata, PublishTrack, SoundFormat, SoundRate, SoundSize, SoundType,
    TagType, VideoFourCc, VideoPacketType, VideoTagHeader,
};

use broadcast_core::Serialize;
use broadcast_core::stage::{Instant, Stage};
use broadcast_core::timescale::{Rounding, Timescale, rescale_i64};

use crate::error::{Error, Result};
use crate::flv_codec::{self, Carriage};
use crate::mux_stage::{MuxInput, MuxOutput};
use crate::pipeline::{CodecConfig, Sample, TrackSpec};
use crate::rebase::BreakRebase;
use broadcast_bitstream::aac_asc::AudioSpecificConfig;
use isobmff::avc_config::AVCConfigurationBox;
use isobmff::mp4esds::{AUDIO_ES_ID, EsdsBox, OTI_MPEG4_AUDIO, STREAM_TYPE_AUDIO};
use rtmp_runtime::ertmp::{CapsEx, CodecKey, EnhancedCaps, FourCcInfo};

// ---------------------------------------------------------------------------
// Spec constants (Adobe FLV v10.1 Annex E) — no magic numbers outside tests.
// ---------------------------------------------------------------------------

/// FLV signature `"FLV"` (§E.2), from the shared FLV codec.
///
/// `pub(crate)`: reused by [`crate::flv_stream::StreamingFlvDemux`] (#738) to
/// validate the header incrementally without duplicating the constant.
/// Width of the FLV file signature `FLV` (§E.4.1).
pub(crate) const FLV_SIGNATURE_LEN: usize = 3;
/// FLV header length in bytes (§E.2), from the shared FLV codec.
///
/// `pub(crate)`: reused by [`crate::flv_stream::StreamingFlvDemux`] (#738).
pub(crate) const FLV_HEADER_LEN: usize = rtmp_runtime::flv::FLV_HEADER_LEN;
/// Size of a tag header before its body (§E.4.1), from the shared FLV codec.
///
/// `pub(crate)`: reused by [`crate::flv_stream::StreamingFlvDemux`] (#738).
pub(crate) const TAG_HEADER_LEN: usize = rtmp_runtime::flv::FLV_TAG_HEADER_LEN;
/// Size of the `PreviousTagSize` trailer after every tag (§E.4.1), from the
/// shared FLV codec.
///
/// `pub(crate)`: reused by [`crate::flv_stream::StreamingFlvDemux`] (#738).
pub(crate) const PREV_TAG_SIZE_LEN: usize = rtmp_runtime::flv::FLV_PREV_TAG_SIZE_LEN;
/// A generous upper bound on a conformant `DataOffset` (§E.2): the header
/// itself is always [`FLV_HEADER_LEN`] (9) bytes; this crate's own
/// [`FlvMuxStage`] never emits a `DataOffset` other than 9. A value far beyond
/// this is not a "larger but still real" header, it is either a corrupt
/// stream or a malicious `DataOffset` crafted to grow
/// [`crate::flv_stream::StreamingFlvDemux`]'s pre-header buffer without
/// bound while it waits for a "header" that never completes (#738 T11a
/// review, Important — remote OOM/DoS). Rejected via
/// [`FlvError::HeaderTooLarge`] before any buffering.
///
/// `pub(crate)`: reused by [`crate::flv_stream::StreamingFlvDemux`] (#738).
pub(crate) const MAX_FLV_HEADER_LEN: usize = 1024;

/// What `rtmp_runtime::flv::FlvHeader::parse` names a `DataOffset` it rejects
/// (§E.2 — the field is the header length, so it can never be below
/// [`FLV_HEADER_LEN`]). Matched so the boxed error carries the real cause
/// rather than a bad-signature report for a stream whose signature is `FLV`.
pub(crate) const FLV_DATA_OFFSET: &str = "FLV header DataOffset";

/// `TagType` values (§E.4.1) as the shared codec names them.
///
/// `pub(crate)`: reused by [`crate::flv_stream::StreamingFlvDemux`] (#738).
pub(crate) mod tag_type {
    use rtmp_runtime::flv::TagType;

    /// Audio tag (`AudioTagHeader` + AACAUDIODATA).
    pub const AUDIO: TagType = TagType::Audio;
    /// Video tag (`VideoTagHeader` + AVCVIDEOPACKET).
    pub const VIDEO: TagType = TagType::Video;
    /// Script-data tag (`onMetaData`); informational.
    pub const SCRIPT: TagType = TagType::Script;
}

/// `SoundRate` code 3 = 44 kHz — always used for AAC (the real rate is in the
/// ASC) (§E.4.2).
const SOUND_RATE_44K: SoundRate = SoundRate::Khz44;
/// `SoundSize` code 1 = 16-bit samples (§E.4.2).
const SOUND_SIZE_16BIT: SoundSize = SoundSize::Bits16;

/// The IR timescale FLV uses: milliseconds (FLV tag timestamps are in ms, §E.4.1),
/// so sample durations / composition offsets round-trip losslessly.
///
/// `pub(crate)`: reused by [`crate::flv_stream::StreamingFlvDemux`] (#738).
pub(crate) const FLV_TIMESCALE: Timescale = broadcast_core::timescale!(1000);

/// Smallest `CompositionTime` representable as the signed 24-bit field
/// `SI24` of an `AVCVIDEOPACKET` (§E.4.3.2).
const SI24_MIN: i32 = rtmp_runtime::flv::COMPOSITION_TIME_MIN;
/// Largest `CompositionTime` representable as the signed 24-bit field
/// `SI24` of an `AVCVIDEOPACKET` (§E.4.3.2).
const SI24_MAX: i32 = rtmp_runtime::flv::COMPOSITION_TIME_MAX;

// ---------------------------------------------------------------------------
// Error
// ---------------------------------------------------------------------------

/// Errors specific to FLV framing (Adobe FLV v10.1 Annex E).
// No longer `Eq` (only `PartialEq`): `FlvError::Codec` wraps this crate's
// own `Error`, which is no longer `Eq` since gaining `Error::HlsAttrValue`
// (issue #1140 T12 — wraps `broadcast_hls::Error`, which carries a
// non-`Eq` `f64`).
#[derive(Debug, PartialEq, Clone, thiserror::Error)]
#[non_exhaustive]
pub enum FlvError {
    /// The 3-byte signature was not `"FLV"` (§E.2).
    #[error("bad FLV signature: {0:02X?} (expected \"FLV\")")]
    BadSignature([u8; FLV_SIGNATURE_LEN]),
    /// A tag's declared `DataSize` ran past the end of the buffer (§E.4.1).
    #[error("FLV tag at offset {offset} overruns buffer: need {need}, have {have}")]
    #[non_exhaustive]
    TagOverrun {
        /// Byte offset of the tag header.
        offset: usize,
        /// Bytes the tag needed.
        need: usize,
        /// Bytes actually available.
        have: usize,
    },
    /// The stream carried no track this crate reads or writes.
    #[error("FLV carried no supported track")]
    NoSupportedTrack,
    /// The FLV header's `DataOffset` (§E.2) exceeded this crate's maximum
    /// accepted header size — rejected before buffering to bound
    /// [`StreamingFlvDemux`](crate::flv_stream::StreamingFlvDemux)'s
    /// pre-header buffer (#738 T11a review, Important).
    #[error("FLV header DataOffset {declared} exceeds the maximum accepted {max} bytes")]
    #[non_exhaustive]
    HeaderTooLarge {
        /// The declared `DataOffset`.
        declared: u32,
        /// The maximum this crate accepts.
        max: usize,
    },
    /// An IR track used a codec FLV cannot carry: neither the Annex E AVC
    /// and AAC nor an Enhanced RTMP v2 FourCC.
    #[error("codec {codec} has no FLV carriage")]
    #[non_exhaustive]
    UnsupportedCodec {
        /// The codec name.
        codec: &'static str,
    },
    /// The signature is `"FLV"` but the rest of the header was rejected
    /// (§E.2) — currently a `DataOffset` below the 9-byte header itself.
    #[error("FLV header: {0}")]
    Header(RtmpError),
    /// A tag's trailing `PreviousTagSize` did not match `11 + DataSize`
    /// (§E.4.1), or another structural tag-header error.
    #[error("FLV tag: {0}")]
    Tag(RtmpError),
    /// Underlying parse/serialize error from a reused codec-config builder.
    #[error("FLV codec config: {0}")]
    Codec(Error),
    /// The caller's damage policy refused a report this demuxer made about
    /// the input (see `broadcast_core::damage::DamagePolicy`).
    #[error(transparent)]
    Damage(#[from] broadcast_core::damage::DamageError),
    /// A tag's timestamp stepped backwards on its track, so the previous
    /// sample's duration (a forward delta) is not a tick count. The FLV clock
    /// only unrolls the 32-bit millisecond wrap (Annex E §E.4.1), so a
    /// publisher that rewinds its own clock hits this instead of having a
    /// zero-length span fabricated for the sample.
    #[error("FLV tag timestamp went backwards: {next:?} follows {previous:?}")]
    #[non_exhaustive]
    TimestampBackwards {
        /// The previous sample's DTS, when it had one.
        previous: Option<i64>,
        /// This sample's DTS, when it had one.
        next: Option<i64>,
    },
    /// A tag's forward delta was too large to be a sample span: a duration is
    /// a `u32` tick count.
    #[error("FLV sample span {ticks} ticks exceeds a 32-bit duration")]
    #[non_exhaustive]
    SampleDurationTooLarge {
        /// The forward delta, in media-timescale ticks.
        ticks: i64,
    },
    /// A track was announced after the first tag was written: the FLV header
    /// (its `TypeFlags`, §E.2) and `onMetaData` are already on the wire and
    /// cannot name it retroactively.
    #[error("FLV track announced after the first tag was written")]
    TrackAfterStart,
    /// A track was removed after the first tag was written: the header and
    /// `onMetaData` already describe it and FLV carries no mid-stream
    /// track-set update.
    #[error("FLV track removed after the first tag was written")]
    TrackRemovedAfterStart,
    /// The same track id was announced twice in one stream.
    #[error("FLV track {track} announced twice")]
    #[non_exhaustive]
    DuplicateTrack {
        /// The repeated track id.
        track: u32,
    },
}

impl FlvError {
    /// Builds [`Self::UnsupportedCodec`].
    #[must_use]
    pub fn unsupported_codec(codec: &'static str) -> Self {
        Self::UnsupportedCodec { codec }
    }
    /// Builds [`Self::HeaderTooLarge`].
    #[must_use]
    pub fn header_too_large(declared: u32, max: usize) -> Self {
        Self::HeaderTooLarge { declared, max }
    }

    /// Builds [`Self::SampleDurationTooLarge`].
    #[must_use]
    pub fn sample_duration_too_large(ticks: i64) -> Self {
        Self::SampleDurationTooLarge { ticks }
    }

    /// Builds [`Self::TagOverrun`].
    #[must_use]
    pub fn tag_overrun(offset: usize, need: usize, have: usize) -> Self {
        Self::TagOverrun { offset, need, have }
    }

    /// Builds [`Self::TimestampBackwards`].
    #[must_use]
    pub fn timestamp_backwards(previous: Option<i64>, next: Option<i64>) -> Self {
        Self::TimestampBackwards { previous, next }
    }
}

impl From<Error> for FlvError {
    fn from(e: Error) -> Self {
        FlvError::Codec(e)
    }
}

// ---------------------------------------------------------------------------
// FLV tag parsing helpers
// ---------------------------------------------------------------------------

/// One parsed FLV tag (header fields + body slice).
#[cfg(test)]
struct FlvTag<'a> {
    /// Byte offset of the tag header in the input (for degradation reports).
    offset: usize,
    /// The tag's `TagType` (§E.4.1), parsed by the shared FLV codec.
    tag_type: TagType,
    timestamp: u32,
    body: &'a [u8],
}

/// The tag walk of an FLV stream: the complete tags plus whether the stream
/// ended on a short tail (see [`iter_tags`]).
#[cfg(test)]
struct TagWalk<'a> {
    tags: Vec<FlvTag<'a>>,
    /// `true` when the walk stopped because the last tag declares more bytes
    /// than the buffer holds — i.e. the file ends mid-tag. The tags collected
    /// before that point are complete and usable; the caller may want to say so
    /// (see [`FlvDemux::last_walk_was_truncated`]).
    truncated_tail: bool,
    /// Offsets of spans whose tag framing was damaged and skipped (audit T16,
    /// #1144); the walk resynchronised on the next plausible tag.
    damaged: Vec<usize>,
}

/// Iterate the tags of an FLV stream after its 9-byte header, keeping what is
/// readable across damage (§E.4.1).
///
/// The walk itself is `rtmp_runtime::flv::tags_resync`, the workspace's one FLV
/// tag walker: a span whose framing is damaged is skipped to the next
/// consistent tag chain and reported in [`TagWalk::damaged`], and a final tag
/// whose body overruns the buffer stops the walk as the truncated tail
/// ([`TagWalk::truncated_tail`]) rather than discarding the good prefix. Two
/// shapes are *not* truncation: a final tag whose body is complete but whose
/// 4-byte `PreviousTagSize` is missing (§E.4.1 makes that field redundant) is
/// kept and the walk ends cleanly, and a header too short to read at the very
/// end is simply the end of the walk.
///
/// A stream whose very first tag is already incomplete has nothing to return at
/// all, so that alone is [`FlvError::TagOverrun`] — the caller gets a diagnosis
/// rather than a bare `NoSupportedTrack`.
#[cfg(test)]
fn iter_tags(input: &[u8]) -> Result<TagWalk<'_>> {
    need_in(input, FLV_HEADER_LEN + PREV_TAG_SIZE_LEN, "FLV header")?;
    let header = FlvHeader::parse(input).map_err(|e| match e.clone() {
        RtmpError::Malformed { what, .. } => {
            if what == FLV_DATA_OFFSET {
                Error::from(FlvErrorAsError(FlvError::Header(e)))
            } else {
                Error::InvalidInput(what)
            }
        }
        RtmpError::FieldOverflow(overflow) => Error::InvalidInput(overflow.field),
        RtmpError::BufferTooShort(w) => Error::from(FlvErrorAsError(FlvError::TagOverrun {
            offset: 0,
            need: w.need,
            have: w.have,
        })),
        _ => {
            let mut signature = [0u8; FLV_SIGNATURE_LEN];
            signature.copy_from_slice(&input[..FLV_SIGNATURE_LEN]);
            Error::from(FlvErrorAsError(FlvError::BadSignature(signature)))
        }
    })?;
    let overrun = |need| {
        Error::from(FlvErrorAsError(FlvError::TagOverrun {
            offset: header.first_tag_offset(),
            need,
            have: input.len(),
        }))
    };
    let walk = rtmp_runtime::flv::tags_resync(input, &header).map_err(|e| match e {
        RtmpError::BufferTooShort(w) => overrun(w.need),
        _ => overrun(input.len().saturating_add(1)),
    })?;
    let tags = walk
        .tags
        .into_iter()
        .map(|(offset, tag)| FlvTag {
            offset,
            tag_type: tag.tag_type,
            timestamp: tag.timestamp,
            body: tag.body,
        })
        .collect::<Vec<_>>();
    match walk.truncated_tail {
        Some((offset, need, have)) if tags.is_empty() => {
            Err(Error::from(FlvErrorAsError(FlvError::TagOverrun {
                offset,
                need,
                have,
            })))
        }
        tail => Ok(TagWalk {
            tags,
            truncated_tail: tail.is_some(),
            damaged: walk.damaged,
        }),
    }
}

// A tiny bridge so `iter_tags` can surface FLV-specific overrun through the
// crate `Error` used by the reused config helpers. `TagOverrun` maps onto the
// structured `BufferTooShort` shape.
struct FlvErrorAsError(FlvError);
impl From<FlvErrorAsError> for Error {
    fn from(w: FlvErrorAsError) -> Self {
        match w.0 {
            FlvError::TagOverrun { need, have, .. } => {
                Error::BufferTooShort(BufferTooShort::new(need, have, "FLV tag body"))
            }
            other => Error::InvalidInput(match other {
                FlvError::BadSignature(_) => "FLV bad signature",
                FlvError::NoSupportedTrack => "FLV no supported track",
                FlvError::UnsupportedCodec { .. } => "FLV unsupported codec",
                FlvError::HeaderTooLarge { .. } => "FLV header DataOffset too large",
                FlvError::Header(_) => "FLV header DataOffset below the header",
                FlvError::Tag(_) => "FLV tag parse error",
                FlvError::Codec(Error::FieldOverflow(_)) => "FLV field overflow",
                _ => "FLV error",
            }),
        }
    }
}

/// Golden for the tag walk: what it yields — the tag count, the damaged-span
/// offsets, the truncated-tail flag and every tag's `(offset, type, timestamp,
/// body length)` — for every committed FLV fixture and for the damage and
/// truncation shapes the FLV tests build.
///
/// It lives beside the walker because the walk and its result are crate-private.
/// The record was taken from the walker before its logic moved into
/// `rtmp_runtime::flv::tags_resync`; the move had to reproduce it byte for byte,
/// so it is never re-blessed. `REGENERATE_FLV_WALK_GOLDEN=1` rewrites it.
#[cfg(test)]
mod walk_golden {
    use std::env;
    use std::fmt::Write as _;
    use std::fs;
    use std::path::PathBuf;

    use super::{FlvTag, iter_tags};

    /// Environment variable that rewrites the golden instead of comparing it.
    const REGENERATE_ENV: &str = "REGENERATE_FLV_WALK_GOLDEN";
    /// The variable CI sets; a rewrite is refused there, so a CI run can never
    /// replace the record it is meant to check.
    const CI_ENV: &str = "CI";
    /// The golden record (public fixtures tier, `docs/FIXTURES.md` layout).
    const GOLDEN: &str = "golden/flv/tag-walk.golden";
    /// FLV header (9 bytes) and its `PreviousTagSize0` (4 bytes).
    const FLV_HEADER_PLUS_PREV: usize = 13;
    /// FLV tag header (§E.4.1).
    const TAG_HEADER_LEN: usize = 11;
    /// The one-byte `PreviousTagSize` cut the truncation shapes use.
    const CUT_TAIL: usize = 40;

    const FIXTURES: &[&str] = &["flv/av.flv", "flv/aac-7-1.flv", "flv/oversize-dims.flv"];

    /// `(offset, tag_type, data_size)` of every tag, walked strictly by `DataSize`.
    fn tags(bytes: &[u8]) -> Vec<(usize, u8, usize)> {
        let mut out = Vec::new();
        let mut off = FLV_HEADER_PLUS_PREV;
        while off + TAG_HEADER_LEN <= bytes.len() {
            let size =
                u32::from_be_bytes([0, bytes[off + 1], bytes[off + 2], bytes[off + 3]]) as usize;
            out.push((off, bytes[off], size));
            off += TAG_HEADER_LEN + size + 4;
        }
        out
    }

    /// The first mid-stream video tag whose body has more than 20 bytes, when
    /// the fixture carries one.
    fn mid_video_tag(bytes: &[u8]) -> Option<(usize, usize)> {
        let all = tags(bytes);
        all.iter()
            .copied()
            .skip(all.len() / 2)
            .find(|&(_, tag_type, size)| tag_type == 9 && size > 20)
            .map(|(off, _, size)| (off, size))
    }

    /// `(name, bytes)` for every input the walker must keep reproducing.
    fn inputs() -> Vec<(String, Vec<u8>)> {
        let mut out = Vec::new();
        for rel in FIXTURES {
            let bytes = test_fixtures::read(rel);
            let name = rel.replace('/', "-");
            out.push((name.clone(), bytes.clone()));
            out.push((
                format!("{name}-cut-tail"),
                bytes[..bytes.len() - CUT_TAIL].to_vec(),
            ));
            let (last, last_size) = tags(&bytes)
                .last()
                .copied()
                .map(|(off, _, size)| (off, size))
                .expect("fixture carries tags");
            let last_body_ends = last + last_size;
            out.push((
                format!("{name}-cut-last-tag-body"),
                bytes[..last_body_ends.saturating_sub(1)].to_vec(),
            ));
            out.push((
                format!("{name}-cut-previous-tag-size"),
                bytes[..bytes.len() - 4].to_vec(),
            ));
            out.push((
                format!("{name}-header-only"),
                bytes[..FLV_HEADER_PLUS_PREV].to_vec(),
            ));
            out.push((
                format!("{name}-cut-before-first-tag-body"),
                bytes[..FLV_HEADER_PLUS_PREV + TAG_HEADER_LEN + 5].to_vec(),
            ));
            if let Some((victim, size)) = mid_video_tag(&bytes) {
                let mut inflated = bytes.clone();
                let bad = u32::try_from(size + 5).expect("DataSize fits");
                inflated[victim + 1..victim + 4].copy_from_slice(&bad.to_be_bytes()[1..]);
                out.push((format!("{name}-inflated-datasize"), inflated));

                let mut garbled = bytes.clone();
                garbled[victim..victim + TAG_HEADER_LEN].fill(0xFF);
                out.push((format!("{name}-garbled-tag-header"), garbled));
            }
        }
        out
    }

    /// One record per input: the tag count, the damaged offsets, the
    /// truncated-tail flag and every tag, in the walker's own order.
    fn render(name: &str, bytes: &[u8]) -> String {
        match iter_tags(bytes) {
            Ok(walk) => {
                let (tags, damaged, truncated_tail) =
                    (walk.tags, walk.damaged, walk.truncated_tail);
                let mut line = format!(
                    "{name} tags={} damaged={damaged:?} truncated_tail={truncated_tail}",
                    tags.len()
                );
                for tag in &tags {
                    let FlvTag {
                        offset,
                        tag_type,
                        timestamp,
                        body,
                    } = tag;
                    write!(
                        line,
                        "\n  offset={offset} type={} timestamp={timestamp} body_len={}",
                        tag_type.to_byte(),
                        body.len()
                    )
                    .expect("write to String");
                }
                line.push('\n');
                line
            }
            Err(e) => format!("{name} error={e}\n"),
        }
    }

    fn golden_path() -> PathBuf {
        test_fixtures::path(GOLDEN)
    }

    #[test]
    fn the_tag_walk_reproduces_its_golden() {
        let mut actual = String::new();
        for (name, bytes) in &inputs() {
            actual.push_str(&render(name, bytes));
        }
        let path = golden_path();
        if env::var_os(REGENERATE_ENV).is_some() {
            assert!(
                env::var_os(CI_ENV).is_none(),
                "{REGENERATE_ENV} rewrites a committed golden and is refused under {CI_ENV}"
            );
            fs::write(&path, &actual).unwrap_or_else(|e| panic!("write {path:?}: {e}"));
            return;
        }
        let expected = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {path:?}: {e}"));
        assert_eq!(
            actual, expected,
            "the tag walk changed; the golden was recorded from the walker before the move and is never re-blessed"
        );
    }

    /// The record covers damage and truncation, not only clean fixtures: a walk
    /// that stopped noticing either would still match a record of fixtures only.
    #[test]
    fn the_record_exercises_damage_truncation_and_refusal() {
        let text = fs::read_to_string(golden_path()).expect("the golden is committed");
        assert!(
            text.lines().any(|line| {
                line.split_once("damaged=[")
                    .and_then(|(_, rest)| rest.split_once(']'))
                    .is_some_and(|(spans, _)| !spans.is_empty())
            }),
            "a damaged span is recorded"
        );
        assert!(
            text.contains("truncated_tail=true"),
            "a truncated tail is recorded"
        );
        assert!(
            text.contains(" error="),
            "an unrecoverable input is recorded"
        );
    }
}

/// Build an AAC `esds` from a raw `AudioSpecificConfig` byte slice (mirrors the
/// `ts_demux` AAC path).
///
/// `pub(crate)`: reused by [`crate::flv_stream::StreamingFlvDemux`] (#738).
pub(crate) fn build_aac_esds(asc_bytes: Vec<u8>) -> EsdsBox {
    EsdsBox::for_stream(
        AUDIO_ES_ID,
        OTI_MPEG4_AUDIO,
        STREAM_TYPE_AUDIO,
        0,
        0,
        Some(asc_bytes),
    )
}

/// Sampling rate in Hz from a parsed ASC: the explicit escape rate if present,
/// else the `samplingFrequencyIndex` table (ISO/IEC 14496-3 §1.6.3.4 Table
/// 1.10), via the crate's single copy of it
/// ([`SamplingFrequencyIndex::table_hz`]). Returns 0 when the index determines
/// no rate (reserved, or the escape form with no explicit value).
///
/// `pub(crate)`: reused by [`crate::flv_stream::StreamingFlvDemux`] (#738).
pub(crate) fn asc_rate_hz(asc: &AudioSpecificConfig) -> u32 {
    asc.effective_sampling_frequency().unwrap_or(0)
}

/// Coded dimensions from an AVC sequence header's `avcC` (the SPS it carries),
/// as the `u16` pair the IR's [`CodecConfig::Avc`] stores.
///
/// A missing or undecodable SPS yields `(0, 0)` — the pre-existing "unknown"
/// sentinel, and the same one [`crate::ts_demux`] uses when a probe cannot
/// resolve dimensions. A dimension that *is* decoded but does not fit `u16`
/// (a corrupt or hostile SPS; the field itself is unbounded in the grammar) is
/// an error: the previous `as u16` silently truncated it (70 000 → 4 464), and
/// a container that misdescribes its own coded size is worse than no
/// dimensions at all.
pub(crate) fn avc_dimensions(
    config: &AVCConfigurationBox,
) -> core::result::Result<(u16, u16), FlvError> {
    let Some(info) = config
        .config
        .sps
        .first()
        .and_then(|sps| broadcast_bitstream::sps::decode_avc_sps(sps.get()).ok())
    else {
        return Ok((0, 0));
    };
    for (value, field) in [(info.width(), "width"), (info.height(), "height")] {
        if value > u16::MAX as u32 {
            return Err(FlvError::Codec(Error::InvalidInput(match field {
                "height" => "FLV avcC height does not fit 16 bits",
                _ => "FLV avcC width does not fit 16 bits",
            })));
        }
    }
    Ok((info.width() as u16, info.height() as u16))
}

// ---------------------------------------------------------------------------
// FlvMuxStage — Stage<In = MuxInput, Out = MuxOutput>
// ---------------------------------------------------------------------------

/// The `onMetaData` `duration` value a file's body is written with and then
/// patched to the stream's real length at [`Stage::finish`]: a `Number` is a
/// fixed 8-byte double, so the patch never changes a byte count.
const META_DURATION_PLACEHOLDER_SECONDS: f64 = 0.0;
/// Mux FLV tags from a live sample stream (Adobe FLV v10.1 Annex E) — the
/// stage form of the FLV container muxer.
///
/// [`MuxInput::Track`] announcements are collected until the first tag is
/// written; the FLV header (its `TypeFlags` (§E.2)), the minimal `onMetaData`
/// script tag (duration / width / height / codec ids) and the AVC
/// sequence-header (`avcC`) and AAC sequence-header (ASC) tags all go out
/// before the first frame tag. Frame tags leave in the order the samples
/// arrive, so the input must already be in decode order across tracks: put an
/// [`InterleaveStage`](crate::mux_stage::InterleaveStage) in front of it. The
/// stage holds no sample.
///
/// Only [`CodecConfig::Avc`] video and [`CodecConfig::Aac`] audio are carried;
/// any other codec is rejected with [`FlvError::UnsupportedCodec`] when it is
/// announced, since no FLV tag can represent it.
///
/// The file's `duration` is a whole-stream fact in the `onMetaData` tag, which
/// precedes every frame tag: it is written as a zero placeholder and patched
/// by [`Stage::finish`] with [`MuxOutput::BytesAt`] — the one output that
/// needs a seekable sink. An output written to a pipe keeps the placeholder.
#[derive(Debug, Default, Clone)]
pub struct FlvMuxStage {
    stream: FlvTagStream,
    out: VecDeque<MuxOutput>,
    started: bool,
    meta_patch: Option<u64>,
    /// An `onMetaData` body written verbatim instead of the generated one,
    /// so a remux keeps the source file's script tag byte for byte.
    metadata_body: Option<Vec<u8>>,
}

impl FlvMuxStage {
    /// Create a new FLV muxer stage.
    pub fn new() -> Self {
        Self::default()
    }

    /// Write `body` as the `onMetaData` script tag instead of the body this
    /// crate generates, so a remux of a file whose tag it read through
    /// [`rtmp_runtime::flv::OnMetadata`] keeps that tag byte for byte.
    #[must_use]
    pub fn with_metadata_body(mut self, body: Vec<u8>) -> Self {
        self.metadata_body = Some(body);
        self
    }

    /// Write the FLV header, `onMetaData` and the sequence-header tags, once.
    ///
    /// The metadata body goes out with a zero duration and is patched whole by
    /// [`Stage::finish`]: a `Number` is a fixed 8-byte double and the property
    /// set does not otherwise change, so the patch never changes a byte count.
    fn start(&mut self) -> core::result::Result<(), FlvError> {
        if self.started {
            return Ok(());
        }
        let header = FlvHeader::new(self.stream.has_audio(), self.stream.has_video())
            .try_to_bytes()
            .map_err(|e| Error::FieldOverflow(field_overflow(e)))?;
        let header_len = header.len();
        self.out.push_back(MuxOutput::Bytes(header.into()));
        let mut tags = self
            .stream
            .opening_tags(Some(META_DURATION_PLACEHOLDER_SECONDS))?;
        if let Some(body) = self.metadata_body.take() {
            for tag in &mut tags {
                if tag.tag_type == TagType::Script {
                    tag.body = body.clone();
                }
            }
        } else {
            self.meta_patch = Some(u64::try_from(header_len + TAG_HEADER_LEN).unwrap_or(u64::MAX));
        }
        for tag in &tags {
            let mut buf = Vec::new();
            tag.write_into(&mut buf)?;
            self.out.push_back(MuxOutput::Bytes(buf.into()));
        }
        self.started = true;
        Ok(())
    }
}

impl Stage for FlvMuxStage {
    type In<'a> = MuxInput;
    type Out = MuxOutput;
    type Error = FlvError;

    fn feed(&mut self, input: MuxInput, _now: Instant) -> core::result::Result<(), FlvError> {
        input.require_clear("FLV").map_err(FlvError::Codec)?;
        match input {
            MuxInput::Track(spec) => {
                if self.started {
                    return Err(FlvError::TrackAfterStart);
                }
                self.stream.announce(*spec)
            }
            MuxInput::TrackRemoved { .. } => Err(FlvError::TrackRemovedAfterStart),
            MuxInput::Sample { track, sample } => {
                self.start()?;
                if let Some(bytes) = self.stream.push_framed(track, sample)? {
                    self.out.push_back(MuxOutput::Bytes(bytes.into()));
                }
                Ok(())
            }
            MuxInput::Discontinuity { .. } => {
                self.stream.discontinuity();
                Ok(())
            }
            MuxInput::Flush => Ok(()),
        }
    }

    fn poll(&mut self) -> Option<MuxOutput> {
        self.out.pop_front()
    }

    fn finish(&mut self) -> core::result::Result<(), FlvError> {
        if let Some(offset) = self.meta_patch.take() {
            let seconds = self.stream.duration_seconds();
            let body = self.stream.meta_body(Some(seconds))?;
            self.out.push_back(MuxOutput::BytesAt {
                offset,
                bytes: body.into(),
            });
        }
        Ok(())
    }
}

/// One announced FLV track: its spec and how FLV carries it.
#[derive(Debug, Clone)]
struct FlvTrack {
    spec: TrackSpec,
    carriage: Carriage,
    /// Its multitrack id: the n-th track of a media type is track n - 1
    /// ([`rtmp_runtime::flv::track_ids`]).
    track_id: ExTrackId,
}

/// The FLV tag pipeline [`FlvMuxStage`] drives and [`crate::rtmp::RtmpMuxStage`]
/// reuses: track announcements, the opening tags (metadata and sequence
/// headers), and the frame tags of already-ordered samples.
#[derive(Debug, Default, Clone)]
pub(crate) struct FlvTagStream {
    tracks: Vec<FlvTrack>,
    durations: Vec<u64>,
    /// The last emitted frame tag's timestamp, if any.
    last_written_ms: Option<u32>,
    /// The last sample's duration per track, in FLV milliseconds.
    last_duration_ms: Vec<u32>,
    /// FLV has one non-decreasing millisecond timeline and no discontinuity
    /// marker, so a break is expressed by rebasing: this offset is added to
    /// every later sample's timestamp so the first tag after the break
    /// continues from [`Self::last_written_ms`] plus the triggering track's
    /// last duration ([`BreakRebase::continue_from`]).
    rebase: BreakRebase,
    /// A break is waiting for the first sample after it (that sample computes
    /// the new offset).
    pending_discontinuity: bool,
    /// The tag body being built, reused by every frame tag.
    scratch: Vec<u8>,
}

impl FlvTagStream {
    /// Announce a track: a codec with no FLV carriage is refused.
    pub(crate) fn announce(&mut self, spec: TrackSpec) -> core::result::Result<(), FlvError> {
        if self.tracks.iter().any(|t| t.spec.track_id == spec.track_id) {
            return Err(FlvError::DuplicateTrack {
                track: spec.track_id.value(),
            });
        }
        let carriage = flv_codec::carriage(&spec.config).ok_or(FlvError::UnsupportedCodec {
            codec: spec.config.name(),
        })?;
        let same_kind = self
            .tracks
            .iter()
            .filter(|t| t.carriage.is_video() == carriage.is_video())
            .count();
        if u8::try_from(same_kind).is_err() {
            return Err(FlvError::Codec(Error::InvalidInput(
                "FLV carries at most 256 tracks of a media type",
            )));
        }
        self.tracks.push(FlvTrack {
            spec,
            carriage,
            track_id: ExTrackId::DEFAULT,
        });
        self.durations.push(0);
        self.last_duration_ms.push(0);
        self.number_tracks();
        Ok(())
    }

    /// Put the legacy carriage first within each media type, so track 0
    /// (the one a reader without Enhanced RTMP plays) is AVC or AAC/MP3
    /// whenever the stream has one, then number the tracks the way
    /// [`rtmp_runtime::flv::track_ids`] does. Tracks are announced before
    /// any frame, so no id has been written yet.
    fn number_tracks(&mut self) {
        self.tracks.sort_by_key(|t| !t.carriage.is_legacy());
        let mut video = 0u8;
        let mut audio = 0u8;
        for track in &mut self.tracks {
            let next = if track.carriage.is_video() {
                &mut video
            } else {
                &mut audio
            };
            track.track_id = ExTrackId::new(*next);
            *next = next.saturating_add(1);
        }
    }

    pub(crate) fn has_video(&self) -> bool {
        self.tracks.iter().any(|t| t.carriage.is_video())
    }

    pub(crate) fn has_audio(&self) -> bool {
        self.tracks.iter().any(|t| !t.carriage.is_video())
    }

    fn specs(&self) -> Vec<TrackSpec> {
        self.tracks.iter().map(|t| t.spec.clone()).collect()
    }

    /// The `onMetaData` body as the file writer emits it, with the duration
    /// taken from `duration` (`None` for a live stream, which has no length to
    /// state).
    fn meta_body(&self, duration: Option<f64>) -> core::result::Result<Vec<u8>, FlvError> {
        on_metadata_body(&self.specs(), duration, None, None)
    }

    /// The tags a file writes before its first frame tag: `onMetaData`, then
    /// the video and audio sequence headers, each at timestamp 0.
    pub(crate) fn opening_tags(
        &self,
        duration: Option<f64>,
    ) -> core::result::Result<Vec<OutTag>, FlvError> {
        let body = self.meta_body(duration)?;
        let mut tags = vec![OutTag {
            tag_type: TagType::Script,
            timestamp: 0,
            body,
        }];
        for payload in flv_sequence_header_payloads(&self.specs())? {
            tags.push(OutTag {
                tag_type: match payload.kind {
                    FlvPayloadKind::Video => TagType::Video,
                    FlvPayloadKind::Audio => TagType::Audio,
                },
                timestamp: payload.timestamp_ms,
                body: payload.body,
            });
        }
        Ok(tags)
    }

    /// Per-sample bookkeeping shared by [`Self::push`] and
    /// [`Self::push_framed`]: the track's duration, the FLV millisecond
    /// timestamp and a pending timeline break. `None` when the sample has no
    /// decode time (nothing is written for it).
    fn prepare(
        &mut self,
        index: usize,
        sample: &Sample,
    ) -> core::result::Result<Option<u32>, FlvError> {
        let ticks = u64::from(sample.timing.and_then(|t| t.duration()).unwrap_or(0));
        self.durations[index] = self.durations[index].saturating_add(ticks);
        if sample.timing.and_then(|t| t.dts()).is_none() {
            return Ok(None);
        }
        let duration_ticks = i64::try_from(ticks).unwrap_or(i64::MAX);
        self.last_duration_ms[index] =
            u32::try_from(ticks_to_ms(duration_ticks, self.tracks[index].spec.timescale)?.max(0))
                .unwrap_or(u32::MAX);
        self.rebase_if_pending(index, sample)?;
        let timestamp =
            self.sample_ms(index, sample)?
                .ok_or(FlvError::Codec(Error::InvalidInput(
                    "FLV frame tag needs a sample DTS",
                )))?;
        Ok(Some(timestamp))
    }

    /// Store one sample and return every frame tag that is now safely ordered.
    pub(crate) fn push(
        &mut self,
        track: TrackId,
        sample: Sample,
    ) -> core::result::Result<Vec<OutTag>, FlvError> {
        sample.require_no_key_group(track, "the FLV muxer")?;
        let Some(index) = self.tracks.iter().position(|t| t.spec.track_id == track) else {
            return Err(Error::UnannouncedTrack { track }.into());
        };
        let Some(timestamp) = self.prepare(index, &sample)? else {
            return Ok(Vec::new());
        };
        let tag = self.frame_tag(index, timestamp, &sample)?;
        let tags = vec![tag];
        self.note_written(&tags);
        Ok(tags)
    }

    /// One sample as complete FLV file tag bytes (`[Tag][PreviousTagSize]`),
    /// or `None` when the sample carries no decode time. The body is built in
    /// the stream's reusable scratch buffer and the tag is written once into
    /// the returned buffer.
    pub(crate) fn push_framed(
        &mut self,
        track: TrackId,
        sample: Sample,
    ) -> core::result::Result<Option<Vec<u8>>, FlvError> {
        sample.require_no_key_group(track, "the FLV muxer")?;
        let Some(index) = self.tracks.iter().position(|t| t.spec.track_id == track) else {
            return Err(Error::UnannouncedTrack { track }.into());
        };
        let Some(timestamp) = self.prepare(index, &sample)? else {
            return Ok(None);
        };
        let FlvTrack {
            spec,
            carriage,
            track_id,
        } = &self.tracks[index];
        let tag_type = if carriage.is_video() {
            TagType::Video
        } else {
            TagType::Audio
        };
        frame_body_into(spec, *carriage, *track_id, &sample, &mut self.scratch)?;
        let body_len = self.scratch.len();
        let head = RtmpFlvTag::new(tag_type, timestamp, &self.scratch);
        let tag_len = head.serialized_len();
        let mut out = alloc::vec![0u8; tag_len];
        let written = head
            .serialize_into(&mut out)
            .map_err(|e| Error::FieldOverflow(field_overflow(e)))?;
        out.truncate(written);
        if body_len + TAG_HEADER_LEN + PREV_TAG_SIZE_LEN != tag_len {
            return Err(Error::InvalidInput("FLV tag framing length changed").into());
        }
        self.last_written_ms = Some(self.last_written_ms.map_or(timestamp, |p| p.max(timestamp)));
        Ok(Some(out))
    }

    /// Express a timeline break on the one non-decreasing FLV millisecond
    /// timeline: rebase the first tag after it so it continues from the last
    /// written timestamp plus the triggering track's last duration.
    pub(crate) fn discontinuity(&mut self) {
        self.pending_discontinuity = true;
    }

    /// Compute the new [`Self::rebase_ms`] for the first sample after a break.
    fn rebase_if_pending(
        &mut self,
        index: usize,
        sample: &Sample,
    ) -> core::result::Result<(), FlvError> {
        if !core::mem::take(&mut self.pending_discontinuity) {
            return Ok(());
        }
        let Some(last) = self.last_written_ms else {
            return Ok(());
        };
        let Some(dts) = sample.timing.and_then(|t| t.dts()) else {
            return Ok(());
        };
        let natural = ticks_to_ms(dts, self.tracks[index].spec.timescale)?;
        let target = i64::from(last).saturating_add(i64::from(self.last_duration_ms[index]));
        self.rebase = BreakRebase::continue_from(target, natural);
        Ok(())
    }

    /// Record the newest timestamp written to the stream.
    fn note_written(&mut self, tags: &[OutTag]) {
        if let Some(last) = tags.last() {
            self.last_written_ms = Some(
                self.last_written_ms
                    .map_or(last.timestamp, |previous| previous.max(last.timestamp)),
            );
        }
    }

    /// A sample's FLV tag `Instant` in milliseconds (§E.4.1).
    fn sample_ms(
        &self,
        index: usize,
        sample: &Sample,
    ) -> core::result::Result<Option<u32>, FlvError> {
        let Some(dts) = sample.timing.and_then(|t| t.dts()) else {
            return Ok(None);
        };
        let ms = self
            .rebase
            .apply(ticks_to_ms(dts, self.tracks[index].spec.timescale)?)
            .max(0);
        u32::try_from(ms).map(Some).map_err(|_| {
            FlvError::Codec(Error::InvalidInput(
                "FLV tag timestamp does not fit the 32-bit millisecond clock",
            ))
        })
    }

    /// One sample's frame tag: a `VIDEODATA` (§E.4.3) or `AUDIODATA` (§E.4.2)
    /// tag body at the sample's own DTS.
    fn frame_tag(
        &self,
        index: usize,
        timestamp: u32,
        sample: &Sample,
    ) -> core::result::Result<OutTag, FlvError> {
        let FlvTrack {
            spec,
            carriage,
            track_id,
        } = &self.tracks[index];
        let body = frame_body(spec, *carriage, *track_id, sample)?;
        let tag_type = if carriage.is_video() {
            TagType::Video
        } else {
            TagType::Audio
        };
        Ok(OutTag {
            tag_type,
            timestamp,
            body,
        })
    }

    /// The longest track's total sample duration, in seconds.
    pub(crate) fn duration_seconds(&self) -> f64 {
        let mut max = META_DURATION_PLACEHOLDER_SECONDS;
        for (index, ticks) in self.durations.iter().enumerate() {
            let secs = *ticks as f64 / f64::from(self.tracks[index].spec.timescale.get());
            if secs > max {
                max = secs;
            }
        }
        max
    }
}

/// A tag ready to serialise: its type, timestamp (ms) and fully-built body.
pub(crate) struct OutTag {
    tag_type: TagType,
    timestamp: u32,
    body: Vec<u8>,
}

impl OutTag {
    /// Append this tag's framing to `out` through the shared FLV codec.
    fn write_into(&self, out: &mut Vec<u8>) -> core::result::Result<(), FlvError> {
        let tag = RtmpFlvTag::new(self.tag_type, self.timestamp, &self.body);
        let len = tag.serialized_len();
        let start = out.len();
        out.resize(start + len, 0);
        let written = tag.serialize_into(&mut out[start..]).map_err(|e| {
            out.truncate(start);
            Error::FieldOverflow(field_overflow(e))
        })?;
        out.truncate(start + written);
        Ok(())
    }

    /// The tag's body — the bytes an RTMP Audio/Video/Data message carries
    /// (Adobe RTMP 1.0 §7.1.4/§7.1.5).
    pub(crate) fn body(&self) -> &[u8] {
        &self.body
    }

    /// The tag's `TagType` (§E.4.1).
    pub(crate) fn tag_type(&self) -> TagType {
        self.tag_type
    }

    /// The tag's `Instant` in milliseconds (§E.4.1).
    pub(crate) fn timestamp(&self) -> u32 {
        self.timestamp
    }
}

/// The message an `onMetaData` refusal carries into
/// [`FlvError::Codec`]: the AMF0 body was usable but describes no track, or a
/// `source` body is not an `onMetaData` body.
fn metadata_refusal(error: &RtmpError) -> &'static str {
    match error {
        RtmpError::Malformed { .. } => "FLV onMetaData body is not an onMetaData script tag",
        _ => "FLV onMetaData without a carried video or audio track",
    }
}

/// A header/body serialize error from the shared FLV codec: the field that did
/// not fit, or any other structural refusal, reaches the caller typed.
fn flv_codec_error(error: RtmpError) -> FlvError {
    match error {
        RtmpError::FieldOverflow(overflow) => FlvError::Codec(Error::FieldOverflow(overflow)),
        other => FlvError::Tag(other),
    }
}

/// The `FieldOverflow` behind a shared-codec serialize error: the only failure
/// a tag or header serializer can have is a field that did not fit.
fn field_overflow(error: RtmpError) -> broadcast_core::error::FieldOverflow {
    match error {
        RtmpError::FieldOverflow(overflow) => overflow,
        _ => broadcast_core::error::FieldOverflow::new("FLV tag", 0, 0),
    }
}

/// Every track of `tracks`, refusing a codec FLV cannot carry, and
/// [`FlvError::NoSupportedTrack`] for none.
fn carried_tracks(tracks: &[TrackSpec]) -> core::result::Result<&[TrackSpec], FlvError> {
    for t in tracks {
        flv_codec::carriage(&t.config).ok_or(FlvError::UnsupportedCodec {
            codec: t.config.name(),
        })?;
    }
    if tracks.is_empty() {
        return Err(FlvError::NoSupportedTrack);
    }
    Ok(tracks)
}

/// This audio track's `SoundType` (mono/stereo, §E.4.2) from its channel
/// count. Defensive default (stereo) if `at` isn't [`CodecConfig::Aac`].
fn audio_sound_type(at: &TrackSpec) -> SoundType {
    match &at.config {
        CodecConfig::Aac { channel_count, .. } => {
            AudioTagHeader::sound_type_for_channels(*channel_count)
        }
        _ => SoundType::Stereo,
    }
}

/// One sample's frame tag body: the Annex E `AVCVIDEOPACKET` (§E.4.3.2) or
/// `AACAUDIODATA` (§E.4.2.2), or the E-RTMP coded frames of its FourCC
/// (`CodedFrames`, or `CodedFramesX` when an AVC/HEVC/VVC `CompositionTime`
/// is zero, "Enhanced Video").
fn frame_body(
    spec: &TrackSpec,
    carriage: Carriage,
    track_id: ExTrackId,
    sample: &Sample,
) -> core::result::Result<Vec<u8>, FlvError> {
    let mut body = Vec::new();
    frame_body_into(spec, carriage, track_id, sample, &mut body)?;
    Ok(body)
}

/// [`frame_body`] writing into `out` (cleared first): the body is copied
/// straight into the caller's buffer, not into a temporary `Vec` first.
fn frame_body_into(
    spec: &TrackSpec,
    carriage: Carriage,
    track_id: ExTrackId,
    sample: &Sample,
    out: &mut Vec<u8>,
) -> core::result::Result<(), FlvError> {
    out.clear();
    if track_id != ExTrackId::DEFAULT {
        return multitrack_frame_body_into(spec, carriage, track_id, sample, out);
    }
    let composition = || {
        composition_time_ms(
            sample.composition_offset()?.map_or(0, i64::from),
            spec.timescale,
        )
    };
    let frame_type = if sample.flags.is_sync {
        FrameType::Keyframe
    } else {
        FrameType::Inter
    };
    match carriage {
        Carriage::LegacyAvc => {
            let mut header = VideoTagHeader::new(
                frame_type,
                CodecId::Avc,
                Some(AvcPacketType::Nalu),
                Some(composition()?),
            );
            header.data = &sample.data;
            serialize_into_vec(&header, out)
        }
        Carriage::LegacyAac => {
            let mut header = AudioTagHeader::new(
                SoundFormat::Aac,
                SOUND_RATE_44K,
                SOUND_SIZE_16BIT,
                audio_sound_type(spec),
                Some(AacPacketType::Raw),
            );
            header.data = &sample.data;
            serialize_into_vec(&header, out)
        }
        Carriage::LegacyMp3 => {
            let (sample_rate, channel_count) = flv_codec::audio_shape(&spec.config);
            let mut header = AudioTagHeader::new(
                SoundFormat::Mp3,
                flv_codec::legacy_mp3_rate(sample_rate).unwrap_or(SOUND_RATE_44K),
                SOUND_SIZE_16BIT,
                AudioTagHeader::sound_type_for_channels(channel_count),
                None,
            );
            header.data = &sample.data;
            serialize_into_vec(&header, out)
        }
        Carriage::Video(fourcc) => {
            let comp = composition()?;
            let mut track = ExVideoTrack::new(fourcc, &sample.data);
            let packet_type = match (fourcc.has_composition_time(), comp) {
                (true, 0) => VideoPacketType::CodedFramesX,
                (true, _) => {
                    track = track.with_composition_time(comp);
                    VideoPacketType::CodedFrames
                }
                (false, 0) => VideoPacketType::CodedFrames,
                (false, _) => {
                    return Err(FlvError::Codec(Error::InvalidInput(
                        "FLV E-RTMP codec without a CompositionTime given a reordered sample",
                    )));
                }
            };
            let tag = ExVideoTag::single(frame_type, packet_type, track);
            serialize_into_vec(&tag, out)
        }
        Carriage::Audio(fourcc) => {
            let tag = ExAudioTag::single(
                AudioPacketType::CodedFrames,
                ExAudioTrack::new(fourcc, &sample.data),
            );
            serialize_into_vec(&tag, out)
        }
    }
}

fn serialize_into_vec(
    value: &impl Serialize<Error = RtmpError>,
    out: &mut Vec<u8>,
) -> core::result::Result<(), FlvError> {
    out.clear();
    out.resize(value.serialized_len(), 0);
    let written = value.serialize_into(out).map_err(flv_codec_error)?;
    out.truncate(written);
    Ok(())
}

/// One sample of a track after the first of its media type: an E-RTMP
/// `OneTrack` multitrack message of its FourCC (a legacy AVC/AAC track uses
/// `avc1`/`mp4a`), "Multitrack Streaming via Enhanced RTMP".
fn multitrack_frame_body_into(
    spec: &TrackSpec,
    carriage: Carriage,
    track_id: ExTrackId,
    sample: &Sample,
    out: &mut Vec<u8>,
) -> core::result::Result<(), FlvError> {
    let frame_type = if sample.flags.is_sync {
        FrameType::Keyframe
    } else {
        FrameType::Inter
    };
    let video = match carriage {
        Carriage::LegacyAvc => Some(VideoFourCc::Avc),
        Carriage::Video(fourcc) => Some(fourcc),
        Carriage::LegacyAac | Carriage::LegacyMp3 | Carriage::Audio(_) => None,
    };
    if let Some(fourcc) = video {
        let comp = composition_time_ms(
            sample.composition_offset()?.map_or(0, i64::from),
            spec.timescale,
        )?;
        let mut track = ExVideoTrack::new(fourcc, &sample.data).with_track_id(track_id);
        let packet_type = match (fourcc.has_composition_time(), comp) {
            (true, 0) => VideoPacketType::CodedFramesX,
            (true, _) => {
                track = track.with_composition_time(comp);
                VideoPacketType::CodedFrames
            }
            (false, 0) => VideoPacketType::CodedFrames,
            (false, _) => {
                return Err(FlvError::Codec(Error::InvalidInput(
                    "FLV E-RTMP codec without a CompositionTime given a reordered sample",
                )));
            }
        };
        let tag = ExVideoTag::new(
            frame_type,
            packet_type,
            ExVideoBody::Tracks(ExTracks::Multitrack {
                multitrack_type: AvMultitrackType::OneTrack,
                tracks: vec![track],
            }),
        );
        return serialize_into_vec(&tag, out);
    }
    let fourcc = match carriage {
        Carriage::Audio(fourcc) => fourcc,
        Carriage::LegacyMp3 => AudioFourCc::Mp3,
        _ => AudioFourCc::Aac,
    };
    let tag = ExAudioTag::new(
        AudioPacketType::CodedFrames,
        ExTracks::Multitrack {
            multitrack_type: AvMultitrackType::OneTrack,
            tracks: vec![ExAudioTrack::new(fourcc, &sample.data).with_track_id(track_id)],
        },
    );
    serialize_into_vec(&tag, out)
}

/// Build one AAC `AudioTagHeader`+`AACAUDIODATA` frame body (§E.4.2):
/// `AudioTagHeader` byte + `AACPacketType::RAW` + the raw AAC access unit.
#[cfg(test)]
fn audio_frame_body(sound_type: SoundType, data: &[u8]) -> Vec<u8> {
    let mut header = AudioTagHeader::new(
        SoundFormat::Aac,
        SOUND_RATE_44K,
        SOUND_SIZE_16BIT,
        sound_type,
        Some(AacPacketType::Raw),
    );
    header.data = data;
    let len = header.serialized_len();
    let mut body = alloc::vec![0u8; len];
    if let Ok(written) = header.serialize_into(&mut body) {
        body.truncate(written);
    }
    body
}

/// Rescale `ticks` (in `timescale`-ticks-per-second) to FLV's millisecond
/// clock ([`FLV_TIMESCALE`]).
///
/// Each sample's [`Sample::timing`] `.dts` is absolute, in its track's own
/// [`TrackSpec::timescale`](crate::pipeline::TrackSpec::timescale), so a live
/// publisher that fed only one batch cannot reset the clock to that batch's
/// start: the absolute value is rescaled here instead.
fn ticks_to_ms(ticks: i64, timescale: Timescale) -> Result<i64> {
    Ok(rescale_i64(
        ticks,
        timescale,
        FLV_TIMESCALE,
        Rounding::TowardZero,
    ))
}

/// [`ticks_to_ms`] for the RTMP/FLV payload path: a negative value (a DTS
/// before the clock origin) clamps to 0, but a value past the 32-bit
/// millisecond clock is an error rather than a silent `as u32` wrap (#1129).
fn clamped_ms(ticks: i64, timescale: Timescale) -> core::result::Result<u32, FlvError> {
    u32::try_from(ticks_to_ms(ticks, timescale)?.max(0)).map_err(|_| {
        FlvError::Codec(Error::InvalidInput(
            "FLV tag timestamp does not fit the 32-bit millisecond clock",
        ))
    })
}

/// The `CompositionTime` field of an `AVCVIDEOPACKET` (§E.4.3.2) is a signed
/// 24-bit value in FLV's millisecond clock. `offset` is in `timescale` ticks,
/// so it is rescaled first; a value that does not fit SI24 is an error rather
/// than a silent truncation.
fn composition_time_ms(offset: i64, timescale: Timescale) -> core::result::Result<i32, FlvError> {
    let ms = ticks_to_ms(offset, timescale)?;
    if ms < SI24_MIN as i64 || ms > SI24_MAX as i64 {
        return Err(FlvError::Codec(Error::InvalidInput(
            "FLV CompositionTime does not fit the signed 24-bit field",
        )));
    }
    Ok(ms as i32)
}

/// One track's FLV tag *body* — the bytes an RTMP `send_video`/`send_audio`
/// message must carry (Adobe RTMP 1.0 §7.1.4/§7.1.5) — **without** FLV tag or
/// file framing (issue #934): no `TagType`/`DataSize`/`Instant` tag header,
/// no trailing `PreviousTagSize`. An RTMP message already carries its own
/// type + timestamp framing, so only the tag *body* belongs on the wire.
///
/// Built by [`flv_sequence_header_payloads`] (the `avcC`/ASC bodies, sent
/// once) and [`flv_frame_payload`] (the per-frame bodies, sent continuously) —
/// see either for the exact byte layout, which is identical to what
/// [`FlvMuxStage`] writes into each of its FLV tags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlvPayload {
    /// Video or audio.
    pub kind: FlvPayloadKind,
    /// This payload's FLV tag `Instant` equivalent, in milliseconds — the
    /// DTS an RTMP message carries in its message header.
    pub timestamp_ms: u32,
    /// The tag body: `VideoTagHeader`+`AVCVIDEOPACKET` (§E.4.3) or
    /// `AudioTagHeader`+`AACAUDIODATA` (§E.4.2).
    pub body: Vec<u8>,
}

/// [`FlvPayload`]'s track kind.
///
/// `#[non_exhaustive]`: FLV's mainstream today is AVC video + AAC audio only
/// (see the module doc); a future carried codec is additive, not a breaking
/// match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum FlvPayloadKind {
    /// A `VideoTagHeader`+`AVCVIDEOPACKET` body (§E.4.3).
    Video,
    /// An `AudioTagHeader`+`AACAUDIODATA` body (§E.4.2).
    Audio,
}

impl FlvPayloadKind {
    /// The FLV tag-type token this payload kind corresponds to (issue #204).
    pub fn name(&self) -> &'static str {
        match self {
            FlvPayloadKind::Video => "video",
            FlvPayloadKind::Audio => "audio",
        }
    }
}

broadcast_core::impl_spec_display!(FlvPayloadKind);

/// The sequence-header payloads of `tracks` (issue #934) — the bodies a
/// downstream RTMP consumer needs **once**, before any frame payload, to
/// initialise its decoders: the first track of each media type in its
/// single-track form (Annex E AVC/AAC, or the E-RTMP `SequenceStart` of its
/// FourCC), every further one as an E-RTMP multitrack message with its track
/// id. A codec whose frames carry their own configuration (AC-3, E-AC-3,
/// MP3) has none. The bodies are [`rtmp_runtime::flv::publish_open`]'s, so a
/// file and a publish open the same way. Instant is always 0.
pub fn flv_sequence_header_payloads(
    tracks: &[TrackSpec],
) -> core::result::Result<Vec<FlvPayload>, FlvError> {
    let (described, colors) = described_with_color(carried_tracks(tracks)?)?;
    let plan =
        rtmp_runtime::flv::publish_open_with_color(&described, &colors).map_err(flv_codec_error)?;
    Ok(plan
        .into_iter()
        .filter_map(|message| match message {
            rtmp_runtime::flv::PublishMessage::SequenceHeader {
                message_type_id,
                body,
            } => Some(FlvPayload {
                kind: if message_type_id == rtmp_runtime::message::MessageTypeId::Video {
                    FlvPayloadKind::Video
                } else {
                    FlvPayloadKind::Audio
                },
                timestamp_ms: 0,
                body,
            }),
            _ => None,
        })
        .collect())
}

/// Build one sample's `VIDEODATA`/`AUDIODATA` payload body (issue #934) —
/// the same tag-body layout [`FlvMuxStage`] writes into each frame tag,
/// without file/tag framing, as the first track of its media type (track 0).
/// `None` for a track FLV has no tag kind for.
/// Each sample's `Sample::timing` `.dts` (absolute, in its track's own
/// timescale) is rescaled to FLV's millisecond clock.
pub fn flv_frame_payload(
    spec: &TrackSpec,
    sample: &Sample,
) -> core::result::Result<Option<FlvPayload>, FlvError> {
    let Some(carriage) = flv_codec::carriage(&spec.config) else {
        return Ok(None);
    };
    let Some(dts) = sample.timing.and_then(|t| t.dts()) else {
        return Ok(None);
    };
    let timestamp_ms = clamped_ms(dts, spec.timescale)?;
    let body = frame_body(spec, carriage, ExTrackId::DEFAULT, sample)?;
    Ok(Some(FlvPayload {
        kind: payload_kind(carriage),
        timestamp_ms,
        body,
    }))
}

/// The `avcC` bytes of an AVC track's configuration record.
fn avc_config_bytes(config: &AVCConfigurationBox) -> core::result::Result<Vec<u8>, FlvError> {
    let mut avcc = vec![0u8; config.config.serialized_len()];
    let n = config
        .config
        .serialize_into(&mut avcc)
        .map_err(|e| FlvError::Codec(e.into()))?;
    avcc.truncate(n);
    Ok(avcc)
}

/// Extract the raw `AudioSpecificConfig` bytes from an `esds`'s DecoderSpecificInfo.
fn esds_asc_bytes(esds: &EsdsBox) -> core::result::Result<Vec<u8>, FlvError> {
    esds.es_descriptor
        .decoder_config
        .as_ref()
        .and_then(|dc| dc.decoder_specific_info.as_ref())
        .map(|dsi| dsi.data.clone())
        .ok_or(FlvError::Codec(Error::InvalidInput(
            "AAC esds has no AudioSpecificConfig (DecoderSpecificInfo)",
        )))
}

// --- onMetaData (Adobe FLV v10.1 §E.4.1) — the IR bridge to rtmp-runtime's body --

/// The `onMetaData` body (Adobe FLV v10.1 §E.4.1, AMF0 §2) every FLV/RTMP
/// writer in the workspace emits: the property list
/// [`rtmp_runtime::flv::OnMetadata`] builds from `tracks` (the tag-body
/// owner, issue #4237), so a file muxed by [`FlvMuxStage`] and a stream
/// published over RTMP describe the same tracks with the same bytes.
///
/// `duration` is the only property a caller decides: a file passes the media's
/// own length, a live publisher passes `None`, which omits the key rather than
/// claiming a length. A caller re-reading a file passes the source's script
/// tag as `source`, read under the caller's AMF0 limits (written back byte for byte) and the source's stated file
/// size as `file_size` (a fixed-width AMF0 `Number`, so a file can patch it to
/// its final byte count in place).
///
/// Tracks FLV cannot carry ([`flv_track_kind`]) contribute nothing, but the
/// media must still hold at least one AVC video or AAC audio track.
///
/// # Errors
///
/// [`FlvError::NoSupportedTrack`] when no track is carryable, and
/// [`FlvError::Codec`] wrapping the AMF0 field overflow when a key exceeds
/// its length prefix or a `source` body is not an `onMetaData` body.
pub fn on_metadata_body(
    tracks: &[TrackSpec],
    duration: Option<f64>,
    source: Option<(&[u8], rtmp_runtime::amf0::Amf0Limits)>,
    file_size: Option<u64>,
) -> core::result::Result<Vec<u8>, FlvError> {
    let described = publish_tracks(carried_tracks(tracks)?)?;
    let metadata = OnMetadata::with_session(&described, duration, source, file_size)
        .map_err(|e| FlvError::Codec(Error::InvalidInput(metadata_refusal(&e))))?;
    if source.is_some() {
        return Ok(metadata.raw_body().to_vec());
    }
    metadata.try_to_bytes().map_err(flv_codec_error)
}

/// The tracks of `tracks` an RTMP publish describes, as
/// [`rtmp_runtime::flv::PublishTrack`]s, the legacy carriage first so each
/// media type's track 0 is the one a reader without Enhanced RTMP plays (the
/// order [`FlvMuxStage`] numbers them in): the AVC and AAC ones
/// ([`flv_track_kind`]) with the decoder configuration each needs (`avcC`, or
/// the `AudioSpecificConfig` inside its `esds`). Any other track is left out.
///
/// # Errors
///
/// [`FlvError::Codec`] when an AVC track's configuration record cannot be
/// serialised, or an AAC track's `esds` carries no DecoderSpecificInfo: a
/// publish never opens with an empty decoder configuration.
pub fn publish_tracks(tracks: &[TrackSpec]) -> core::result::Result<Vec<PublishTrack>, FlvError> {
    Ok(described_with_color(tracks)?.0)
}

/// Publish descriptions and, index for index, each one's `colorInfo`.
type DescribedWithColor = (Vec<PublishTrack>, Vec<Option<rtmp_runtime::flv::ColorInfo>>);

/// [`publish_tracks`], with each one's `colorInfo` ([`crate::flv_color_info`]).
fn described_with_color(
    tracks: &[TrackSpec],
) -> core::result::Result<DescribedWithColor, FlvError> {
    let mut out = Vec::new();
    for track in tracks {
        if let Some(described) = publish_track(track)? {
            out.push((described, crate::flv_color::flv_color_info(track)));
        }
    }
    out.sort_by_key(|(track, _)| !track.is_legacy());
    Ok(out.into_iter().unzip())
}

/// The one IR-to-FLV descriptor of `track`: its [`PublishTrack`] when FLV
/// carries its codec, `None` otherwise.
fn publish_track(track: &TrackSpec) -> core::result::Result<Option<PublishTrack>, FlvError> {
    let Some(carriage) = flv_codec::carriage(&track.config) else {
        return Ok(None);
    };
    Ok(Some(match (carriage, &track.config) {
        (
            Carriage::LegacyAvc,
            CodecConfig::Avc {
                config,
                width,
                height,
            },
        ) => PublishTrack::Video {
            width: *width,
            height: *height,
            avc_config: avc_config_bytes(config)?,
        },
        (
            Carriage::LegacyAac,
            CodecConfig::Aac {
                esds,
                channel_count,
                sample_rate,
                ..
            },
        ) => PublishTrack::Audio {
            sample_rate: *sample_rate,
            channel_count: *channel_count,
            asc: esds_asc_bytes(esds)?,
        },
        (Carriage::LegacyMp3, config) => {
            let (sample_rate, channel_count) = flv_codec::audio_shape(config);
            PublishTrack::Mp3 {
                sample_rate,
                channel_count,
            }
        }
        (Carriage::Video(fourcc), config) => {
            let (width, height) = flv_codec::video_shape(config);
            PublishTrack::EnhancedVideo {
                fourcc,
                width,
                height,
                config: flv_codec::sequence_start_record(config)?,
            }
        }
        (Carriage::Audio(fourcc), config) => {
            let (sample_rate, channel_count) = flv_codec::audio_shape(config);
            PublishTrack::EnhancedAudio {
                fourcc,
                sample_rate,
                channel_count,
                config: flv_codec::sequence_start_record(config)?,
            }
        }
        _ => return Ok(None),
    }))
}

/// Whether FLV can carry `config`: AVC video and AAC audio in the Annex E
/// layout (Adobe FLV v10.1 §E.4.3.2 / §E.4.2.2), and HEVC, VVC, AV1, VP9,
/// VP8, Opus, FLAC, AC-3, E-AC-3 and MP3 as Enhanced RTMP v2 FourCCs. Every
/// other codec — including the opaque [`CodecConfig::Data`] track a TS demux
/// keeps — has no FLV tag, so a FLV or RTMP writer excludes it.
#[must_use]
pub fn flv_track_kind(config: &CodecConfig) -> Option<FlvPayloadKind> {
    flv_codec::carriage(config).map(payload_kind)
}

/// The Enhanced RTMP capabilities a publisher built on this crate states in
/// `connect` ("Enhancing NetConnection connect Command"): every FourCC
/// [`FlvMuxStage`] and [`crate::rtmp::RtmpMuxStage`] write, and `Multitrack`
/// (a further track of a media type is a multitrack message). `Reconnect` is
/// not stated: acting on a reconnect request is the application's.
#[must_use]
pub fn flv_publisher_caps() -> EnhancedCaps {
    let list = flv_codec::written_fourccs()
        .iter()
        .map(|fourcc| CodecKey::FourCc(*fourcc))
        .collect();
    EnhancedCaps::new()
        .with_fourcc_list(list)
        .with_caps_ex(CapsEx::MULTITRACK)
}

/// The Enhanced RTMP capabilities a play (pull) client built on this crate
/// states in `connect` ("Enhancing NetConnection connect Command"), so a
/// server serves it the E-RTMP tracks: every FourCC [`StreamingFlvDemux`]
/// reads (the ones the muxers write), multitrack messages and `ModEx` with a
/// `TimestampOffsetNano`.
///
/// [`StreamingFlvDemux`]: crate::StreamingFlvDemux
#[must_use]
pub fn flv_reader_caps() -> EnhancedCaps {
    let list = flv_codec::written_fourccs()
        .iter()
        .map(|fourcc| CodecKey::FourCc(*fourcc))
        .collect();
    EnhancedCaps::new().with_fourcc_list(list).with_caps_ex(
        CapsEx::MULTITRACK
            .union(CapsEx::MOD_EX)
            .union(CapsEx::TIMESTAMP_NANO_OFFSET),
    )
}

/// The Enhanced RTMP capabilities an ingest built on this crate states in its
/// `connect` `_result`: it forwards any codec (`"*": CanForward` in both info
/// maps; a FourCC the demuxer does not map is reported, never misread), reads
/// multitrack messages and parses `ModEx`, applying a `TimestampOffsetNano`.
#[must_use]
pub fn flv_ingest_caps() -> EnhancedCaps {
    EnhancedCaps::new()
        .with_video_fourcc_info(alloc::vec![(CodecKey::Any, FourCcInfo::CAN_FORWARD)])
        .with_audio_fourcc_info(alloc::vec![(CodecKey::Any, FourCcInfo::CAN_FORWARD)])
        .with_caps_ex(
            CapsEx::MULTITRACK
                .union(CapsEx::MOD_EX)
                .union(CapsEx::TIMESTAMP_NANO_OFFSET),
        )
}

fn payload_kind(carriage: Carriage) -> FlvPayloadKind {
    if carriage.is_video() {
        FlvPayloadKind::Video
    } else {
        FlvPayloadKind::Audio
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use broadcast_bitstream::annexb::NAL_LENGTH_SIZE_MINUS_ONE;
    use isobmff::avc_config::AVCDecoderConfigurationRecord;

    #[test]
    fn audio_header_byte_layout() {
        // SoundFormat 10, rate 3, size 1, type stereo(1): 1010_11_1_1 = 0xAF.
        assert_eq!(
            audio_frame_body(SoundType::Stereo, &[]),
            alloc::vec![0xAF, 0x01]
        );
        // mono: 1010_11_1_0 = 0xAE.
        assert_eq!(
            audio_frame_body(SoundType::Mono, &[0xAA]),
            alloc::vec![0xAE, 0x01, 0xAA]
        );
    }

    /// A 16 MiB (2^24) tag body cannot fit the 24-bit `DataSize` field
    /// (#1129): unfixed, `(data_size as u32).to_be_bytes()[1..]` silently
    /// keeps only the low 24 bits.
    #[test]
    fn oversized_tag_body_errors() {
        let tag = OutTag {
            tag_type: TagType::Video,
            timestamp: 0,
            body: alloc::vec![0u8; 1 << 24],
        };
        let mut out = Vec::new();
        let err = tag.write_into(&mut out).unwrap_err();
        assert!(
            matches!(
                err,
                FlvError::Codec(Error::FieldOverflow(broadcast_core::error::FieldOverflow {
                    field: "DataSize",
                    ..
                }))
            ),
            "expected FieldOverflow for DataSize, got {err:?}"
        );
    }

    /// The boundary: exactly (2^24 - 1) bytes still writes and round-trips
    /// the DataSize field.
    #[test]
    fn max_tag_body_round_trips() {
        let tag = OutTag {
            tag_type: TagType::Video,
            timestamp: 0,
            body: alloc::vec![0xAAu8; (1 << 24) - 1],
        };
        let mut out = Vec::new();
        tag.write_into(&mut out).unwrap();
        let data_size = ((out[1] as u32) << 16) | ((out[2] as u32) << 8) | out[3] as u32;
        assert_eq!(data_size, (1 << 24) - 1);
    }

    /// Write one FLV tag (header + body + `PreviousTagSize`) into `out`.
    fn write_flv_tag(out: &mut Vec<u8>, tag_type: u8, body: &[u8]) {
        let start = out.len();
        out.push(tag_type);
        out.extend_from_slice(&(body.len() as u32).to_be_bytes()[1..]);
        out.extend_from_slice(&[0, 0, 0, 0]); // timestamp + extended
        out.extend_from_slice(&[0, 0, 0]); // StreamID
        out.extend_from_slice(body);
        let size = (out.len() - start) as u32;
        out.extend_from_slice(&size.to_be_bytes());
    }

    /// An `avcC` declaring a 2-byte NAL length prefix (`lengthSizeMinusOne = 1`).
    fn avcc_length_size_2() -> Vec<u8> {
        let sps: [u8; 6] = [0x67, 0x42, 0x00, 0x1F, 0x00, 0x00];
        let mut out = alloc::vec![
            0x01, 0x42, 0x00, 0x1F, // version, profile, compat, level
            0xFD, // reserved(6) + lengthSizeMinusOne(2) = 1
            0xE1, // reserved(3) + numSPS(5) = 1
        ];
        out.extend_from_slice(&(sps.len() as u16).to_be_bytes());
        out.extend_from_slice(&sps);
        out.push(0x00); // numPPS = 0
        out
    }

    /// r04-W43 (`FlvDemux`): a NALU tag whose sample uses 2-byte NAL prefixes is
    /// normalised to 4-byte, **and** the emitted `avcC` declares 4-byte lengths
    /// so a fMP4/CMAF/TS mux of the IR describes the samples correctly.
    #[test]
    fn flv_demux_two_byte_nal_lengths_normalised_to_four() {
        let mut flv = alloc::vec![b'F', b'L', b'V', 0x01, 0x01, 0x00, 0x00, 0x00, 0x09];
        flv.extend_from_slice(&[0, 0, 0, 0]); // PreviousTagSize0
        let mut seq = alloc::vec![0x17, 0x00, 0x00, 0x00, 0x00];
        seq.extend_from_slice(&avcc_length_size_2());
        write_flv_tag(&mut flv, tag_type::VIDEO.to_byte(), &seq);
        let mut nalu = alloc::vec![0x17, 0x01, 0x00, 0x00, 0x00];
        nalu.extend_from_slice(&[0x00, 0x05, 0x65, 0x88, 0x84, 0x00, 0x21]);
        nalu.extend_from_slice(&[0x00, 0x01, 0x41]);
        write_flv_tag(&mut flv, tag_type::VIDEO.to_byte(), &nalu);

        let media = crate::collect::media_from_flv(&flv).expect("FLV -> IR");
        let track = &media.tracks[0];
        assert_eq!(
            track.samples[0].data.as_ref(),
            [
                0x00, 0x00, 0x00, 0x05, 0x65, 0x88, 0x84, 0x00, 0x21, 0x00, 0x00, 0x00, 0x01, 0x41,
            ],
            "2-byte NAL lengths must be rewritten to 4-byte"
        );
        let CodecConfig::Avc { config, .. } = &track.spec.config else {
            panic!("expected CodecConfig::Avc");
        };
        assert_eq!(
            config.config.length_size_minus_one, NAL_LENGTH_SIZE_MINUS_ONE,
            "the emitted avcC must declare the 4-byte length size"
        );
    }

    /// A zero track timescale never reaches these helpers (it is a
    /// `Timescale`, non-zero by construction), so the boundary that reads a
    /// wire `mdhd.timescale` is where a real zero is refused, with a typed
    /// error naming the field.
    #[test]
    fn a_zero_track_timescale_is_a_typed_error() {
        let err = Timescale::try_new(0).expect_err("a zero mdhd.timescale is an error");
        assert_eq!(err.field, "timescale");
        assert_eq!(err.reason, "must be non-zero");
        assert_eq!(
            ticks_to_ms(90_000, Timescale::try_new(90_000).expect("non-zero")),
            Ok(1000)
        );
        assert_eq!(
            clamped_ms(90_000, Timescale::try_new(90_000).expect("non-zero")),
            Ok(1000)
        );
    }

    #[test]
    fn flv_error_display_names_every_variant() {
        let cases = [
            (
                FlvError::BadSignature([0x58, 0x59, 0x5A]),
                "bad FLV signature: [58, 59, 5A] (expected \"FLV\")",
            ),
            (
                FlvError::TagOverrun {
                    offset: 10,
                    need: 20,
                    have: 5,
                },
                "FLV tag at offset 10 overruns buffer: need 20, have 5",
            ),
            (FlvError::NoSupportedTrack, "FLV carried no supported track"),
            (
                FlvError::HeaderTooLarge {
                    declared: 2_000,
                    max: 1_024,
                },
                "FLV header DataOffset 2000 exceeds the maximum accepted 1024 bytes",
            ),
            (
                FlvError::UnsupportedCodec { codec: "AV1" },
                "codec AV1 has no FLV carriage",
            ),
            (
                FlvError::Codec(Error::InvalidInput("boom")),
                "FLV codec config: invalid input: boom",
            ),
            (
                FlvError::TimestampBackwards {
                    previous: Some(5),
                    next: Some(3),
                },
                "FLV tag timestamp went backwards: Some(3) follows Some(5)",
            ),
            (
                FlvError::SampleDurationTooLarge { ticks: 5 },
                "FLV sample span 5 ticks exceeds a 32-bit duration",
            ),
            (
                FlvError::Header(RtmpError::malformed("x")),
                "FLV header: malformed x",
            ),
            (
                FlvError::Tag(RtmpError::malformed("y")),
                "FLV tag: malformed y",
            ),
        ];
        for (error, expected) in cases {
            assert_eq!(alloc::format!("{error}"), expected);
        }
    }

    #[test]
    fn flv_error_bridge_names_every_variant() {
        let cases = [
            (
                FlvError::BadSignature([1, 2, 3]),
                Error::InvalidInput("FLV bad signature"),
            ),
            (
                FlvError::NoSupportedTrack,
                Error::InvalidInput("FLV no supported track"),
            ),
            (
                FlvError::UnsupportedCodec { codec: "AV1" },
                Error::InvalidInput("FLV unsupported codec"),
            ),
            (
                FlvError::HeaderTooLarge {
                    declared: 1,
                    max: 2,
                },
                Error::InvalidInput("FLV header DataOffset too large"),
            ),
            (
                FlvError::Header(RtmpError::malformed("x")),
                Error::InvalidInput("FLV header DataOffset below the header"),
            ),
            (
                FlvError::Tag(RtmpError::malformed("y")),
                Error::InvalidInput("FLV tag parse error"),
            ),
            (
                FlvError::Codec(Error::InvalidInput("z")),
                Error::InvalidInput("FLV error"),
            ),
        ];
        for (flv, expected) in cases {
            assert_eq!(Error::from(FlvErrorAsError(flv)), expected);
        }
        assert_eq!(
            Error::from(FlvErrorAsError(FlvError::TagOverrun {
                offset: 3,
                need: 40,
                have: 7,
            })),
            Error::BufferTooShort(BufferTooShort::new(40, 7, "FLV tag body"))
        );
    }

    /// One H.264 SPS (ITU-T H.264 §7.3.2.1.1) with the given coded size and
    /// frame cropping, for the dimension-overflow boundary.
    fn avc_sps(
        high_profile: bool,
        chroma_format_idc: u64,
        separate_colour_plane: bool,
        width_mbs_minus1: u64,
        height_map_units_minus1: u64,
        crop_left: u64,
        crop_bottom: u64,
    ) -> Vec<u8> {
        let mut w = test_fixtures::bits::BitWriter::new();
        w.ue(0); // seq_parameter_set_id
        if high_profile {
            w.ue(chroma_format_idc);
            if chroma_format_idc == 3 {
                w.bit(separate_colour_plane);
            }
            w.ue(0); // bit_depth_luma_minus8
            w.ue(0); // bit_depth_chroma_minus8
            w.bit(false); // qpprime_y_zero_transform_bypass_flag
            w.bit(false); // seq_scaling_matrix_present_flag
        }
        w.ue(0); // log2_max_frame_num_minus4
        w.ue(0); // pic_order_cnt_type
        w.ue(0); // log2_max_pic_order_cnt_lsb_minus4
        w.ue(0); // max_num_ref_frames
        w.bit(false); // gaps_in_frame_num_value_allowed_flag
        w.ue(width_mbs_minus1);
        w.ue(height_map_units_minus1);
        w.bit(true); // frame_mbs_only_flag
        w.bit(true); // direct_8x8_inference_flag
        let crop = crop_left != 0 || crop_bottom != 0;
        w.bit(crop);
        if crop {
            w.ue(crop_left);
            w.ue(0); // crop_right
            w.ue(0); // crop_top
            w.ue(crop_bottom);
        }
        w.bit(false); // vui_parameters_present_flag
        let rbsp = w.trailing(); // rbsp_stop_one_bit + alignment
        let mut out = alloc::vec![0x67, if high_profile { 0x64 } else { 0x42 }, 0x00, 0x1F];
        let mut zeros = 0u8;
        for byte in rbsp {
            if zeros >= 2 && byte <= 0x03 {
                out.push(0x03);
                zeros = 0;
            }
            out.push(byte);
            zeros = if byte == 0 { zeros + 1 } else { 0 };
        }
        out
    }

    fn dimensions_of(sps: Vec<u8>) -> core::result::Result<(u16, u16), FlvError> {
        let record = AVCDecoderConfigurationRecord {
            configuration_version: 1,
            profile_indication: 0,
            profile_compatibility: 0,
            level_indication: 0,
            length_size_minus_one: NAL_LENGTH_SIZE_MINUS_ONE,
            sps: alloc::vec![isobmff::AvcSps::new(sps)],
            pps: Vec::new(),
            chroma_format: None,
            bit_depth_luma_minus8: None,
            bit_depth_chroma_minus8: None,
            sps_ext: Vec::new(),
        };
        avc_dimensions(&AVCConfigurationBox::new(record))
    }

    #[test]
    fn avc_dimensions_accept_u16_max_dimensions() {
        // 4:4:4 with separate_colour_plane_flag: crop units are 1, so the
        // 65 536-pixel coded size is cropped to 65 535 = u16::MAX.
        let sps = avc_sps(true, 3, true, 4_095, 4_095, 1, 1);
        assert_eq!(dimensions_of(sps), Ok((65_535, 65_535)));
    }

    #[test]
    fn avc_dimensions_reject_each_field_past_u16() {
        let width = dimensions_of(avc_sps(false, 1, false, 4_095, 2, 0, 0));
        assert_eq!(
            width,
            Err(FlvError::Codec(Error::InvalidInput(
                "FLV avcC width does not fit 16 bits"
            )))
        );
        let height = dimensions_of(avc_sps(false, 1, false, 0, 4_095, 0, 0));
        assert_eq!(
            height,
            Err(FlvError::Codec(Error::InvalidInput(
                "FLV avcC height does not fit 16 bits"
            )))
        );
    }

    fn avc_track(id: u32) -> TrackSpec {
        let record = AVCDecoderConfigurationRecord {
            configuration_version: 1,
            profile_indication: 66,
            profile_compatibility: 0,
            level_indication: 30,
            length_size_minus_one: 3,
            sps: alloc::vec![isobmff::AvcSps::new(alloc::vec![0x67, 0x42, 0xc0, 0x1e])],
            pps: alloc::vec![isobmff::AvcPps::new(alloc::vec![0x68, 0xce, 0x3c, 0x80])],
            chroma_format: None,
            bit_depth_luma_minus8: None,
            bit_depth_chroma_minus8: None,
            sps_ext: alloc::vec![],
        };
        TrackSpec::new(
            TrackId::new(id),
            Timescale::try_new(1000).expect("a non-zero timescale"),
            CodecConfig::Avc {
                config: AVCConfigurationBox::new(record),
                width: 16,
                height: 16,
            },
        )
    }

    fn aac_track_with(esds: EsdsBox) -> TrackSpec {
        TrackSpec::new(
            TrackId::new(2),
            Timescale::try_new(44_100).expect("a non-zero timescale"),
            CodecConfig::Aac {
                esds,
                channel_count: 2,
                sample_rate: 44_100,
                sample_size: 16,
            },
        )
    }

    #[test]
    fn publish_tracks_carry_each_decoder_configuration() {
        let video = avc_track(1);
        let audio = aac_track_with(build_aac_esds(alloc::vec![0x12, 0x10]));
        let tracks = publish_tracks(&[video.clone(), audio]).expect("both convert");
        let CodecConfig::Avc { config, .. } = &video.config else {
            panic!("an AVC track");
        };
        assert_eq!(
            tracks,
            [
                PublishTrack::Video {
                    width: 16,
                    height: 16,
                    avc_config: config.config.try_to_bytes().expect("serialises"),
                },
                PublishTrack::Audio {
                    sample_rate: 44_100,
                    channel_count: 2,
                    asc: alloc::vec![0x12, 0x10],
                },
            ]
        );
    }

    #[test]
    fn publish_tracks_refuse_an_aac_esds_without_decoder_specific_info() {
        let esds = EsdsBox::new(isobmff::mp4esds::ESDescriptor::new(
            isobmff::mp4esds::AUDIO_ES_ID,
            0,
            None,
            None,
        ));
        assert_eq!(
            publish_tracks(&[aac_track_with(esds)]),
            Err(FlvError::Codec(Error::InvalidInput(
                "AAC esds has no AudioSpecificConfig (DecoderSpecificInfo)"
            )))
        );
    }

    /// An SPS longer than its 16-bit length prefix is the one way an `avcC`
    /// record fails to serialise.
    #[test]
    fn publish_tracks_refuse_an_avcc_that_cannot_serialise() {
        let mut track = avc_track(1);
        let CodecConfig::Avc { config, .. } = &mut track.config else {
            panic!("an AVC track");
        };
        config.config.sps = alloc::vec![isobmff::AvcSps::new(alloc::vec![0x67; 65_536])];
        let refused = publish_tracks(&[track]);
        assert!(
            matches!(refused, Err(FlvError::Codec(Error::FieldOverflow(_)))),
            "{refused:?}"
        );
    }

    fn timed(dts: i64, duration: u32) -> Sample {
        Sample::new(
            alloc::vec![0u8; 4],
            Some(dts),
            Some(dts),
            Some(duration),
            true,
        )
        .expect("valid timing")
    }

    fn data_track(id: u32) -> TrackSpec {
        TrackSpec::new(
            TrackId::new(id),
            Timescale::try_new(90_000).expect("a non-zero timescale"),
            CodecConfig::Vorbis {
                codec_private: alloc::vec![],
                channels: 2,
                sample_rate: 48_000,
            },
        )
    }

    /// The stage's track-set rules: no track after the first tag, no
    /// removal, no repeated id, and no codec FLV cannot carry.
    #[test]
    fn the_stage_refuses_late_removed_duplicate_and_uncarried_tracks() {
        let mut stage = FlvMuxStage::new();
        let now = Instant::from_nanos(0);
        stage
            .feed(MuxInput::Track(Box::new(avc_track(1))), now)
            .expect("an AVC track");
        assert_eq!(
            stage.feed(MuxInput::Track(Box::new(avc_track(1))), now),
            Err(FlvError::DuplicateTrack { track: 1 })
        );
        assert!(matches!(
            stage.feed(MuxInput::Track(Box::new(data_track(3))), now),
            Err(FlvError::UnsupportedCodec { .. })
        ));
        stage
            .feed(
                MuxInput::Sample {
                    track: TrackId::new(1),
                    sample: timed(0, 40),
                },
                now,
            )
            .expect("a sample");
        assert_eq!(
            stage.feed(MuxInput::Track(Box::new(avc_track(2))), now),
            Err(FlvError::TrackAfterStart)
        );
        assert_eq!(
            stage.feed(
                MuxInput::TrackRemoved {
                    track: TrackId::new(1)
                },
                now
            ),
            Err(FlvError::TrackRemovedAfterStart)
        );
    }

    /// The payload builders skip what FLV cannot carry: a data track has no
    /// frame payload, a sample without a DTS none either, and a track list
    /// with nothing carryable has no metadata.
    #[test]
    fn payload_builders_skip_what_flv_cannot_carry() {
        let data = data_track(3);
        assert_eq!(flv_frame_payload(&data, &timed(0, 40)), Ok(None));
        let untimed = Sample::new(alloc::vec![0u8; 4], None, None, None, true).expect("valid");
        assert_eq!(flv_frame_payload(&avc_track(1), &untimed), Ok(None));
        assert_eq!(
            on_metadata_body(&[], None, None, None),
            Err(FlvError::NoSupportedTrack)
        );
        assert!(matches!(
            flv_sequence_header_payloads(&[data]),
            Err(FlvError::UnsupportedCodec { .. })
        ));
        let two = flv_sequence_header_payloads(&[avc_track(1), avc_track(2)]).expect("two AVC");
        assert_eq!(
            two.len(),
            2,
            "each AVC track opens, the second as multitrack"
        );
        assert_eq!(two[1].body[0] & 0x0F, 6, "VideoPacketType Multitrack");
        assert_eq!(publish_tracks(&[data_track(3)]), Ok(Vec::new()));
    }

    /// The publisher states every FourCC it writes and `Multitrack`; the
    /// ingest forwards any codec, so a publish of any carried track set
    /// passes its check.
    #[test]
    fn the_stated_capabilities_cover_what_the_writer_sends() {
        let publisher = flv_publisher_caps();
        for fourcc in flv_codec::written_fourccs() {
            assert!(publisher.lists(fourcc), "{fourcc:?}");
        }
        assert!(
            publisher
                .caps_ex
                .is_some_and(|c| c.contains(CapsEx::MULTITRACK))
        );
        let ingest = flv_ingest_caps();
        assert_eq!(ingest.video_info(*b"vp09"), Some(FourCcInfo::CAN_FORWARD));
        let tracks = publish_tracks(&[avc_track(1), avc_track(2)]).expect("two AVC tracks");
        assert_eq!(ingest.check_publish(&tracks), Ok(()));
        assert!(EnhancedCaps::new().check_publish(&tracks).is_err());
    }

    /// A break continues from the last written timestamp plus the *triggering*
    /// track's last duration, and later tags keep their spacing: rebasing by
    /// the other track's duration would start the run 60 ms too late.
    #[test]
    fn a_break_rebases_by_the_triggering_tracks_last_duration() {
        let mut stream = FlvTagStream::default();
        stream.announce(avc_track(1)).expect("track 1");
        stream.announce(avc_track(2)).expect("track 2");
        let first = stream.push(TrackId::new(1), timed(0, 40)).expect("push");
        assert_eq!(first.len(), 1, "an ordered sample is written at once");
        let opened = stream.push(TrackId::new(2), timed(0, 100)).expect("push");
        assert_eq!(opened.len(), 1);
        assert_eq!(
            stream.last_duration_ms,
            alloc::vec![40, 100],
            "the test's two tracks must have different last durations"
        );
        let next = stream.push(TrackId::new(1), timed(40, 40)).expect("push");
        assert_eq!(next.len(), 1);
        assert_eq!(stream.last_written_ms, Some(40));

        stream.discontinuity();

        let after = stream
            .push(TrackId::new(1), timed(10_000, 40))
            .expect("push");
        assert_eq!(
            after[0].timestamp(),
            80,
            "the run continues from the last written timestamp (40) plus track 1's 40 ms"
        );
        let rest = stream
            .push(TrackId::new(2), timed(10_100, 100))
            .expect("push");
        assert_eq!(
            rest[0].timestamp(),
            180,
            "track 2 keeps its 100 ms spacing after track 1"
        );
    }
}
