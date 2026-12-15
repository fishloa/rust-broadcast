//! VP9 frame and superframe facts, read from the VP9 Bitstream & Decoding
//! Process Specification v0.6 (`private/specs-verified/google/vp9/`; readme,
//! syntax in `vp9-01`, semantics in `vp9-02`, superframes in `vp9-03`):
//! §5.25 frame structure, §6.1 frame syntax, §6.2 `uncompressed_header()`,
//! §6.2.1-§6.2.14 its sub-syntaxes, and Annex B §B.1-§B.4 superframes.
//!
//! VP9 support is de facto (VP9 spec v0.6, pinned by libvpx test vectors):
//! no final edition of the bitstream specification is published. Annex B's
//! `f(SzBytes)` table notation is an erratum in practice: the published
//! conformance test vectors store each superframe size little-endian (documented in
//! `private/specs-verified/google/vp9/vp9-03-annex-b-superframes.md`).
//!
//! This module reads facts, never decodes tiles. A
//! [`Vp9FrameHeader`] carries every syntax element of the uncompressed header
//! and its length in bytes after `trailing_bits()`. Inter frames inherit
//! dimensions and colour from earlier frames: a caller-held [`Vp9StreamState`]
//! is **required** and is updated by every frame through
//! `refresh_frame_flags`; a frame whose referenced slot is unknown is a
//! typed error, never a guess. [`superframe::SuperframeIndex`] splits a
//! sample into its frames and serializes back to the exact index bytes.

/// `frame_marker` (§6.2), `f(2)`.
const FRAME_MARKER: u64 = 0b10;
/// `frame_sync_code()` (§6.2.1): three fixed `f(8)` sync bytes.
const FRAME_SYNC_BYTES: [u8; 3] = [0x49, 0x83, 0x42];
/// `superframe_marker` (Annex B §B.2.2), `f(3)`.
const SUPERFRAME_MARKER: u64 = 0b110;
/// Bits per byte, for byte counts and `div_ceil`.
const BITS_PER_BYTE: usize = 8;
/// Number of reference frame slots (§7.4).
const REF_SLOTS: usize = 8;
/// Number of candidates in `frame_size_with_refs()` (§6.2.5).
const REF_CANDIDATES: usize = 3;
/// `MAX_SEGMENTS` (§6.2.11).
const MAX_SEGMENTS: usize = 8;
/// `SEG_LVL_MAX` (§6.2.11).
const SEG_LEVEL_MAX: usize = 4;
/// `segmentation_feature_bits[j]` (§6.2.11).
const SEGMENTATION_FEATURE_BITS: [u32; SEG_LEVEL_MAX] = [8, 6, 2, 0];
/// `segmentation_feature_signed[j]` (§6.2.11).
const SEGMENTATION_FEATURE_SIGNED: [bool; SEG_LEVEL_MAX] = [true, true, false, false];
/// Number of loop filter reference deltas (§6.2.8).
const LOOP_FILTER_REFS: usize = 4;
/// Number of loop filter mode deltas (§6.2.8).
const LOOP_FILTER_MODES: usize = 2;
/// Number of segmentation tree probabilities (§6.2.11).
const SEGMENTATION_TREE_PROBS: usize = 7;
/// Number of segmentation prediction probabilities (§6.2.11).
const SEGMENTATION_PRED_PROBS: usize = 3;
/// `CS_RGB` (§6.2.2).
const COLOR_SPACE_RGB: u8 = 7;
/// `CS_BT_601`, inferred for profile 0 intra-only frames (§6.2).
const COLOR_SPACE_BT601: u8 = 1;
/// `SWITCHABLE` interpolation filter (§6.2.7).
const INTERP_SWITCHABLE: u8 = 4;
/// `literal_to_type` (§6.2.7).
const INTERP_LITERAL_TO_TYPE: [u8; 4] = [1, 0, 2, 3];
/// Maximum `bytes_per_framesize_minus_1` (Annex B §B.3).
const MAX_FRAME_SIZE_BYTES: usize = 4;
/// Maximum `frames_in_superframe_minus_1` (Annex B §B.3).
const MAX_SUPERFRAME_FRAMES: usize = 8;
/// Number of header bytes in a superframe index (Annex B §B.2.1).
const SUPERFRAME_HEADER_BYTES: usize = 2;
/// Annex B §B.2: at most eight frames and four size bytes each, plus two
/// header bytes. A format-derived bound, not a library-chosen limit.
const SPEC_MAX_SUPERFRAME_INDEX_BYTES: usize =
    SUPERFRAME_HEADER_BYTES + MAX_SUPERFRAME_FRAMES * MAX_FRAME_SIZE_BYTES;

mod bits;
pub mod superframe;
mod uncompressed_header;

use broadcast_core::bits::{BitError, BitReader};
use broadcast_core::error::{InvalidValue, OutputBufferTooSmall};

use crate::error::{Error, Result};

/// Caller-supplied bounds for reading one VP9 frame: [`for_profile`](Self::for_profile)
/// is the deployment preset and the `with_*` setters replace any cap. No `Default`.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Vp9Limits {
    /// Largest frame or superframe sample the caller admits.
    max_sample_bytes: usize,
}

/// One VP9 sample cap for every profile: a level 6.1 picture carries at most
/// 8192x4320 luma samples (VP9 spec v0.6 Annex A level table), and a compressed
/// sample never exceeds its decoded size (the workspace media-cap rule).
const VP9_SAMPLE_BYTES: usize = 512 * 1024 * 1024;

impl Vp9Limits {
    /// Caller's deployment profile preset (`broadcast_core::Profile`).
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            max_sample_bytes: profile.select(
                VP9_SAMPLE_BYTES,
                VP9_SAMPLE_BYTES,
                VP9_SAMPLE_BYTES,
                VP9_SAMPLE_BYTES,
            ),
        }
    }

    /// The level 6.1 cap derived above, for a validator that checks a file
    /// without a caller-chosen deployment profile.
    #[must_use]
    pub const fn for_spec_max() -> Self {
        Self {
            max_sample_bytes: VP9_SAMPLE_BYTES,
        }
    }

    /// Replace the largest sample admitted.
    #[must_use]
    pub const fn with_max_sample_bytes(mut self, value: usize) -> Self {
        self.max_sample_bytes = value;
        self
    }

    /// The largest sample admitted.
    #[must_use]
    pub const fn max_sample_bytes(&self) -> usize {
        self.max_sample_bytes
    }
}

pub use superframe::SuperframeIndex;
pub use uncompressed_header::{
    ColorConfig, FrameSize, FrameType, InterpolationFilter, LoopFilterParams, QuantizationParams,
    SegmentationParams, TileInfo, Vp9FrameHeader, Vp9StreamState, uncompressed_header_len,
};

/// `f(3)` width of `frame_to_show_map_idx` (§6.2).
const FRAME_TO_SHOW_BITS: u32 = 3;
/// `f(2)` width of `frame_marker` and `frame_context_idx` (§6.2).
const FLAG_PAIR_BITS: u32 = 2;
/// `f(3)` width of `color_space` and `ref_frame_idx` (§6.2).
const REF_INDEX_BITS: u32 = 3;
/// `f(16)` width of frame and render dimensions (§6.2.3, §6.2.4).
const SIZE_BITS: u32 = 16;
/// `f(6)` width of loop filter level and deltas (§6.2.8).
const LOOP_FILTER_BITS: u32 = 6;
/// `f(4)` width of `delta_q` (§6.2.10).
const DELTA_Q_BITS: u32 = 4;
/// `f(2)` width of `raw_interpolation_filter` (§6.2.7).
const INTERP_BITS: u32 = 2;
/// `f(16)` width of `header_size_in_bytes` (§6.2).
const HEADER_SIZE_BITS: u32 = 16;
/// Shift from a byte to `frame_marker`, `f(2)` (§6.2).
const FRAME_MARKER_SHIFT: u32 = BITS_PER_BYTE as u32 - FLAG_PAIR_BITS;
/// Shift of `superframe_marker` within a superframe header (Annex B §B.2.2).
/// `f(3)` width of `superframe_marker` (Annex B §B.2.2).
const SUPERFRAME_MARKER_BITS: u32 = 3;
/// Shift of `superframe_marker` within a superframe header (Annex B §B.2.2).
const SUPERFRAME_MARKER_SHIFT: u32 = BITS_PER_BYTE as u32 - SUPERFRAME_MARKER_BITS;
/// Mask of `bytes_per_framesize_minus_1` (Annex B §B.2.2).
const FRAME_SIZE_WIDTH_MASK: u8 = 0b11;
/// Shift of `bytes_per_framesize_minus_1` (Annex B §B.2.2).
const FRAME_SIZE_WIDTH_SHIFT: u32 = 3;
/// Mask of `frames_in_superframe_minus_1` (Annex B §B.2.2).
const FRAME_COUNT_MASK: u8 = 0b111;
/// `0xFF`: all eight reference slots refreshed by a key frame (§6.2).
const ALL_REF_SLOTS: u8 = 0xFF;
/// Highest profile with sRGB and chroma subsampling (§6.2).
const LAST_CHROMA_PROFILE: u8 = 3;
/// First profile with 10- or 12-bit samples (§6.2.2).
const FIRST_HIGH_DEPTH_PROFILE: u8 = 2;
/// `BitDepth = 12` (§6.2.2).
const DEPTH_EXTENDED: u8 = 12;
/// `BitDepth = 10` (§6.2.2).
const DEPTH_HIGH: u8 = 10;
/// `BitDepth = 8` (§6.2.2).
const DEPTH_STANDARD: u8 = 8;
/// Number of `delta_q` values (§6.2.9).
const DELTA_Q_COUNT: usize = 3;
/// Samples per 8x8 MI block, for `compute_image_size()` (§6.2.6).
const MI_BLOCK_SIZE: u32 = 8;
/// `MAX_TILE_WIDTH_B64` (§6.2.14).
const MAX_TILE_WIDTH_B64: u64 = 64;
/// `MIN_TILE_WIDTH_B64` (§6.2.14).
const MIN_TILE_WIDTH_B64: u32 = 4;
