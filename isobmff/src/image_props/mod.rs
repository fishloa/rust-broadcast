//! The item properties ISO/IEC 23008-12:2025 clause 6.5 adds beyond the 2017
//! set, and the mask configuration property clause 11.2.2 defines.
//!
//! | Type | Four-CC | Clause |
//! |------|---------|--------|
//! | [`ImageScaling`] | `iscl` | 6.5.13 |
//! | [`RequiredReferenceTypesProperty`] | `rref` | 6.5.17 |
//! | [`CreationTimeProperty`] | `crtt` | 6.5.18 |
//! | [`ModificationTimeProperty`] | `mdft` | 6.5.19 |
//! | [`UserDescriptionProperty`] | `udes` | 6.5.20 |
//! | [`AccessibilityTextProperty`] | `altt` | 6.5.21 |
//! | [`AutoExposureProperty`] | `aebr` | 6.5.22 |
//! | [`WhiteBalanceProperty`] | `wbbr` | 6.5.23 |
//! | [`FocusProperty`] | `fobr` | 6.5.24 |
//! | [`FlashExposureProperty`] | `afbr` | 6.5.25 |
//! | [`DepthOfFieldProperty`] | `dobr` | 6.5.26 |
//! | [`PanoramaProperty`] | `pano` | 6.5.27 |
//! | [`TargetOutputLayerSetProperty`] | `tols` | 6.5.29 |
//! | [`WipeTransitionEffectProperty`] | `wipe` | 6.5.30 |
//! | [`ZoomTransitionEffectProperty`] | `zoom` | 6.5.31 |
//! | [`FadeTransitionEffectProperty`] | `fade` | 6.5.32 |
//! | [`SplitTransitionEffectProperty`] | `splt` | 6.5.33 |
//! | [`SuggestedTransitionPeriodProperty`] | `stpe` | 6.5.34 |
//! | [`SuggestedTimeDisplayDurationProperty`] | `ssld` | 6.5.35 |
//! | [`ProgressiveDerivedImageItemInformationProperty`] | `prdi` | 6.5.37 |
//! | [`SingleStreamProperty`] | `sstr` | 6.5.38 |
//! | [`CameraExtrinsicMatrixProperty`] | `cmex` | 6.5.39 |
//! | [`CameraIntrinsicMatrixProperty`] | `cmin` | 6.5.40 |
//! | [`ConstrainedExtentsGridProperty`] | `cexg` | Amd 1 6.5.41 |
//! | [`DisparityAdjustmentProperty`] | `dadj` | Amd 1 6.5.42 |
//! | [`StereoAggressorsProperty`] | `stag` | Amd 1 6.5.43 |
//! | [`ReferenceViewingEnvironmentProperty`] | `reve` | Amd 1 6.5.44 |
//! | [`NominalDiffuseWhiteProperty`] | `ndwt` | Amd 1 6.5.45 |
//! | [`MaskConfigurationProperty`] | `mskC` | 11.2.2.2 |
//!
//! Properties whose syntax ISO/IEC 14496-12:2026 already defines (`clli`, `mdcv`,
//! `cclv`, `amve`) are reused from [`crate::hdr_boxes`] and
//! [`crate::visual_ext`], never re-declared. The camera extrinsic orientation
//! for version 1 is the `ViewpointGlobalCoordinateSysRotationStruct` of
//! ISO/IEC 23090-7, which is not held, so it and everything after it are kept
//! opaque ([`CameraExtrinsicMatrixProperty::opaque_tail`]); the
//! `ExtentDecoderConfigurationRecord` of the constrained extents grid is
//! coding-format specific and likewise opaque.
//!
//! Sources: `private/specs-verified/mpeg/heif/iso-iec-23008-12-2025.md` clause
//! 6.5 and `private/specs-verified/mpeg/heif/iso-iec-23008-12-2025-amd1-2025.md`
//! clauses 6.5.41-6.5.45.

use alloc::vec::Vec;

use broadcast_core::len::{fit_mask, fit_u8, need_in, need_out};
use broadcast_core::wire::Reader;
use broadcast_core::{Parse, Serialize};

use crate::box_types::{
    BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, FULLBOX_EXTRA_SIZE, box_len, write_box_header,
    write_full_box_header,
};
use crate::error::{Error, Result};
use crate::image::{body_of, expect_type, full_flags};

/// Width of a `u8` field.
const U8_LEN: usize = core::mem::size_of::<u8>();
/// Width of a `u16` field.
const U16_LEN: usize = core::mem::size_of::<u16>();
/// Width of a `u32` field.
const U32_LEN: usize = core::mem::size_of::<u32>();
/// Width of a `u64` field.
const U64_LEN: usize = core::mem::size_of::<u64>();
/// Width of a two-field `u8` pair.
const U8_PAIR_LEN: usize = 2 * U8_LEN;
/// Width of a two-field `u16` pair.
const U16_PAIR_LEN: usize = 2 * U16_LEN;
/// Width of a three-field `u16` group.
const U16_TRIPLE_LEN: usize = 3 * U16_LEN;
/// Width of a two-field `u32` pair.
const U32_PAIR_LEN: usize = 2 * U32_LEN;
/// Offset of `iscl`'s height numerator after its width pair.
const ISCL_HEIGHT_OFFSET: usize = U16_PAIR_LEN;
/// Offset of `iscl`'s height denominator.
const ISCL_HEIGHT_DENOMINATOR_OFFSET: usize = U16_TRIPLE_LEN;
/// Components of a camera quaternion.
const QUATERNION_COMPONENTS: usize = 3;
/// Fields of the simplified camera intrinsic matrix.
const CMIN_SIMPLIFIED_FIELDS: usize = 3;
/// Fields of the full camera intrinsic matrix.
const CMIN_FULL_FIELDS: usize = 5;
/// Fields of the `cexg` grid dimensions.
const CEXG_GRID_FIELDS: usize = 2;
/// Fields of one stereo aggressor before its optional URI.
const STAG_ENTRY_FIELDS: usize = 2;
/// Strings a `udes` property carries.
const UDES_STRING_COUNT: usize = 4;
/// Strings an `altt` property carries.
const ALTT_STRING_COUNT: usize = 2;

/// One `iscl` ratio pair (numerator and denominator).
const SCALING_FIELD_COUNT: usize = 4;
/// `iscl` body length: four `u16` ratios.
const ISCL_LEN: usize = SCALING_FIELD_COUNT * U16_LEN;
/// `rref` reference-type width (6.5.17.2).
const RREF_TYPE_LEN: usize = U32_LEN;

/// `prdi` flag: candidates follow the `dimg` declaration order (6.5.37.1).
pub const PRDI_ITEM_REFERENCE_ORDER: u32 = 0x000001;
/// `prdi` flag: each progressive step consumes one candidate (6.5.37.1).
pub const PRDI_SINGLE_CANDIDATE_PER_STEP: u32 = 0x000002;
/// `prdi` flag: an alternative to an input is a candidate (6.5.37.1).
pub const PRDI_ALTERNATIVE_IS_CANDIDATE: u32 = 0x000004;

/// `cmex` flag: `pos_x` present (6.5.39.1).
pub const CMEX_POS_X: u32 = 0x000001;
/// `cmex` flag: `pos_y` present (6.5.39.1).
pub const CMEX_POS_Y: u32 = 0x000002;
/// `cmex` flag: `pos_z` present (6.5.39.1).
pub const CMEX_POS_Z: u32 = 0x000004;
/// `cmex` flag: orientation present (6.5.39.1).
pub const CMEX_ORIENTATION: u32 = 0x000008;
/// `cmex` flag: orientation elements are 32-bit (6.5.39.1).
pub const CMEX_ROT_LARGE_FIELD: u32 = 0x000010;
/// `cmex` flag: the world coordinate system `id` is present (6.5.39.1).
pub const CMEX_ID: u32 = 0x000020;

/// `cmin` flag: full intrinsics (6.5.40.2).
pub const CMIN_FULL_INTRINSICS: u32 = 0x000001;
/// `cmin` flags mask of the denominator shift operand (6.5.40.1).
pub const CMIN_DENOMINATOR_MASK: u32 = 0x001F00;
/// Shift of the denominator operand inside the `cmin` flags (6.5.40.1).
pub const CMIN_DENOMINATOR_SHIFT: u32 = 8;
/// `cmin` flags mask of the skew denominator shift operand (6.5.40.1).
pub const CMIN_SKEW_DENOMINATOR_MASK: u32 = 0x1F0000;
/// Shift of the skew denominator operand inside the `cmin` flags (6.5.40.1).
pub const CMIN_SKEW_DENOMINATOR_SHIFT: u32 = 16;

/// `cexg` flag: 32-bit tile dimensions (Amd 1 6.5.41.1).
pub const CEXG_FIELD_LENGTH: u32 = 0x000001;
/// `cexg` flag: per-extent decoder configuration present (Amd 1 6.5.41.1).
pub const CEXG_TILE_CONFIG_INFO_PRESENT: u32 = 0x000002;

/// `zoom` direction bit (6.5.31.2).
const ZOOM_DIRECTION_MASK: u8 = 0x80;
/// `zoom` shape mask (6.5.31.2).
const ZOOM_SHAPE_MASK: u8 = 0x7f;
/// `stag` sub-type-present bit (Amd 1 6.5.43.2).
const STAG_SUB_TYPE_MASK: u8 = 0x80;
/// `stag` severity mask (Amd 1 6.5.43.2).
const STAG_SEVERITY_MASK: u8 = 0x7f;

/// `pano` body length without the optional grid fields (6.5.27.2).
const PANO_BASE_LEN: usize = U8_LEN;
/// `pano` body length with the optional grid fields (6.5.27.2).
const PANO_GRID_LEN: usize = PANO_BASE_LEN + 2 * U8_LEN;
/// `pano` direction of the raster-scan grid panorama (6.5.27.3).
pub const PANO_DIRECTION_GRID: u8 = 4;
/// `pano` direction of the continuous-order grid panorama (6.5.27.3).
pub const PANO_DIRECTION_GRID_CONTINUOUS: u8 = 5;

/// Parse one full-box property body, returning the body slice (FullBox word
/// included).
fn full_body<'a>(
    bytes: &'a [u8],
    fourcc: &[u8; BOX_TYPE_SIZE],
    min_body: usize,
    what: &'static str,
) -> Result<&'a [u8]> {
    expect_type(bytes, fourcc, what)?;
    body_of(bytes, min_body, what)
}

/// The body of a property whose clause fixes its whole FullBox word at
/// `version = 0, flags = 0` (6.5): a non-zero word is a typed error rather
/// than a byte a rewrite would silently change.
fn zero_full_body<'a>(
    bytes: &'a [u8],
    fourcc: &[u8; BOX_TYPE_SIZE],
    min_body: usize,
    what: &'static str,
) -> Result<&'a [u8]> {
    let body = full_body(bytes, fourcc, min_body, what)?;
    if body.get(..FULLBOX_EXTRA_SIZE) != Some(&[0u8; FULLBOX_EXTRA_SIZE][..]) {
        return Err(Error::InvalidInput(what));
    }
    Ok(body)
}

/// [`zero_full_body`] for a property whose body is exactly `body_len` bytes
/// (FullBox word included): a tail past the last field is a typed error.
fn exact_full_body<'a>(
    bytes: &'a [u8],
    fourcc: &[u8; BOX_TYPE_SIZE],
    body_len: usize,
    what: &'static str,
) -> Result<&'a [u8]> {
    let body = zero_full_body(bytes, fourcc, body_len, what)?;
    if body.len() != body_len {
        return Err(Error::InvalidInput(what));
    }
    Ok(body)
}

/// Reject a `version` the clause fixes at 0 where the `flags` word is free
/// (6.5.37, 6.5.40, Amd 1 6.6.2.5).
fn expect_version_zero(body: &[u8], what: &'static str) -> Result<()> {
    if body.first() != Some(&0) {
        return Err(Error::InvalidInput(what));
    }
    Ok(())
}

/// Split exactly `count` null-terminated byte strings out of `body`.

/// Split exactly `count` null-terminated byte strings out of `body`.
pub(crate) fn split_cstrings(
    body: &[u8],
    count: usize,
    what: &'static str,
) -> Result<Vec<Vec<u8>>> {
    let mut parts = body.split(|byte| *byte == 0);
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(parts.next().ok_or(Error::InvalidInput(what))?.to_vec());
    }
    let consumed: usize = out.iter().map(|value| value.len() + 1).sum();
    if consumed != body.len() {
        return Err(Error::InvalidInput(what));
    }
    Ok(out)
}

/// The wire length of a set of null-terminated strings.
pub(crate) fn cstrings_len(strings: &[Vec<u8>]) -> usize {
    strings.iter().map(|value| value.len() + 1).sum()
}

/// Write null-terminated strings at `buf`.
pub(crate) fn write_cstrings(buf: &mut [u8], strings: &[Vec<u8>]) -> Result<usize> {
    let mut cursor = 0usize;
    for value in strings {
        let end = cursor
            .checked_add(value.len() + 1)
            .ok_or(Error::InvalidInput("string property length"))?;
        need_out(buf, end, "write_cstrings")?;
        buf[cursor..cursor + value.len()].copy_from_slice(value);
        buf[cursor + value.len()] = 0;
        cursor = end;
    }
    Ok(cursor)
}

/// Write a full-box property whose body is `body_len` bytes, returning the
/// cursor after the whole box. The caller writes the body at the cursor.
fn begin_fullbox(
    buf: &mut [u8],
    fourcc: &[u8; BOX_TYPE_SIZE],
    version: u8,
    flags: u32,
    body_len: usize,
) -> Result<usize> {
    let need = box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + body_len);
    need_out(buf, need, "box")?;
    write_full_box_header(buf, fourcc, need, version, flags, false)
}

/// Four-CC of the Image Scaling property (6.5.13).
pub const ISCL: [u8; BOX_TYPE_SIZE] = *b"iscl";
/// Four-CC of the Required Reference Types property (6.5.17).
pub const RREF: [u8; BOX_TYPE_SIZE] = *b"rref";
/// Four-CC of the Creation Time property (6.5.18).
pub const CRTT: [u8; BOX_TYPE_SIZE] = *b"crtt";
/// Four-CC of the Modification Time property (6.5.19).
pub const MDFT: [u8; BOX_TYPE_SIZE] = *b"mdft";
/// Four-CC of the User Description property (6.5.20).
pub const UDES: [u8; BOX_TYPE_SIZE] = *b"udes";
/// Four-CC of the Accessibility Text property (6.5.21).
pub const ALTT: [u8; BOX_TYPE_SIZE] = *b"altt";

mod basic;
mod camera;
mod derived;
mod matrices;
mod transitions;

pub use basic::*;
pub use camera::*;
pub use derived::*;
pub use matrices::*;
pub use transitions::*;

#[cfg(test)]
mod tests;
