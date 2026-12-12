//! Common Encryption boxes — ISO/IEC 23001-7 (CENC) + ISO/IEC 14496-12:2026 §13.4.
//!
//! # Types
//!
//! | Box     | Four-CC | Spec                        | Description                          |
//! |---------|---------|-----------------------------|--------------------------------------|
//! | `tenc`  | tenc    | 23001-7                     | Track Encryption Box (KID, IV size)  |
//! | `senc`  | senc    | 23001-7                     | Sample Encryption Box (per-sample IV)|
//! | `pssh`  | pssh    | 23001-7                     | Protection System Specific Header    |
//! | `saiz`  | saiz    | 14496-12:2026 §8.7.8        | Sample Aux Info Sizes                |
//! | `saio`  | saio    | 14496-12:2026 §8.7.9        | Sample Aux Info Offsets              |
//! | `sinf`  | sinf    | 14496-12:2026 §13.4.2       | Protection Scheme Information Box    |
//! | `frma`  | frma    | 14496-12:2026 §13.4.3       | Original Format Box                  |
//! | `schm`  | schm    | 14496-12:2026 §13.4.6       | Scheme Type Box                      |
//! | `schi`  | schi    | 14496-12:2026 §13.4.7       | Scheme Information Box               |
//!
//! # Grounding
//!
//! The base text of ISO/IEC 23001-7 is not held. Three tiers:
//!
//! - **Held published pages** (ISO/IEC 23001-7:2016/Amd 1:2019, first 11 pages): the `seig`
//!   entry (clause 6), the multi-IV sample auxiliary information (7.1), the version 1 `senc`
//!   (7.2.2) and `ienc` (8.3).
//! - **Published free documents**: the `pssh` version 1 layout and Common SystemID of the
//!   W3C `cenc` initialization data format Note (2026-06-04), and the AV1 ISOBMFF binding
//!   1.3.0 section 4 for AV1 subsample rules.
//! - **Verified against MPEG conformance files, Bento4 and GPAC** (and FFmpeg where it reads
//!   the form): `tenc`, `senc` version 0, `saiz`/`saio` use, `pssh`, the four schemes'
//!   cipher rules and the subsample maps. Evidence table and the points where tools
//!   disagree: `private/specs-verified/de-facto/isobmff/cenc.md`.
//!
//! # Spec citations
//!
//! - **tenc**: TrackEncryptionBox (de facto evidence).
//! - **senc**: SampleEncryptionBox (de facto evidence; version 1 from Amd 1 7.2.2).
//! - **pssh**: ProtectionSystemSpecificHeaderBox (de facto evidence; version 1 KID list from
//!   the W3C Note).
//! - **sinf/frma/schm/schi**: ISO/IEC 14496-12:2026 §13.4.
//! - **saiz**: ISO/IEC 14496-12:2026 §8.7.8 — version 0: 8-bit sizes; version 1: 16-bit; version 2: 32-bit.
//! - **saio**: ISO/IEC 14496-12:2026 §8.7.9.

use crate::box_types::{
    BOX_HEADER_MIN_SIZE, FULLBOX_EXTRA_SIZE, FULLBOX_FLAGS_OFFSET, FULLBOX_VERSION_OFFSET,
};
use crate::error::{Error, Result};
use alloc::boxed::Box;
use alloc::vec::Vec;
use broadcast_core::error::BufferTooShort;
use broadcast_core::len::{fit_mask, need_in, need_out};
use broadcast_core::reserved::ReservedZero;
use broadcast_core::wire::Reader;
use broadcast_core::{Parse, Serialize};

/// Width of an AES-128 content key in bytes (ISO/IEC 23001-7 AES-128 content
/// encryption), the same width as a key id ([`crate::box_types::KEY_ID_LEN`]).
pub const KEY_LEN: usize = 16;

/// One-byte fields before `default_KID` in a `tenc` body (§12.2.2).
const TENC_BODY_HEADER_LEN: usize = 4;
/// Width of a `tenc` reserved byte.
const TENC_RESERVED_BITS: u32 = 8;
/// Width of the FullBox `flags` field.
const TENC_FLAGS_BITS: u32 = 24;
/// Shift of `default_crypt_byte_block` in the shared crypt/skip byte.
const CRYPT_BLOCK_SHIFT: u32 = 4;
/// Mask of a nibble (crypt or skip block count).
const NIBBLE_MASK: u8 = 0x0F;
/// `aux_info_type` + `aux_info_type_parameter` width in `saiz`/`saio`.
const AUX_INFO_LEN: usize = 8;
/// Flag bit announcing `aux_info_type` in `saiz`/`saio`.
const AUX_INFO_TYPE_FLAG: u32 = 0x01;
/// Width of a `u32` count/length field (`sample_count`, `entry_count`, `DataSize`).
const COUNT_FIELD_LEN: usize = 4;
/// Clear-bytes field width in a `senc` subsample (§12.3.2).
const SENC_SUBSAMPLE_CLEAR_LEN: usize = 2;
/// Protected-bytes field width in a `senc` subsample (§12.3.2).
const SENC_SUBSAMPLE_PROTECTED_LEN: usize = 4;
/// Whole `senc` subsample width (clear + protected).
const SENC_SUBSAMPLE_LEN: usize = SENC_SUBSAMPLE_CLEAR_LEN + SENC_SUBSAMPLE_PROTECTED_LEN;
/// `schm` flag bit announcing a `scheme_uri` (§12.1.4).
/// `schm`/`csch` flag: `scheme_uri` is present (§13.4.6.2, §13.5.5.2).
pub const SCHM_FLAG_HAS_SCHEME_URI: u32 = 0x000001;

/// A compact FullBox and its `version`/`flags`, with one shortfall check.
pub(super) fn fullbox_compact<'a>(
    bytes: &'a [u8],
    what: &'static str,
) -> Result<(alloc::borrow::Cow<'a, [u8]>, u8, u32)> {
    let compact = crate::box_types::compact_form(bytes)?;
    need_in(&compact, BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE, what)?;
    let (version, flags) = fullbox_version_flags(&compact[FULLBOX_VERSION_OFFSET..]);
    Ok((compact, version, flags))
}

/// A FullBox's 24-bit `flags`, from a buffer starting at its `version` byte.
pub(crate) fn fullbox_flags(full: &[u8]) -> u32 {
    let mut word = [0u8; core::mem::size_of::<u32>()];
    word[FULLBOX_FLAGS_OFFSET..].copy_from_slice(&full[FULLBOX_FLAGS_OFFSET..FULLBOX_EXTRA_SIZE]);
    u32::from_be_bytes(word)
}

/// Read the FullBox `version` and `flags` from a buffer starting at `version`.
fn fullbox_version_flags(full: &[u8]) -> (u8, u32) {
    (full[0], fullbox_flags(full))
}

#[cfg(test)]
mod fullbox_header_tests {
    use super::*;

    #[test]
    fn fullbox_flags_reads_the_three_flags_bytes_big_endian() {
        assert_eq!(fullbox_flags(&[0x01, 0xAB, 0xCD, 0xEF]), 0xAB_CD_EF);
    }

    #[test]
    fn fullbox_version_flags_keeps_the_version_separate_from_the_flags() {
        assert_eq!(
            fullbox_version_flags(&[0x09, 0x01, 0x02, 0x03]),
            (9, 0x01_02_03)
        );
    }
}

// ---------------------------------------------------------------------------

mod ienc_pssh;
mod saiz_saio;
mod seig;
mod senc;
mod sinf;
mod tenc;

pub use ienc_pssh::*;
pub use saiz_saio::*;
pub use seig::*;
pub use senc::*;
pub use sinf::*;
pub use tenc::*;

#[cfg(test)]
mod tests;
