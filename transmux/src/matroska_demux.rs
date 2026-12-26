//! The streaming Matroska/WebM demux stage over
//! [`broadcast_matroska::reader::Reader`].
//!
//! [`MatroskaDemux`] is the one Matroska demuxer: it answers the reader's
//! byte demands through [`Stage::demand`] and emits the crate's existing
//! [`DemuxEvent`] vocabulary, so a segment consumer keeps one stage per
//! representation and a file consumer reads through bounded byte ranges. It
//! never holds a whole file: a seekable input delivers exactly the ranges the
//! reader asks for, a sequential input holds one bounded unit at a time, and a
//! Block's frames are fetched by range and dropped once their samples are
//! emitted.
//!
//! The reader is always created in [`Mode::Permissive`]: a fault it tolerates
//! becomes [`DemuxEvent::InputDegraded`], never a silent skip. A fault it
//! cannot tolerate is the stage's error, after which the stage is poisoned.
//!
//! # Damaged input
//!
//! Best-effort by default. A malformed element header, an unparsable master,
//! a corrupt `TrackEntry`, a Block that does not parse, a Block outside any Cluster (a
//! zero or short Cluster size), an oversized element size and an `Info` or
//! `Cues` that does not type are all reported as
//! [`DemuxEvent::InputDegraded`] and the walk resumes at the next Cluster (or
//! Cluster child when the damaged Cluster is the last one). A truncated final
//! Cluster or frame is reported and ends the walk cleanly. A track whose
//! known codec's `CodecPrivate` or first frame cannot be reconstructed is
//! [`DemuxEvent::TrackAbandoned`] plus one `Damage` naming that track and its
//! typed cause; the track is abandoned at once, never announced and never
//! recovered from a later in-band header. A track that declared a usable
//! configuration but carried no Block is announced at end of input. If every
//! track was abandoned, the walk ends with a typed error naming each dropped
//! track and its cause, because playback is impossible. A Block whose NAL
//! length prefixes do not fit is one dropped sample with a finding.
//!
//! The errors that remain are the caller's configured `Limits` being
//! exceeded inside a master this walk cannot skip (too many tracks or cues),
//! and the stage's own protocol contract (a supply that does not match the
//! outstanding demand, or a feed after `finish`).
//!
//! Sample timing and conditioning are exactly the whole-input demuxer's this
//! replaces: Matroska times a Block (RFC 9559 §12), so a laced Block's frames
//! are consecutive from the Block's own time at the track's frame cadence
//! (`DefaultDuration`, else the interval to the next Block divided among the
//! earlier Block's frames). Every laced frame becomes its own sample.
//!
//! # Decode timeline
//!
//! A Block states its presentation time only (RFC 9559 §11.2) and the Blocks
//! of a track are stored in decoding order, so a track without reordering has
//! `dts == pts`. H.264 and H.265 video can reorder, and its `dts` is derived by
//! [`crate::dts_derive`]: with reorder depth `N` (the `max_num_reorder_frames`
//! of the H.264 SPS, else the largest count of earlier-stored frames that
//! present later within the first eight, as H.265 carries no such fact here),
//! the `k`-th stored frame takes the `(k - N)`-th smallest presentation time as
//! its `dts`, and the first `N` step back from the smallest by one frame period
//! (`DefaultDuration`, else the SPS VUI `timing_info`, else the smallest gap
//! between the presentation times seen). The guarantee: `dts` is strictly
//! increasing in storage order, `dts <= pts` for every sample and `pts` is the
//! Block's own. A frame that reorders deeper than assumed keeps a strictly
//! increasing `dts` above its `pts`, the depth grows, and a
//! [`DamageKind::TimelineRepaired`] is reported for that track. The sample's
//! duration is the step to the next decode time. At most the depth (16 at the
//! most, ITU-T H.264 §A.3.1) samples of a track wait for the first
//! presentation time that anchors the timeline, once, at the start.
//!
//! The codec mapping (CodecID to [`CodecConfig`], including AVC/HEVC NAL length
//! normalisation) is the whole-input demuxer's, moved here unchanged; `A_AC3`
//! and `A_EAC3` (no `CodecPrivate`, one syncframe or access unit per Block) take
//! their configuration from the track's first Block, as VP8 does.
//!
//! # Spec citations
//!
//! - **EBML framing**: RFC 8794 §4-§6
//!   (`private/specs-verified/ietf/specs/rfc8794_ebml.txt`).
//! - **Matroska Segment/Info/Tracks/Cluster/Block/Cues**: RFC 9559 §5, §6,
//!   §11 (timestamps), §12 (Block structure), §20 (Cues)
//!   (`private/specs-verified/ietf/specs/rfc9559_matroska.txt`), transcribed
//!   for this crate at
//!   `private/specs-verified/mpeg/transmux/webm/ebml-matroska.md`.
//! - **VP8** key-frame header (dimensions): RFC 6386 §9.1 / §19.1.
//! - **Vorbis** `CodecPrivate` (Xiph-laced three headers) + Identification
//!   header: the Vorbis I specification §4.2.2
//!   (`private/specs-verified/mpeg/transmux/codec/vp8-vorbis-webm.md`).

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;
use broadcast_core::Parse;
use broadcast_core::damage::{Damage, DamageKind, DamageLocation, DamagePolicy, Severity};
use broadcast_core::error::{BufferTooShort, InvalidField, InvalidValue, WireError};
use broadcast_core::len::need_in;
use broadcast_core::range::ByteRange;
use broadcast_core::stage::Stage;
use broadcast_core::stage::{Demand, Instant};
use broadcast_core::timescale::{Rounding, Timescale, rescale_i64, rescale_u64};
use broadcast_matroska::Limits;
use broadcast_matroska::reader::{
    BlockStep, Mode, Reader, SegmentInfo, Source, Step, TrackInfo, Warning,
};
use bytes::{Bytes, BytesMut};

use crate::demux_damage;
use crate::dts_derive::{DecodeStepDurations, DepthExceeded, DtsDeriver, MAX_REORDER_DEPTH};
use crate::error::{Error, Result};
use crate::ir::{
    AbandonReason, CodecConfig, DataIdentity, DecoderPreRoll, DemuxEvent, EventProvenance,
    GaplessTrim, InputDegradation, Sample, SampleFlags, SampleTiming, SampleTrim, TrackSpec,
};
use crate::rtp_sdp::aac_config_from_asc_bytes;
use broadcast_bitstream::ac3_syncframe::{Ac3SyncframeInfo, Ec3SyncframeInfo};
use broadcast_bitstream::annexb::{NAL_LENGTH_SIZE_MINUS_ONE, normalise_nal_length_size};
use broadcast_core::ids::TrackId;
use isobmff::avc_config::{AVCConfigurationBox, AVCDecoderConfigurationRecord};
use isobmff::hevc_config::{HEVCConfigurationBox, HEVCDecoderConfigurationRecord};
use isobmff::opus::OpusSpecificBox;
use isobmff::vp9::Vp9ConfigurationBox;

/// The IR timescale (ticks per second) this demuxer emits: milliseconds.
pub const IR_TIMESCALE: Timescale = broadcast_core::timescale!(1000);

/// Nanoseconds as a [`Timescale`] (a `DefaultDuration` is a count of ns).
const NS_TIMESCALE: Timescale = broadcast_core::timescale!(1_000_000_000);

/// Nanoseconds in one IR tick.
const IR_TICK_NS: i128 = 1_000_000;

/// Matroska CodecIDs this demuxer maps (RFC 9559 codec-mapping registry).
const CODEC_V_VP9: &str = "V_VP9";
/// VP8 video CodecID.
const CODEC_V_VP8: &str = "V_VP8";
/// `CodecID` of AV1 video; its `CodecPrivate` is the `av1C` record
/// (`private/specs-verified/mpeg/transmux/webm/ebml-matroska.md`, codec table).
const CODEC_V_AV1: &str = "V_AV1";
/// H.264/AVC video CodecID; `CodecPrivate` is the raw
/// `AVCDecoderConfigurationRecord` (ISO/IEC 14496-15:2017 §5.3.3).
const CODEC_V_AVC: &str = "V_MPEG4/ISO/AVC";
/// H.265/HEVC video CodecID; `CodecPrivate` is the raw
/// `HEVCDecoderConfigurationRecord` (ISO/IEC 14496-15:2017 §8.3.3.1).
const CODEC_V_HEVC: &str = "V_MPEGH/ISO/HEVC";
/// Opus audio CodecID.
const CODEC_A_OPUS: &str = "A_OPUS";
/// Vorbis audio CodecID.
const CODEC_A_VORBIS: &str = "A_VORBIS";
/// AAC audio CodecID; `CodecPrivate` is the raw `AudioSpecificConfig`
/// (ISO/IEC 14496-3 §1.6.2.1).
const CODEC_A_AAC: &str = "A_AAC";
/// AC-3 audio CodecID: no `CodecPrivate`, one syncframe per Block.
const CODEC_A_AC3: &str = "A_AC3";
/// E-AC-3 audio CodecID: no `CodecPrivate`, one access unit per Block.
const CODEC_A_EAC3: &str = "A_EAC3";

/// `TrackType` value for a video track (RFC 9559 §27).
const TRACK_TYPE_VIDEO: u64 = 1;
/// `TrackType` value for an audio track.
const TRACK_TYPE_AUDIO: u64 = 2;

/// Opus playback rate is always 48 kHz (RFC 7845 §5.1).
const OPUS_OUTPUT_SAMPLE_RATE: u32 = 48_000;
/// Audio sample size in bits carried in the sample entry (convention: 16).
const AUDIO_SAMPLE_SIZE: u16 = 16;

/// VP8 uncompressed frame tag length (RFC 6386 §9.1).
const VP8_FRAME_TAG_LEN: usize = 3;
/// VP8 key-frame start code (RFC 6386 §9.1).
const VP8_START_CODE: [u8; 3] = [0x9D, 0x01, 0x2A];
/// `key_frame` bit: `0` marks a key frame (RFC 6386 §9.1).
const VP8_KEYFRAME_TAG_BIT: u8 = 0x01;
/// The width/height low-14-bit mask (RFC 6386 §9.1).
const VP8_DIMENSION_MASK: u16 = 0x3FFF;
/// Bytes of one VP8 dimension word.
const VP8_DIMENSION_LEN: usize = core::mem::size_of::<u16>();
/// Minimum VP8 key-frame header length.
const VP8_KEYFRAME_HEADER_LEN: usize =
    VP8_FRAME_TAG_LEN + VP8_START_CODE.len() + 2 * VP8_DIMENSION_LEN;

/// Xiph-lacing header count byte for the three Vorbis headers: `numPackets - 1`.
const VORBIS_LACE_COUNT: u8 = 2;
/// The Vorbis Identification-header packet type (Vorbis I §4.2.1).
const VORBIS_ID_HEADER_TYPE: u8 = 0x01;
/// The six-byte "vorbis" signature following every header's type byte.
const VORBIS_SIGNATURE: &[u8; 6] = b"vorbis";
/// Offset of `audio_channels` within the Identification header.
const VORBIS_ID_CHANNELS_OFFSET: usize = 1 + 6 + 4;
/// Offset of the little-endian `audio_sample_rate`.
const VORBIS_ID_SAMPLE_RATE_OFFSET: usize = VORBIS_ID_CHANNELS_OFFSET + 1;
/// Bytes of the little-endian `audio_sample_rate`.
const VORBIS_ID_SAMPLE_RATE_LEN: usize = core::mem::size_of::<u32>();
/// Minimum Identification-header length to read channels and sample rate.
const VORBIS_ID_MIN_LEN: usize = VORBIS_ID_SAMPLE_RATE_OFFSET + VORBIS_ID_SAMPLE_RATE_LEN;
/// Laced header lengths stored explicitly (all but the last).
const VORBIS_LACING_LEN_FIELDS: usize = VORBIS_LACE_COUNT as usize;
/// A Xiph lacing length byte at this value continues the run (Vorbis I §4.2.2).
const XIPH_LACE_CONTINUATION: u8 = 0xFF;

/// VPCodecConfigurationBox version (`FullBox` v1).
const VPCC_VERSION: u8 = 1;
/// VP9 profile 0 (8-bit 4:2:0), the default when not derivable.
const VP9_PROFILE_0: u8 = 0;
/// VP9 level "unspecified/undefined".
const VP9_LEVEL_UNSPECIFIED: u8 = 0;
/// Default VP9 bit depth.
const VP9_BIT_DEPTH_8: u8 = 8;
/// `chroma_subsampling` = 1 (4:2:0 co-located with luma).
const VP9_CHROMA_420: u8 = 1;
/// CICP `colour_primaries` = 2 (unspecified).
const CICP_UNSPECIFIED: u8 = 2;

/// Fewest blocks that give a sample duration from a neighbouring timestamp.
const MIN_BLOCKS_FOR_DELTA: usize = 2;

#[cfg(test)]
thread_local! {
    /// Work counter for the streaming demux: one tick per Block frame examined
    /// (`on_frame`), so a per-track rescan of the queued blocks would raise it.
    static FRAMES_VISITED: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
}

/// Which way the stage reaches its input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SourceMode {
    /// Arbitrary byte ranges are available (a file).
    Seekable,
    /// The input only moves forward (a pipe or socket).
    Sequential,
}

/// One unit of input handed to [`MatroskaDemux`].
#[non_exhaustive]
#[derive(Debug)]
pub enum MatroskaInput<'a> {
    /// The bytes at `offset`, answering a [`Demand::At`] request. `bytes` may
    /// be shorter than requested only when the input ends there.
    At {
        /// Absolute input offset of the first byte.
        offset: u64,
        /// The bytes themselves.
        bytes: Bytes,
    },
    /// The next sequential bytes (never used by a seekable stage).
    Next(&'a [u8]),
    /// No more input will arrive.
    Eof,
}

/// Configuration for [`MatroskaDemux`].
#[non_exhaustive]
#[derive(Debug, Clone)]
pub struct MatroskaDemuxConfig {
    limits: Limits,
    total_len: Option<u64>,
    max_held_bytes: usize,
    max_unspaced_hold_bytes: usize,
}

/// Every profile: 64 MiB of Blocks held behind an earlier track that has not
/// announced, the shared 4K unit ceiling (#4809): a hold smaller than one
/// unit could not keep a single keyframe.
const MKV_DEMUX_MAX_HELD_BYTES: usize = broadcast_core::units::UNIT_BYTES_4K;
/// Every profile: 64 MiB of Blocks held while a track's spacing is unknown,
/// the same unit ceiling.
const MKV_DEMUX_MAX_UNSPACED_HOLD_BYTES: usize = broadcast_core::units::UNIT_BYTES_4K;

impl MatroskaDemuxConfig {
    /// The [`broadcast_core::Profile`] preset: the profile's
    /// [`Limits::for_profile`] and the documented hold constants of this
    /// module, no total length; each is replaceable through its `with_*`
    /// setter.
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            limits: Limits::for_profile(profile),
            total_len: None,
            max_held_bytes: MKV_DEMUX_MAX_HELD_BYTES,
            max_unspaced_hold_bytes: MKV_DEMUX_MAX_UNSPACED_HOLD_BYTES,
        }
    }

    /// Replace the bound on Blocks held before an earlier track announces.
    #[must_use]
    pub const fn with_max_held_bytes(mut self, max_held_bytes: usize) -> Self {
        self.max_held_bytes = max_held_bytes;
        self
    }

    /// Replace the bound on Blocks held while a track's spacing is unknown.
    #[must_use]
    pub const fn with_max_unspaced_hold_bytes(mut self, max_unspaced_hold_bytes: usize) -> Self {
        self.max_unspaced_hold_bytes = max_unspaced_hold_bytes;
        self
    }

    /// The caller's bound on Blocks held while a track's spacing is unknown.
    #[must_use]
    pub fn max_unspaced_hold_bytes(&self) -> usize {
        self.max_unspaced_hold_bytes
    }

    /// The caller's bound on Blocks held before an earlier track announces.
    #[must_use]
    pub fn max_held_bytes(&self) -> usize {
        self.max_held_bytes
    }

    /// Set the hostile-input caps.
    #[must_use]
    pub fn with_limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    /// Set the total input length, when the caller knows it.
    #[must_use]
    pub fn with_total_len(mut self, total_len: Option<u64>) -> Self {
        self.total_len = total_len;
        self
    }

    /// The hostile-input caps.
    #[must_use]
    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    /// The total input length, when the caller knows it.
    #[must_use]
    pub fn total_len(&self) -> Option<u64> {
        self.total_len
    }
}

/// One owned reader step, so the reader is never borrowed across a demand.
#[derive(Debug)]
enum OwnedStep {
    Need(ByteRange),
    Info(SegmentInfo),
    Tracks(Vec<TrackInfo>),
    Block(BlockStep),
    Warning(Warning),
    Done,
    Ignored,
}

/// What one held frame costs beyond its payload: its `Bytes` handle and the
/// Block record that carries it, so a hold bound counts the memory the held
/// Blocks occupy and not only the bytes they carry.
const HELD_FRAME_OVERHEAD: usize =
    core::mem::size_of::<HeldBlock>() + FRAME_HANDLE_SLOTS * core::mem::size_of::<Bytes>();

/// The handle slots a `Vec` of frames reserves when its first frame arrives.
const FRAME_HANDLE_SLOTS: usize = 4;

fn held_cost(data: &Bytes) -> usize {
    data.len().saturating_add(HELD_FRAME_OVERHEAD)
}

/// One Block of one track, held until its per-frame timeline can be laid out.
#[derive(Debug)]
struct HeldBlock {
    pts: i64,
    keyframe: bool,
    first_frame: u64,
    offset: u64,
    discard_padding: Option<i64>,
    frames: Vec<Bytes>,
}

impl HeldBlock {
    fn new(
        pts: i64,
        keyframe: bool,
        first_frame: u64,
        offset: u64,
        discard_padding: Option<i64>,
    ) -> Self {
        Self {
            pts,
            keyframe,
            first_frame,
            offset,
            discard_padding,
            frames: Vec::new(),
        }
    }
}

/// The decode timeline of an H.264 or H.265 track: Matroska states a Block's
/// presentation time only, and stores the Blocks in decoding order.
struct Reorder {
    dts: DtsDeriver,
    steps: DecodeStepDurations,
    period: Option<i64>,
}

impl Reorder {
    fn new(declared: Option<usize>, period: Option<i64>) -> Self {
        Self {
            dts: DtsDeriver::new(declared),
            steps: DecodeStepDurations::new(MAX_REORDER_DEPTH),
            period,
        }
    }
}

/// One track's mapping and timing state.
struct TrackState {
    id: Option<TrackId>,
    number: u64,
    info: TrackInfo,
    requires_frame_config: bool,
    config: Option<(CodecConfig, Option<usize>)>,
    /// The announced config's audio sample rate, retained because
    /// [`TrackState::config`] is taken when the track is announced.
    sample_rate: Option<Timescale>,
    spec: Option<TrackSpec>,
    nal_length_size: Option<usize>,
    announced: bool,
    emitted: bool,
    abandoned: bool,
    /// Announced without a frame: the hold bound released it.
    released: bool,
    /// Blocks of this track seen so far: the next Block's ordinal.
    blocks_seen: u64,
    /// The first Block dropped for want of a codec configuration is reported
    /// at once; this holds the ordinal of the latest later one, reported at
    /// the next milestone (the track announcing, or the end of the input).
    unconfigured_first_reported: bool,
    unconfigured_latest: Option<u64>,
    /// The first reason a Block could not configure the track, kept until
    /// end of input so a later frame can still configure it.
    config_error: Option<Error>,
    /// The id the track's first damage report named, kept for its
    /// announcement.
    reserved_id: Option<TrackId>,
    nominal: Option<u64>,
    blocks: VecDeque<HeldBlock>,
    held_bytes: usize,
    total_frames: u64,
    last_pts: Option<i64>,
    reorder: Option<Reorder>,
}

impl TrackState {
    fn is_resolved(&self) -> bool {
        (self.announced || self.abandoned) && self.emitted
    }

    fn has_frames(&self) -> bool {
        self.total_frames > 0
    }
}

impl TrackState {
    /// Score a newly arrived frame into this track's held Blocks and emit every
    /// sample whose timeline is now known.
    fn push_frame(
        &mut self,
        block: &BlockStep,
        data: Bytes,
        out: &mut VecDeque<DemuxEvent>,
    ) -> Result<()> {
        if block.lace_index == 0 {
            let pts = block_pts(block)?;
            self.blocks.push_back(HeldBlock::new(
                pts,
                block.keyframe,
                self.total_frames,
                block.frame.offset(),
                block.discard_padding,
            ));
        }
        let Some(held) = self.blocks.back_mut() else {
            return Err(Error::InvalidInput(
                "matroska: a block frame arrived with no block open",
            ));
        };
        self.held_bytes = self.held_bytes.saturating_add(held_cost(&data));
        self.total_frames = self.total_frames.saturating_add(1);
        held.frames.push(data);
        self.drain(true, out)
    }

    /// Emit every held Block whose successor (or end of track) is known.
    fn drain(&mut self, streaming: bool, out: &mut VecDeque<DemuxEvent>) -> Result<()> {
        if !self.emitted {
            return Ok(());
        }
        if self.nominal.is_none() {
            self.nominal = derive_nominal(&self.blocks);
        }
        while self.blocks.len() >= MIN_BLOCKS_FOR_DELTA {
            let Some(nominal) = self.nominal else {
                break;
            };
            let Some(block) = self.blocks.pop_front() else {
                break;
            };
            let successor = self.blocks.front().map(|next| next.pts);
            self.emit_block(block, nominal, successor, out)?;
        }
        if !streaming {
            let nominal = self.nominal.unwrap_or(0);
            while let Some(block) = self.blocks.pop_front() {
                let successor = self.blocks.front().map(|next| next.pts);
                self.emit_block(block, nominal, successor, out)?;
            }
            if let Some(id) = self.id {
                self.finish_reorder(id, out);
            }
        }
        Ok(())
    }

    /// Emit one Block's frames as samples.
    fn emit_block(
        &mut self,
        block: HeldBlock,
        nominal: u64,
        successor: Option<i64>,
        out: &mut VecDeque<DemuxEvent>,
    ) -> Result<()> {
        let Some(id) = self.id else {
            return Ok(());
        };
        let step = nominal.max(1);
        let count = block.frames.len();
        let keyframe = block.keyframe;
        let discard = self.sample_rate;
        for (index, data) in block.frames.into_iter().enumerate() {
            self.held_bytes = self.held_bytes.saturating_sub(held_cost(&data));
            if data.is_empty() {
                out.push_back(DemuxEvent::damage(
                    Damage::new(DamageKind::MediaUnitDropped, Severity::Degraded, "Block")
                        .with_byte_range(broadcast_core::range::ByteRange::new(block.offset, 0))
                        .with_track(id),
                ));
                continue;
            }
            let pts = block.pts.saturating_add(
                i64::try_from(index)
                    .unwrap_or(i64::MAX)
                    .saturating_mul(i64::try_from(step).unwrap_or(i64::MAX)),
            );
            let delta: i64 = if index + 1 < count {
                i64::try_from(step).unwrap_or(i64::MAX)
            } else if let Some(next) = successor {
                next.saturating_sub(pts).max(0)
            } else if let Some(previous) = self.last_pts {
                pts.saturating_sub(previous).max(0)
            } else {
                i64::try_from(nominal).unwrap_or(i64::MAX)
            };
            let duration = u32::try_from(delta.max(0)).unwrap_or(u32::MAX);
            let data = match self.nal_length_size {
                Some(size) => match normalise_nal_length_size(&data, size) {
                    Ok(alloc::borrow::Cow::Borrowed(_)) => data.clone(),
                    Ok(alloc::borrow::Cow::Owned(normalised)) => Bytes::from(normalised),
                    Err(_) => {
                        out.push_back(DemuxEvent::input_degraded(
                            Some(id),
                            InputDegradation::MalformedUnit {
                                position: block.offset,
                            },
                            EventProvenance::default(),
                        ));
                        out.push_back(DemuxEvent::damage(
                            Damage::new(DamageKind::MediaUnitDropped, Severity::Degraded, "Block")
                                .with_byte_range(broadcast_core::range::ByteRange::new(
                                    block.offset,
                                    0,
                                ))
                                .with_track(id),
                        ));
                        continue;
                    }
                },
                None => data,
            };
            self.last_pts = Some(pts);
            let trim = block_discard_trim(block.discard_padding, index, count, discard);
            let sample = Sample {
                data,
                timing: Some(SampleTiming::timed_with_duration(pts, pts, duration)),
                flags: SampleFlags::new(keyframe),
                provenance: None,
                display: None,
                protection: None,
                trim,
            };
            self.deliver(id, sample, out);
        }
        Ok(())
    }

    /// Hand one sample to the output, through the track's decode timeline when
    /// it has one: the samples leave with a `dts` at or below their `pts`,
    /// strictly increasing in storage order, and the duration of the step to
    /// the next decode time.
    fn deliver(&mut self, id: TrackId, sample: Sample, out: &mut VecDeque<DemuxEvent>) {
        let Some(reorder) = self.reorder.as_mut() else {
            out.push_back(DemuxEvent::sample(id, sample));
            return;
        };
        let mut derived = Vec::new();
        let mut exceeded = Vec::new();
        reorder
            .dts
            .feed(sample, reorder.period, &mut derived, &mut exceeded);
        Self::release(id, reorder, derived, exceeded, out);
    }

    /// End of the track: release what the decode timeline still holds.
    fn finish_reorder(&mut self, id: TrackId, out: &mut VecDeque<DemuxEvent>) {
        let Some(reorder) = self.reorder.as_mut() else {
            return;
        };
        let mut derived = Vec::new();
        let mut exceeded = Vec::new();
        reorder
            .dts
            .finish(reorder.period, &mut derived, &mut exceeded);
        Self::release(id, reorder, derived, exceeded, out);
        let mut timed = Vec::new();
        reorder.steps.finish(&mut timed);
        out.extend(
            timed
                .into_iter()
                .map(|sample| DemuxEvent::sample(id, sample)),
        );
    }

    fn release(
        id: TrackId,
        reorder: &mut Reorder,
        derived: Vec<Sample>,
        exceeded: Vec<DepthExceeded>,
        out: &mut VecDeque<DemuxEvent>,
    ) {
        for _ in exceeded {
            out.push_back(DemuxEvent::damage(
                Damage::new(
                    DamageKind::TimelineRepaired,
                    Severity::Degraded,
                    "video reorders deeper than its decode timeline assumed",
                )
                .with_track(id),
            ));
        }
        let mut timed = Vec::new();
        for sample in derived {
            reorder.steps.push(sample, &mut timed);
        }
        out.extend(
            timed
                .into_iter()
                .map(|sample| DemuxEvent::sample(id, sample)),
        );
    }
}

/// The streaming Matroska demux stage.
pub struct MatroskaDemux {
    config: MatroskaDemuxConfig,
    source: SourceMode,
    reader: Reader,
    events: VecDeque<DemuxEvent>,
    tracks: Vec<TrackState>,
    need: Option<ByteRange>,
    frame: Option<BlockStep>,
    at: Option<(u64, Bytes)>,
    buf: BytesMut,
    buf_start: u64,
    retain: u64,
    eof: bool,
    done: bool,
    finished: bool,
    flushed: bool,
    resolved: bool,
    next_track_id: u32,
    causes: Vec<crate::error::AbandonedTrack>,
    poisoned: Option<Error>,
    /// What each [`Damage`] this demuxer publishes means to the caller.
    damage_policy: DamagePolicy,
}

impl MatroskaDemux {
    /// A stage over a source that can serve any byte range (a file).
    #[must_use]
    pub fn seekable(config: MatroskaDemuxConfig) -> Self {
        let source = Source::Seekable {
            len: config.total_len.unwrap_or(u64::MAX),
        };
        Self::create(config, SourceMode::Seekable, source)
    }

    /// A stage over a source that only moves forward (a pipe or socket).
    #[must_use]
    pub fn sequential(config: MatroskaDemuxConfig) -> Self {
        Self::create(config, SourceMode::Sequential, Source::ForwardOnly)
    }

    fn create(config: MatroskaDemuxConfig, mode: SourceMode, source: Source) -> Self {
        let reader = Reader::new(source, Mode::Permissive, config.limits);
        let retain = config
            .limits
            .max_block_header_bytes()
            .max(broadcast_matroska::reader::MAX_ELEMENT_HEADER_BYTES);
        let mut demux = Self {
            config,
            source: mode,
            reader,
            events: VecDeque::new(),
            tracks: Vec::new(),
            need: None,
            frame: None,
            at: None,
            buf: BytesMut::new(),
            buf_start: 0,
            retain,
            eof: false,
            done: false,
            finished: false,
            flushed: false,
            resolved: false,
            next_track_id: 1,
            causes: Vec::new(),
            poisoned: None,
            damage_policy: DamagePolicy::default(),
        };
        if let Err(err) = demux.pump() {
            demux.poisoned = Some(err);
        }
        demux
    }

    /// Set what each damage report this demuxer publishes means: the default
    /// reports everything and fails on nothing.
    ///
    /// The constructor already read the first reader demand, so any report it
    /// queued is admitted here too: a policy set after construction still sees
    /// the damage found before it.
    #[must_use]
    pub fn with_damage_policy(mut self, damage_policy: DamagePolicy) -> Self {
        self.damage_policy = damage_policy;
        if self.poisoned.is_none()
            && let Err(error) = demux_damage::admit_new(&self.events, &self.damage_policy, 0)
        {
            self.poisoned = Some(error);
        }
        self
    }

    /// How many tracks the `Tracks` element declares, once it has been read,
    /// and `None` before. The reader hands the element out once, so no later
    /// event adds a track; a declared track that is abandoned is never
    /// announced.
    #[must_use]
    pub fn declared_tracks(&self) -> Option<usize> {
        (!self.tracks.is_empty()).then_some(self.tracks.len())
    }

    /// Every mapped track's spec, available as soon as the `Tracks` element
    /// has been read (no `finish`).
    pub fn init_tracks(&self) -> impl Iterator<Item = &TrackSpec> + '_ {
        self.tracks.iter().filter_map(|track| track.spec.as_ref())
    }

    /// Bytes the sequential buffer currently holds, and the capacity it keeps
    /// allocated for more.
    #[must_use]
    pub fn buffered(&self) -> (usize, usize) {
        (self.buf.len(), self.buf.capacity())
    }

    fn pump(&mut self) -> Result<()> {
        if let Some(err) = &self.poisoned {
            return Err(err.clone());
        }
        let result = self.pump_inner();
        if let Err(err) = &result {
            self.poisoned = Some(err.clone());
        }
        result
    }

    fn pump_inner(&mut self) -> Result<()> {
        loop {
            if let Some(block) = self.frame {
                if block.frame.is_empty() {
                    self.on_frame(block, Bytes::new())?;
                    self.frame = None;
                    continue;
                }
                if self.take_frame(block)? {
                    self.frame = None;
                    continue;
                }
                return Ok(());
            }
            if let Some(range) = self.need {
                if range.is_empty() {
                    self.reader.supply(range.offset(), &[])?;
                    self.need = None;
                    continue;
                }
                if self.serve_need(range)? {
                    self.need = None;
                    continue;
                }
                return Ok(());
            }
            if self.done {
                self.finish_flush()?;
                return Ok(());
            }
            match self.next_owned_step()? {
                OwnedStep::Need(range) => self.need = Some(range),
                OwnedStep::Info(info) => self.on_info(info),
                OwnedStep::Tracks(tracks) => self.on_tracks(tracks)?,
                OwnedStep::Block(block) => self.frame = Some(block),
                OwnedStep::Warning(warning) => self.push_warning(warning),
                OwnedStep::Done => self.done = true,
                OwnedStep::Ignored => {}
            }
        }
    }

    fn next_owned_step(&mut self) -> Result<OwnedStep> {
        Ok(match self.reader.step()? {
            Step::Need(range) => OwnedStep::Need(range),
            Step::Info { info, .. } => OwnedStep::Info(info),
            Step::Tracks { tracks, .. } => OwnedStep::Tracks(tracks.to_vec()),
            Step::Block(block) => OwnedStep::Block(block),
            Step::Warning(warning) => OwnedStep::Warning(warning),
            Step::Done => OwnedStep::Done,
            _ => OwnedStep::Ignored,
        })
    }

    fn on_info(&mut self, _info: SegmentInfo) {}

    fn on_tracks(&mut self, infos: Vec<TrackInfo>) -> Result<()> {
        self.tracks.clear();
        for info in infos {
            let requires_frame_config = codec_needs_first_frame(&info);
            let default_duration_ir = info.default_duration_ns().map_or(0, ns_to_ir_ticks);
            self.tracks.push(TrackState {
                id: None,
                number: info.track_number(),
                info,
                requires_frame_config,
                config: None,
                sample_rate: None,
                spec: None,
                nal_length_size: None,
                announced: false,
                emitted: false,
                abandoned: false,
                released: false,
                blocks_seen: 0,
                unconfigured_first_reported: false,
                unconfigured_latest: None,
                config_error: None,
                reserved_id: None,
                nominal: (default_duration_ir > 0).then_some(default_duration_ir),
                blocks: VecDeque::new(),
                held_bytes: 0,
                total_frames: 0,
                last_pts: None,
                reorder: None,
            });
        }
        for index in 0..self.tracks.len() {
            if self.tracks[index].info.is_content_encrypted() {
                self.abandon(index, AbandonReason::ContentEncrypted);
                continue;
            }
            if !self.tracks[index].requires_frame_config {
                let (config, nal_length_size) =
                    match codec_config_for(&self.tracks[index].info, &[]) {
                        Ok(Some(mapped)) => mapped,
                        Ok(None) => (data_config(&self.tracks[index].info), None),
                        Err(error) => {
                            self.abandon_config_failure(index, error);
                            continue;
                        }
                    };
                self.announce(index, config, nal_length_size)?;
            }
        }
        self.flush_announcements();
        self.maybe_resolve();
        Ok(())
    }

    fn announce(
        &mut self,
        index: usize,
        config: CodecConfig,
        nal_length_size: Option<usize>,
    ) -> Result<()> {
        let track = &mut self.tracks[index];
        track.sample_rate = config
            .audio_sample_rate()
            .and_then(core::num::NonZeroU32::new)
            .map(Timescale::from_nonzero);
        track.nal_length_size = nal_length_size;
        track.reorder =
            matches!(config, CodecConfig::Avc { .. } | CodecConfig::Hevc { .. }).then(|| {
                Reorder::new(
                    crate::dts_derive::declared_reorder_depth(&config),
                    track
                        .info
                        .default_duration_ns()
                        .map(ns_to_ir_ticks)
                        .and_then(|ticks| i64::try_from(ticks).ok())
                        .or_else(|| {
                            crate::dts_derive::declared_frame_period(&config, IR_TIMESCALE)
                                .map(i64::from)
                        }),
                )
            });
        track.config = Some((config, nal_length_size));
        track.announced = true;
        Ok(())
    }

    /// Report a Block dropped for want of a codec configuration: the first of
    /// a track at once, naming the track and the Block's ordinal; a later one
    /// is held for the next milestone, so a stream never reports once per
    /// Block and a live one is not silent until it ends.
    fn drop_unconfigured_block(&mut self, index: usize, ordinal: u64) {
        if self.tracks[index].unconfigured_first_reported {
            self.tracks[index].unconfigured_latest = Some(ordinal);
            return;
        }
        self.tracks[index].unconfigured_first_reported = true;
        self.report_block_drop(index, ordinal);
    }

    /// At a milestone, report the latest Block dropped since the first report.
    fn report_unconfigured_blocks(&mut self, index: usize) {
        if let Some(ordinal) = self.tracks[index].unconfigured_latest.take() {
            self.report_block_drop(index, ordinal);
        }
    }

    fn report_block_drop(&mut self, index: usize, ordinal: u64) {
        let id = self.reserve_track_id(index);
        self.events.push_back(DemuxEvent::damage(
            Damage::new(DamageKind::MediaUnitDropped, Severity::Degraded, "Block")
                .with_location(DamageLocation::new().with_track(id).with_ordinal(ordinal)),
        ));
    }

    fn reserve_track_id(&mut self, index: usize) -> TrackId {
        if let Some(id) = self.tracks[index].id.or(self.tracks[index].reserved_id) {
            return id;
        }
        let id = TrackId::new(self.next_track_id);
        self.next_track_id = self.next_track_id.saturating_add(1);
        self.tracks[index].reserved_id = Some(id);
        id
    }

    /// Drop one track whose codec configuration cannot be reconstructed and
    /// report why; every other track keeps playing.
    fn abandon(&mut self, index: usize, reason: AbandonReason) {
        let id = self.reserve_track_id(index);
        self.causes.push(crate::error::AbandonedTrack {
            track_id: id,
            reason: reason.clone(),
            cause: None,
        });
        self.tracks[index].abandoned = true;
        self.events.push_back(DemuxEvent::TrackAbandoned {
            track_id: Some(id),
            reason,
            provenance: EventProvenance::default(),
        });
        self.events.push_back(DemuxEvent::damage(
            Damage::new(DamageKind::TrackDropped, Severity::Degraded, "track").with_track(id),
        ));
    }

    fn abandon_config_failure(&mut self, index: usize, error: crate::Error) {
        let id = self.reserve_track_id(index);
        let what = codec_config_name(&self.tracks[index].info);
        let cause = config_failure_cause(&error, what);
        self.tracks[index].abandoned = true;
        self.causes.push(crate::error::AbandonedTrack {
            track_id: id,
            reason: AbandonReason::ConfigUnrecoverable,
            cause: Some(cause),
        });
        self.events.push_back(DemuxEvent::TrackAbandoned {
            track_id: Some(id),
            reason: AbandonReason::ConfigUnrecoverable,
            provenance: EventProvenance::default(),
        });
        self.events.push_back(DemuxEvent::damage(
            Damage::new(DamageKind::TrackDropped, Severity::Degraded, what)
                .with_track(id)
                .with_cause(cause),
        ));
    }

    /// Emit the queued [`DemuxEvent::TrackAdded`] events in track order, so a
    /// deferred codec config (VP8's in-band dimensions) never reorders the
    /// track set.
    fn flush_announcements(&mut self) {
        for index in 0..self.tracks.len() {
            if self.tracks[index].emitted {
                continue;
            }
            if self.tracks[index].abandoned {
                self.tracks[index].emitted = true;
                continue;
            }
            if !self.tracks[index].announced
                || !(self.tracks[index].has_frames() || self.tracks[index].released)
            {
                break;
            }
            let Some((config, nal_length_size)) = self.tracks[index].config.take() else {
                break;
            };
            let id = self.reserve_track_id(index);
            let track = &mut self.tracks[index];
            let padding = gapless_padding(&track.info, &config);
            let pre_roll = seek_pre_roll(&track.info, &config);
            let spec = TrackSpec::new(id, IR_TIMESCALE, config)
                .with_padding(padding)
                .with_pre_roll(pre_roll);
            track.id = Some(id);
            track.nal_length_size = nal_length_size;
            track.spec = Some(spec.clone());
            track.emitted = true;
            self.events.push_back(DemuxEvent::TrackAdded(spec));
        }
    }

    fn maybe_resolve(&mut self) {
        if self.resolved || !self.tracks.iter().all(TrackState::is_resolved) {
            return;
        }
        self.resolved = true;
        self.events
            .push_back(DemuxEvent::TracksResolved { generation: 0 });
    }

    fn on_frame(&mut self, block: BlockStep, data: Bytes) -> Result<()> {
        #[cfg(test)]
        FRAMES_VISITED.with(|count| count.set(count.get() + 1));
        let Some(index) = self
            .tracks
            .iter()
            .position(|track| track.number == block.track)
        else {
            return Ok(());
        };
        let ordinal = self.tracks[index].blocks_seen;
        self.tracks[index].blocks_seen = ordinal.saturating_add(1);
        if self.tracks[index].abandoned {
            return Ok(());
        }
        if !self.tracks[index].announced
            && is_vp8(&self.tracks[index].info)
            && self.tracks[index].config_error.is_some()
            && !block.keyframe
        {
            self.drop_unconfigured_block(index, ordinal);
            return Ok(());
        }
        if self.tracks[index].info.is_content_encrypted() {
            return Ok(());
        }
        if !self.tracks[index].announced
            && !data.is_empty()
            && self.tracks[index].requires_frame_config
            && (block.keyframe || self.tracks[index].info.track_type_value() == TRACK_TYPE_AUDIO)
        {
            let (config, nal_length_size) = match codec_config_for(&self.tracks[index].info, &data)
            {
                Ok(Some(mapped)) => mapped,
                Ok(None) => (data_config(&self.tracks[index].info), None),
                Err(error)
                    if is_ac3_family(&self.tracks[index].info)
                        || is_vp8(&self.tracks[index].info) =>
                {
                    self.drop_unconfigured_block(index, ordinal);
                    self.tracks[index].config_error.get_or_insert(error);
                    return Ok(());
                }
                Err(error) => {
                    self.abandon_config_failure(index, error);
                    self.drop_unconfigured_block(index, ordinal);
                    self.flush_announcements();
                    self.maybe_resolve();
                    return Ok(());
                }
            };
            self.announce(index, config, nal_length_size)?;
            self.report_unconfigured_blocks(index);
            self.flush_announcements();
        }
        self.tracks[index].push_frame(&block, data, &mut self.events)?;
        self.flush_announcements();
        self.tracks[index].drain(true, &mut self.events)?;
        self.bound_unspaced_hold()?;
        self.bound_hold()?;
        self.maybe_resolve();
        Ok(())
    }

    /// Keep the Blocks held behind a silent earlier track within the caller's
    /// [`MatroskaDemuxConfig::max_held_bytes`]: past it, every track not yet
    /// emitted is announced from what it declared, or dropped when it cannot
    /// be, and every track drains.
    fn bound_hold(&mut self) -> Result<()> {
        let held = self
            .tracks
            .iter()
            .filter(|track| !track.emitted)
            .fold(0usize, |sum, track| sum.saturating_add(track.held_bytes));
        if held <= self.config.max_held_bytes {
            return Ok(());
        }
        for index in 0..self.tracks.len() {
            let track = &mut self.tracks[index];
            if track.emitted || track.abandoned {
                continue;
            }
            if track.announced {
                track.released = true;
            } else {
                track.blocks.clear();
                track.held_bytes = 0;
                self.abandon(index, AbandonReason::BudgetExceeded);
            }
        }
        self.flush_announcements();
        for index in 0..self.tracks.len() {
            self.tracks[index].drain(true, &mut self.events)?;
        }
        Ok(())
    }

    /// Keep the Blocks held while no spacing is known within the caller's
    /// [`MatroskaDemuxConfig::max_unspaced_hold_bytes`], counted across every
    /// announced track: past it each such track takes a zero nominal duration
    /// and flows.
    fn bound_unspaced_hold(&mut self) -> Result<()> {
        let held = self
            .tracks
            .iter()
            .filter(|track| track.emitted && track.nominal.is_none())
            .fold(0usize, |sum, track| sum.saturating_add(track.held_bytes));
        if held <= self.config.max_unspaced_hold_bytes {
            return Ok(());
        }
        for track in &mut self.tracks {
            if track.emitted && track.nominal.is_none() {
                track.nominal = Some(0);
                track.drain(true, &mut self.events)?;
            }
        }
        Ok(())
    }

    fn finish_flush(&mut self) -> Result<()> {
        if self.flushed {
            return Ok(());
        }
        self.flushed = true;
        for index in 0..self.tracks.len() {
            self.report_unconfigured_blocks(index);
            if self.tracks[index].emitted {
                continue;
            }
            if !self.tracks[index].has_frames() {
                if self.tracks[index].announced {
                    self.tracks[index].released = true;
                } else if let Some(error) = self.tracks[index].config_error.take() {
                    self.abandon_config_failure(index, error);
                } else {
                    self.abandon_config_failure(
                        index,
                        crate::Error::InvalidField(InvalidField::new(
                            "first frame",
                            "no frame arrived to configure the track",
                        )),
                    );
                }
                continue;
            }
            if self.tracks[index].announced {
                continue;
            }
            if let Some(error) = self.tracks[index].config_error.take() {
                self.abandon_config_failure(index, error);
                continue;
            }
            let first = self.tracks[index]
                .blocks
                .iter()
                .find(|block| block.keyframe)
                .or_else(|| self.tracks[index].blocks.front())
                .and_then(|block| block.frames.first())
                .cloned();
            let (config, nal_length_size) =
                match codec_config_for(&self.tracks[index].info, first.as_deref().unwrap_or(&[])) {
                    Ok(Some(mapped)) => mapped,
                    Ok(None) => (data_config(&self.tracks[index].info), None),
                    Err(error) => {
                        self.abandon_config_failure(index, error);
                        continue;
                    }
                };
            self.announce(index, config, nal_length_size)?;
        }
        self.flush_announcements();
        for index in 0..self.tracks.len() {
            self.tracks[index].drain(false, &mut self.events)?;
        }
        self.maybe_resolve();
        if !self
            .tracks
            .iter()
            .any(|track| track.emitted && !track.abandoned)
        {
            return Err(crate::Error::NoMatroskaPlayableTrack {
                causes: self.causes.clone(),
            });
        }
        Ok(())
    }
}

impl MatroskaDemux {
    fn covered(&self, range: ByteRange) -> Option<u64> {
        if range.offset() < self.buf_start {
            return None;
        }
        let rel = range.offset() - self.buf_start;
        let available = u64::try_from(self.buf.len())
            .unwrap_or(u64::MAX)
            .saturating_sub(rel);
        Some(available.min(range.len()))
    }

    fn serve_need(&mut self, range: ByteRange) -> Result<bool> {
        match self.source {
            SourceMode::Seekable => {
                let Some((offset, bytes)) = self.at.take() else {
                    return Ok(false);
                };
                if offset != range.offset() {
                    return Err(Error::InvalidInput(
                        "matroska: supplied offset does not match the reader's need",
                    ));
                }
                let len = usize::try_from(range.len()).unwrap_or(usize::MAX);
                let slice = if bytes.len() > len {
                    &bytes[..len]
                } else {
                    &bytes[..]
                };
                self.reader.supply(range.offset(), slice)?;
                Ok(true)
            }
            SourceMode::Sequential => {
                let eof = self.eof;
                let available = self.covered(range);
                let answer = match available {
                    Some(available) if available == range.len() || eof => available,
                    _ => return Ok(false),
                };
                let rel = usize::try_from(range.offset() - self.buf_start).unwrap_or(usize::MAX);
                let take = usize::try_from(answer).unwrap_or(usize::MAX);
                let slice = self.buf.get(rel..rel.saturating_add(take)).unwrap_or(&[]);
                self.reader.supply(range.offset(), slice)?;
                self.prune(range.offset());
                Ok(true)
            }
        }
    }

    fn take_frame(&mut self, block: BlockStep) -> Result<bool> {
        match self.source {
            SourceMode::Seekable => {
                let Some((offset, bytes)) = self.at.take() else {
                    return Ok(false);
                };
                if offset != block.frame.offset() {
                    return Err(Error::InvalidInput(
                        "matroska: supplied offset does not match the frame's range",
                    ));
                }
                if u64::try_from(bytes.len()).unwrap_or(u64::MAX) < block.frame.len() {
                    self.push_truncated(block.frame.offset());
                    self.done = true;
                    return Ok(true);
                }
                let len = usize::try_from(block.frame.len()).unwrap_or(usize::MAX);
                let data = if bytes.len() > len {
                    bytes.slice(..len)
                } else {
                    bytes
                };
                self.on_frame(block, data)?;
                Ok(true)
            }
            SourceMode::Sequential => {
                let eof = self.eof;
                let available = self.covered(block.frame);
                let Some(available) = available else {
                    return Err(Error::InvalidInput(
                        "matroska: a frame lies behind the sequential buffer",
                    ));
                };
                if available < block.frame.len() && !eof {
                    return Ok(false);
                }
                if available < block.frame.len() {
                    self.push_truncated(block.frame.offset());
                    self.done = true;
                    return Ok(true);
                }
                let rel =
                    usize::try_from(block.frame.offset() - self.buf_start).unwrap_or(usize::MAX);
                let take = usize::try_from(block.frame.len()).unwrap_or(usize::MAX);
                let slice = self
                    .buf
                    .get(rel..rel.saturating_add(take))
                    .ok_or(Error::InvalidInput("matroska: frame range is not buffered"))?;
                let data = Bytes::copy_from_slice(slice);
                self.prune(block.frame.offset());
                self.on_frame(block, data)?;
                Ok(true)
            }
        }
    }

    fn prune(&mut self, served_offset: u64) {
        let floor = served_offset.saturating_sub(self.retain);
        if floor <= self.buf_start {
            return;
        }
        let drop = usize::try_from(floor - self.buf_start).unwrap_or(usize::MAX);
        let drop = drop.min(self.buf.len());
        let _ = self.buf.split_to(drop);
        self.buf_start = self.buf_start.saturating_add(drop as u64);
    }

    fn push_warning(&mut self, warning: Warning) {
        let position = warning.position();
        let kind = match warning {
            Warning::Truncated { .. } => InputDegradation::TruncatedUnit { position },
            _ => InputDegradation::MalformedUnit { position },
        };
        self.events.push_back(DemuxEvent::InputDegraded {
            track: None,
            kind,
            provenance: EventProvenance::default(),
        });
        self.events
            .push_back(DemuxEvent::damage(Damage::from(warning)));
    }

    fn push_truncated(&mut self, position: u64) {
        self.events.push_back(DemuxEvent::InputDegraded {
            track: None,
            kind: InputDegradation::TruncatedUnit { position },
            provenance: EventProvenance::default(),
        });
        self.events
            .push_back(DemuxEvent::damage(Damage::from(Warning::Truncated {
                offset: position,
            })));
    }
}

impl MatroskaDemux {
    /// Feed one owned reader step, without the caller's damage policy.
    fn dispatch(&mut self, input: MatroskaInput<'_>) -> Result<()> {
        match input {
            MatroskaInput::Eof => {
                if self.finished {
                    return Ok(());
                }
                self.eof = true;
                self.pump()
            }
            MatroskaInput::At { offset, bytes } => {
                if self.finished {
                    return Err(Error::FedAfterFinish);
                }
                if self.eof {
                    return Err(Error::FedAfterFinish);
                }
                if self.source != SourceMode::Seekable {
                    return Err(Error::InputModeMismatch {
                        stage: "MatroskaDemux",
                        input: "seekable byte range",
                    });
                }
                self.at = Some((offset, bytes));
                self.pump()
            }
            MatroskaInput::Next(data) => {
                if self.finished {
                    return Err(Error::FedAfterFinish);
                }
                if self.eof {
                    return Err(Error::FedAfterFinish);
                }
                if self.source != SourceMode::Sequential {
                    return Err(Error::InputModeMismatch {
                        stage: "MatroskaDemux",
                        input: "sequential bytes",
                    });
                }
                self.buf.extend_from_slice(data);
                if let Some(range) = self.need {
                    self.prune(range.offset());
                }
                self.pump()
            }
        }
    }
}

impl Stage for MatroskaDemux {
    type In<'a> = MatroskaInput<'a>;
    type Out = DemuxEvent;
    type Error = Error;

    fn feed(&mut self, input: Self::In<'_>, _now: Instant) -> Result<()> {
        if let Some(err) = &self.poisoned {
            return Err(err.clone());
        }
        let from = self.events.len();
        self.dispatch(input)?;
        demux_damage::admit_new(&self.events, &self.damage_policy, from)
    }

    fn poll(&mut self) -> Option<DemuxEvent> {
        self.events.pop_front()
    }

    fn finish(&mut self) -> Result<()> {
        if let Some(err) = &self.poisoned {
            return Err(err.clone());
        }
        if self.finished {
            return Ok(());
        }
        let from = self.events.len();
        self.finish_end()?;
        demux_damage::admit_new(&self.events, &self.damage_policy, from)
    }

    fn demand(&self) -> Demand {
        if self.poisoned.is_some() || self.finished || self.done || self.eof {
            return Demand::Saturated;
        }
        match self.source {
            SourceMode::Seekable => {
                if let Some(block) = self.frame {
                    if block.frame.is_empty() {
                        return Demand::Saturated;
                    }
                    return Demand::At {
                        offset: block.frame.offset(),
                        len: usize::try_from(block.frame.len()).unwrap_or(usize::MAX),
                    };
                }
                if let Some(range) = self.need {
                    if range.is_empty() {
                        return Demand::Saturated;
                    }
                    return Demand::At {
                        offset: range.offset(),
                        len: usize::try_from(range.len()).unwrap_or(usize::MAX),
                    };
                }
                Demand::Saturated
            }
            SourceMode::Sequential => Demand::Next { hint: 0 },
        }
    }
}

impl MatroskaDemux {
    /// End the walk without applying the caller's damage policy.
    fn finish_end(&mut self) -> Result<()> {
        self.finished = true;
        self.eof = true;
        if let Err(err) = self.pump() {
            if !matches!(
                err,
                Error::Matroska(broadcast_matroska::Error::BufferTooShort(_))
            ) {
                return Err(err);
            }
            let position = self
                .frame
                .map(|block| block.frame.offset())
                .or(self.need.map(|range| range.offset()))
                .unwrap_or(self.buf_start);
            self.frame = None;
            self.need = None;
            self.push_truncated(position);
            self.done = true;
        }
        self.finish_flush()
    }
}

/// A Block's presentation time in IR ticks (milliseconds), truncating toward
/// zero exactly as the whole-input demuxer did.
fn block_pts(block: &BlockStep) -> Result<i64> {
    i64::try_from(block.timestamp_ns / IR_TICK_NS)
        .map_err(|_| Error::InvalidInput("matroska: block timestamp does not fit the IR"))
}

/// The first positive Block gap divided by the earlier Block's frame count
/// (RFC 9559 §11): the only cadence a TrackEntry without `DefaultDuration`
/// leaves. A same-timestamp pair contributes no interval and is skipped.
fn derive_nominal(blocks: &VecDeque<HeldBlock>) -> Option<u64> {
    let mut previous = blocks.front();
    for current in blocks.iter().skip(1) {
        if let Some(earlier) = previous {
            let frames = current.first_frame.saturating_sub(earlier.first_frame);
            let gap = current.pts.saturating_sub(earlier.pts);
            if frames > 0 && gap > 0 {
                return Some(u64::try_from(gap).unwrap_or(0) / frames);
            }
        }
        previous = Some(current);
    }
    None
}

/// Convert a `DefaultDuration` in nanoseconds to IR ticks, rounding to nearest.
pub fn ns_to_ir_ticks(ns: u64) -> u64 {
    rescale_u64(ns, NS_TIMESCALE, IR_TIMESCALE, Rounding::Nearest)
}

/// The opaque Matroska identity of a CodecID this crate does not map.
fn data_config(info: &TrackInfo) -> CodecConfig {
    CodecConfig::Data {
        identity: DataIdentity::Matroska {
            codec_id: String::from(info.codec_id()),
            codec_private: Bytes::copy_from_slice(info.codec_private()),
        },
    }
}

fn codec_config_name(info: &TrackInfo) -> &'static str {
    match info.codec_id() {
        CODEC_V_AV1 => "AV1 CodecPrivate",
        CODEC_V_AVC => "AVC CodecPrivate",
        CODEC_V_HEVC => "HEVC CodecPrivate",
        CODEC_V_VP8 => "VP8 key-frame header",
        CODEC_V_VP9 => "VP9 CodecPrivate",
        CODEC_A_OPUS => "Opus CodecPrivate",
        CODEC_A_VORBIS => "Vorbis CodecPrivate",
        CODEC_A_AAC => "AAC CodecPrivate",
        CODEC_A_AC3 => "AC-3 first frame",
        CODEC_A_EAC3 => "E-AC-3 first frame",
        _ => "Matroska codec configuration",
    }
}

fn config_failure_cause(error: &crate::Error, field: &'static str) -> WireError {
    match error {
        crate::Error::BufferTooShort(short) => WireError::BufferTooShort(*short),
        crate::Error::InvalidValue(invalid) => WireError::InvalidValue(*invalid),
        crate::Error::InvalidField(invalid) => WireError::InvalidField(*invalid),
        _ => WireError::InvalidField(InvalidField::new(
            field,
            "codec configuration could not be reconstructed",
        )),
    }
}

/// Map a [`TrackInfo`] to a [`CodecConfig`] plus, for the length-prefixed
/// codecs (AVC/HEVC), the NAL length-prefix size its `CodecPrivate` declares —
/// or `None` for a CodecID this crate does not map.
fn codec_config_for(
    info: &TrackInfo,
    first_frame: &[u8],
) -> Result<Option<(CodecConfig, Option<usize>)>> {
    let codec = info.codec_id();
    let video = info.track_type_value() == TRACK_TYPE_VIDEO;
    let audio = info.track_type_value() == TRACK_TYPE_AUDIO;
    if video && codec == CODEC_V_VP9 {
        Ok(Some((vp9_config(info), None)))
    } else if video && codec == CODEC_V_AV1 {
        Ok(Some((av1_config(info)?, None)))
    } else if video && codec == CODEC_V_VP8 {
        Ok(Some((vp8_config(first_frame)?, None)))
    } else if video && codec == CODEC_V_AVC {
        Ok(Some(avc_config(info)?))
    } else if video && codec == CODEC_V_HEVC {
        Ok(Some(hevc_config(info)?))
    } else if audio && codec == CODEC_A_OPUS {
        Ok(Some((opus_config(info)?, None)))
    } else if audio && codec == CODEC_A_VORBIS {
        Ok(Some((vorbis_config(info)?, None)))
    } else if audio && codec == CODEC_A_AAC {
        Ok(Some((
            aac_config_from_asc_bytes(info.codec_private().to_vec())?,
            None,
        )))
    } else if audio && codec == CODEC_A_AC3 {
        Ok(Some((ac3_config_from_frame(first_frame)?, None)))
    } else if audio && codec == CODEC_A_EAC3 {
        Ok(Some((eac3_config_from_frame(first_frame)?, None)))
    } else {
        Ok(None)
    }
}

/// Whether the track's configuration is read from its first frame, because
/// its `CodecPrivate` carries none: VP8's key-frame header and the AC-3 and
/// E-AC-3 syncframes.
fn codec_needs_first_frame(info: &TrackInfo) -> bool {
    match info.track_type_value() {
        TRACK_TYPE_VIDEO => info.codec_id() == CODEC_V_VP8,
        TRACK_TYPE_AUDIO => matches!(info.codec_id(), CODEC_A_AC3 | CODEC_A_EAC3),
        _ => false,
    }
}

/// Whether the track is `V_VP8`, whose key-frame header carries its
/// dimensions, so a key frame that cannot be read leaves a later one to
/// configure the track.
fn is_vp8(info: &TrackInfo) -> bool {
    info.track_type_value() == TRACK_TYPE_VIDEO && info.codec_id() == CODEC_V_VP8
}

/// Whether the track is `A_AC3` or `A_EAC3`, whose Blocks are each one
/// syncframe or access unit, so a Block that is none leaves the next to
/// configure the track.
fn is_ac3_family(info: &TrackInfo) -> bool {
    info.track_type_value() == TRACK_TYPE_AUDIO
        && matches!(info.codec_id(), CODEC_A_AC3 | CODEC_A_EAC3)
}

/// The AC-3 configuration from the track's first Block, which is one
/// syncframe (the same `Ac3SyncframeInfo` read the TS and PS demuxers make).
fn ac3_config_from_frame(first_frame: &[u8]) -> Result<CodecConfig> {
    let info = Ac3SyncframeInfo::from_es(first_frame)?;
    Ok(crate::ir::CodecConfig::ac3_from_syncframe(&info))
}

/// The E-AC-3 configuration from the track's first Block, which is one access
/// unit: its independent frame and the dependent frames that follow.
fn eac3_config_from_frame(first_frame: &[u8]) -> Result<CodecConfig> {
    let frames = Ec3SyncframeInfo::from_es_first_au(first_frame);
    crate::ir::CodecConfig::eac3_from_syncframes(frames, first_frame).ok_or(Error::InvalidInput(
        "matroska: the first A_EAC3 Block holds no E-AC-3 syncframe",
    ))
}

/// A `Video` element dimension as the IR's `u16`.
fn dimension(value: Option<u64>) -> u16 {
    u16::try_from(value.unwrap_or(0)).unwrap_or(u16::MAX)
}

fn avc_config(info: &TrackInfo) -> Result<(CodecConfig, Option<usize>)> {
    let mut record = AVCDecoderConfigurationRecord::parse(info.codec_private())?;
    let length_size = usize::from(record.length_size_minus_one) + 1;
    record.length_size_minus_one = NAL_LENGTH_SIZE_MINUS_ONE;
    Ok((
        CodecConfig::Avc {
            config: AVCConfigurationBox::new(record),
            width: dimension(info.pixel_width()),
            height: dimension(info.pixel_height()),
        },
        Some(length_size),
    ))
}

fn hevc_config(info: &TrackInfo) -> Result<(CodecConfig, Option<usize>)> {
    let mut record = HEVCDecoderConfigurationRecord::parse(info.codec_private())?;
    let length_size = usize::from(record.length_size_minus_one) + 1;
    record.length_size_minus_one = NAL_LENGTH_SIZE_MINUS_ONE;
    Ok((
        CodecConfig::Hevc {
            config: HEVCConfigurationBox::new(record),
            width: dimension(info.pixel_width()),
            height: dimension(info.pixel_height()),
        },
        Some(length_size),
    ))
}

/// Build a [`CodecConfig::Vp8`] from the VP8 key-frame header (RFC 6386 §9.1):
/// a 3-byte frame tag whose `key_frame` bit is `0`, the start code
/// `0x9D 01 2A`, then two 16-bit little-endian dimension words.
fn vp8_config(first_frame: &[u8]) -> Result<CodecConfig> {
    need_in(first_frame, VP8_KEYFRAME_HEADER_LEN, "VP8 key-frame header")?;
    if first_frame[0] & VP8_KEYFRAME_TAG_BIT != 0 {
        return Err(Error::InvalidValue(InvalidValue::new(
            "VP8 key_frame",
            u64::from(first_frame[0] & VP8_KEYFRAME_TAG_BIT),
            "first VP8 frame is not a key frame (key_frame bit != 0)",
        )));
    }
    let start = &first_frame[VP8_FRAME_TAG_LEN..VP8_FRAME_TAG_LEN + VP8_START_CODE.len()];
    if start != VP8_START_CODE {
        return Err(Error::InvalidValue(InvalidValue::new(
            "VP8 start code",
            start
                .iter()
                .fold(0u32, |acc, &b| (acc << u8::BITS) | u32::from(b)) as u64,
            "VP8 key-frame start code is not 0x9D012A",
        )));
    }
    let d = VP8_FRAME_TAG_LEN + VP8_START_CODE.len();
    let width = u16::from_le_bytes([first_frame[d], first_frame[d + 1]]) & VP8_DIMENSION_MASK;
    let height_at = d + VP8_DIMENSION_LEN;
    let height = u16::from_le_bytes([first_frame[height_at], first_frame[height_at + 1]])
        & VP8_DIMENSION_MASK;
    Ok(CodecConfig::Vp8 {
        config: webm_vpcc(),
        width,
        height,
    })
}

/// Build a [`CodecConfig::Vorbis`] from a Vorbis [`TrackInfo`]: `CodecPrivate`
/// is stored verbatim and the Identification header (Vorbis I §4.2.2) gives
/// channels and sample rate.
fn vorbis_config(info: &TrackInfo) -> Result<CodecConfig> {
    let cp = info.codec_private();
    let id = vorbis_id_header(cp)?;
    need_in(id, VORBIS_ID_MIN_LEN, "Vorbis identification header")?;
    if id[0] != VORBIS_ID_HEADER_TYPE {
        return Err(Error::InvalidValue(InvalidValue::new(
            "Vorbis header packet type",
            u64::from(id[0]),
            "first Vorbis header is not the identification header (type 0x01)",
        )));
    }
    if &id[1..1 + VORBIS_SIGNATURE.len()] != VORBIS_SIGNATURE {
        return Err(Error::InvalidInput(
            "Vorbis identification header missing the \"vorbis\" signature",
        ));
    }
    let channels = u16::from(id[VORBIS_ID_CHANNELS_OFFSET]);
    let sample_rate = u32::from_le_bytes(
        id[VORBIS_ID_SAMPLE_RATE_OFFSET..VORBIS_ID_MIN_LEN]
            .try_into()
            .unwrap_or_default(),
    );
    Ok(CodecConfig::Vorbis {
        codec_private: cp.to_vec(),
        channels,
        sample_rate,
    })
}

/// Slice the Vorbis Identification header out of the Xiph-laced `CodecPrivate`
/// (Vorbis I §4.2.2): byte 0 is `numPackets - 1`, then the first two headers'
/// lengths as continuation runs, then the packets themselves.
fn vorbis_id_header(cp: &[u8]) -> Result<&[u8]> {
    need_in(cp, 1, "Vorbis CodecPrivate (Xiph lacing count)")?;
    if cp[0] != VORBIS_LACE_COUNT {
        return Err(Error::InvalidValue(InvalidValue::new(
            "Vorbis CodecPrivate lacing count",
            u64::from(cp[0]),
            "expected numPackets-1 == 2 (three Xiph-laced Vorbis headers)",
        )));
    }
    let mut pos = 1usize;
    let mut lengths = [0usize; VORBIS_LACING_LEN_FIELDS];
    for len in lengths.iter_mut() {
        loop {
            let byte = *cp
                .get(pos)
                .ok_or(Error::BufferTooShort(BufferTooShort::new(
                    pos + 1,
                    cp.len(),
                    "Vorbis CodecPrivate Xiph lacing length",
                )))?;
            pos += 1;
            *len += usize::from(byte);
            if byte != XIPH_LACE_CONTINUATION {
                break;
            }
        }
    }
    let id_start = pos;
    let id_end = id_start
        .checked_add(lengths[0])
        .filter(|&end| end <= cp.len())
        .ok_or(Error::BufferTooShort(BufferTooShort::new(
            id_start + lengths[0],
            cp.len(),
            "Vorbis identification header body",
        )))?;
    Ok(&cp[id_start..id_end])
}

/// Build a [`CodecConfig::Av1`] from the `av1C` record `CodecPrivate`
/// carries.
fn av1_config(info: &TrackInfo) -> Result<CodecConfig> {
    Ok(CodecConfig::Av1 {
        config: isobmff::av1::Av1ConfigurationBox::parse(info.codec_private())?,
        width: dimension(info.pixel_width()),
        height: dimension(info.pixel_height()),
    })
}

/// Build a [`CodecConfig::Vp9`] with WebM's documented profile-0 / 8-bit
/// default `vpcC` (WebM stores no `vpcC` in `CodecPrivate` for VP9).
fn vp9_config(info: &TrackInfo) -> CodecConfig {
    CodecConfig::Vp9 {
        config: webm_vpcc(),
        width: dimension(info.pixel_width()),
        height: dimension(info.pixel_height()),
    }
}

/// The `vpcC` record WebM implies for a VP8 or VP9 track (profile 0, 8-bit
/// 4:2:0, level and colour unspecified).
pub fn webm_vpcc() -> Vp9ConfigurationBox {
    Vp9ConfigurationBox {
        version: VPCC_VERSION,
        flags: 0,
        profile: VP9_PROFILE_0,
        level: VP9_LEVEL_UNSPECIFIED,
        bit_depth: VP9_BIT_DEPTH_8,
        chroma_subsampling: VP9_CHROMA_420,
        video_full_range_flag: false,
        colour_primaries: CICP_UNSPECIFIED,
        transfer_characteristics: CICP_UNSPECIFIED,
        matrix_coefficients: CICP_UNSPECIFIED,
        codec_initialization_data: Vec::new(),
        trailing: Vec::new(),
    }
}

/// Build a [`CodecConfig::Opus`] from the `OpusHead` identification header
/// carried in `CodecPrivate` (RFC 7845 §5.1).
fn opus_config(info: &TrackInfo) -> Result<CodecConfig> {
    let dops = OpusSpecificBox::from_opus_head(info.codec_private())?;
    Ok(CodecConfig::Opus {
        channel_count: u16::from(dops.output_channel_count),
        config: dops,
        sample_rate: OPUS_OUTPUT_SAMPLE_RATE,
        sample_size: AUDIO_SAMPLE_SIZE,
    })
}

/// The track's decoder pre-roll from `SeekPreRoll`, in samples at its sample
/// rate. `SeekPreRoll` is nanoseconds of decoder fill after a seek before
/// output is correct (RFC 9559 §5.1.4.1.26); rounding is to the nearest
/// sample, halfway away from zero (the same choice FFmpeg's Matroska demuxer
/// makes).
fn seek_pre_roll(info: &TrackInfo, config: &CodecConfig) -> Option<DecoderPreRoll> {
    let ns = info.seek_pre_roll_ns()?;
    let rate = config.audio_sample_rate()?;
    let rate = core::num::NonZeroU32::new(rate)?;
    let samples = rescale_i64(
        i64::try_from(ns).unwrap_or(i64::MAX),
        NS_TIMESCALE,
        Timescale::from_nonzero(rate),
        Rounding::Nearest,
    );
    u32::try_from(samples)
        .ok()
        .and_then(DecoderPreRoll::from_samples)
}

/// A Block's `DiscardPadding` as the per-sample trim of the frame it applies
/// to (RFC 9559 §5.1.3.5.7): positive pads the end of the Block, negative its
/// start. For a laced Block the trim belongs to the Block as a whole, so it
/// lands on the last (positive) or first (negative) frame.
fn block_discard_trim(
    discard_padding: Option<i64>,
    index: usize,
    count: usize,
    rate: Option<Timescale>,
) -> SampleTrim {
    let (Some(ns), Some(rate)) = (discard_padding, rate) else {
        return SampleTrim::NONE;
    };
    let samples = rescale_i64(ns, NS_TIMESCALE, rate, Rounding::Nearest);
    let Ok(magnitude) = u32::try_from(samples.unsigned_abs()) else {
        return SampleTrim::NONE;
    };
    if samples > 0 && index + 1 == count {
        SampleTrim::new(0, magnitude)
    } else if samples < 0 && index == 0 {
        SampleTrim::new(magnitude, 0)
    } else {
        SampleTrim::NONE
    }
}

/// The track's priming from `CodecDelay`, in samples at its sample rate.
///
/// `CodecDelay` is nanoseconds of decoder fill before the first real sample
/// (RFC 9559 §5.1.4.1.6); a video track or one with no stated delay gets
/// [`GaplessTrim::NONE`].
fn gapless_padding(info: &TrackInfo, config: &CodecConfig) -> GaplessTrim {
    let Some(delay_ns) = info.codec_delay_ns() else {
        return GaplessTrim::NONE;
    };
    let Some(rate) = config.audio_sample_rate() else {
        return GaplessTrim::NONE;
    };
    let samples = u128::from(delay_ns) * u128::from(rate) / u128::from(NS_TIMESCALE.get());
    match u32::try_from(samples) {
        Ok(initial) => GaplessTrim::new(initial, None),
        Err(_) => GaplessTrim::NONE,
    }
}

#[cfg(test)]
pub(crate) fn test_limits() -> Limits {
    Limits::for_profile(broadcast_core::Profile::Headend)
        .with_max_depth(32)
        .with_max_element_bytes(256 << 20)
        .with_max_children(1_000_000)
        .with_max_master_bytes(16 << 20)
        .with_max_tracks(256)
        .with_max_lace_frames(256)
        .with_max_cues(1_000_000)
        .with_max_clusters(1_000_000)
        .with_max_block_header_bytes(64 << 10)
        .with_max_read_bytes(1 << 20)
        .with_max_resync_bytes(1 << 20)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collect::Collected as Media;
    use alloc::vec;
    use broadcast_core::Serialize;

    /// webm_demux's `nominal_duration_skips_a_zero_frame_pair`: a same-timestamp
    /// pair contributes no interval, so the cadence comes from the next pair.
    #[test]
    fn nominal_duration_skips_a_zero_frame_pair() {
        let block = |pts: i64, first_frame: u64, frames: usize| HeldBlock {
            pts,
            keyframe: true,
            first_frame,
            offset: 0,
            discard_padding: None,
            frames: (0..frames).map(|_| Bytes::new()).collect(),
        };
        let blocks = VecDeque::from([block(0, 0, 1), block(10, 0, 0), block(30, 1, 2)]);
        assert_eq!(derive_nominal(&blocks), Some(20));
    }

    /// Element header: `id` + a one-octet size.
    fn element(id: &[u8], body: &[u8]) -> Vec<u8> {
        let mut out = id.to_vec();
        out.extend(size(body.len()));
        out.extend_from_slice(body);
        out
    }

    /// The shortest EBML size VINT for `value`.
    fn size(mut value: usize) -> Vec<u8> {
        let mut width = 1usize;
        while value >= (1usize << (7 * width)) - 1 {
            width += 1;
        }
        let mut out = vec![0u8; width];
        for slot in (0..width).rev() {
            out[slot] = (value & 0xFF) as u8;
            value >>= 8;
        }
        out[0] |= 1u8 << (8 - width);
        out
    }

    fn uint_body(value: u64) -> Vec<u8> {
        let bytes = value.to_be_bytes();
        let first = bytes.iter().position(|byte| *byte != 0).unwrap_or(7);
        bytes[first..].to_vec()
    }

    fn track_entry(number: u64, track_type: u64, codec_id: &[u8]) -> Vec<u8> {
        let mut body = element(&[0xD7], &uint_body(number));
        body.extend(element(&[0x83], &uint_body(track_type)));
        body.extend(element(&[0x86], codec_id));
        element(&[0xAE], &body)
    }

    fn simple_block(track: u64, relative: i16, frame: &[u8]) -> Vec<u8> {
        let mut payload = size(usize::try_from(track).unwrap());
        payload.extend_from_slice(&relative.to_be_bytes());
        payload.push(0x80);
        payload.extend_from_slice(frame);
        element(&[0xA3], &payload)
    }

    fn file(track_entries: &[Vec<u8>], cluster_children: &[Vec<u8>]) -> Vec<u8> {
        let mut tracks_body = Vec::new();
        for entry in track_entries {
            tracks_body.extend_from_slice(entry);
        }
        let mut cluster_body = element(&[0xE7], &[0]);
        for child in cluster_children {
            cluster_body.extend_from_slice(child);
        }
        let mut segment_body = element(&[0x16, 0x54, 0xAE, 0x6B], &tracks_body);
        segment_body.extend(element(&[0x1F, 0x43, 0xB6, 0x75], &cluster_body));
        let mut out = element(&[0x1A, 0x45, 0xDF, 0xA3], &[]);
        out.extend(element(&[0x18, 0x53, 0x80, 0x67], &segment_body));
        out
    }

    fn test_config() -> MatroskaDemuxConfig {
        MatroskaDemuxConfig::for_profile(broadcast_core::Profile::Headend)
            .with_limits(super::test_limits())
            .with_max_held_bytes(64 << 20)
            .with_max_unspaced_hold_bytes(64 << 20)
    }

    /// Drive the stage over a whole in-memory file and fold its events.
    fn media_of(bytes: &[u8]) -> Media {
        let total = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        let mut demux = MatroskaDemux::seekable(test_config().with_total_len(Some(total)));
        loop {
            let demand = demux.demand();
            let Demand::At { offset, len } = demand else {
                break;
            };
            let start = usize::try_from(offset).unwrap_or(usize::MAX);
            let end = start.saturating_add(len).min(bytes.len());
            let slice = bytes.get(start..end).unwrap_or(&[]);
            demux
                .feed(
                    MatroskaInput::At {
                        offset,
                        bytes: Bytes::copy_from_slice(slice),
                    },
                    Instant::ZERO,
                )
                .expect("feed");
        }
        demux.finish().expect("finish");
        let mut events = Vec::new();
        while let Some(event) = demux.poll() {
            events.push(event);
        }
        let mut tracks: Vec<crate::collect::CollectedTrack> = Vec::new();
        let mut degraded: Vec<InputDegradation> = Vec::new();
        for event in events {
            match event {
                DemuxEvent::TrackAdded(spec) => {
                    tracks.push(crate::collect::CollectedTrack::new(spec, Vec::new()));
                }
                DemuxEvent::Sample { track_id, sample } => {
                    if let Some(track) = tracks.iter_mut().find(|t| t.spec.track_id == track_id) {
                        track.samples.push(sample);
                    }
                }
                DemuxEvent::InputDegraded { kind, .. } => degraded.push(kind),
                _ => {}
            }
        }
        let mut media = Media::new(tracks, IR_TIMESCALE);
        media.degraded = degraded;
        media
    }

    /// webm_demux's `build_media_examines_each_block_once_not_once_per_track`:
    /// the streaming path examines every frame once, never once per track.
    #[test]
    fn build_media_examines_each_block_once_not_once_per_track() {
        const TRACKS: u64 = 8;
        const BLOCKS: usize = 1000;
        let entries: Vec<Vec<u8>> = (1..=TRACKS)
            .map(|number| track_entry(number, 0, b"X_UNSUPPORTED"))
            .collect();
        let blocks: Vec<Vec<u8>> = (0..BLOCKS)
            .map(|i| simple_block((i as u64 % TRACKS) + 1, 0, &[0u8; 4]))
            .collect();
        FRAMES_VISITED.with(|count| count.set(0));
        let media = media_of(&file(&entries, &blocks));
        assert!(media.tracks.iter().all(|track| !track.samples.is_empty()));
        assert_eq!(
            FRAMES_VISITED.with(core::cell::Cell::get),
            BLOCKS,
            "one examination per frame, not one per track"
        );
    }

    /// webm_demux's `declared_frame_count_cannot_exceed_the_file_length`: a
    /// block claiming 256 one-byte frames in a 7-byte payload materialises no
    /// sample and is reported once.
    #[test]
    fn declared_frame_count_cannot_exceed_the_file_length() {
        let block_payload = [0x81u8, 0x00, 0x00, 0x04, 0xFF, 0xAA, 0xBB];
        let mut cluster_body = vec![0xE7, 0x81, 0x00];
        cluster_body.extend_from_slice(&[0xA3, 0x87]);
        cluster_body.extend_from_slice(&block_payload);
        let info =
            broadcast_matroska::writer::info_element(&broadcast_matroska::writer::InfoSpec {
                timestamp_scale_ns: 1_000_000,
                duration_ticks: 0.0,
                muxing_app: "test",
                writing_app: "test",
            })
            .expect("info");
        let spec = broadcast_matroska::writer::TrackSpec {
            track_number: 1,
            track_uid: 1,
            track_type: 2,
            codec_id: "A_OPUS",
            codec_private: Some(b"OpusHead\x01\x02\x38\x01\x80\xBB\x00\x00\x00\x00\x00"),
            default_duration_ns: None,
            codec_delay_ns: None,
            seek_pre_roll_ns: None,
            video: None,
            audio: Some((2, 48_000.0)),
        };
        let specs = [spec];
        let tracks = broadcast_matroska::writer::tracks_element(&specs).expect("tracks");
        let mut segment_body = info.try_to_bytes().expect("info bytes");
        segment_body.extend_from_slice(&tracks.try_to_bytes().expect("tracks bytes"));
        segment_body.extend_from_slice(&[0x1F, 0x43, 0xB6, 0x75, 0x80 | cluster_body.len() as u8]);
        segment_body.extend_from_slice(&cluster_body);
        let mut file = vec![0x1A, 0x45, 0xDF, 0xA3, 0x80];
        file.extend_from_slice(&[0x18, 0x53, 0x80, 0x67, 0x80 | segment_body.len() as u8]);
        file.extend_from_slice(&segment_body);

        let media = media_of(&file);
        assert!(
            media.tracks.iter().all(|track| track.samples.is_empty()),
            "a block declaring more frames than the file has bytes yields no frames"
        );
        assert_eq!(
            media.degraded.len(),
            1,
            "and is reported: {:?}",
            media.degraded
        );
    }

    fn avc_config(length_size_minus_one: u8) -> CodecConfig {
        use isobmff::avc_config::{AVCConfigurationBox, AVCDecoderConfigurationRecord};
        use isobmff::nalu_types::{AvcPps, AvcSps};
        CodecConfig::Avc {
            config: AVCConfigurationBox::new(AVCDecoderConfigurationRecord {
                configuration_version: 1,
                profile_indication: 66,
                profile_compatibility: 0,
                level_indication: 0x1E,
                length_size_minus_one,
                sps: vec![AvcSps::new(vec![0x67, 0x42, 0x00, 0x1E, 0xAB, 0x40])],
                pps: vec![AvcPps::new(vec![0x68, 0xCE, 0x3C, 0x80])],
                chroma_format: None,
                bit_depth_luma_minus8: None,
                bit_depth_chroma_minus8: None,
                sps_ext: vec![],
            }),
            width: 640,
            height: 360,
        }
    }

    fn hevc_config(length_size_minus_one: u8) -> CodecConfig {
        use isobmff::hevc_config::{HEVCConfigurationBox, HEVCDecoderConfigurationRecord};
        use isobmff::nalu_types::{HevcNalArray, HevcNalUnit};
        CodecConfig::Hevc {
            config: HEVCConfigurationBox::new(HEVCDecoderConfigurationRecord {
                reserved: isobmff::HvcCReserved::default(),
                configuration_version: 1,
                general_profile_space: 0,
                general_tier_flag: false,
                general_profile_idc: 1,
                general_profile_compatibility_flags: 0,
                general_constraint_indicator_flags: 0,
                general_level_idc: 93,
                min_spatial_segmentation_idc: 0,
                parallelism_type: 0,
                chroma_format_idc: 1,
                bit_depth_luma_minus8: 0,
                bit_depth_chroma_minus8: 0,
                avg_frame_rate: 0,
                constant_frame_rate: 0,
                num_temporal_layers: 1,
                temporal_id_nested: false,
                length_size_minus_one,
                arrays: vec![HevcNalArray {
                    array_completeness: true,
                    reserved: false,
                    nal_unit_type: 32,
                    nalus: vec![HevcNalUnit::new(vec![0x40, 0x01, 0x0C, 0x01, 0xFF])],
                }],
            }),
            width: 640,
            height: 360,
        }
    }

    fn one_sample_media(config: CodecConfig, data: Vec<u8>) -> Media {
        let sample = Sample {
            data: data.into(),
            timing: Some(SampleTiming::timed_with_duration(0, 0, 1000)),
            flags: SampleFlags::new(true),
            provenance: None,
            display: None,
            protection: None,
            trim: crate::ir::SampleTrim::NONE,
        };
        Media::new(
            vec![crate::collect::CollectedTrack::new_at(
                TrackSpec::new(TrackId::new(1), IR_TIMESCALE, config),
                vec![sample],
                0,
            )],
            IR_TIMESCALE,
        )
    }

    /// webm_demux's `webm_avc_two_byte_nal_lengths_normalised_to_four`.
    #[test]
    fn webm_avc_two_byte_nal_lengths_normalised_to_four() {
        use crate::ir::FragmentTrackData;
        use crate::pipeline::{build_init_segment, build_media_segment};

        let media = one_sample_media(
            avc_config(1),
            vec![0x00, 0x05, 0x65, 0x88, 0x84, 0x00, 0x21, 0x00, 0x01, 0x41],
        );
        let muxed = crate::mkv_mux::mux_for_test(&media);
        let demuxed = media_of(&muxed);
        let track = &demuxed.tracks[0];
        const EXPECTED: [u8; 14] = [
            0x00, 0x00, 0x00, 0x05, 0x65, 0x88, 0x84, 0x00, 0x21, 0x00, 0x00, 0x00, 0x01, 0x41,
        ];
        assert_eq!(
            track.samples[0].data.as_ref(),
            EXPECTED,
            "2-byte NAL lengths must be rewritten to 4-byte on the demux edge"
        );
        let CodecConfig::Avc { config, .. } = &track.spec.config else {
            panic!("expected CodecConfig::Avc");
        };
        assert_eq!(
            config.config.length_size_minus_one, NAL_LENGTH_SIZE_MINUS_ONE,
            "the emitted avcC must declare the 4-byte length size of the samples"
        );

        let init = build_init_segment(core::slice::from_ref(&track.spec), IR_TIMESCALE)
            .expect("init segment");
        let frag = build_media_segment(
            1,
            &[FragmentTrackData::new(TrackId::new(1), 0, &track.samples)],
        )
        .expect("media segment");
        let mut both = init;
        both.extend_from_slice(&frag);
        let reparsed = crate::collect::media_from_mp4(&both, crate::collect::CollectMode::Seekable)
            .expect("re-demux");
        assert_eq!(
            reparsed.tracks[0].samples[0].data.as_ref(),
            EXPECTED,
            "the 4-byte-prefixed NALs must survive a CMAF mux/demux round-trip"
        );
        let CodecConfig::Avc { config, .. } = &reparsed.tracks[0].spec.config else {
            panic!("expected CodecConfig::Avc");
        };
        assert_eq!(
            config.config.length_size_minus_one,
            NAL_LENGTH_SIZE_MINUS_ONE
        );
    }

    /// webm_demux's `webm_hevc_two_byte_nal_lengths_normalised_to_four`.
    #[test]
    fn webm_hevc_two_byte_nal_lengths_normalised_to_four() {
        use crate::ir::FragmentTrackData;
        use crate::pipeline::{build_init_segment, build_media_segment};

        let media = one_sample_media(hevc_config(1), vec![0x00, 0x04, 0x26, 0x01, 0xAF, 0x09]);
        let muxed = crate::mkv_mux::mux_for_test(&media);
        let demuxed = media_of(&muxed);
        let track = &demuxed.tracks[0];
        let expected: [u8; 8] = [0x00, 0x00, 0x00, 0x04, 0x26, 0x01, 0xAF, 0x09];
        assert_eq!(
            track.samples[0].data.as_ref(),
            expected,
            "HEVC 2-byte NAL lengths must be rewritten to 4-byte"
        );
        let CodecConfig::Hevc { config, .. } = &track.spec.config else {
            panic!("expected CodecConfig::Hevc");
        };
        assert_eq!(
            config.config.length_size_minus_one, NAL_LENGTH_SIZE_MINUS_ONE,
            "the emitted hvcC must declare the 4-byte length size"
        );

        let init =
            build_init_segment(core::slice::from_ref(&track.spec), IR_TIMESCALE).expect("init");
        let frag = build_media_segment(
            1,
            &[FragmentTrackData::new(TrackId::new(1), 0, &track.samples)],
        )
        .expect("media segment");
        let mut both = init;
        both.extend_from_slice(&frag);
        let reparsed = crate::collect::media_from_mp4(&both, crate::collect::CollectMode::Seekable)
            .expect("re-demux");
        assert_eq!(
            reparsed.tracks[0].samples[0].data.as_ref(),
            expected,
            "4-byte-prefixed HEVC NALs must survive a CMAF mux/demux round-trip"
        );
        let CodecConfig::Hevc { config, .. } = &reparsed.tracks[0].spec.config else {
            panic!("expected CodecConfig::Hevc after re-demux");
        };
        assert_eq!(
            config.config.length_size_minus_one,
            NAL_LENGTH_SIZE_MINUS_ONE
        );
    }
}

#[cfg(test)]
mod discard_trim_tests {
    use super::*;

    fn rate() -> Timescale {
        Timescale::from_nonzero(core::num::NonZeroU32::new(48_000).expect("48 kHz"))
    }

    #[test]
    fn discard_padding_rounds_to_the_nearest_sample() {
        // 10_417 ns at 48 kHz is 0.500016 samples: nearest is 1, floor is 0.
        assert_eq!(
            block_discard_trim(Some(10_417), 0, 1, Some(rate())),
            SampleTrim::new(0, 1)
        );
        assert_eq!(
            block_discard_trim(Some(10_416), 0, 1, Some(rate())),
            SampleTrim::NONE,
            "0.499968 samples rounds to none"
        );
    }

    #[test]
    fn a_positive_padding_trims_the_end_and_a_negative_one_the_start() {
        assert_eq!(
            block_discard_trim(Some(13_500_000), 0, 1, Some(rate())),
            SampleTrim::new(0, 648)
        );
        assert_eq!(
            block_discard_trim(Some(-13_500_000), 0, 1, Some(rate())),
            SampleTrim::new(648, 0)
        );
    }
}
