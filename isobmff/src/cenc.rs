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

/// A FullBox's 24-bit `flags`, from a buffer starting at its `version` byte.
fn fullbox_flags(full: &[u8]) -> u32 {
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
// tenc — TrackEncryptionBox (Common Encryption, de facto)
// ---------------------------------------------------------------------------

/// Four-CC of the Track Encryption Box (`tenc`, Common Encryption (de facto)).
pub const TENC: [u8; 4] = *b"tenc";

/// Track Encryption Box (`tenc`) — Common Encryption (de facto)
///
/// Carries the default KID, per-sample IV size, and cryptic block parameters
/// (used only by pattern-based schemes like `cbcs` / `cens`; absent/zero for `cenc`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct TrackEncryptionBox {
    /// The FullBox `version` byte; determines the width of the version-dependent fields.
    pub version: u8,
    /// The number of encrypted 16-byte blocks in each pattern; zero means no pattern.
    pub default_crypt_byte_block: u8,
    /// The number of clear 16-byte blocks in each pattern; zero means no pattern.
    pub default_skip_byte_block: u8,
    /// Whether samples without their own protection information are encrypted.
    pub default_is_protected: u8,
    /// The per-sample IV width in bytes; version 1 also encodes the constant-IV flag here.
    pub default_per_sample_iv_size: u8,
    /// The key identifier used by samples without a `seig` group key.
    pub default_kid: [u8; crate::box_types::KEY_ID_LEN],
    /// The constant IV used when the per-sample IV size field states one.
    pub default_constant_iv: Option<Vec<u8>>,
    /// The box's reserved bytes, flags and trailing bytes, carried as read;
    /// `None` when they are all zero and there are none, as in a built box.
    #[cfg_attr(feature = "serde", serde(skip))]
    pub wire: Option<alloc::boxed::Box<TencWire>>,
}

/// What a `tenc` carries beyond its decoded fields, so a rewrite is byte-identical:
/// the first reserved byte, the second one (version 0 only; version 1 and later
/// use that byte for the crypt and skip block counts), the FullBox flags and
/// any bytes after the layout the box defines.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TencWire {
    /// The reserved byte before the second field.
    pub reserved_first: ReservedZero<TENC_RESERVED_BITS>,
    /// The second reserved byte of a version 0 box; unused from version 1.
    pub reserved_second: ReservedZero<TENC_RESERVED_BITS>,
    /// The FullBox `flags`.
    pub flags: ReservedZero<TENC_FLAGS_BITS>,
    /// Bytes after the layout the box defines.
    pub trailing: Vec<u8>,
}

impl TencWire {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

impl TrackEncryptionBox {
    fn carries_constant_iv(&self) -> bool {
        self.default_is_protected == 1 && self.default_per_sample_iv_size == 0
    }

    /// Parse a `tenc` box from FullBox body bytes (after 12-byte header).
    pub fn parse_body(bytes: &[u8], version: u8) -> Result<Self> {
        // reserved(8) + reserved/crypt-skip(8) + is_protected(8) + iv_size(8)
        // + default_KID(128) — Common Encryption (de facto) Syntax. Four 1-byte
        // fields ahead of the 16-byte KID, not three: the guard undercounted by
        // one byte, so a 19-byte body passed it and then panicked on the KID
        // slice at offset 4..20 (audit finding #1).
        let min = TENC_BODY_HEADER_LEN + crate::box_types::KEY_ID_LEN;
        need_in(bytes, min, "tenc body")?;
        let mut offset = 0usize;
        let reserved_first = ReservedZero::from_bits(u64::from(bytes[offset]));
        offset += 1;
        let mut reserved_second = ReservedZero::default();
        let (crypt_byte_block, skip_byte_block) = if version == 0 {
            reserved_second = ReservedZero::from_bits(u64::from(bytes[offset]));
            offset += 1;
            (0u8, 0u8)
        } else {
            let v = bytes[offset];
            offset += 1;
            (v >> CRYPT_BLOCK_SHIFT, v & NIBBLE_MASK)
        };
        let is_protected = bytes[offset];
        offset += 1;
        let iv_size = bytes[offset];
        offset += 1;
        let mut kid = [0u8; crate::box_types::KEY_ID_LEN];
        kid.copy_from_slice(&bytes[offset..offset + crate::box_types::KEY_ID_LEN]);
        offset += crate::box_types::KEY_ID_LEN;

        let constant_iv = if is_protected == 1 && iv_size == 0 {
            need_in(bytes, offset + 1, "tenc constant_IV_size")?;
            let iv_len = bytes[offset] as usize;
            offset += 1;
            need_in(bytes, offset + iv_len, "tenc constant_IV")?;
            let iv = bytes[offset..offset + iv_len].to_vec();
            offset += iv_len;
            Some(iv)
        } else {
            None
        };
        Ok(Self {
            version,
            default_crypt_byte_block: crypt_byte_block,
            default_skip_byte_block: skip_byte_block,
            default_is_protected: is_protected,
            default_per_sample_iv_size: iv_size,
            default_kid: kid,
            default_constant_iv: constant_iv,
            wire: Some(alloc::boxed::Box::new(TencWire {
                reserved_first,
                reserved_second,
                flags: ReservedZero::default(),
                trailing: bytes[offset..].to_vec(),
            }))
            .filter(|wire| !wire.is_default()),
        })
    }

    /// Parse a `tenc` box from a full box buffer (includes 8-byte box header + FullBox).
    pub fn parse_box(bytes: &[u8]) -> Result<Self> {
        need_in(
            bytes,
            BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE,
            "tenc header",
        )?;
        let (version, flags) = fullbox_version_flags(&bytes[FULLBOX_VERSION_OFFSET..]);
        let mut parsed =
            Self::parse_body(&bytes[BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE..], version)?;
        if flags != 0 {
            parsed.wire.get_or_insert_default().flags = ReservedZero::from_bits(u64::from(flags));
        }
        Ok(parsed)
    }
}

impl Serialize for TrackEncryptionBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let mut n = BOX_HEADER_MIN_SIZE
            + FULLBOX_EXTRA_SIZE
            + TENC_BODY_HEADER_LEN
            + crate::box_types::KEY_ID_LEN;
        if self.carries_constant_iv()
            && let Some(ref iv) = self.default_constant_iv
        {
            n += 1 + iv.len();
        }
        n + self.wire.as_ref().map_or(0, |wire| wire.trailing.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "TrackEncryptionBox")?;
        if self.carries_constant_iv() != self.default_constant_iv.is_some() {
            return Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "tenc default_constant_IV",
                    u64::from(self.default_per_sample_iv_size),
                    "a constant IV is present exactly for a protected track with default_Per_Sample_IV_Size 0",
                ),
            ));
        }
        let mut c = 0usize;
        let default = TencWire::default();
        let wire = self.wire.as_deref().unwrap_or(&default);
        let flags = wire.flags.get() as u32;
        c +=
            crate::box_types::write_full_box_header(buf, b"tenc", need, self.version, flags, true)?;
        buf[c] = wire.reserved_first.get() as u8;
        c += 1;
        if self.version == 0 {
            buf[c] = wire.reserved_second.get() as u8;
            c += 1;
        } else {
            buf[c] = (fit_mask(
                self.default_crypt_byte_block,
                NIBBLE_MASK,
                "default_crypt_byte_block",
            )? << CRYPT_BLOCK_SHIFT)
                | fit_mask(
                    self.default_skip_byte_block,
                    NIBBLE_MASK,
                    "default_skip_byte_block",
                )?;
            c += 1;
        }
        buf[c] = self.default_is_protected;
        c += 1;
        buf[c] = self.default_per_sample_iv_size;
        c += 1;
        buf[c..c + crate::box_types::KEY_ID_LEN].copy_from_slice(&self.default_kid);
        c += crate::box_types::KEY_ID_LEN;
        if let Some(ref iv) = self.default_constant_iv
            && self.carries_constant_iv()
        {
            buf[c] = broadcast_core::len::fit_u8(iv.len(), "default_constant_IV_size")?;
            c += 1;
            buf[c..c + iv.len()].copy_from_slice(iv);
            c += iv.len();
        }
        buf[c..c + wire.trailing.len()].copy_from_slice(&wire.trailing);
        c += wire.trailing.len();
        Ok(c)
    }
}

// ---------------------------------------------------------------------------
// seig — CencSampleEncryptionInformationGroupEntry (ISO/IEC 23001-7)
// ---------------------------------------------------------------------------

/// One key of a `seig` entry: the IV width and key identifier the samples
/// that use it carry, and the constant IV of a protected key with no
/// per-sample IV.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SeigKey {
    per_sample_iv_size: u8,
    kid: [u8; crate::box_types::KEY_ID_LEN],
    constant_iv: Option<Vec<u8>>,
}

impl SeigKey {
    /// A key for these parameters.
    #[must_use]
    pub fn new(
        per_sample_iv_size: u8,
        kid: [u8; crate::box_types::KEY_ID_LEN],
        constant_iv: Option<Vec<u8>>,
    ) -> Self {
        Self {
            per_sample_iv_size,
            kid,
            constant_iv,
        }
    }

    /// `Per_Sample_IV_Size`: the width of each IV this key's samples carry in
    /// the `senc`, 0 for a constant IV.
    #[must_use]
    pub const fn per_sample_iv_size(&self) -> u8 {
        self.per_sample_iv_size
    }

    /// `KID`: the key identifier.
    #[must_use]
    pub const fn kid(&self) -> &[u8; crate::box_types::KEY_ID_LEN] {
        &self.kid
    }

    /// `constant_IV`, when the key has no per-sample IV and the entry states one.
    #[must_use]
    pub fn constant_iv(&self) -> Option<&[u8]> {
        self.constant_iv.as_deref()
    }

    fn carries_constant_iv(&self, is_protected: u8) -> bool {
        is_protected == 1 && self.per_sample_iv_size == 0
    }

    fn parse_from(
        bytes: &[u8],
        offset: usize,
        is_protected: u8,
        closes_entry: bool,
    ) -> Result<(Self, usize)> {
        need_in(bytes, offset + 1 + crate::box_types::KEY_ID_LEN, "seig key")?;
        let per_sample_iv_size = bytes[offset];
        let kid_start = offset + 1;
        let mut kid = [0u8; crate::box_types::KEY_ID_LEN];
        kid.copy_from_slice(&bytes[kid_start..kid_start + crate::box_types::KEY_ID_LEN]);
        let mut next = kid_start + crate::box_types::KEY_ID_LEN;
        let mut key = Self {
            per_sample_iv_size,
            kid,
            constant_iv: None,
        };
        let fills_entry = closes_entry
            && key.per_sample_iv_size == 0
            && bytes
                .get(next)
                .is_some_and(|&len| bytes.len() == next + 1 + usize::from(len));
        if key.carries_constant_iv(is_protected) || fills_entry {
            need_in(bytes, next + 1, "seig constant_IV_size")?;
            let len = usize::from(bytes[next]);
            next += 1;
            need_in(bytes, next + len, "seig constant_IV")?;
            key.constant_iv = Some(bytes[next..next + len].to_vec());
            next += len;
        }
        Ok((key, next))
    }

    fn serialized_len(&self) -> usize {
        1 + crate::box_types::KEY_ID_LEN + self.constant_iv.as_ref().map_or(0, |iv| 1 + iv.len())
    }

    fn write_to(&self, buf: &mut [u8], mut c: usize) -> Result<usize> {
        buf[c] = self.per_sample_iv_size;
        c += 1;
        buf[c..c + crate::box_types::KEY_ID_LEN].copy_from_slice(&self.kid);
        c += crate::box_types::KEY_ID_LEN;
        if let Some(iv) = &self.constant_iv {
            buf[c] = broadcast_core::len::fit_u8(iv.len(), "constant_IV_size")?;
            c += 1;
            buf[c..c + iv.len()].copy_from_slice(iv);
            c += iv.len();
        }
        Ok(c)
    }
}

/// The `seig` sample group entry (CencSampleEncryptionInformationGroupEntry,
/// ISO/IEC 23001-7): the key and IV parameters of the samples an `sbgp` or
/// `csgp` of grouping type `seig` maps to it, in place of the track's `tenc`
/// defaults (key rotation).
///
/// Layout: ISO/IEC 23001-7:2016/Amd 1:2019 clause 6 (published, final), in
/// `private/specs-verified/mpeg/isobmff/cenc/iso-iec-23001-7-2016-amd1-2019-preview.md`: a
/// `multi_key_flag` bit and seven reserved bits, the pattern byte,
/// `isProtected`, a 16-bit `key_count` when the flag is set, then each key
/// (`Per_Sample_IV_Size`, `KID`, and a constant IV when the size is 0). The
/// amendment states the constant IV on the size alone, where `tenc` also
/// needs `isProtected` of 1; the reader follows `tenc` and also reads one that
/// exactly fills a single-key entry. What the amendment does not cover (the
/// unamended 2016 text) stays on the de facto note
/// `private/specs-verified/de-facto/isobmff/seig-sample-encryption-group.md`
/// (sections 1 to 4), checked against real files of MPEG's file-format
/// conformance suite. Bytes past the last field are carried.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SampleEncryptionGroupEntry {
    reserved: u8,
    crypt_byte_block: u8,
    skip_byte_block: u8,
    is_protected: u8,
    multi_key: bool,
    keys: Vec<SeigKey>,
    trailing: Vec<u8>,
}

impl SampleEncryptionGroupEntry {
    /// A single-key entry for these parameters; a constant IV is written when
    /// there is no per-sample IV (Amd 1 clause 6 states it on that condition
    /// alone).
    #[must_use]
    pub fn new(
        crypt_byte_block: u8,
        skip_byte_block: u8,
        is_protected: u8,
        per_sample_iv_size: u8,
        kid: [u8; crate::box_types::KEY_ID_LEN],
        constant_iv: Option<Vec<u8>>,
    ) -> Self {
        let mut key = SeigKey::new(per_sample_iv_size, kid, constant_iv);
        if per_sample_iv_size != 0 {
            key.constant_iv = None;
        }
        Self {
            reserved: 0,
            crypt_byte_block: crypt_byte_block & NIBBLE_MASK,
            skip_byte_block: skip_byte_block & NIBBLE_MASK,
            is_protected,
            multi_key: false,
            keys: alloc::vec![key],
            trailing: Vec::new(),
        }
    }

    /// A multi-key entry over `keys`; a key's constant IV is written only when
    /// the entry is protected and the key has no per-sample IV.
    #[must_use]
    pub fn new_multi_key(
        crypt_byte_block: u8,
        skip_byte_block: u8,
        is_protected: u8,
        mut keys: Vec<SeigKey>,
    ) -> Self {
        for key in &mut keys {
            if !key.carries_constant_iv(is_protected) {
                key.constant_iv = None;
            }
        }
        Self {
            reserved: SEIG_MULTI_KEY_FLAG,
            crypt_byte_block: crypt_byte_block & NIBBLE_MASK,
            skip_byte_block: skip_byte_block & NIBBLE_MASK,
            is_protected,
            multi_key: true,
            keys,
            trailing: Vec::new(),
        }
    }

    /// Parse one entry from its bytes (the `sgpd` entry, without any
    /// `description_length`).
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        need_in(bytes, SEIG_MULTI_KEYS_START, "seig entry")?;
        let reserved = bytes[0];
        let pattern = bytes[SEIG_PATTERN_OFFSET];
        let is_protected = bytes[SEIG_IS_PROTECTED_OFFSET];
        let multi_key = reserved & SEIG_MULTI_KEY_FLAG != 0;
        let (keys, offset) = if multi_key {
            let count =
                usize::from(Reader::at(bytes, SEIG_KEY_COUNT_OFFSET).u16("seig key count")?);
            let mut offset = SEIG_MULTI_KEYS_START;
            let min_key = 1 + crate::box_types::KEY_ID_LEN;
            if count > bytes.len().saturating_sub(offset) / min_key {
                return Err(Error::InvalidInput(
                    "seig key count exceeds what the entry can hold",
                ));
            }
            let mut keys = Vec::with_capacity(count);
            for _ in 0..count {
                let (key, next) = SeigKey::parse_from(bytes, offset, is_protected, false)?;
                keys.push(key);
                offset = next;
            }
            (keys, offset)
        } else {
            let (key, next) = SeigKey::parse_from(bytes, SEIG_IV_SIZE_OFFSET, is_protected, true)?;
            (alloc::vec![key], next)
        };
        Ok(Self {
            reserved,
            crypt_byte_block: pattern >> CRYPT_BLOCK_SHIFT,
            skip_byte_block: pattern & NIBBLE_MASK,
            is_protected,
            multi_key,
            keys,
            trailing: bytes[offset..].to_vec(),
        })
    }

    /// `crypt_byte_block`: encrypted 16-byte blocks per pattern (`cbcs`/`cens`).
    #[must_use]
    pub const fn crypt_byte_block(&self) -> u8 {
        self.crypt_byte_block
    }

    /// `skip_byte_block`: clear 16-byte blocks per pattern (`cbcs`/`cens`).
    #[must_use]
    pub const fn skip_byte_block(&self) -> u8 {
        self.skip_byte_block
    }

    /// `isProtected`: 1 when the group's samples are encrypted.
    #[must_use]
    pub const fn is_protected(&self) -> u8 {
        self.is_protected
    }

    /// Whether this is the multi-key form, whose samples' `senc` entries name
    /// a key per IV and per subsample.
    #[must_use]
    pub const fn is_multi_key(&self) -> bool {
        self.multi_key
    }

    /// The entry's keys: exactly one for the single-key form, the counted
    /// list (one-based in the `senc`) for the multi-key form.
    #[must_use]
    pub fn keys(&self) -> &[SeigKey] {
        &self.keys
    }

    /// The only key of a single-key entry; `None` for the multi-key form.
    #[must_use]
    pub fn single_key(&self) -> Option<&SeigKey> {
        match (self.multi_key, self.keys.as_slice()) {
            (false, [key]) => Some(key),
            _ => None,
        }
    }

    /// The reserved byte, as read (bit 7 is the multi-key marker).
    #[must_use]
    pub const fn reserved(&self) -> u8 {
        self.reserved
    }

    /// Bytes past the last field, carried as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl Serialize for SampleEncryptionGroupEntry {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let keys: usize = self.keys.iter().map(SeigKey::serialized_len).sum();
        let head = if self.multi_key {
            SEIG_MULTI_KEYS_START
        } else {
            SEIG_IV_SIZE_OFFSET
        };
        head + keys + self.trailing.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "SampleEncryptionGroupEntry")?;
        buf[0] = self.reserved;
        buf[SEIG_PATTERN_OFFSET] = (broadcast_core::len::fit_mask(
            self.crypt_byte_block,
            NIBBLE_MASK,
            "crypt_byte_block",
        )? << CRYPT_BLOCK_SHIFT)
            | broadcast_core::len::fit_mask(self.skip_byte_block, NIBBLE_MASK, "skip_byte_block")?;
        buf[SEIG_IS_PROTECTED_OFFSET] = self.is_protected;
        let mut c = if self.multi_key {
            let count = broadcast_core::len::fit_u16(self.keys.len(), "seig key count")?;
            buf[SEIG_KEY_COUNT_OFFSET..SEIG_MULTI_KEYS_START].copy_from_slice(&count.to_be_bytes());
            SEIG_MULTI_KEYS_START
        } else {
            SEIG_IV_SIZE_OFFSET
        };
        for key in &self.keys {
            c = key.write_to(buf, c)?;
        }
        buf[c..c + self.trailing.len()].copy_from_slice(&self.trailing);
        Ok(need)
    }
}

/// The top bit of a `seig` entry's first byte: set in the multi-key form.
const SEIG_MULTI_KEY_FLAG: u8 = 0x80;
/// Offset of the crypt/skip byte in a `seig` entry.
const SEIG_PATTERN_OFFSET: usize = 1;
/// Offset of `isProtected` in a `seig` entry.
const SEIG_IS_PROTECTED_OFFSET: usize = 2;
/// Offset of the first key of a single-key entry, which starts with its
/// `Per_Sample_IV_Size`.
const SEIG_IV_SIZE_OFFSET: usize = 3;
/// Offset of the 16-bit key count of a multi-key entry.
const SEIG_KEY_COUNT_OFFSET: usize = 3;
/// Offset of the first key of a multi-key entry.
const SEIG_MULTI_KEYS_START: usize = 5;

// ---------------------------------------------------------------------------
// senc — SampleEncryptionBox (Common Encryption, de facto)
// ---------------------------------------------------------------------------

/// Per-sample encryption metadata for one sample.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SampleEncryptionEntry {
    /// The IV bytes of one protected sample, in the width declared by the box.
    pub initialization_vector: Vec<u8>,
    /// The clear and protected byte runs of one subsample-encrypted sample.
    pub subsamples: Vec<SubSampleEntry>,
}

/// Sub-sample range (clear + protected regions) — Common Encryption (de facto)
///
/// Used when the `UseSubSampleEncryption` flag (bit 1) is set in the `senc` flags.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SubSampleEntry {
    /// The number of leading clear bytes in this subsample.
    pub bytes_of_clear_data: u16,
    /// The number of encrypted bytes following the clear bytes in this subsample.
    pub bytes_of_protected_data: u32,
}

/// Flag: UseSubSampleEncryption (bit 1 of `senc` flags field).
pub const SENC_FLAG_USE_SUBSAMPLE_ENCRYPTION: u32 = 0x000002;

/// Flag `0x000001` of the `senc` box: **override** the `TrackEncryptionBox`
/// parameters. When set, an `AlgorithmID(24) IV_size(8) KID(128)` triple
/// (20 bytes) precedes `sample_count` — the PIFF 1.1 / ISO/IEC 23001-7:2012 v0
/// form, still emitted by Smooth-derived and older PIFF tooling.
///
/// This crate does not implement the override (it decrypts with the track-wide
/// `tenc`), and reading such a box as if the flag were clear consumes the 20
/// override bytes as `sample_count` and the first entries, yielding garbage IVs
/// or a spurious length error. [`SampleEncryptionBox::parse_body`] rejects the
/// flag explicitly so the failure is a clear `Err` rather than wrong plaintext
/// with `Ok`.
pub const SENC_FLAG_OVERRIDE_TRACK_ENCRYPTION: u32 = 0x000001;

/// The fixed size of the `senc` override triple
/// ([`SENC_FLAG_OVERRIDE_TRACK_ENCRYPTION`]): `AlgorithmID(24) + IV_size(8) +
/// KID(128)` = 20 bytes.
#[cfg(test)]
pub const SENC_OVERRIDE_FIELDS_LEN: usize = 20;

/// Four-CC of the Sample Encryption Box (`senc`, Common Encryption (de facto)).
pub const SENC: [u8; 4] = *b"senc";

/// Sample Encryption Box (`senc`) — Common Encryption (de facto)
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SampleEncryptionBox {
    /// The `senc` version; version 1 uses the multi-key entry layout.
    pub version: u8,
    /// The flags naming the per-sample IV size field and subsample encryption.
    pub flags: u32,
    /// The IV width signalled in the `senc` flags, used when the box has no explicit IV field.
    pub per_sample_iv_size: u8,
    /// The table entries in wire order, one per described run, sample, chunk or reference.
    pub entries: Vec<SampleEncryptionEntry>,
}

/// Bytes an entry's `sample_count` field occupies in a `senc` body — ISO/IEC
/// 23001-7 §12.3.
const SENC_SAMPLE_COUNT_LEN: usize = 4;
/// Bytes a `senc` entry's `subsample_count` field occupies when the
/// [`SENC_FLAG_USE_SUBSAMPLE_ENCRYPTION`] flag is set — Common Encryption (de facto)
const SENC_SUBSAMPLE_COUNT_LEN: usize = 2;

impl SampleEncryptionBox {
    /// Parse a `senc` box from its full box bytes (8-byte header + FullBox +
    /// body), given the track's `tenc.default_per_sample_iv_size`.
    pub fn parse_box(bytes: &[u8], per_sample_iv_size: u8) -> Result<Self> {
        let (compact, version, flags) = senc_header(bytes)?;
        Self::parse_body(
            &compact[BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE..],
            version,
            flags,
            per_sample_iv_size,
        )
    }

    /// Parse a `senc` box from FullBox body bytes, given the per-sample IV size.
    ///
    /// `sample_count` is an untrusted 32-bit field straight off the wire, so it
    /// is bounded against the box body's own length **before** anything is
    /// allocated: each entry occupies at least its per-sample IV plus (when
    /// `UseSubSampleEncryption` is set) its 2-byte `subsample_count`, so a body
    /// too short to hold `sample_count` such minima is rejected outright.
    /// Without that bound a 20-byte box declaring `sample_count == 0xFFFFFFFF`
    /// asks for ~4.3 billion entries up front (hundreds of GB) and aborts the
    /// process — a remote denial of service, since this parser reads
    /// third-party media.
    ///
    /// A `senc` whose entries would carry *no* bytes at all (no per-sample IV
    /// **and** no subsample map) is rejected for the same reason: it declares a
    /// sample count the wire cannot corroborate at any length, while carrying
    /// no per-sample information for a decryptor to use. Common Encryption (de facto)
    /// gives the box exactly two jobs — per-sample IVs and subsample maps — so
    /// a track with a constant IV and whole-sample protection has no `senc` to
    /// write in the first place.
    pub fn parse_body(
        bytes: &[u8],
        version: u8,
        flags: u32,
        per_sample_iv_size: u8,
    ) -> Result<Self> {
        // `senc` flag 0x000001 (`override TrackEncryptionBox parameters`, the
        // PIFF 1.1 / ISO 23001-7:2012 v0 form) inserts a 20-byte
        // AlgorithmID/IV_size/KID triple before `sample_count`. This crate
        // decrypts with the track-wide `tenc` only, so it cannot honour the
        // override; reading the box as if the flag were clear would take those
        // 20 bytes as `sample_count` and the first entries and produce garbage
        // IVs — or a spurious length error. Reject explicitly (audit r05-W9).
        if (flags & SENC_FLAG_OVERRIDE_TRACK_ENCRYPTION) != 0 {
            return Err(Error::UnsupportedFeature(concat!(
                "senc flag 0x000001 (override TrackEncryptionBox parameters, PIFF 1.1 / ",
                "ISO/IEC 23001-7:2012 v0) is not supported: the track-wide tenc is the only ",
                "encryption metadata this crate decrypts with",
            )));
        }
        need_in(bytes, SENC_SAMPLE_COUNT_LEN, "senc sample_count")?;
        let sample_count = Reader::at(bytes, 0).u32("sample_count")? as usize;
        let offset = SENC_SAMPLE_COUNT_LEN;
        let iv_sz = per_sample_iv_size as usize;
        let use_subs = (flags & SENC_FLAG_USE_SUBSAMPLE_ENCRYPTION) != 0;

        // Bound the untrusted `sample_count` against what the body can hold
        // before allocating for it (see the doc comment above).
        let min_entry_len = iv_sz
            + if use_subs {
                SENC_SUBSAMPLE_COUNT_LEN
            } else {
                0
            };
        if min_entry_len == 0 {
            if sample_count != 0 {
                return Err(Error::InvalidInput(
                    "senc declares samples but carries no per-sample data (per_sample_iv_size == 0 \
                     with UseSubSampleEncryption clear), so sample_count cannot be verified against \
                     the box length",
                ));
            }
        } else {
            let need = sample_count
                .checked_mul(min_entry_len)
                .and_then(|n| n.checked_add(offset))
                .ok_or(Error::InvalidInput("senc sample_count overflows the body"))?;
            need_in(
                bytes,
                need,
                "senc entries (sample_count exceeds what the box can hold)",
            )?;
        }

        let entries = read_senc_entries(bytes, offset, use_subs, sample_count, |_| iv_sz)?;
        Ok(Self {
            version,
            flags,
            per_sample_iv_size,
            entries,
        })
    }
}

/// A `senc` box in compact form, with its FullBox version and flags.
fn senc_header(bytes: &[u8]) -> Result<(alloc::borrow::Cow<'_, [u8]>, u8, u32)> {
    let compact = crate::box_types::compact_form(bytes)?;
    need_in(
        &compact,
        BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE,
        "senc header",
    )?;
    let (version, flags) = fullbox_version_flags(&compact[FULLBOX_VERSION_OFFSET..]);
    Ok((compact, version, flags))
}

/// `count` `senc` entries from `offset`, entry `i` carrying `iv_size(i)` IV
/// bytes (Common Encryption, de facto).
fn read_senc_entries(
    bytes: &[u8],
    mut offset: usize,
    use_subs: bool,
    count: usize,
    iv_size: impl Fn(usize) -> usize,
) -> Result<Vec<SampleEncryptionEntry>> {
    let mut entries = Vec::with_capacity(count);
    for index in 0..count {
        let (entry, next) = read_senc_entry(bytes, offset, use_subs, iv_size(index))?;
        offset = next;
        entries.push(entry);
    }
    Ok(entries)
}

/// The `senc` entry at `offset` and the offset after it.
fn read_senc_entry(
    bytes: &[u8],
    mut offset: usize,
    use_subs: bool,
    iv_sz: usize,
) -> Result<(SampleEncryptionEntry, usize)> {
    need_in(bytes, offset + iv_sz, "senc IV")?;
    let iv = bytes[offset..offset + iv_sz].to_vec();
    offset += iv_sz;
    let mut subsamples = Vec::new();
    if use_subs {
        need_in(
            bytes,
            offset + SENC_SUBSAMPLE_COUNT_LEN,
            "senc subsample_count",
        )?;
        let sub_count = Reader::at(bytes, offset).u16("sub_count")? as usize;
        offset += SENC_SUBSAMPLE_COUNT_LEN;
        need_in(
            bytes,
            offset + sub_count.saturating_mul(SENC_SUBSAMPLE_LEN),
            "senc subsample",
        )?;
        for _ in 0..sub_count {
            let bytes_clear = Reader::at(bytes, offset).u16("bytes_clear")?;
            offset += SENC_SUBSAMPLE_CLEAR_LEN;
            let bytes_protected = Reader::at(bytes, offset).u32("bytes_protected")?;
            offset += SENC_SUBSAMPLE_PROTECTED_LEN;
            subsamples.push(SubSampleEntry {
                bytes_of_clear_data: bytes_clear,
                bytes_of_protected_data: bytes_protected,
            });
        }
    }
    Ok((
        SampleEncryptionEntry {
            initialization_vector: iv,
            subsamples,
        },
        offset,
    ))
}

/// A `senc` box read in place: its entries are decoded one at a time at a
/// byte offset, never expanded into a table.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SencEntries<'a> {
    body: &'a [u8],
    use_subs: bool,
    count: u32,
}

impl<'a> SencEntries<'a> {
    /// Offset of the first entry in the body.
    pub(crate) const FIRST_ENTRY: usize = SENC_SAMPLE_COUNT_LEN;

    /// Open a whole `senc` box (header included).
    pub(crate) fn open(box_bytes: &'a [u8]) -> Result<Self> {
        let body = crate::box_types::box_body(
            box_bytes,
            FULLBOX_EXTRA_SIZE + SENC_SAMPLE_COUNT_LEN,
            "senc header",
        )?;
        Self::open_body(body)
    }

    /// Open a `senc` box's body, the bytes after its header.
    pub(crate) fn open_body(body: &'a [u8]) -> Result<Self> {
        need_in(
            body,
            FULLBOX_EXTRA_SIZE + SENC_SAMPLE_COUNT_LEN,
            "senc header",
        )?;
        let flags = fullbox_flags(body);
        if (flags & SENC_FLAG_OVERRIDE_TRACK_ENCRYPTION) != 0 {
            return Err(Error::UnsupportedFeature(
                "senc flag 0x000001 (override TrackEncryptionBox parameters) is not supported: \
                 the track-wide tenc is the only encryption metadata this crate decrypts with",
            ));
        }
        let body = &body[FULLBOX_EXTRA_SIZE..];
        Ok(Self {
            body,
            use_subs: (flags & SENC_FLAG_USE_SUBSAMPLE_ENCRYPTION) != 0,
            count: Reader::at(body, 0).u32("sample_count")?,
        })
    }

    /// The length of the box body after the FullBox header.
    pub(crate) fn body_len(&self) -> usize {
        self.body.len()
    }

    /// Whether each entry carries a subsample map.
    pub(crate) fn uses_subsamples(&self) -> bool {
        self.use_subs
    }

    /// The `sample_count` the box declares.
    pub(crate) fn count(&self) -> u32 {
        self.count
    }

    /// The offset after the entry at `offset` read under `layout`.
    pub(crate) fn skip(&self, offset: usize, layout: SencLayout<'_>) -> Result<usize> {
        match layout {
            SencLayout::Single(iv_sz) => {
                let mut next = offset.saturating_add(iv_sz);
                need_in(self.body, next, "senc IV")?;
                if self.use_subs {
                    need_in(
                        self.body,
                        next.saturating_add(SENC_SUBSAMPLE_COUNT_LEN),
                        "senc subsample_count",
                    )?;
                    let sub_count = usize::from(Reader::at(self.body, next).u16("sub_count")?);
                    next += SENC_SUBSAMPLE_COUNT_LEN;
                    next = next.saturating_add(sub_count * SENC_SUBSAMPLE_LEN);
                    need_in(self.body, next, "senc subsample")?;
                }
                Ok(next)
            }
            SencLayout::Multi(keys, width) => {
                MultiKeySampleInfo::parse_at(self.body, offset, keys, width).map(|(_, next)| next)
            }
        }
    }

    /// The entry at `offset` read under `layout`, and the offset after it.
    pub(crate) fn entry_at(
        &self,
        offset: usize,
        layout: SencLayout<'_>,
    ) -> Result<(crate::writer::SampleAux, usize)> {
        read_aux_entry(self.body, offset, self.use_subs, layout)
    }
}

/// How one sample's `senc` entry is laid out: a single IV of a fixed width,
/// or the keyed lists of a multi-key `seig` group.
#[derive(Debug, Clone, Copy)]
pub(crate) enum SencLayout<'a> {
    Single(usize),
    Multi(&'a [SeigKey], KeyIndexWidth),
}

impl<'a> SencLayout<'a> {
    /// The layout a sample takes from its `seig` group, else from the track's
    /// default IV width.
    pub(crate) fn of(
        group: Option<&'a SampleEncryptionGroupEntry>,
        default_iv_size: u8,
        width: KeyIndexWidth,
    ) -> Self {
        match group {
            Some(group) if group.is_multi_key() => Self::Multi(group.keys(), width),
            Some(group) => Self::Single(usize::from(
                group
                    .single_key()
                    .map_or(default_iv_size, SeigKey::per_sample_iv_size),
            )),
            None => Self::Single(usize::from(default_iv_size)),
        }
    }
}

/// The `senc` entry at `offset` of a body, as one sample's auxiliary
/// information (no `seig` group attached), and the offset after it.
fn read_aux_entry(
    bytes: &[u8],
    offset: usize,
    use_subs: bool,
    layout: SencLayout<'_>,
) -> Result<(crate::writer::SampleAux, usize)> {
    match layout {
        SencLayout::Single(iv_sz) => {
            let (entry, next) = read_senc_entry(bytes, offset, use_subs, iv_sz)?;
            Ok((
                crate::writer::SampleAux {
                    initialization_vector: entry.initialization_vector,
                    subsamples: entry.subsamples,
                    encryption_group: None,
                    multi_key: None,
                },
                next,
            ))
        }
        SencLayout::Multi(keys, width) => {
            let (info, next) = MultiKeySampleInfo::parse_at(bytes, offset, keys, width)?;
            Ok((
                crate::writer::SampleAux {
                    multi_key: Some(alloc::sync::Arc::new(info)),
                    ..Default::default()
                },
                next,
            ))
        }
    }
}

/// Which key index width a box with multi-key entries uses: the first of
/// [`KeyIndexWidth::Wide`] and [`KeyIndexWidth::Narrow`] under which `walk`
/// ends exactly at `body_len`, and whether one did. When neither does, the
/// first width `walk` can read is returned with `false` (the caller reports
/// it); when neither can be read, `walk`'s error for [`KeyIndexWidth::Wide`].
pub(crate) fn detect_key_index_width(
    body_len: usize,
    walk: impl Fn(KeyIndexWidth) -> Result<usize>,
) -> Result<(KeyIndexWidth, bool)> {
    let wide = walk(KeyIndexWidth::Wide);
    if matches!(wide, Ok(end) if end == body_len) {
        return Ok((KeyIndexWidth::Wide, true));
    }
    let narrow = walk(KeyIndexWidth::Narrow);
    if matches!(narrow, Ok(end) if end == body_len) {
        return Ok((KeyIndexWidth::Narrow, true));
    }
    match (wide, narrow) {
        (Ok(_), _) => Ok((KeyIndexWidth::Wide, false)),
        (Err(_), Ok(_)) => Ok((KeyIndexWidth::Narrow, false)),
        (Err(error), Err(_)) => Err(error),
    }
}

/// The entries of a `senc` body read under [`read_aux_entries`], and whether the
/// key index width of its multi-key entries was settled by the box's size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AuxEntries {
    pub entries: Vec<crate::writer::SampleAux>,
    /// `false` when the box has multi-key entries and neither key index width
    /// made them add up to the box's size.
    pub width_settled: bool,
}

/// The first `layouts.len()` entries of a `senc` body whose entries differ in
/// layout (IV width per `seig` group, or the multi-key form), never more than
/// the box declares. The caller's sample count bounds the work.
///
/// `layouts` carry no key index width of their own: when any is multi-key the
/// width is [`detect_key_index_width`]'s, over the whole box.
pub(crate) fn read_aux_entries(
    bytes: &[u8],
    flags: u32,
    layouts: &[SencLayout<'_>],
) -> Result<AuxEntries> {
    if (flags & SENC_FLAG_OVERRIDE_TRACK_ENCRYPTION) != 0 {
        return Err(Error::UnsupportedFeature(
            "senc flag 0x000001 (override TrackEncryptionBox parameters) is not supported: \
             the track-wide tenc is the only encryption metadata this crate decrypts with",
        ));
    }
    need_in(bytes, SENC_SAMPLE_COUNT_LEN, "senc sample_count")?;
    let declared = Reader::at(bytes, 0).u32("count")? as usize;
    let use_subs = (flags & SENC_FLAG_USE_SUBSAMPLE_ENCRYPTION) != 0;
    let read = |width: KeyIndexWidth| -> Result<(Vec<crate::writer::SampleAux>, usize)> {
        let mut offset = SENC_SAMPLE_COUNT_LEN;
        let mut entries = Vec::with_capacity(declared.min(layouts.len()));
        for layout in layouts.iter().take(declared) {
            let layout = match *layout {
                SencLayout::Multi(keys, _) => SencLayout::Multi(keys, width),
                single => single,
            };
            let (entry, next) = read_aux_entry(bytes, offset, use_subs, layout)?;
            offset = next;
            entries.push(entry);
        }
        Ok((entries, offset))
    };
    let multi = layouts
        .iter()
        .take(declared)
        .any(|layout| matches!(layout, SencLayout::Multi(..)));
    if !multi {
        let (entries, _) = read(KeyIndexWidth::Wide)?;
        return Ok(AuxEntries {
            entries,
            width_settled: true,
        });
    }
    let whole_box = declared <= layouts.len();
    let (width, settled) = detect_key_index_width(bytes.len(), |width| {
        read(width).map(|(_, end)| if whole_box { end } else { bytes.len() })
    })?;
    let (mut entries, _) = read(width)?;
    if !settled {
        for info in entries
            .iter_mut()
            .filter_map(|entry| entry.multi_key.as_mut())
        {
            alloc::sync::Arc::make_mut(info).width_guessed = true;
        }
    }
    Ok(AuxEntries {
        entries,
        width_settled: settled,
    })
}

impl Serialize for SampleEncryptionBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let mut n = BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + SENC_SAMPLE_COUNT_LEN;
        for e in &self.entries {
            n += e.initialization_vector.len();
            if (self.flags & SENC_FLAG_USE_SUBSAMPLE_ENCRYPTION) != 0 {
                n += SENC_SUBSAMPLE_COUNT_LEN;
                n += e.subsamples.len() * SENC_SUBSAMPLE_LEN;
            }
        }
        crate::box_types::box_len(n)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "SampleEncryptionBox")?;
        let mut c = 0usize;
        c += crate::box_types::write_full_box_header(
            buf,
            b"senc",
            need,
            self.version,
            self.flags,
            false,
        )?;
        let sample_count = broadcast_core::len::fit_u32(self.entries.len(), "sample_count")?;
        buf[c..c + SENC_SAMPLE_COUNT_LEN].copy_from_slice(&sample_count.to_be_bytes());
        c += SENC_SAMPLE_COUNT_LEN;
        for e in &self.entries {
            buf[c..c + e.initialization_vector.len()].copy_from_slice(&e.initialization_vector);
            c += e.initialization_vector.len();
            if (self.flags & SENC_FLAG_USE_SUBSAMPLE_ENCRYPTION) != 0 {
                let subsample_count =
                    broadcast_core::len::fit_u16(e.subsamples.len(), "subsample_count")?;
                buf[c..c + SENC_SUBSAMPLE_COUNT_LEN]
                    .copy_from_slice(&subsample_count.to_be_bytes());
                c += SENC_SUBSAMPLE_COUNT_LEN;
                for s in &e.subsamples {
                    buf[c..c + SENC_SUBSAMPLE_CLEAR_LEN]
                        .copy_from_slice(&s.bytes_of_clear_data.to_be_bytes());
                    c += SENC_SUBSAMPLE_CLEAR_LEN;
                    buf[c..c + SENC_SUBSAMPLE_PROTECTED_LEN]
                        .copy_from_slice(&s.bytes_of_protected_data.to_be_bytes());
                    c += SENC_SUBSAMPLE_PROTECTED_LEN;
                }
            }
        }
        Ok(c)
    }
}

// ---------------------------------------------------------------------------
// senc entries of a multi-key `seig` group
// ---------------------------------------------------------------------------

/// One IV of a multi-key sample, with the one-based index of the
/// [`SeigKey`] it belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct KeyIv {
    /// The one-based index of the `seig` key protecting this IV or subsample.
    pub key_index: u16,
    /// The IV bytes of one protected sample, in the width declared by the box.
    pub initialization_vector: Vec<u8>,
}

/// A subsample of a multi-key sample: the one-based index of the
/// [`SeigKey`] protecting its encrypted range (0 names no key), and the
/// clear and protected byte counts.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct KeyedSubSample {
    /// The one-based index of the `seig` key protecting this IV or subsample.
    pub key_index: u16,
    /// The number of leading clear bytes in this subsample.
    pub bytes_of_clear_data: u16,
    /// The number of encrypted bytes following the clear bytes in this subsample.
    pub bytes_of_protected_data: u32,
}

/// One sample's `senc` entry when its `seig` group is the multi-key form: a
/// counted list of IVs, each naming its key, then a 32-bit subsample count
/// (always present, as in the version 1 syntax) and the subsamples, each
/// naming its key.
///
/// Layout: ISO/IEC 23001-7:2016/Amd 1:2019 7.2.2 (version 1) and 7.1
/// (`aux_info_type_parameter` 1), in
/// `private/specs-verified/mpeg/isobmff/cenc/iso-iec-23001-7-2016-amd1-2019-preview.md`. The
/// amendment prints the key index in front of each IV as 8 bits
/// (`multi_subindex_IV`); every multi-key file of MPEG's conformance suite
/// carries 16, and `saiz` arithmetic confirms it
/// (`private/specs-verified/de-facto/isobmff/seig-sample-encryption-group.md`
/// section 5), so a built entry takes 16 ([`KeyIndexWidth::Wide`]); a parsed
/// one keeps the width it was read with and writes it back. An IV is as wide as the
/// `Per_Sample_IV_Size` of the key it names, so a constant-IV key contributes
/// none.
#[derive(Debug, Clone, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct MultiKeySampleInfo {
    /// The per-sample IVs, each naming the key that protects it.
    pub ivs: Vec<KeyIv>,
    /// The clear and protected byte runs of one subsample-encrypted sample.
    pub subsamples: Vec<KeyedSubSample>,
    /// The width of the key index in front of each IV: the one this entry was
    /// read with, and the one it is written with, so a box that carries 8-bit
    /// indices is rewritten byte for byte.
    pub index_width: KeyIndexWidth,
    /// `index_width` was a guess: the box's size matched neither width. How the
    /// entry was read, not what it states, so it is left out of equality; a
    /// decryption refuses an entry with it set rather than rely on the guess.
    pub width_guessed: bool,
}

impl PartialEq for MultiKeySampleInfo {
    fn eq(&self, other: &Self) -> bool {
        self.ivs == other.ivs
            && self.subsamples == other.subsamples
            && self.index_width == other.index_width
    }
}

impl Eq for MultiKeySampleInfo {}

/// Width of the IV count of a multi-key `senc` entry.
const MULTI_KEY_IV_COUNT_LEN: usize = 2;
/// Width of the key index in front of each subsample, and in front of each IV
/// in the form the conformance files and this crate's writer use.
const MULTI_KEY_INDEX_LEN: usize = 2;
/// Width of the key index in front of each IV in the form Amd 1 7.2.2 prints.
const MULTI_KEY_NARROW_INDEX_LEN: usize = 1;
/// Width of the subsample count of a multi-key `senc` entry.
const MULTI_KEY_SUBSAMPLE_COUNT_LEN: usize = 4;
/// Whole width of one keyed subsample.
const MULTI_KEY_SUBSAMPLE_LEN: usize = MULTI_KEY_INDEX_LEN + SENC_SUBSAMPLE_LEN;

/// Width of the key index in front of each IV of a multi-key `senc` entry
/// (the `multi_subindex_IV` of Amd 1 7.1 and 7.2.2). The held text prints 8
/// bits; every multi-key file of MPEG's conformance suite carries 16. A box
/// states neither: the reader reads the box with each width
/// and keeps the one whose entries add up to the box's own size, which is the
/// sum of the sample auxiliary information sizes `saiz` states. The subsample
/// key index is 16 bits in both.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum KeyIndexWidth {
    /// 8 bits, as Amd 1 prints `multi_subindex_IV`.
    Narrow,
    /// 16 bits, as the conformance files carry it; the form a built entry
    /// takes.
    #[default]
    Wide,
}

impl KeyIndexWidth {
    /// The width's label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Narrow => "8-bit",
            Self::Wide => "16-bit",
        }
    }

    const fn len(self) -> usize {
        match self {
            Self::Narrow => MULTI_KEY_NARROW_INDEX_LEN,
            Self::Wide => MULTI_KEY_INDEX_LEN,
        }
    }
}

broadcast_core::impl_spec_display!(KeyIndexWidth);

impl MultiKeySampleInfo {
    /// Parse the entry at `offset` of a `senc` body (after `sample_count`), for
    /// a sample whose group has `keys`, with `width` bits in front of each IV;
    /// returns it and the offset after it.
    pub fn parse_at(
        bytes: &[u8],
        offset: usize,
        keys: &[SeigKey],
        width: KeyIndexWidth,
    ) -> Result<(Self, usize)> {
        let mut c = offset;
        need_in(bytes, c + MULTI_KEY_IV_COUNT_LEN, "senc multi-key IV count")?;
        let iv_count = usize::from(Reader::at(bytes, c).u16("iv_count")?);
        c += MULTI_KEY_IV_COUNT_LEN;
        let mut ivs = Vec::with_capacity(iv_count.min(keys.len()));
        for _ in 0..iv_count {
            need_in(bytes, c + width.len(), "senc multi-key IV index")?;
            let key_index = match width {
                KeyIndexWidth::Narrow => u16::from(Reader::at(bytes, c).u8("key_index")?),
                KeyIndexWidth::Wide => Reader::at(bytes, c).u16("key_index")?,
            };
            c += width.len();
            let width = usize::from(
                usize::from(key_index)
                    .checked_sub(1)
                    .and_then(|position| keys.get(position))
                    .ok_or(Error::InvalidInput(
                        "senc multi-key IV names a key its seig entry does not list",
                    ))?
                    .per_sample_iv_size(),
            );
            need_in(bytes, c + width, "senc multi-key IV")?;
            ivs.push(KeyIv {
                key_index,
                initialization_vector: bytes[c..c + width].to_vec(),
            });
            c += width;
        }
        need_in(
            bytes,
            c + MULTI_KEY_SUBSAMPLE_COUNT_LEN,
            "senc multi-key subsample_count",
        )?;
        let count = Reader::at(bytes, c).u32("subsample_count")? as usize;
        c += MULTI_KEY_SUBSAMPLE_COUNT_LEN;
        if count > bytes.len().saturating_sub(c) / MULTI_KEY_SUBSAMPLE_LEN {
            return Err(Error::InvalidInput(
                "senc multi-key subsample_count exceeds what the box can hold",
            ));
        }
        let mut subsamples = Vec::with_capacity(count);
        for _ in 0..count {
            let key_index = Reader::at(bytes, c).u16("key_index")?;
            let clear = Reader::at(bytes, c + MULTI_KEY_INDEX_LEN).u16("bytes_clear")?;
            let protected = Reader::at(bytes, c + MULTI_KEY_INDEX_LEN + SENC_SUBSAMPLE_CLEAR_LEN)
                .u32("bytes_protected")?;
            c += MULTI_KEY_SUBSAMPLE_LEN;
            subsamples.push(KeyedSubSample {
                key_index,
                bytes_of_clear_data: clear,
                bytes_of_protected_data: protected,
            });
        }
        Ok((
            Self {
                ivs,
                subsamples,
                index_width: width,
                width_guessed: false,
            },
            c,
        ))
    }

    /// The bytes [`MultiKeySampleInfo::write_into`] writes.
    #[must_use]
    pub fn encoded_len(&self) -> usize {
        let ivs: usize = self
            .ivs
            .iter()
            .map(|iv| self.index_width.len() + iv.initialization_vector.len())
            .sum();
        let subsamples =
            MULTI_KEY_SUBSAMPLE_COUNT_LEN + self.subsamples.len() * MULTI_KEY_SUBSAMPLE_LEN;
        MULTI_KEY_IV_COUNT_LEN + ivs + subsamples
    }

    /// Write the entry at `buf[offset..]`; returns the offset after it.
    pub fn write_into(&self, buf: &mut [u8], offset: usize) -> Result<usize> {
        let end = offset + self.encoded_len();
        need_out(buf, end, "multi-key senc entry")?;
        let mut c = offset;
        let iv_count = broadcast_core::len::fit_u16(self.ivs.len(), "multi-key iv_count")?;
        buf[c..c + MULTI_KEY_IV_COUNT_LEN].copy_from_slice(&iv_count.to_be_bytes());
        c += MULTI_KEY_IV_COUNT_LEN;
        for iv in &self.ivs {
            match self.index_width {
                KeyIndexWidth::Narrow => {
                    buf[c] = broadcast_core::len::fit_u8(
                        usize::from(iv.key_index),
                        "multi-key 8-bit key index",
                    )?;
                }
                KeyIndexWidth::Wide => {
                    buf[c..c + MULTI_KEY_INDEX_LEN].copy_from_slice(&iv.key_index.to_be_bytes())
                }
            }
            c += self.index_width.len();
            buf[c..c + iv.initialization_vector.len()].copy_from_slice(&iv.initialization_vector);
            c += iv.initialization_vector.len();
        }
        let count =
            broadcast_core::len::fit_u32(self.subsamples.len(), "multi-key subsample_count")?;
        buf[c..c + MULTI_KEY_SUBSAMPLE_COUNT_LEN].copy_from_slice(&count.to_be_bytes());
        c += MULTI_KEY_SUBSAMPLE_COUNT_LEN;
        for sub in &self.subsamples {
            buf[c..c + MULTI_KEY_INDEX_LEN].copy_from_slice(&sub.key_index.to_be_bytes());
            c += MULTI_KEY_INDEX_LEN;
            buf[c..c + SENC_SUBSAMPLE_CLEAR_LEN]
                .copy_from_slice(&sub.bytes_of_clear_data.to_be_bytes());
            c += SENC_SUBSAMPLE_CLEAR_LEN;
            buf[c..c + SENC_SUBSAMPLE_PROTECTED_LEN]
                .copy_from_slice(&sub.bytes_of_protected_data.to_be_bytes());
            c += SENC_SUBSAMPLE_PROTECTED_LEN;
        }
        Ok(c)
    }
}

/// `senc` version of the multi-key form: every sample's entry is a
/// [`MultiKeySampleInfo`] (ISO/IEC 23001-7:2016/Amd 1:2019 7.2.2,
/// `private/specs-verified/mpeg/isobmff/cenc/iso-iec-23001-7-2016-amd1-2019-preview.md`).
pub const SENC_VERSION_MULTI_KEY: u8 = 1;

/// The `aux_info_type_parameter` of the `saiz`/`saio` pair whose entries are
/// the multi-IV form of the sample auxiliary information (Amd 1 7.1).
pub const AUX_INFO_TYPE_PARAMETER_MULTI_KEY: u32 = 1;

/// A version 1 `senc` (ISO/IEC 23001-7:2016/Amd 1:2019 7.2.2): one
/// [`MultiKeySampleInfo`] per sample, each with its subsample count always
/// present. Read a version 1 box in place through the sample's `seig` keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyedSampleEncryptionBox {
    flags: u32,
    entries: Vec<MultiKeySampleInfo>,
}

impl KeyedSampleEncryptionBox {
    /// A box over `entries` with these FullBox flags.
    #[must_use]
    pub fn new(flags: u32, entries: Vec<MultiKeySampleInfo>) -> Self {
        Self { flags, entries }
    }

    /// The FullBox flags.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// One entry per sample.
    #[must_use]
    pub fn entries(&self) -> &[MultiKeySampleInfo] {
        &self.entries
    }
}

impl Serialize for KeyedSampleEncryptionBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let entries: usize = self
            .entries
            .iter()
            .map(MultiKeySampleInfo::encoded_len)
            .sum();
        crate::box_types::box_len(
            BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + SENC_SAMPLE_COUNT_LEN + entries,
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "KeyedSampleEncryptionBox")?;
        let mut c = crate::box_types::write_full_box_header(
            buf,
            b"senc",
            need,
            SENC_VERSION_MULTI_KEY,
            self.flags,
            false,
        )?;
        let count = broadcast_core::len::fit_u32(self.entries.len(), "sample_count")?;
        buf[c..c + SENC_SAMPLE_COUNT_LEN].copy_from_slice(&count.to_be_bytes());
        c += SENC_SAMPLE_COUNT_LEN;
        for entry in &self.entries {
            c = entry.write_into(buf, c)?;
        }
        Ok(c)
    }
}

// ---------------------------------------------------------------------------
// ienc — ItemEncryptionBox (ISO/IEC 23001-7:2016/Amd 1:2019 8.3)
// ---------------------------------------------------------------------------

/// Four-CC of the Item Encryption Box (`ienc`, ISO/IEC 23001-7:2016/Amd 1:2019 8.3).
pub const IENC: [u8; 4] = *b"ienc";

/// Item Encryption Box (`ienc`) — ISO/IEC 23001-7:2016/Amd 1:2019 8.3: the
/// default encryption parameters of the items that share this property, as a
/// counted list of keys. A key states a constant IV whenever its
/// `Per_Sample_IV_Size` is 0 (the box has no `isProtected` field).
///
/// Layout: `private/specs-verified/mpeg/isobmff/cenc/iso-iec-23001-7-2016-amd1-2019-preview.md`
/// (8.3.2). The `iaux` box that pairs with it (8.4) is not typed: its syntax is
/// not in the held pages.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ItemEncryptionBox {
    version: u8,
    flags: u32,
    reserved: u8,
    pattern: u8,
    keys: Vec<SeigKey>,
    trailing: Vec<u8>,
}

impl ItemEncryptionBox {
    /// A version 0 box over `keys`.
    #[must_use]
    pub fn new(keys: Vec<SeigKey>) -> Self {
        Self {
            version: 0,
            flags: 0,
            reserved: 0,
            pattern: 0,
            keys,
            trailing: Vec::new(),
        }
    }

    /// A version 1 box over `keys` with the protection pattern of the
    /// pattern-based schemes.
    #[must_use]
    pub fn with_pattern(crypt_byte_block: u8, skip_byte_block: u8, keys: Vec<SeigKey>) -> Self {
        Self {
            version: 1,
            flags: 0,
            reserved: 0,
            pattern: ((crypt_byte_block & NIBBLE_MASK) << CRYPT_BLOCK_SHIFT)
                | (skip_byte_block & NIBBLE_MASK),
            keys,
            trailing: Vec::new(),
        }
    }

    /// The FullBox version: 0 unless pattern-based encryption is in use.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// The FullBox flags, carried as read.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// `crypt_byte_block` (0 in a version 0 box, whose byte is reserved).
    #[must_use]
    pub const fn crypt_byte_block(&self) -> u8 {
        if self.version == 0 {
            0
        } else {
            self.pattern >> CRYPT_BLOCK_SHIFT
        }
    }

    /// `skip_byte_block` (0 in a version 0 box, whose byte is reserved).
    #[must_use]
    pub const fn skip_byte_block(&self) -> u8 {
        if self.version == 0 {
            0
        } else {
            self.pattern & NIBBLE_MASK
        }
    }

    /// The key definitions, one-based in the items' auxiliary information.
    #[must_use]
    pub fn keys(&self) -> &[SeigKey] {
        &self.keys
    }

    /// Bytes past the last key, carried as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

/// Bytes of an `ienc` body before `num_keys`: the reserved byte and the
/// pattern (or second reserved) byte.
const IENC_HEAD_LEN: usize = 2;

impl<'a> Parse<'a> for ItemEncryptionBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (compact, version, flags) = fullbox_header(bytes, &IENC, "ienc")?;
        let body = &compact[BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE..];
        need_in(body, IENC_HEAD_LEN + 1, "ienc body")?;
        let count = usize::from(body[IENC_HEAD_LEN]);
        let mut offset = IENC_HEAD_LEN + 1;
        let min_key = 1 + crate::box_types::KEY_ID_LEN;
        if count > body.len().saturating_sub(offset) / min_key {
            return Err(Error::InvalidInput(
                "ienc num_keys exceeds what the box can hold",
            ));
        }
        let mut keys = Vec::with_capacity(count);
        for _ in 0..count {
            let (key, next) = SeigKey::parse_from(body, offset, 1, false)?;
            keys.push(key);
            offset = next;
        }
        Ok(Self {
            version,
            flags,
            reserved: body[0],
            pattern: body[1],
            keys,
            trailing: body[offset..].to_vec(),
        })
    }
}

impl Serialize for ItemEncryptionBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let keys: usize = self.keys.iter().map(SeigKey::serialized_len).sum();
        crate::box_types::box_len(
            BOX_HEADER_MIN_SIZE
                + FULLBOX_EXTRA_SIZE
                + IENC_HEAD_LEN
                + 1
                + keys
                + self.trailing.len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "ItemEncryptionBox")?;
        let mut c = crate::box_types::write_full_box_header(
            buf,
            &IENC,
            need,
            self.version,
            self.flags,
            false,
        )?;
        buf[c] = self.reserved;
        buf[c + 1] = self.pattern;
        buf[c + IENC_HEAD_LEN] = broadcast_core::len::fit_u8(self.keys.len(), "ienc num_keys")?;
        c += IENC_HEAD_LEN + 1;
        for key in &self.keys {
            c = key.write_to(buf, c)?;
        }
        buf[c..c + self.trailing.len()].copy_from_slice(&self.trailing);
        Ok(c + self.trailing.len())
    }
}

/// A full box of type `fourcc` in compact form with its version and flags.
fn fullbox_header<'a>(
    bytes: &'a [u8],
    fourcc: &[u8; crate::box_types::BOX_TYPE_SIZE],
    what: &'static str,
) -> Result<(alloc::borrow::Cow<'a, [u8]>, u8, u32)> {
    let compact = crate::box_types::compact_form(bytes)?;
    need_in(&compact, BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE, what)?;
    if compact[crate::box_types::BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE] != *fourcc {
        return Err(Error::InvalidInput(what));
    }
    let (version, flags) = fullbox_version_flags(&compact[FULLBOX_VERSION_OFFSET..]);
    Ok((compact, version, flags))
}

// ---------------------------------------------------------------------------
// pssh — ProtectionSystemSpecificHeaderBox (Common Encryption, de facto)
// ---------------------------------------------------------------------------

/// Protection System Specific Header Box (`pssh`) — Common Encryption (de facto)
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ProtectionSystemSpecificHeaderBox {
    /// The FullBox version byte carried verbatim for an exact rewrite.
    pub version: u8,
    /// The 16-byte DRM system identifier naming the protection system this header serves.
    pub system_id: [u8; crate::box_types::KEY_ID_LEN],
    /// The key identifiers the protection system data refers to.
    pub kids: Vec<[u8; crate::box_types::KEY_ID_LEN]>,
    /// The box payload bytes after the header, carried verbatim.
    pub data: Vec<u8>,
}

impl ProtectionSystemSpecificHeaderBox {
    /// Parse a `pssh` box from full box bytes (8-byte box header + FullBox
    /// version/flags + body).
    pub fn parse_box(bytes: &[u8]) -> Result<Self> {
        let compact = crate::box_types::compact_form(bytes)?;
        let bytes: &[u8] = &compact;
        need_in(
            bytes,
            BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE,
            "pssh header",
        )?;
        let version = bytes[FULLBOX_VERSION_OFFSET];
        Self::parse_body(&bytes[BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE..], version)
    }

    /// Serialize the whole box (header + FullBox + body) into a fresh `Vec`,
    /// rebuilding every length from the typed fields (no raw echo).
    pub fn to_vec(&self) -> Result<Vec<u8>> {
        let mut buf = alloc::vec![0u8; self.serialized_len()];
        let n = self.serialize_into(&mut buf)?;
        buf.truncate(n);
        Ok(buf)
    }

    /// Parse a `pssh` box from FullBox body bytes.
    pub fn parse_body(bytes: &[u8], version: u8) -> Result<Self> {
        need_in(
            bytes,
            COUNT_FIELD_LEN + crate::box_types::KEY_ID_LEN,
            "pssh SystemID+DataSize",
        )?;
        let mut system_id = [0u8; crate::box_types::KEY_ID_LEN];
        system_id.copy_from_slice(&bytes[0..crate::box_types::KEY_ID_LEN]);
        let mut offset = crate::box_types::KEY_ID_LEN;
        let mut kids = Vec::new();
        if version > 0 {
            need_in(bytes, offset + COUNT_FIELD_LEN, "pssh KID_count")?;
            let kid_count = Reader::at(bytes, offset).u32("kid_count")? as usize;
            offset += COUNT_FIELD_LEN;
            // KID_count is wire-controlled: checked arithmetic before the
            // length check so no wrap past it and no huge allocation (r05-C3).
            let kid_needed = kid_count
                .checked_mul(crate::box_types::KEY_ID_LEN)
                .ok_or(Error::InvalidInput("pssh KID_count overflows the body"))?;
            let kid_end = offset
                .checked_add(kid_needed)
                .ok_or(Error::InvalidInput("pssh KID_count overflows the body"))?;
            need_in(bytes, kid_end, "pssh KIDs")?;
            for i in 0..kid_count {
                let mut kid = [0u8; crate::box_types::KEY_ID_LEN];
                let at = offset + i * crate::box_types::KEY_ID_LEN;
                kid.copy_from_slice(&bytes[at..at + crate::box_types::KEY_ID_LEN]);
                kids.push(kid);
            }
            offset = kid_end;
        }
        // A v1 body can end right after the KID table, leaving no DataSize
        // field to read (r05-C3).
        need_in(bytes, offset + COUNT_FIELD_LEN, "pssh DataSize")?;
        let data_size = Reader::at(bytes, offset).u32("data_size")? as usize;
        offset += COUNT_FIELD_LEN;
        let data_end = offset
            .checked_add(data_size)
            .ok_or(Error::InvalidInput("pssh DataSize overflows the body"))?;
        need_in(bytes, data_end, "pssh Data")?;
        let data = bytes[offset..data_end].to_vec();
        Ok(Self {
            version,
            system_id,
            kids,
            data,
        })
    }
}

impl Serialize for ProtectionSystemSpecificHeaderBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let mut n = BOX_HEADER_MIN_SIZE
            + FULLBOX_EXTRA_SIZE
            + crate::box_types::KEY_ID_LEN
            + COUNT_FIELD_LEN
            + self.data.len();
        if self.version > 0 {
            n += COUNT_FIELD_LEN + self.kids.len() * crate::box_types::KEY_ID_LEN;
        }
        crate::box_types::box_len(n)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "ProtectionSystemSpecificHeaderBox")?;
        let mut c = 0usize;
        c += crate::box_types::write_full_box_header(buf, b"pssh", need, self.version, 0, false)?;
        buf[c..c + crate::box_types::KEY_ID_LEN].copy_from_slice(&self.system_id);
        c += crate::box_types::KEY_ID_LEN;
        if self.version > 0 {
            let kid_count = broadcast_core::len::fit_u32(self.kids.len(), "KID_count")?;
            buf[c..c + COUNT_FIELD_LEN].copy_from_slice(&kid_count.to_be_bytes());
            c += COUNT_FIELD_LEN;
            for kid in &self.kids {
                buf[c..c + crate::box_types::KEY_ID_LEN].copy_from_slice(kid);
                c += crate::box_types::KEY_ID_LEN;
            }
        }
        let data_size = broadcast_core::len::fit_u32(self.data.len(), "DataSize")?;
        buf[c..c + COUNT_FIELD_LEN].copy_from_slice(&data_size.to_be_bytes());
        c += COUNT_FIELD_LEN;
        buf[c..c + self.data.len()].copy_from_slice(&self.data);
        c += self.data.len();
        Ok(c)
    }
}

/// `saiz` version 0, 1, 2: 8-, 16-, 32-bit sizes — ISO/IEC 14496-12:2026 §8.7.8.2.
const SAIZ_VERSION_MAX: u8 = 2;

fn saiz_size_width(version: u8) -> Result<usize> {
    if version > SAIZ_VERSION_MAX {
        return Err(Error::InvalidValue(
            broadcast_core::error::InvalidValue::new(
                "saiz version",
                u64::from(version),
                "ISO/IEC 14496-12:2026 §8.7.8.2 defines versions 0 to 2",
            ),
        ));
    }
    Ok(1usize << version)
}

fn read_be(bytes: &[u8]) -> u32 {
    bytes
        .iter()
        .fold(0u32, |acc, b| (acc << u8::BITS) | u32::from(*b))
}

fn write_be(
    buf: &mut [u8],
    c: &mut usize,
    value: u32,
    width: usize,
    field: &'static str,
) -> Result<()> {
    broadcast_core::len::fit_bits(u64::from(value), (width as u32) * u8::BITS, field)?;
    buf[*c..*c + width]
        .copy_from_slice(&value.to_be_bytes()[core::mem::size_of::<u32>() - width..]);
    *c += width;
    Ok(())
}

// ---------------------------------------------------------------------------
// saiz — SampleAuxiliaryInformationSizesBox (ISO/IEC 14496-12:2026 §8.7.8)
// ---------------------------------------------------------------------------

/// Four-CC of the Sample Auxiliary Information Sizes Box (`saiz`, ISO/IEC 14496-12:2026 §8.7.8).
pub const SAIZ: [u8; 4] = *b"saiz";

/// Sample Auxiliary Information Sizes Box (`saiz`) — §8.7.8.
///
/// `sample_count` (wire `unsigned int(32)`) is carried explicitly: unlike
/// `sample_info_sizes.len()`, it does not collapse to 0 when
/// `default_sample_info_size != 0` (the uniform-size form, where the wire
/// carries a count but no per-sample table). Round-tripping a uniform-size
/// `saiz` through `sample_info_sizes.len()` alone silently declared every
/// such box "0 samples of aux info" (issue #1013).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SampleAuxInfoSizesBox {
    /// The FullBox version byte carried verbatim for an exact rewrite. (ISO/IEC 14496-12:2026 §8.7.8.)
    pub version: u8,
    /// The FullBox flags bit 0 sets a default aux-info size for all samples. (ISO/IEC 14496-12:2026 §8.7.8.)
    pub flags: u32,
    /// The four-character auxiliary data type of the sample auxiliary information. (ISO/IEC 14496-12:2026 §8.7.8.)
    pub aux_info_type: Option<u32>,
    /// The parameter qualifying `aux_info_type`, or zero when it has none. (ISO/IEC 14496-12:2026 §8.7.8.)
    pub aux_info_type_parameter: Option<u32>,
    /// Width on the wire follows `version`: 8, 16 or 32 bits (§8.7.8.2).
    pub default_sample_info_size: u32,
    /// The number of samples described by the box or this entry. (ISO/IEC 14496-12:2026 §8.7.8.)
    pub sample_count: u32,
    /// Same width as `default_sample_info_size`.
    pub sample_info_sizes: Vec<u32>,
    /// Bytes after the last sample size the header accounts for (§8.7.8.2),
    /// carried verbatim so a rewrite is exact. Not a field of the box.
    trailing: Vec<u8>,
}

impl SampleAuxInfoSizesBox {
    /// A `saiz` with no bytes past the declared table.
    #[must_use]
    pub fn new(
        version: u8,
        flags: u32,
        aux_info_type: Option<u32>,
        aux_info_type_parameter: Option<u32>,
        default_sample_info_size: u32,
        sample_count: u32,
        sample_info_sizes: Vec<u32>,
    ) -> Self {
        Self {
            version,
            flags,
            aux_info_type,
            aux_info_type_parameter,
            default_sample_info_size,
            sample_count,
            sample_info_sizes,
            trailing: Vec::new(),
        }
    }

    /// The bytes after the last declared sample size, in wire order.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    /// Keep bytes the declared table does not account for.
    #[must_use]
    pub fn with_trailing(mut self, trailing: Vec<u8>) -> Self {
        self.trailing = trailing;
        self
    }

    /// Parse a `saiz` box from full box bytes (including 8-byte box header + FullBox).
    pub fn parse_box(bytes: &[u8]) -> Result<Self> {
        let box_bytes = crate::box_types::parse_box(bytes)?.0.bytes;
        let compact = crate::box_types::compact_form(box_bytes)?;
        let bytes: &[u8] = &compact;
        need_in(
            bytes,
            BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE,
            "saiz header",
        )?;
        let (version, flags) = fullbox_version_flags(&bytes[FULLBOX_VERSION_OFFSET..]);
        Self::parse_body(
            &bytes[BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE..],
            version,
            flags,
        )
    }

    /// Parse a `saiz` box from FullBox body bytes.
    pub fn parse_body(bytes: &[u8], version: u8, flags: u32) -> Result<Self> {
        let mut offset = 0usize;
        let (aux_info_type, aux_info_type_parameter) = if (flags & AUX_INFO_TYPE_FLAG) != 0 {
            need_in(bytes, AUX_INFO_LEN, "saiz aux_info_type")?;
            let ty = Reader::at(bytes, 0).u32("ty")?;
            let param = Reader::at(bytes, core::mem::size_of::<u32>()).u32("param")?;
            offset = AUX_INFO_LEN;
            (Some(ty), Some(param))
        } else {
            (None, None)
        };
        let width = saiz_size_width(version)?;
        need_in(
            bytes,
            offset + width + COUNT_FIELD_LEN,
            "saiz default_sample_info_size+sample_count",
        )?;
        let default_size = read_be(&bytes[offset..offset + width]);
        offset += width;
        let sample_count_wire = Reader::at(bytes, offset).u32("sample_count_wire")?;
        offset += COUNT_FIELD_LEN;
        let (sample_info_sizes, trailing) = if default_size == 0 {
            let sample_count = sample_count_wire as usize;
            let table = sample_count
                .checked_mul(width)
                .ok_or(Error::InvalidInput("saiz sample_count overflows the body"))?;
            need_in(bytes, offset + table, "saiz sample_info_size")?;
            let sizes = bytes[offset..offset + table]
                .chunks_exact(width)
                .map(read_be)
                .collect();
            (sizes, bytes[offset + table..].to_vec())
        } else {
            (Vec::new(), bytes[offset..].to_vec())
        };
        Ok(Self {
            version,
            flags,
            aux_info_type,
            aux_info_type_parameter,
            default_sample_info_size: default_size,
            sample_count: sample_count_wire,
            sample_info_sizes,
            trailing,
        })
    }
}

impl Serialize for SampleAuxInfoSizesBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let mut n = BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE;
        if (self.flags & AUX_INFO_TYPE_FLAG) != 0 {
            n += AUX_INFO_LEN;
        }
        let width = saiz_size_width(self.version).unwrap_or(1);
        n += width + COUNT_FIELD_LEN;
        if self.default_sample_info_size == 0 {
            n += self.sample_info_sizes.len() * width;
        }
        crate::box_types::box_len(n + self.trailing.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "SampleAuxInfoSizesBox")?;
        let mut c = 0usize;
        c += crate::box_types::write_full_box_header(
            buf,
            b"saiz",
            need,
            self.version,
            self.flags,
            false,
        )?;
        if (self.flags & AUX_INFO_TYPE_FLAG) != 0 {
            let ty = self.aux_info_type.unwrap_or(0);
            let param = self.aux_info_type_parameter.unwrap_or(0);
            buf[c..c + core::mem::size_of::<u32>()].copy_from_slice(&ty.to_be_bytes());
            c += core::mem::size_of::<u32>();
            buf[c..c + core::mem::size_of::<u32>()].copy_from_slice(&param.to_be_bytes());
            c += core::mem::size_of::<u32>();
        }
        let width = saiz_size_width(self.version)?;
        write_be(
            buf,
            &mut c,
            self.default_sample_info_size,
            width,
            "default_sample_info_size",
        )?;
        if self.default_sample_info_size == 0
            && self.sample_info_sizes.len() != self.sample_count as usize
        {
            return Err(Error::InvalidInput(
                "saiz: sample_info_sizes.len() must equal sample_count when default_sample_info_size == 0",
            ));
        }
        buf[c..c + COUNT_FIELD_LEN].copy_from_slice(&self.sample_count.to_be_bytes());
        c += COUNT_FIELD_LEN;
        if self.default_sample_info_size == 0 {
            for &v in &self.sample_info_sizes {
                write_be(buf, &mut c, v, width, "sample_info_size")?;
            }
        }
        buf[c..c + self.trailing.len()].copy_from_slice(&self.trailing);
        Ok(c + self.trailing.len())
    }
}

// ---------------------------------------------------------------------------
// saio — SampleAuxiliaryInformationOffsetsBox (ISO/IEC 14496-12:2026 §8.7.9)
// ---------------------------------------------------------------------------

/// Four-CC of the Sample Auxiliary Information Offsets Box (`saio`, ISO/IEC 14496-12:2026 §8.7.9).
pub const SAIO: [u8; 4] = *b"saio";

/// Sample Auxiliary Information Offsets Box (`saio`) — §8.7.9.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SampleAuxInfoOffsetsBox {
    /// The FullBox version byte carried verbatim for an exact rewrite. (ISO/IEC 14496-12:2026 §8.7.9.)
    pub version: u8,
    /// The FullBox flags bit 0 sets `sample_offset` as the base for all offsets. (ISO/IEC 14496-12:2026 §8.7.9.)
    pub flags: u32,
    /// The four-character auxiliary data type of the sample auxiliary information. (ISO/IEC 14496-12:2026 §8.7.9.)
    pub aux_info_type: Option<u32>,
    /// The parameter qualifying `aux_info_type`, or zero when it has none. (ISO/IEC 14496-12:2026 §8.7.9.)
    pub aux_info_type_parameter: Option<u32>,
    /// The file offsets at which each sample's auxiliary information begins. (ISO/IEC 14496-12:2026 §8.7.9.)
    pub offsets: Vec<u64>,
}

impl SampleAuxInfoOffsetsBox {
    /// Parse a `saio` box from full box bytes (including 8-byte box header + FullBox).
    pub fn parse_box(bytes: &[u8]) -> Result<Self> {
        let box_bytes = crate::box_types::parse_box(bytes)?.0.bytes;
        let compact = crate::box_types::compact_form(box_bytes)?;
        let bytes: &[u8] = &compact;
        need_in(
            bytes,
            BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE,
            "saio header",
        )?;
        let (version, flags) = fullbox_version_flags(&bytes[FULLBOX_VERSION_OFFSET..]);
        Self::parse_body(
            &bytes[BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE..],
            version,
            flags,
        )
    }

    /// Parse a `saio` box from FullBox body bytes.
    pub fn parse_body(bytes: &[u8], version: u8, flags: u32) -> Result<Self> {
        let mut offset = 0usize;
        let (aux_info_type, aux_info_type_parameter) = if (flags & AUX_INFO_TYPE_FLAG) != 0 {
            need_in(bytes, AUX_INFO_LEN, "saio aux_info_type")?;
            let ty = Reader::at(bytes, 0).u32("ty")?;
            let param = Reader::at(bytes, core::mem::size_of::<u32>()).u32("param")?;
            offset = AUX_INFO_LEN;
            (Some(ty), Some(param))
        } else {
            (None, None)
        };
        need_in(bytes, offset + COUNT_FIELD_LEN, "saio entry_count")?;
        let entry_count = Reader::at(bytes, offset).u32("entry_count")? as usize;
        offset += COUNT_FIELD_LEN;
        let offset_sz = if version == 0 {
            core::mem::size_of::<u32>()
        } else {
            core::mem::size_of::<u64>()
        };
        // `entry_count` is an untrusted 32-bit field: on a 32-bit target
        // `entry_count * 8` wraps, which would defeat the length check below
        // and let `Vec::with_capacity` be asked for a hostile count.
        let offsets_needed = entry_count
            .checked_mul(offset_sz)
            .ok_or(Error::InvalidInput("saio entry_count overflows the body"))?;
        need_in(bytes, offset + offsets_needed, "saio offsets")?;
        let mut offsets = Vec::with_capacity(entry_count);
        for i in 0..entry_count {
            let o = if version == 0 {
                u64::from(Reader::at(bytes, offset + i * core::mem::size_of::<u32>()).u32("field")?)
            } else {
                Reader::at(bytes, offset + i * core::mem::size_of::<u64>()).u64("field")?
            };
            offsets.push(o);
        }
        Ok(Self {
            version,
            flags,
            aux_info_type,
            aux_info_type_parameter,
            offsets,
        })
    }
}

impl Serialize for SampleAuxInfoOffsetsBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let mut n = BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE;
        if (self.flags & AUX_INFO_TYPE_FLAG) != 0 {
            n += AUX_INFO_LEN;
        }
        n += COUNT_FIELD_LEN;
        n += self.offsets.len()
            * if self.version == 0 {
                core::mem::size_of::<u32>()
            } else {
                core::mem::size_of::<u64>()
            };
        crate::box_types::box_len(n)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "SampleAuxInfoOffsetsBox")?;
        let mut c = 0usize;
        c += crate::box_types::write_full_box_header(
            buf,
            b"saio",
            need,
            self.version,
            self.flags,
            false,
        )?;
        if (self.flags & AUX_INFO_TYPE_FLAG) != 0 {
            let ty = self.aux_info_type.unwrap_or(0);
            let param = self.aux_info_type_parameter.unwrap_or(0);
            buf[c..c + core::mem::size_of::<u32>()].copy_from_slice(&ty.to_be_bytes());
            c += core::mem::size_of::<u32>();
            buf[c..c + core::mem::size_of::<u32>()].copy_from_slice(&param.to_be_bytes());
            c += core::mem::size_of::<u32>();
        }
        let entry_count = broadcast_core::len::fit_u32(self.offsets.len(), "entry_count")?;
        buf[c..c + COUNT_FIELD_LEN].copy_from_slice(&entry_count.to_be_bytes());
        c += COUNT_FIELD_LEN;
        if self.version == 0 {
            for &off in &self.offsets {
                let off32 = broadcast_core::len::fit_bits(off, u32::BITS, "offset")? as u32;
                buf[c..c + core::mem::size_of::<u32>()].copy_from_slice(&off32.to_be_bytes());
                c += core::mem::size_of::<u32>();
            }
        } else {
            for &off in &self.offsets {
                buf[c..c + core::mem::size_of::<u64>()].copy_from_slice(&off.to_be_bytes());
                c += core::mem::size_of::<u64>();
            }
        }
        Ok(c)
    }
}

// ---------------------------------------------------------------------------
// frma — Original Format Box (ISO/IEC 14496-12:2026 §13.4.3)
// ---------------------------------------------------------------------------

const FRMA: [u8; crate::box_types::BOX_TYPE_SIZE] = *b"frma";

/// Original Format Box (`frma`) — §13.4.3.
///
/// Identifies the original (unprotected) codec Four-CC that the protection scheme
/// encrypts (e.g. `avc1`, `mp4a`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct OriginalFormatBox {
    /// The original sample entry four-character code before protection (ISO/IEC 14496-12:2026 §13.4.3). (ISO/IEC 14496-12:2026 §13.4.3.)
    pub data_format: [u8; crate::box_types::BOX_TYPE_SIZE],
}

impl<'a> Parse<'a> for OriginalFormatBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(
            bytes,
            BOX_HEADER_MIN_SIZE + crate::box_types::BOX_TYPE_SIZE,
            "frma",
        )?;
        if bytes[crate::box_types::BOX_TYPE_OFFSET..BOX_HEADER_MIN_SIZE] != FRMA {
            return Err(Error::InvalidInput("expected frma"));
        }
        let mut df = [0u8; crate::box_types::BOX_TYPE_SIZE];
        df.copy_from_slice(
            &bytes[BOX_HEADER_MIN_SIZE..BOX_HEADER_MIN_SIZE + crate::box_types::BOX_TYPE_SIZE],
        );
        Ok(Self { data_format: df })
    }
}

impl Serialize for OriginalFormatBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        BOX_HEADER_MIN_SIZE + crate::box_types::BOX_TYPE_SIZE
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "OriginalFormatBox")?;
        buf[..core::mem::size_of::<u32>()].copy_from_slice(&(need as u32).to_be_bytes());
        buf[core::mem::size_of::<u32>()..BOX_HEADER_MIN_SIZE].copy_from_slice(&FRMA);
        buf[BOX_HEADER_MIN_SIZE..BOX_HEADER_MIN_SIZE + crate::box_types::BOX_TYPE_SIZE]
            .copy_from_slice(&self.data_format);
        Ok(need)
    }
}

// ---------------------------------------------------------------------------
// schm — Scheme Type Box (ISO/IEC 14496-12:2026 §13.4.6)
// ---------------------------------------------------------------------------

/// Scheme Type Box (`schm`) — §13.4.6.
///
/// Identifies the protection scheme (e.g. `cenc`), version, and URI.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SchemeTypeBox {
    /// The FullBox version byte carried verbatim for an exact rewrite. (ISO/IEC 14496-12:2026 §13.4.6.)
    pub version: u8,
    /// The FullBox flags carried verbatim for an exact rewrite. (ISO/IEC 14496-12:2026 §13.4.6.)
    pub flags: u32,
    /// The four-character protection scheme identifier, such as `cenc`. (ISO/IEC 14496-12:2026 §13.4.6.)
    pub scheme_type: [u8; crate::box_types::BOX_TYPE_SIZE],
    /// The protection scheme version, split into 16-bit major and minor numbers. (ISO/IEC 14496-12:2026 §13.4.6.)
    pub scheme_version: u32,
    /// The scheme URI carried as a null-terminated string. (ISO/IEC 14496-12:2026 §13.4.6.)
    pub scheme_uri: Option<Vec<u8>>,
    /// Bytes after `scheme_version` when the `scheme_uri` flag is clear, as
    /// read, so the box writes back to its own bytes.
    pub trailing: Vec<u8>,
}

impl SchemeTypeBox {
    /// The registered restricted scheme type, or `Other` for a protection
    /// scheme ([`broadcast_core::cenc::CencScheme`]) or a scheme from a document this crate does not
    /// hold.
    #[must_use]
    pub fn restricted_scheme(&self) -> crate::registered::RestrictedSchemeType {
        crate::registered::RestrictedSchemeType::from_fourcc(self.scheme_type)
    }

    /// Parse a `schm` box from FullBox body bytes.
    pub fn parse_body(bytes: &[u8], _version: u8, flags: u32) -> Result<Self> {
        need_in(bytes, AUX_INFO_LEN, "schm body")?;
        let mut scheme_type = [0u8; crate::box_types::BOX_TYPE_SIZE];
        scheme_type.copy_from_slice(&bytes[0..crate::box_types::BOX_TYPE_SIZE]);
        let scheme_version =
            Reader::at(bytes, crate::box_types::BOX_TYPE_SIZE).u32("scheme_version")?;
        let rest = bytes[AUX_INFO_LEN..].to_vec();
        let (scheme_uri, trailing) = if (flags & SCHM_FLAG_HAS_SCHEME_URI) != 0 {
            (Some(rest), Vec::new())
        } else {
            (None, rest)
        };
        Ok(Self {
            version: _version,
            flags,
            scheme_type,
            scheme_version,
            scheme_uri,
            trailing,
        })
    }
}

impl Serialize for SchemeTypeBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        let mut n = BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + AUX_INFO_LEN;
        if let Some(ref uri) = self.scheme_uri {
            n += uri.len();
        }
        n += self.trailing.len();
        crate::box_types::box_len(n)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "SchemeTypeBox")?;
        let mut c = 0usize;
        c += crate::box_types::write_full_box_header(
            buf,
            b"schm",
            need,
            self.version,
            self.flags,
            false,
        )?;
        buf[c..c + crate::box_types::BOX_TYPE_SIZE].copy_from_slice(&self.scheme_type);
        c += crate::box_types::BOX_TYPE_SIZE;
        buf[c..c + core::mem::size_of::<u32>()].copy_from_slice(&self.scheme_version.to_be_bytes());
        c += core::mem::size_of::<u32>();
        if let Some(ref uri) = self.scheme_uri {
            buf[c..c + uri.len()].copy_from_slice(uri);
            c += uri.len();
        }
        buf[c..c + self.trailing.len()].copy_from_slice(&self.trailing);
        c += self.trailing.len();
        Ok(c)
    }
}

// ---------------------------------------------------------------------------
// schi — Scheme Information Box (ISO/IEC 14496-12:2026 §13.4.7)
// ---------------------------------------------------------------------------

/// Scheme Information Box (`schi`) — §13.4.7.
///
/// Container box for scheme-specific data (e.g. `tenc` inside `schi`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SchemeInformationBox {
    /// The Track Encryption Box when the scheme uses it, held as a typed value. (ISO/IEC 14496-12:2026 §13.4.7.)
    pub tenc: Option<TrackEncryptionBox>,
    /// The stereoscopic-video scheme box (§13.5.4.2), when `scheme_type` is
    /// `stvi`.
    pub stvi: Option<crate::track_desc::StereoVideoBox>,
    /// The sample-packing information box (§13.5.6.2), when `scheme_type` is
    /// `spkt`.
    pub spki: Option<crate::scheme::SamplePackingInformationBox>,
    /// Additional child boxes in wire order, preserved for a byte-exact rewrite. (ISO/IEC 14496-12:2026 §13.4.7.)
    pub extra_boxes: Vec<crate::box_support::OpaqueBox>,
}

impl SchemeInformationBox {
    /// The OMA DRM key management box (`odkm`, OMA-TS-DRM-DCF-V2_0_1 7.1.3)
    /// an OMA PDCF track's `schi` carries, read from the carried children.
    #[must_use]
    pub fn oma_kms(&self) -> Option<crate::oma_drm::KmsBox> {
        self.extra_boxes
            .iter()
            .find(|b| b.box_type == crate::oma_drm::ODKM)
            .and_then(|b| {
                let mut whole = alloc::vec![0u8; b.serialized_len()];
                b.serialize_into(&mut whole).ok()?;
                crate::oma_drm::KmsBox::parse(&whole).ok()
            })
    }
}

impl SchemeInformationBox {
    fn typed_extra<T>(&self, fourcc: [u8; crate::box_types::BOX_TYPE_SIZE]) -> Option<T>
    where
        T: for<'b> Parse<'b, Error = Error> + Serialize<Error = Error>,
    {
        self.extra_boxes
            .iter()
            .filter(|b| b.box_type == fourcc)
            .find_map(crate::box_support::typed_child)
    }

    /// The PIFF Track Encryption box (PIFF 1.1 5.3.3) a `piff`-scheme
    /// track's `schi` carries, read from the carried children.
    #[must_use]
    pub fn piff_track_encryption(&self) -> Option<crate::piff::PiffTrackEncryptionBox> {
        self.typed_extra(crate::box_types::UUID)
    }

    /// The Adobe DRM key management system box (`adkm`, F4V 10.1
    /// 2.8.8.8.1) an `adkm`-scheme track's `schi` carries.
    #[must_use]
    pub fn adobe_kms(&self) -> Option<crate::adobe::AdobeKmsBox> {
        self.typed_extra(crate::adobe::ADKM)
    }

    /// The ISMACryp key management system box (`iKMS`, ISMA E&A 1.1 9.2.2).
    #[must_use]
    pub fn isma_kms(&self) -> Option<crate::isma::KmsBox> {
        self.typed_extra(crate::isma::IKMS)
    }

    /// The ISMACryp sample format box (`iSFM`, ISMA E&A 1.1 9.2.2).
    #[must_use]
    pub fn isma_sample_format(&self) -> Option<crate::isma::SampleFormatBox> {
        self.typed_extra(crate::isma::ISFM)
    }

    /// The ISMACryp salt box (`iSLT`, ISMA E&A 1.1 9.2.2).
    #[must_use]
    pub fn isma_salt(&self) -> Option<crate::isma::SaltBox> {
        self.typed_extra(crate::isma::ISLT)
    }
}

impl<'a> Parse<'a> for SchemeInformationBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(bytes, BOX_HEADER_MIN_SIZE, "schi")?;
        let body = crate::box_types::parse_box(bytes)?.0.body;
        let mut tenc = None;
        let mut stvi = None;
        let mut spki = None;
        let mut extra_boxes = Vec::new();
        let mut off = 0usize;
        while off + crate::box_types::BOX_HEADER_MIN_SIZE <= body.len() {
            let sz = Reader::at(body, off).u32("sz")? as usize;
            if sz < crate::box_types::BOX_HEADER_MIN_SIZE {
                break;
            }
            let end = off.saturating_add(sz).min(body.len());
            let boxtype = Reader::at(body, off + crate::box_types::BOX_TYPE_SIZE)
                .u32("boxtype")?
                .to_be_bytes();
            if &boxtype == b"tenc" {
                tenc = Some(TrackEncryptionBox::parse_box(&body[off..end])?);
            } else if &boxtype == b"stvi" {
                stvi = Some(crate::track_desc::StereoVideoBox::parse(&body[off..end])?);
            } else if &boxtype == b"spki" {
                spki = Some(crate::scheme::SamplePackingInformationBox::parse(
                    &body[off..end],
                )?);
            } else {
                extra_boxes.push(crate::box_support::OpaqueBox {
                    box_type: boxtype,
                    data: body[off + crate::box_types::BOX_HEADER_MIN_SIZE..end].to_vec(),
                    to_end: false,
                    largesize: false,
                });
            }
            off = off.saturating_add(sz);
        }
        Ok(Self {
            tenc,
            stvi,
            spki,
            extra_boxes,
        })
    }
}

impl Serialize for SchemeInformationBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        let mut n = BOX_HEADER_MIN_SIZE;
        if let Some(ref t) = self.tenc {
            n += t.serialized_len();
        }
        if let Some(ref t) = self.stvi {
            n += t.serialized_len();
        }
        if let Some(ref t) = self.spki {
            n += t.serialized_len();
        }
        for b in &self.extra_boxes {
            n += b.serialized_len();
        }
        crate::box_types::box_len(n)
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "SchemeInformationBox")?;
        let mut c = 0usize;
        c += crate::box_types::write_box_header(buf, b"schi", need)?;
        if let Some(ref t) = self.tenc {
            c += t.serialize_into(&mut buf[c..])?;
        }
        if let Some(ref t) = self.stvi {
            c += t.serialize_into(&mut buf[c..])?;
        }
        if let Some(ref t) = self.spki {
            c += t.serialize_into(&mut buf[c..])?;
        }
        for b in &self.extra_boxes {
            c += b.serialize_into(&mut buf[c..])?;
        }
        Ok(c)
    }
}

// ---------------------------------------------------------------------------
// sinf — Protection Scheme Information Box (ISO/IEC 14496-12:2026 §13.4.2)
// ---------------------------------------------------------------------------

/// Four-CC of the Protection Scheme Information Box (`sinf`, ISO/IEC 14496-12:2026 §13.4.2).
pub const SINF: [u8; 4] = *b"sinf";

/// Bytes of a box's 32-bit `size` field (ISO/IEC 14496-12:2026 §4.2).
const BOX_SIZE_FIELD_LEN: usize = 4;

/// A protected `encv` entry's child boxes start after the `VisualSampleEntry`
/// fixed part: 8 bytes of box header plus the 78 bytes §12.1.3 defines.
const ENCV_CHILD_OFFSET: usize = crate::box_types::BOX_HEADER_MIN_SIZE
    + crate::sample_entries::VisualSampleEntryFields::serialized_len();

/// A protected `enca` entry's child boxes start after the `AudioSampleEntry`
/// fixed part: 8 bytes of box header plus the 28 bytes §12.2.3 defines.
const ENCA_CHILD_OFFSET: usize =
    crate::box_types::BOX_HEADER_MIN_SIZE + crate::quicktime::sound::V0_FIXED_LEN;

/// A protected sample entry's `sinf` child, from the entry's own box bytes.
///
/// A CENC-protected track renames its sample entry's four-CC to `encv`
/// (visual) or `enca` (audio) and keeps the codec's configuration as children
/// followed by `sinf` (§13.4.1). The fixed part's length is therefore still the
/// wrapped entry's, and this is the one place that knows where its children
/// start.
#[must_use]
pub fn sinf_of_sample_entry(entry: &[u8]) -> Option<&[u8]> {
    let start =
        match entry.get(crate::box_types::BOX_TYPE_SIZE..2 * crate::box_types::BOX_TYPE_SIZE)? {
            b"encv" => ENCV_CHILD_OFFSET,
            b"enca" => ENCA_CHILD_OFFSET,
            _ => return None,
        };
    let region = entry.get(start..)?;
    crate::box_types::BoxIter::new(region)
        .filter_map(|item| item.ok())
        .find(|item| item.header.box_type.is(&SINF))
        .map(|item| item.bytes)
}

/// Reconstruct the cleartext sample entry a protected `encv`/`enca` entry
/// wraps (ISO/IEC 14496-12:2026 §13.4.1): rename the four-CC back to the
/// `frma` original format and drop the `sinf` child.
///
/// Returns `None` for an entry that is not `encv`/`enca`, carries no `sinf`,
/// or whose `sinf` has no valid `frma`/box layout.
#[must_use]
pub fn clear_sample_entry(entry: &[u8]) -> Option<Vec<u8>> {
    let child_start =
        match entry.get(crate::box_types::BOX_TYPE_SIZE..2 * crate::box_types::BOX_TYPE_SIZE)? {
            b"encv" => ENCV_CHILD_OFFSET,
            b"enca" => ENCA_CHILD_OFFSET,
            _ => return None,
        };
    let sinf = sinf_of_sample_entry(entry)?;
    let parsed = ProtectionSchemeInfoBox::parse(sinf).ok()?;
    let original = parsed.original_format?.data_format;
    let region = entry.get(child_start..)?;
    let item = crate::box_types::BoxIter::new(region)
        .filter_map(|item| item.ok())
        .find(|item| item.four_cc() == SINF)?;
    let start = child_start.checked_add(item.start)?;
    let end = child_start.checked_add(item.end)?;
    if start < crate::box_types::BOX_HEADER_MIN_SIZE || end > entry.len() || end < start {
        return None;
    }
    let mut out = Vec::with_capacity(entry.len().saturating_sub(end - start));
    out.extend_from_slice(&entry[..start]);
    out.extend_from_slice(&entry[end..]);
    out.get_mut(crate::box_types::BOX_TYPE_OFFSET..2 * crate::box_types::BOX_TYPE_SIZE)?
        .copy_from_slice(&original);
    let size = u32::try_from(out.len()).ok()?;
    out.get_mut(..BOX_SIZE_FIELD_LEN)?
        .copy_from_slice(&size.to_be_bytes());
    Some(out)
}

/// Where one `sinf` child sat on the wire, so a rewrite keeps the order.
#[derive(Debug, Clone, PartialEq, Eq)]
enum SinfChild {
    /// The typed `frma`, written from [`ProtectionSchemeInfoBox::original_format`].
    OriginalFormat,
    /// The typed `schm`, written from [`ProtectionSchemeInfoBox::scheme_type`].
    SchemeType,
    /// The typed `schi`, written from [`ProtectionSchemeInfoBox::scheme_info`].
    SchemeInfo,
    /// One entry of [`ProtectionSchemeInfoBox::extra_boxes`].
    Extra(usize),
    /// A second `frma`, `schm` or `schi`, kept as read.
    Repeat(Vec<u8>),
    /// The typed ONVIF `cstb` child.
    CorrectStart,
}

/// Protection Scheme Information Box (`sinf`) — §13.4.2.
///
/// The first `frma`, `schm` and `schi` are typed; a parsed box writes its
/// children back in the order it read them, each typed one from its field, so
/// editing a field changes the output. A repeated `frma`/`schm`/`schi` is kept
/// as read, and bytes after the last child the walk can frame are kept as
/// [`trailing`](Self::trailing).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ProtectionSchemeInfoBox {
    /// The first `frma` child, when present.
    pub original_format: Option<OriginalFormatBox>,
    /// The first `schm` child, when present.
    pub scheme_type: Option<SchemeTypeBox>,
    /// The first `schi` child, when present.
    pub scheme_info: Option<SchemeInformationBox>,
    /// The ONVIF `cstb` child, when present.
    pub correct_start_time: Option<crate::onvif_export::CorrectStartTimeBox>,
    /// Unmodelled `sinf` children, kept for a byte-exact rewrite.
    pub extra_boxes: Vec<crate::box_support::OpaqueBox>,
    #[cfg_attr(feature = "serde", serde(skip))]
    order: Vec<SinfChild>,
    #[cfg_attr(feature = "serde", serde(skip))]
    trailing: Box<[u8]>,
}

impl ProtectionSchemeInfoBox {
    /// Build an `sinf` from its children, written as `frma`, `schm`, `schi`,
    /// then `extra_boxes`.
    #[must_use]
    pub fn new(
        original_format: Option<OriginalFormatBox>,
        scheme_type: Option<SchemeTypeBox>,
        scheme_info: Option<SchemeInformationBox>,
        extra_boxes: Vec<crate::box_support::OpaqueBox>,
    ) -> Self {
        Self {
            original_format,
            scheme_type,
            scheme_info,
            correct_start_time: None,
            extra_boxes,
            order: Vec::new(),
            trailing: Box::default(),
        }
    }

    /// The bytes after the last child the walk could frame.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    /// The children to write, in order: those read, in wire order, then any
    /// field set or extra box added since.
    fn write_order(&self) -> Vec<&SinfChild> {
        const CANONICAL: [SinfChild; 4] = [
            SinfChild::OriginalFormat,
            SinfChild::SchemeType,
            SinfChild::SchemeInfo,
            SinfChild::CorrectStart,
        ];
        let mut out: Vec<&SinfChild> = self.order.iter().collect();
        for slot in &CANONICAL {
            if !self.order.contains(slot) {
                out.push(slot);
            }
        }
        out
    }

    fn extras_after_order(&self) -> &[crate::box_support::OpaqueBox] {
        let listed = self
            .order
            .iter()
            .filter(|slot| matches!(slot, SinfChild::Extra(_)))
            .count();
        self.extra_boxes.get(listed..).unwrap_or_default()
    }

    fn child_len(&self, slot: &SinfChild) -> usize {
        match slot {
            SinfChild::OriginalFormat => self
                .original_format
                .as_ref()
                .map_or(0, Serialize::serialized_len),
            SinfChild::SchemeType => self
                .scheme_type
                .as_ref()
                .map_or(0, Serialize::serialized_len),
            SinfChild::SchemeInfo => self
                .scheme_info
                .as_ref()
                .map_or(0, Serialize::serialized_len),
            SinfChild::CorrectStart => self
                .correct_start_time
                .as_ref()
                .map_or(0, Serialize::serialized_len),
            SinfChild::Extra(index) => self
                .extra_boxes
                .get(*index)
                .map_or(0, Serialize::serialized_len),
            SinfChild::Repeat(bytes) => bytes.len(),
        }
    }

    fn write_child(&self, slot: &SinfChild, buf: &mut [u8]) -> Result<usize> {
        match slot {
            SinfChild::OriginalFormat => self
                .original_format
                .as_ref()
                .map_or(Ok(0), |child| child.serialize_into(buf)),
            SinfChild::SchemeType => self
                .scheme_type
                .as_ref()
                .map_or(Ok(0), |child| child.serialize_into(buf)),
            SinfChild::SchemeInfo => self
                .scheme_info
                .as_ref()
                .map_or(Ok(0), |child| child.serialize_into(buf)),
            SinfChild::CorrectStart => self
                .correct_start_time
                .as_ref()
                .map_or(Ok(0), |child| child.serialize_into(buf)),
            SinfChild::Extra(index) => self
                .extra_boxes
                .get(*index)
                .map_or(Ok(0), |child| child.serialize_into(buf)),
            SinfChild::Repeat(bytes) => {
                buf[..bytes.len()].copy_from_slice(bytes);
                Ok(bytes.len())
            }
        }
    }
}

impl<'a> Parse<'a> for ProtectionSchemeInfoBox {
    type Error = Error;
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(bytes, BOX_HEADER_MIN_SIZE, "sinf")?;
        let body = crate::box_types::parse_box(bytes)?.0.body;

        let mut off = 0usize;
        let mut original_format = None;
        let mut scheme_type = None;
        let mut scheme_info = None;
        let mut correct_start_time = None;
        let mut extra_boxes = Vec::new();
        let mut order = Vec::new();

        while off + crate::box_types::BOX_HEADER_MIN_SIZE <= body.len() {
            let sz = Reader::at(body, off).u32("sz")? as usize;
            if sz < crate::box_types::BOX_HEADER_MIN_SIZE {
                break;
            }
            // A declared size past the buffer ends parsing here rather than
            // wrapping on a narrow target (r05-C2).
            let Some(box_end) = off.checked_add(sz) else {
                break;
            };
            if box_end > body.len() {
                break;
            }
            let end = box_end;
            let child = &body[off..end];
            let boxtype = Reader::at(body, off + crate::box_types::BOX_TYPE_SIZE)
                .u32("boxtype")?
                .to_be_bytes();
            let slot = match &boxtype {
                b"frma" if original_format.is_none() => {
                    original_format = Some(OriginalFormatBox::parse(child)?);
                    SinfChild::OriginalFormat
                }
                b"schm" if scheme_type.is_none() => {
                    let full_end = off + BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE;
                    if sz < BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE || end < full_end {
                        return Err(Error::BufferTooShort(BufferTooShort::new(
                            full_end,
                            body.len(),
                            "sinf (schm)",
                        )));
                    }
                    let full = &body[off + BOX_HEADER_MIN_SIZE..full_end];
                    scheme_type = Some(SchemeTypeBox::parse_body(
                        &body[full_end..end],
                        full[0],
                        fullbox_flags(full),
                    )?);
                    SinfChild::SchemeType
                }
                b"schi" if scheme_info.is_none() => {
                    scheme_info = Some(SchemeInformationBox::parse(child)?);
                    SinfChild::SchemeInfo
                }
                b"cstb" if correct_start_time.is_none() => {
                    if let Ok(typed) = crate::onvif_export::CorrectStartTimeBox::parse(child) {
                        correct_start_time = Some(typed);
                        SinfChild::CorrectStart
                    } else {
                        extra_boxes.push(crate::box_support::OpaqueBox {
                            box_type: boxtype,
                            data: body[off + BOX_HEADER_MIN_SIZE..end].to_vec(),
                            to_end: false,
                            largesize: false,
                        });
                        SinfChild::Extra(extra_boxes.len() - 1)
                    }
                }
                b"frma" | b"schm" | b"schi" | b"cstb" => SinfChild::Repeat(child.to_vec()),
                _ => {
                    extra_boxes.push(crate::box_support::OpaqueBox {
                        box_type: boxtype,
                        data: body[off + crate::box_types::BOX_HEADER_MIN_SIZE..end].to_vec(),
                        to_end: false,
                        largesize: false,
                    });
                    SinfChild::Extra(extra_boxes.len() - 1)
                }
            };
            order.push(slot);
            off = end;
        }
        Ok(Self {
            original_format,
            scheme_type,
            scheme_info,
            correct_start_time,
            extra_boxes,
            order,
            trailing: body[off..].into(),
        })
    }
}

impl Serialize for ProtectionSchemeInfoBox {
    type Error = Error;
    fn serialized_len(&self) -> usize {
        let children: usize = self
            .write_order()
            .into_iter()
            .map(|slot| self.child_len(slot))
            .sum();
        let extras: usize = self
            .extras_after_order()
            .iter()
            .map(Serialize::serialized_len)
            .sum();
        crate::box_types::box_len(BOX_HEADER_MIN_SIZE + children + extras + self.trailing.len())
    }
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "ProtectionSchemeInfoBox")?;
        let mut c = crate::box_types::write_box_header(buf, b"sinf", need)?;
        for slot in self.write_order() {
            c += self.write_child(slot, &mut buf[c..])?;
        }
        for extra in self.extras_after_order() {
            c += extra.serialize_into(&mut buf[c..])?;
        }
        buf[c..c + self.trailing.len()].copy_from_slice(&self.trailing);
        c += self.trailing.len();
        Ok(c)
    }
}

#[cfg(test)]
mod tests {
    use broadcast_core::error::BufferTooShort;

    use super::*;

    /// A `senc` whose entries carry different IV widths, as `seig` groups
    /// with different `Per_Sample_IV_Size` make it (issue #4300): each entry
    /// is read at its own width, no further than the widths given, and the
    /// box writes back byte for byte.
    #[test]
    fn senc_entries_of_different_iv_widths_round_trip() {
        let mut senc = alloc::vec![0, 0, 0, 0];
        senc.extend_from_slice(b"senc");
        senc.extend_from_slice(&[0, 0, 0, 0]);
        senc.extend_from_slice(&2u32.to_be_bytes());
        senc.extend_from_slice(&[1; 8]);
        senc.extend_from_slice(&[2; 16]);
        let len = u32::try_from(senc.len()).expect("len");
        senc[..4].copy_from_slice(&len.to_be_bytes());
        let body = &senc[BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE..];
        let layouts = [SencLayout::Single(8), SencLayout::Single(16)];
        let parsed = read_aux_entries(body, 0, &layouts).expect("sized").entries;
        assert_eq!(parsed[0].initialization_vector, [1; 8]);
        assert_eq!(parsed[1].initialization_vector, [2; 16]);
        let rebuilt = SampleEncryptionBox {
            version: 0,
            flags: 0,
            per_sample_iv_size: 8,
            entries: parsed
                .iter()
                .map(|aux| SampleEncryptionEntry {
                    initialization_vector: aux.initialization_vector.clone(),
                    subsamples: aux.subsamples.clone(),
                })
                .collect(),
        };
        assert_eq!(rebuilt.try_to_bytes().expect("write"), senc);
        let first = read_aux_entries(body, 0, &layouts[..1])
            .expect("one")
            .entries;
        assert_eq!(first.len(), 1, "no further than the widths given");
        let fixed = SampleEncryptionBox::parse_box(&senc, 8).expect("one width");
        assert_ne!(
            fixed.entries[1].initialization_vector, [2; 16],
            "one width misreads the second entry"
        );
    }

    const KID_A: [u8; 16] = [0xA1; 16];
    const KID_B: [u8; 16] = [0xB2; 16];

    fn round_trip_entry(bytes: &[u8]) -> SampleEncryptionGroupEntry {
        let entry = SampleEncryptionGroupEntry::parse(bytes).expect("parse");
        assert_eq!(entry.try_to_bytes().expect("write"), bytes);
        entry
    }

    /// The multi-key `seig` entry of `video_cenc_mkey_base.mp4`: bit 7 of the
    /// first byte, pattern, `isProtected`, a 16-bit key count, then per key an
    /// IV size and a KID (issue #4318).
    #[test]
    fn multi_key_seig_entry_with_per_sample_ivs_round_trips() {
        let mut bytes = alloc::vec![0x80, 0x00, 0x01, 0x00, 0x02];
        for kid in [KID_A, KID_B] {
            bytes.push(16);
            bytes.extend_from_slice(&kid);
        }
        let entry = round_trip_entry(&bytes);
        assert!(entry.is_multi_key() && entry.single_key().is_none());
        assert_eq!(entry.keys().len(), 2);
        assert_eq!(entry.keys()[1].kid(), &KID_B);
        assert_eq!(entry.keys()[0].per_sample_iv_size(), 16);
    }

    /// The constant-IV form of `video_cbcs_mkey_const_iv_subs.mp4`: each key
    /// with IV size 0 is followed by `constant_IV_size` and the IV.
    #[test]
    fn multi_key_seig_entry_with_constant_ivs_round_trips() {
        let mut bytes = alloc::vec![0x80, 0x19, 0x01, 0x00, 0x02];
        for (kid, iv) in [(KID_A, 0x11), (KID_B, 0x22)] {
            bytes.push(0);
            bytes.extend_from_slice(&kid);
            bytes.push(16);
            bytes.extend_from_slice(&[iv; 16]);
        }
        let entry = round_trip_entry(&bytes);
        assert_eq!((entry.crypt_byte_block(), entry.skip_byte_block()), (1, 9));
        assert_eq!(entry.keys()[1].constant_iv(), Some(&[0x22; 16][..]));
    }

    #[test]
    fn multi_key_seig_entry_builder_matches_the_wire_form() {
        let entry = SampleEncryptionGroupEntry::new_multi_key(
            0,
            0,
            1,
            alloc::vec![SeigKey::new(16, KID_A, None), SeigKey::new(8, KID_B, None)],
        );
        let reparsed = round_trip_entry(&entry.try_to_bytes().expect("write"));
        assert_eq!(reparsed, entry);
    }

    #[test]
    fn a_multi_key_count_beyond_the_entry_is_refused_not_allocated() {
        let mut bytes = alloc::vec![0x80, 0x00, 0x01, 0xFF, 0xFF];
        bytes.push(16);
        bytes.extend_from_slice(&KID_A);
        assert!(SampleEncryptionGroupEntry::parse(&bytes).is_err());
    }

    fn two_keys() -> Vec<SeigKey> {
        alloc::vec![SeigKey::new(16, KID_A, None), SeigKey::new(8, KID_B, None)]
    }

    /// One keyed `senc` entry in the layout of `video_cenc_mkey_base.mp4`
    /// (IV count, key-indexed IVs, 32-bit subsample count, key-indexed
    /// subsamples), at a per-key IV width.
    #[test]
    fn multi_key_sample_entry_round_trips_with_a_width_per_key() {
        let info = MultiKeySampleInfo {
            ivs: alloc::vec![
                KeyIv {
                    key_index: 1,
                    initialization_vector: alloc::vec![1; 16],
                },
                KeyIv {
                    key_index: 2,
                    initialization_vector: alloc::vec![2; 8],
                },
            ],
            subsamples: alloc::vec![
                KeyedSubSample {
                    key_index: 1,
                    bytes_of_clear_data: 185,
                    bytes_of_protected_data: 16,
                },
                KeyedSubSample {
                    key_index: 0,
                    bytes_of_clear_data: 22,
                    bytes_of_protected_data: 0,
                },
            ],
            index_width: KeyIndexWidth::Wide,
            width_guessed: false,
        };
        let mut buf = alloc::vec![0u8; info.encoded_len()];
        assert_eq!(info.write_into(&mut buf, 0).expect("write"), buf.len());
        let (parsed, next) =
            MultiKeySampleInfo::parse_at(&buf, 0, &two_keys(), KeyIndexWidth::Wide).expect("parse");
        assert_eq!((parsed.clone(), next), (info.clone(), buf.len()));
        let mut again = alloc::vec![0u8; parsed.encoded_len()];
        parsed.write_into(&mut again, 0).expect("write");
        assert_eq!(again, buf);
    }

    #[test]
    fn an_entry_read_with_8_bit_key_indices_is_written_with_them() {
        let mut narrow = alloc::vec![0u8, 2, 1];
        narrow.extend_from_slice(&[1; 16]);
        narrow.push(2);
        narrow.extend_from_slice(&[2; 8]);
        narrow.extend_from_slice(&1u32.to_be_bytes());
        narrow.extend_from_slice(&[0, 1, 0, 22, 0, 0, 0, 16]);
        let (parsed, next) =
            MultiKeySampleInfo::parse_at(&narrow, 0, &two_keys(), KeyIndexWidth::Narrow)
                .expect("parse");
        assert_eq!(next, narrow.len());
        assert_eq!(parsed.index_width, KeyIndexWidth::Narrow);
        let mut again = alloc::vec![0u8; parsed.encoded_len()];
        assert_eq!(
            parsed.write_into(&mut again, 0).expect("write"),
            narrow.len()
        );
        assert_eq!(again[..], narrow[..]);
        let mut wide = parsed.clone();
        wide.index_width = KeyIndexWidth::Wide;
        assert_eq!(wide.encoded_len(), narrow.len() + parsed.ivs.len());
    }

    #[test]
    fn multi_key_sample_entry_refuses_a_key_the_entry_lacks_and_an_oversized_count() {
        let mut named_three = alloc::vec![0, 1, 0, 3];
        named_three.extend_from_slice(&[0; 16]);
        assert!(
            MultiKeySampleInfo::parse_at(&named_three, 0, &two_keys(), KeyIndexWidth::Wide)
                .is_err()
        );
        let mut hostile = alloc::vec![0, 0];
        hostile.extend_from_slice(&u32::MAX.to_be_bytes());
        assert!(
            MultiKeySampleInfo::parse_at(&hostile, 0, &two_keys(), KeyIndexWidth::Wide).is_err()
        );
    }

    /// A `seig` entry with a constant IV and trailing bytes writes back byte
    /// for byte (issue #4300).
    #[test]
    fn seig_entry_round_trips_with_constant_iv_and_trailing_bytes() {
        let mut bytes = alloc::vec![0, 0x19, 1, 0];
        bytes.extend_from_slice(&[0x59; 16]);
        bytes.push(16);
        bytes.extend_from_slice(&[0x0A; 16]);
        bytes.extend_from_slice(&[0xEE, 0xFF]);
        let entry = SampleEncryptionGroupEntry::parse(&bytes).expect("seig");
        assert_eq!((entry.crypt_byte_block(), entry.skip_byte_block()), (1, 9));
        assert_eq!(
            entry.single_key().and_then(SeigKey::constant_iv),
            Some(&[0x0A; 16][..])
        );
        assert_eq!(entry.trailing(), [0xEE, 0xFF]);
        assert_eq!(entry.try_to_bytes().expect("write"), bytes);
        assert!(SampleEncryptionGroupEntry::parse(&bytes[..19]).is_err());
    }

    /// `saiz` versions 0, 1 and 2 (ISO/IEC 14496-12:2026 §8.7.8.2): 8-, 16-
    /// and 32-bit `default_sample_info_size` / `sample_info_size[]`.
    fn saiz_variable_box(version: u8, flags_bytes: &[u8], sizes: &[u32]) -> Vec<u8> {
        let width = match version {
            0 => 1,
            1 => 2,
            _ => 4,
        };
        let mut body = alloc::vec![version, 0, 0, flags_bytes.len().min(1) as u8];
        body.extend_from_slice(flags_bytes);
        body.extend(core::iter::repeat_n(0u8, width));
        body.extend_from_slice(&(sizes.len() as u32).to_be_bytes());
        for v in sizes {
            body.extend_from_slice(&v.to_be_bytes()[4 - width..]);
        }
        let mut out = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        out.extend_from_slice(b"saiz");
        out.extend_from_slice(&body);
        out
    }

    #[test]
    fn saiz_versions_read_their_own_width_and_round_trip() {
        for (version, sizes) in [
            (0u8, alloc::vec![0x28u32, 0x10]),
            (1, alloc::vec![0x0128, 0x0200]),
            (2, alloc::vec![0x0001_0000, 0x0200_0001]),
        ] {
            let bytes = saiz_variable_box(version, &[], &sizes);
            let saiz = SampleAuxInfoSizesBox::parse_box(&bytes).unwrap();
            assert_eq!(saiz.version, version);
            assert_eq!(saiz.sample_count, 2, "v{version} sample_count");
            assert_eq!(saiz.default_sample_info_size, 0);
            assert_eq!(saiz.sample_info_sizes, sizes, "v{version} sizes");
            assert_eq!(saiz.try_to_bytes().unwrap(), bytes, "v{version} round trip");
        }
    }

    #[test]
    fn saiz_wide_default_size_and_aux_info_type_round_trip() {
        for (version, default) in [(1u8, 0x0123u32), (2, 0x0001_0203)] {
            let width = if version == 1 { 2 } else { 4 };
            let mut body = alloc::vec![version, 0, 0, 1];
            body.extend_from_slice(b"cenc");
            body.extend_from_slice(&7u32.to_be_bytes());
            body.extend_from_slice(&default.to_be_bytes()[4 - width..]);
            body.extend_from_slice(&9u32.to_be_bytes());
            let mut bytes = ((body.len() + 8) as u32).to_be_bytes().to_vec();
            bytes.extend_from_slice(b"saiz");
            bytes.extend_from_slice(&body);
            let saiz = SampleAuxInfoSizesBox::parse_box(&bytes).unwrap();
            assert_eq!(saiz.default_sample_info_size, default);
            assert_eq!(saiz.sample_count, 9);
            assert_eq!(saiz.aux_info_type_parameter, Some(7));
            assert!(saiz.sample_info_sizes.is_empty());
            assert_eq!(saiz.try_to_bytes().unwrap(), bytes, "v{version} round trip");
        }
    }

    #[test]
    fn saiz_size_wider_than_its_version_errors_and_unknown_version_is_rejected() {
        let mut saiz =
            SampleAuxInfoSizesBox::parse_box(&saiz_variable_box(1, &[], &[1, 2])).unwrap();
        saiz.sample_info_sizes[1] = 0x1_0000;
        assert!(saiz.try_to_bytes().is_err(), "0x10000 does not fit 16 bits");
        let bad = saiz_variable_box(3, &[], &[1]);
        assert!(SampleAuxInfoSizesBox::parse_box(&bad).is_err());
    }

    #[test]
    fn tenc_body_round_trip() {
        let kid = [
            0xa7, 0xe6, 0x1c, 0x37, 0x3e, 0x21, 0x90, 0x33, 0xc2, 0x10, 0x91, 0xfa, 0x60, 0x7b,
            0xf3, 0xb8,
        ];
        let tenc = TrackEncryptionBox {
            wire: Default::default(),
            version: 0,
            default_crypt_byte_block: 0,
            default_skip_byte_block: 0,
            default_is_protected: 1,
            default_per_sample_iv_size: 8,
            default_kid: kid,
            default_constant_iv: None,
        };
        let mut buf = vec![0u8; tenc.serialized_len()];
        tenc.serialize_into(&mut buf).unwrap();
        let parsed = TrackEncryptionBox::parse_box(&buf).unwrap();
        assert_eq!(parsed.version, 0);
        assert_eq!(parsed.default_is_protected, 1);
        assert_eq!(parsed.default_per_sample_iv_size, 8);
        assert_eq!(parsed.default_kid, kid);
        assert_eq!(parsed.default_constant_iv, None);
    }

    /// Audit finding #1: a 19-byte `tenc` body (one byte short of the true
    /// minimum — reserved(1) + reserved/crypt-skip(1) + is_protected(1) +
    /// iv_size(1) + default_KID(16) = 20, Common Encryption (de facto)) used to
    /// pass the length guard (which undercounted by one byte) and then panic
    /// slicing `bytes[4..20]` for the KID. Must be rejected with `Err`, not
    /// panic.
    #[test]
    fn tenc_19_byte_body_is_rejected_not_panicking() {
        let body = [0u8; 19];
        let err = TrackEncryptionBox::parse_body(&body, 0)
            .expect_err("a 19-byte tenc body is one byte short of the true minimum");
        assert!(
            matches!(
                err,
                Error::BufferTooShort(BufferTooShort {
                    need: 20,
                    have: 19,
                    ..
                })
            ),
            "expected BufferTooShort {{ need: 20, have: 19, .. }}, got {err:?}"
        );
    }

    /// The corrected minimum (20 bytes) still accepts a well-formed body —
    /// the fix must not have over-tightened the guard.
    #[test]
    fn tenc_20_byte_body_parses() {
        let body = [0u8; 20];
        let parsed = TrackEncryptionBox::parse_body(&body, 0).expect("20-byte tenc body parses");
        assert_eq!(parsed.default_kid, [0u8; 16]);
    }

    /// A `tenc` v1 with the cbcs constant IV (Common Encryption (de facto):
    /// `default_is_protected == 1`, `default_per_sample_iv_size == 0`, then a
    /// `default_constant_IV_size` byte and the IV).
    fn tenc_v1_with_constant_iv() -> TrackEncryptionBox {
        TrackEncryptionBox {
            wire: Default::default(),
            version: 1,
            default_crypt_byte_block: 1,
            default_skip_byte_block: 9,
            default_is_protected: 1,
            default_per_sample_iv_size: 0,
            default_kid: [
                0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1A, 0x1B, 0x1C, 0x1D, 0x1E,
                0x1F, 0x20,
            ],
            default_constant_iv: Some(alloc::vec![0x11; 16]),
        }
    }

    fn buffer_too_short(err: Error) -> BufferTooShort {
        match err {
            Error::BufferTooShort(b) => b,
            other => panic!("expected BufferTooShort, got {other:?}"),
        }
    }

    /// Every proper prefix of a valid box must be rejected with
    /// `BufferTooShort`, never an index panic: each guard sits in front of a
    /// direct `bytes[offset]` read, so only truncated input exercises it.
    fn assert_every_prefix_is_buffer_too_short(full: &[u8], parse: impl Fn(&[u8]) -> Result<()>) {
        for len in 0..full.len() {
            match parse(&full[..len]) {
                Err(Error::BufferTooShort(_)) => {}
                Err(other) => {
                    panic!("{len}-byte prefix: expected BufferTooShort, got {other:?}")
                }
                Ok(()) => panic!("{len}-byte prefix of a {}-byte box parsed", full.len()),
            }
        }
        parse(full).expect("the whole box parses");
    }

    #[test]
    fn tenc_truncations_are_buffer_too_short_with_the_exact_shortfall() {
        let tenc = tenc_v1_with_constant_iv();
        assert_eq!(tenc.serialized_len(), 12 + 20 + 1 + 16);
        let mut buf = alloc::vec![0u8; tenc.serialized_len()];
        assert_eq!(
            tenc.serialize_into(&mut buf).unwrap(),
            tenc.serialized_len()
        );
        assert_every_prefix_is_buffer_too_short(&buf, |b| {
            TrackEncryptionBox::parse_box(b).map(|_| ())
        });

        let b = buffer_too_short(TrackEncryptionBox::parse_box(&buf[..8]).unwrap_err());
        assert_eq!((b.need, b.have, b.what), (12, 8, "tenc header"));
        let b = buffer_too_short(TrackEncryptionBox::parse_box(&buf[..32]).unwrap_err());
        assert_eq!((b.need, b.have, b.what), (21, 20, "tenc constant_IV_size"));
        let b = buffer_too_short(TrackEncryptionBox::parse_box(&buf[..42]).unwrap_err());
        assert_eq!((b.need, b.have, b.what), (37, 30, "tenc constant_IV"));
    }

    /// A `senc` with two 8-byte IVs and one subsample map each
    /// (Common Encryption, de facto), with every field byte distinct.
    fn senc_two_subsample_entries() -> SampleEncryptionBox {
        SampleEncryptionBox {
            version: 0,
            flags: SENC_FLAG_USE_SUBSAMPLE_ENCRYPTION,
            per_sample_iv_size: 8,
            entries: alloc::vec![
                SampleEncryptionEntry {
                    initialization_vector: alloc::vec![
                        0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08
                    ],
                    subsamples: alloc::vec![SubSampleEntry {
                        bytes_of_clear_data: 0x0102,
                        bytes_of_protected_data: 0x0304_0506,
                    }],
                },
                SampleEncryptionEntry {
                    initialization_vector: alloc::vec![
                        0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18
                    ],
                    subsamples: alloc::vec![SubSampleEntry {
                        bytes_of_clear_data: 0x2132,
                        bytes_of_protected_data: 0x3344_5566,
                    }],
                },
            ],
        }
    }

    #[test]
    fn senc_truncations_are_buffer_too_short_with_the_exact_shortfall() {
        let senc = senc_two_subsample_entries();
        let mut buf = alloc::vec![0u8; senc.serialized_len()];
        let n = senc.serialize_into(&mut buf).unwrap();
        let body = &buf[BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE..n];
        assert_eq!(body.len(), 4 + 2 * (8 + 2 + 6));
        assert_eq!(
            senc.serialized_len(),
            BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + body.len()
        );

        for len in 0..body.len() {
            match SampleEncryptionBox::parse_body(
                &body[..len],
                senc.version,
                senc.flags,
                senc.per_sample_iv_size,
            ) {
                Err(Error::BufferTooShort(_)) => {}
                Err(other) => {
                    panic!("{len}-byte senc body: expected BufferTooShort, got {other:?}")
                }
                Ok(_) => panic!("{len}-byte senc body of {} parsed", body.len()),
            }
        }
        let whole = SampleEncryptionBox::parse_body(
            body,
            senc.version,
            senc.flags,
            senc.per_sample_iv_size,
        )
        .unwrap();
        assert_eq!(whole.entries[0].subsamples[0].bytes_of_clear_data, 0x0102);
        assert_eq!(
            whole.entries[0].subsamples[0].bytes_of_protected_data,
            0x0304_0506
        );
        assert_eq!(
            whole.entries[1].subsamples[0].bytes_of_protected_data,
            0x3344_5566
        );

        let b = buffer_too_short(
            SampleEncryptionBox::parse_body(&body[..29], 0, senc.flags, 8).unwrap_err(),
        );
        assert_eq!((b.need, b.have, b.what), (30, 29, "senc subsample_count"));
        let b = buffer_too_short(
            SampleEncryptionBox::parse_body(&body[..35], 0, senc.flags, 8).unwrap_err(),
        );
        assert_eq!((b.need, b.have, b.what), (36, 35, "senc subsample"));
        let b = buffer_too_short(
            SampleEncryptionBox::parse_body(&body[..8], 0, senc.flags, 8).unwrap_err(),
        );
        assert_eq!(
            (b.need, b.have, b.what),
            (
                24,
                8,
                "senc entries (sample_count exceeds what the box can hold)"
            )
        );
    }

    #[test]
    fn pssh_truncations_are_buffer_too_short() {
        let pssh = ProtectionSystemSpecificHeaderBox {
            version: 1,
            system_id: [0x22; 16],
            kids: alloc::vec![[0x33; 16], [0x44; 16]],
            data: alloc::vec![0xA5; 300],
        };
        let bytes = pssh.try_to_bytes().unwrap();
        assert_every_prefix_is_buffer_too_short(&bytes, |b| {
            ProtectionSystemSpecificHeaderBox::parse_box(b).map(|_| ())
        });
        let b = buffer_too_short(
            ProtectionSystemSpecificHeaderBox::parse_box(&bytes[..11]).unwrap_err(),
        );
        assert_eq!((b.need, b.have, b.what), (12, 11, "pssh header"));

        // A v1 body that ends right after a zero KID_count: the KID table is
        // empty, so the next missing field is the DataSize.
        let mut empty_kid_table = alloc::vec![0x22; 16];
        empty_kid_table.extend_from_slice(&0u32.to_be_bytes());
        let b = buffer_too_short(
            ProtectionSystemSpecificHeaderBox::parse_body(&empty_kid_table, 1).unwrap_err(),
        );
        assert_eq!((b.need, b.have, b.what), (24, 20, "pssh DataSize"));

        // Cut right after the KID table of a two-KID box: the body is then
        // 16 SystemID + 4 KID_count + 32 KIDs = 52 bytes, and DataSize needs
        // four more.
        let b = buffer_too_short(
            ProtectionSystemSpecificHeaderBox::parse_box(&bytes[..64]).unwrap_err(),
        );
        assert_eq!((b.need, b.have, b.what), (56, 52, "pssh DataSize"));

        // DataSize 0x0001_0002 — a value whose second byte differs from its
        // first, so a read from the wrong byte of the field changes the answer.
        let mut wide_data_size = alloc::vec![0x22; 16];
        wide_data_size.extend_from_slice(&0u32.to_be_bytes());
        wide_data_size.extend_from_slice(&0x0001_0002u32.to_be_bytes());
        let b = buffer_too_short(
            ProtectionSystemSpecificHeaderBox::parse_body(&wide_data_size, 1).unwrap_err(),
        );
        assert_eq!((b.need, b.have, b.what), (65_562, 24, "pssh Data"));
    }

    /// A hostile v1 KID count: the KID table's footprint (count x 16) is what
    /// the box must hold, and the shortfall names it exactly (r05-C3).
    #[test]
    fn pssh_v1_hostile_kid_count_reports_the_exact_need() {
        let mut body = alloc::vec![0x22; 16];
        body.extend_from_slice(&0x7FFF_FFFFu32.to_be_bytes());
        let b =
            buffer_too_short(ProtectionSystemSpecificHeaderBox::parse_body(&body, 1).unwrap_err());
        assert_eq!((b.need, b.have, b.what), (34_359_738_372, 20, "pssh KIDs"));
    }

    #[test]
    fn saiz_truncations_are_buffer_too_short_with_the_exact_shortfall() {
        let mut body = alloc::vec![0u8];
        body.extend_from_slice(&4u32.to_be_bytes());
        body.extend_from_slice(&[8, 16, 24]);
        assert_eq!(body.len(), 8);

        let b = buffer_too_short(SampleAuxInfoSizesBox::parse_body(&body, 0, 0).unwrap_err());
        assert_eq!((b.need, b.have, b.what), (9, 8, "saiz sample_info_size"));

        let b = buffer_too_short(SampleAuxInfoSizesBox::parse_box(&[0u8; 8]).unwrap_err());
        assert_eq!((b.need, b.have, b.what), (12, 8, "saiz header"));
    }

    /// A hostile `saiz` `sample_count`: the per-sample table's footprint is
    /// what the box must hold, and its shortfall is reported exactly. The
    /// count's high bytes are non-zero here, so a read from the wrong byte of
    /// the field cannot produce the same answer.
    #[test]
    fn saiz_hostile_sample_count_reports_the_exact_need() {
        let mut body = alloc::vec![0u8];
        body.extend_from_slice(&0x7FFF_FFFFu32.to_be_bytes());
        let b = buffer_too_short(SampleAuxInfoSizesBox::parse_body(&body, 0, 0).unwrap_err());
        assert_eq!(
            (b.need, b.have, b.what),
            (2_147_483_652, 5, "saiz sample_info_size")
        );
    }

    /// `serialize_into` must return the number of bytes it wrote, constant IV
    /// included — every cbcs stream's `tenc` carries one.
    #[test]
    fn tenc_constant_iv_serialize_returns_the_written_length() {
        let tenc = tenc_v1_with_constant_iv();
        let mut buf = alloc::vec![0u8; tenc.serialized_len()];
        let n = tenc.serialize_into(&mut buf).unwrap();
        assert_eq!(n, 49);
        assert_eq!(n, tenc.serialized_len());
        assert_eq!(n, buf.len());
        assert_eq!(TrackEncryptionBox::parse_box(&buf[..n]).unwrap(), tenc);
    }

    /// A per-sample-size `saiz` table of four entries (§8.7.8.2), in each
    /// version's width. With zero or one entry the length guard's arithmetic
    /// is indistinguishable from a wrong bound.
    #[test]
    fn saiz_per_sample_table_of_four_entries_round_trips_in_every_width() {
        for (version, sizes) in [
            (0u8, alloc::vec![8u32, 16, 24, 16]),
            (1, alloc::vec![8, 16, 24, 16]),
            (2, alloc::vec![8, 16, 24, 16]),
        ] {
            let bytes = saiz_variable_box(version, &[], &sizes);
            let saiz = SampleAuxInfoSizesBox::parse_box(&bytes).unwrap();
            assert_eq!(saiz.version, version);
            assert_eq!(saiz.default_sample_info_size, 0, "v{version}");
            assert_eq!(saiz.sample_count, 4, "v{version}");
            assert_eq!(saiz.sample_info_sizes, sizes, "v{version}");
            assert_eq!(saiz.try_to_bytes().unwrap(), bytes, "v{version} bytes");
        }
    }

    #[test]
    fn pssh_v0_round_trip() {
        let system_id = [
            0x10, 0x77, 0xef, 0xec, 0xc0, 0xb2, 0x4d, 0x02, 0xac, 0xe3, 0x3c, 0x1e, 0x52, 0xe2,
            0xfb, 0x4b,
        ];
        let data = vec![0x08, 0x01, 0x12, 0x10];
        let pssh = ProtectionSystemSpecificHeaderBox {
            version: 0,
            system_id,
            kids: Vec::new(),
            data,
        };
        let mut buf = vec![0u8; pssh.serialized_len()];
        pssh.serialize_into(&mut buf).unwrap();
        let parsed = ProtectionSystemSpecificHeaderBox::parse_body(
            &buf[BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE..],
            0,
        )
        .unwrap();
        assert_eq!(parsed.system_id, system_id);
        assert_eq!(parsed.data, pssh.data);
        assert!(parsed.kids.is_empty());
    }

    /// A `pssh` v1 carrying three KIDs and a 300-byte Data blob — the
    /// Widevine/PlayReady form (Common Encryption (de facto), §8.1.2). Every length
    /// and KID offset on both sides is pinned, and DataSize is above 255 so a
    /// single mis-read byte cannot pass for it.
    #[test]
    fn pssh_v1_three_kids_and_long_data_round_trip() {
        let system_id = [
            0xED, 0xEF, 0x8B, 0xA9, 0x79, 0xD6, 0x4A, 0xCE, 0xA3, 0xC8, 0x27, 0xDC, 0xD5, 0x1D,
            0x21, 0xED,
        ];
        let kids: [[u8; 16]; 3] = [
            [
                0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1A, 0x1B, 0x1C, 0x1D,
                0x1E, 0x1F,
            ],
            [
                0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x29, 0x2A, 0x2B, 0x2C, 0x2D,
                0x2E, 0x2F,
            ],
            [
                0x30, 0x31, 0x32, 0x33, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3A, 0x3B, 0x3C, 0x3D,
                0x3E, 0x3F,
            ],
        ];
        let pssh = ProtectionSystemSpecificHeaderBox {
            version: 1,
            system_id,
            kids: kids.to_vec(),
            data: (0..300u32).map(|i| (i % 251) as u8).collect(),
        };

        assert_eq!(pssh.serialized_len(), 8 + 4 + 16 + 4 + 3 * 16 + 4 + 300);
        let mut buf = vec![0u8; pssh.serialized_len()];
        let n = pssh.serialize_into(&mut buf).unwrap();
        assert_eq!(n, 384, "serialize_into must return every byte it wrote");
        assert_eq!(&buf[28..32], &3u32.to_be_bytes(), "KID_count");
        for (i, kid) in kids.iter().enumerate() {
            assert_eq!(&buf[32 + 16 * i..48 + 16 * i], kid, "KID {i}");
        }
        assert_eq!(&buf[80..84], &300u32.to_be_bytes(), "DataSize");
        assert_eq!(&buf[84..], pssh.data, "Data");

        let parsed = ProtectionSystemSpecificHeaderBox::parse_box(&buf).unwrap();
        assert_eq!(parsed.version, 1);
        assert_eq!(parsed.system_id, system_id);
        assert_eq!(parsed.kids, kids.to_vec());
        assert_eq!(parsed.data.len(), 300);
        assert_eq!(parsed, pssh);
        assert_eq!(parsed.try_to_bytes().unwrap(), buf);
    }

    #[test]
    fn mutating_tenc_kid_changes_bytes() {
        let kid = [0u8; 16];
        let tenc = TrackEncryptionBox {
            wire: Default::default(),
            version: 0,
            default_crypt_byte_block: 0,
            default_skip_byte_block: 0,
            default_is_protected: 1,
            default_per_sample_iv_size: 8,
            default_kid: kid,
            default_constant_iv: None,
        };
        let original = {
            let mut buf = vec![0u8; tenc.serialized_len()];
            tenc.serialize_into(&mut buf).unwrap();
            buf
        };
        let mut mutated = tenc.clone();
        mutated.default_kid[0] = 0xFF;
        let mutated_bytes = {
            let mut buf = vec![0u8; mutated.serialized_len()];
            mutated.serialize_into(&mut buf).unwrap();
            buf
        };
        assert_ne!(original, mutated_bytes);
    }

    /// **The alloc-DoS regression test (behaviour half).** A tiny `senc`
    /// declaring `sample_count == 0xFFFFFFFF` must be rejected from the box's
    /// own length. The old code sized `Vec::with_capacity(sample_count)` from
    /// this untrusted field first — ~4.3 billion entries, hundreds of GB — on a
    /// 20-byte input read straight off the network.
    ///
    /// This test pins the *error*; `tests/cenc_senc_alloc_bound.rs` pins the
    /// *allocation* (the part that actually matters, and the part this test
    /// cannot see: a hostile `with_capacity` still ends in `BufferTooShort`
    /// from the per-entry checks, just after asking the allocator for 206 GB).
    #[test]
    fn senc_hostile_sample_count_is_rejected() {
        // body = sample_count(4) + 16 bytes of would-be entry data = 20 bytes.
        let mut body = alloc::vec![0xFFu8; 4];
        body.extend_from_slice(&[0u8; 16]);
        assert_eq!(body.len(), 20);

        for (iv_size, flags) in [
            (8u8, 0u32),
            (8, SENC_FLAG_USE_SUBSAMPLE_ENCRYPTION),
            (16, SENC_FLAG_USE_SUBSAMPLE_ENCRYPTION),
            (0, SENC_FLAG_USE_SUBSAMPLE_ENCRYPTION),
        ] {
            let err = SampleEncryptionBox::parse_body(&body, 0, flags, iv_size)
                .expect_err("a hostile sample_count must be rejected");
            assert!(
                matches!(err, Error::BufferTooShort(..)),
                "iv_size={iv_size} flags={flags:#x}: expected BufferTooShort, got {err:?}"
            );
        }

        // The degenerate shape that carries no per-sample bytes at all: the
        // count is unverifiable against any body length, so it is rejected
        // rather than trusted.
        let err = SampleEncryptionBox::parse_body(&body, 0, 0, 0)
            .expect_err("an unverifiable sample_count must be rejected");
        assert!(matches!(err, Error::InvalidInput(_)), "{err:?}");
    }

    /// The bound must not reject *well-formed* boxes: a body exactly sized for
    /// its declared entries still parses.
    #[test]
    fn senc_exact_length_body_parses() {
        const SAMPLES: usize = 3;
        let mut body = (SAMPLES as u32).to_be_bytes().to_vec();
        for i in 0..SAMPLES {
            body.extend_from_slice(&[i as u8; 8]); // 8-byte IV
        }
        let parsed = SampleEncryptionBox::parse_body(&body, 0, 0, 8).expect("well-formed senc");
        assert_eq!(parsed.entries.len(), SAMPLES);
        assert_eq!(parsed.entries[2].initialization_vector, alloc::vec![2u8; 8]);
    }

    /// A `saio` `entry_count` that would overflow `entry_count * 8` on a 32-bit
    /// `usize` must be rejected rather than wrap past the length check.
    #[test]
    fn saio_hostile_entry_count_is_rejected() {
        // version 1 → 8-byte offsets; entry_count = 0xFFFFFFFF.
        let body = alloc::vec![0xFFu8; 4];
        let err = SampleAuxInfoOffsetsBox::parse_body(&body, 1, 0)
            .expect_err("a hostile entry_count must be rejected");
        assert!(
            matches!(err, Error::BufferTooShort(..) | Error::InvalidInput(_)),
            "{err:?}"
        );
    }

    // r05-C2: a `frma` child claiming size 0x1000 inside a 40-byte `sinf` used
    // to slice `&body[0..0x1000]`; the unframeable bytes must be kept verbatim.
    #[test]
    fn keeps_hostile_frma_size_as_trailing() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&40u32.to_be_bytes());
        bytes.extend_from_slice(b"sinf");
        bytes.extend_from_slice(&0x1000u32.to_be_bytes());
        bytes.extend_from_slice(b"frma");
        while bytes.len() < 40 {
            bytes.push(0);
        }
        let parsed = ProtectionSchemeInfoBox::parse(&bytes).expect("sinf parses");
        assert_eq!(parsed.trailing(), &bytes[8..]);
        let mut out = alloc::vec![0u8; parsed.serialized_len()];
        assert_eq!(parsed.serialize_into(&mut out).unwrap(), bytes.len());
        assert_eq!(out, bytes);
    }

    // r05-C2: a header-only (8-byte) `schm` at the end of `sinf` has no
    // version/flags bytes; must be Err, not panic.
    #[test]
    fn rejects_header_only_schm() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&28u32.to_be_bytes());
        bytes.extend_from_slice(b"sinf");
        bytes.extend_from_slice(&12u32.to_be_bytes());
        bytes.extend_from_slice(b"frma");
        bytes.extend_from_slice(b"encv");
        bytes.extend_from_slice(&8u32.to_be_bytes());
        bytes.extend_from_slice(b"schm");
        let err = ProtectionSchemeInfoBox::parse(&bytes)
            .expect_err("a schm without FullBox header must be rejected");
        assert!(
            matches!(err, Error::BufferTooShort(..)),
            "expected BufferTooShort, got {err:?}"
        );
    }

    // r05-C3: a 20-byte v1 `pssh` body (SystemID + KID_count = 0) carries no
    // DataSize field; must be Err, not panic.
    #[test]
    fn rejects_pssh_v1_missing_data_size() {
        let mut body = vec![0u8; 16]; // SystemID
        body.extend_from_slice(&0u32.to_be_bytes()); // KID_count = 0
        let err = ProtectionSystemSpecificHeaderBox::parse_body(&body, 1)
            .expect_err("a v1 pssh without DataSize must be rejected");
        assert!(
            matches!(err, Error::BufferTooShort(..)),
            "expected BufferTooShort, got {err:?}"
        );
    }

    // r05-C3: KID_count = 0xFFFFFFFF must be Err from the length check before
    // any allocation (kid_count * 16 is checked arithmetic).
    #[test]
    fn rejects_pssh_v1_hostile_kid_count() {
        let mut body = vec![0u8; 16]; // SystemID
        body.extend_from_slice(&0xFFFF_FFFFu32.to_be_bytes());
        body.extend_from_slice(b"xxxx");
        let err = ProtectionSystemSpecificHeaderBox::parse_body(&body, 1)
            .expect_err("a hostile KID_count must be rejected");
        assert!(
            matches!(err, Error::BufferTooShort(..) | Error::InvalidInput(_)),
            "expected BufferTooShort/InvalidInput, got {err:?}"
        );
    }

    /// Audit r05-W9: `senc` flag `0x000001` (override TrackEncryptionBox
    /// parameters, PIFF 1.1 / ISO/IEC 23001-7:2012 v0) puts a 20-byte
    /// `AlgorithmID(24) IV_size(8) KID(128)` triple before `sample_count`.
    /// Reading such a box as if the flag were clear takes those bytes as the
    /// count and the first entries. It must be rejected with a clear error.
    #[test]
    fn senc_override_flag_is_rejected() {
        // A v0 PIFF `senc`: flags 0x1, a 20-byte override triple, then
        // sample_count = 1 and one 8-byte IV.
        let mut body = alloc::vec![0u8; SENC_OVERRIDE_FIELDS_LEN];
        // AlgorithmID 0x000001 (AES-CTR), IV_size 8, then a 16-byte KID.
        body[2] = 0x01;
        body[3] = 0x08;
        for (i, b) in body[4..20].iter_mut().enumerate() {
            *b = i as u8;
        }
        body.extend_from_slice(&1u32.to_be_bytes());
        body.extend_from_slice(&[0xAAu8; 8]);

        let err = SampleEncryptionBox::parse_body(&body, 0, SENC_FLAG_OVERRIDE_TRACK_ENCRYPTION, 8)
            .expect_err("senc override flag must be rejected");
        assert!(
            matches!(err, Error::UnsupportedFeature(_)),
            "expected UnsupportedFeature, got {err:?}"
        );
    }

    /// Control: the *same* body with the override flag clear is a valid
    /// `senc` — the rejection is keyed on the flag, not the bytes.
    #[test]
    fn senc_without_override_flag_parses() {
        let mut body = 1u32.to_be_bytes().to_vec();
        body.extend_from_slice(&[0xAAu8; 8]);
        let senc = SampleEncryptionBox::parse_body(&body, 0, 0, 8).expect("parse");
        assert_eq!(senc.entries.len(), 1);
        assert_eq!(
            senc.entries[0].initialization_vector,
            alloc::vec![0xAAu8; 8]
        );
    }

    /// A truncated PIFF `senc` (flag set, fewer than 20 override bytes before
    /// the end) must still be a clean `Err`, never a panic — the flag is
    /// rejected before any length arithmetic, so this holds by construction.
    #[test]
    fn senc_override_flag_truncated_body_is_err() {
        for len in 0..SENC_OVERRIDE_FIELDS_LEN {
            let body = alloc::vec![0u8; len];
            let err =
                SampleEncryptionBox::parse_body(&body, 0, SENC_FLAG_OVERRIDE_TRACK_ENCRYPTION, 8)
                    .expect_err("truncated override senc must be rejected");
            assert!(matches!(err, Error::UnsupportedFeature(_)), "got {err:?}");
        }
    }

    /// A `senc` entry with more than 65 535 subsamples cannot fit the 16-bit
    /// `subsample_count` field (#1129): unfixed, `.len() as u16` wraps 65536
    /// down to 0 while all 65536 subsample pairs are still written.
    #[test]
    fn senc_oversized_subsample_count_errors() {
        let senc = SampleEncryptionBox {
            version: 0,
            flags: SENC_FLAG_USE_SUBSAMPLE_ENCRYPTION,
            per_sample_iv_size: 8,
            entries: alloc::vec![SampleEncryptionEntry {
                initialization_vector: alloc::vec![0u8; 8],
                subsamples: (0..65536)
                    .map(|_| SubSampleEntry {
                        bytes_of_clear_data: 1,
                        bytes_of_protected_data: 1,
                    })
                    .collect(),
            }],
        };
        let err = senc.try_to_bytes().unwrap_err();
        assert!(
            matches!(
                err,
                Error::FieldOverflow(broadcast_core::error::FieldOverflow {
                    field: "subsample_count",
                    ..
                })
            ),
            "expected FieldOverflow for subsample_count, got {err:?}"
        );
    }

    /// The boundary: exactly 65 535 subsamples still round-trips.
    #[test]
    fn senc_max_subsample_count_round_trips() {
        let senc = SampleEncryptionBox {
            version: 0,
            flags: SENC_FLAG_USE_SUBSAMPLE_ENCRYPTION,
            per_sample_iv_size: 8,
            entries: alloc::vec![SampleEncryptionEntry {
                initialization_vector: alloc::vec![0u8; 8],
                subsamples: (0..65535)
                    .map(|_| SubSampleEntry {
                        bytes_of_clear_data: 1,
                        bytes_of_protected_data: 1,
                    })
                    .collect(),
            }],
        };
        let bytes = senc.try_to_bytes().unwrap();
        let parsed = SampleEncryptionBox::parse_body(
            &bytes[BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE..],
            senc.version,
            senc.flags,
            senc.per_sample_iv_size,
        )
        .unwrap();
        assert_eq!(parsed.entries[0].subsamples.len(), 65535);
    }

    /// A `saio` version-0 offset past `u32::MAX` cannot fit the 32-bit
    /// wire field (#1129): unfixed, `(off as u32)` silently truncated it.
    #[test]
    fn saio_v0_oversized_offset_errors() {
        let saio = SampleAuxInfoOffsetsBox {
            version: 0,
            flags: 0,
            aux_info_type: None,
            aux_info_type_parameter: None,
            offsets: alloc::vec![u64::from(u32::MAX) + 1],
        };
        let err = saio.try_to_bytes().unwrap_err();
        assert!(
            matches!(
                err,
                Error::FieldOverflow(broadcast_core::error::FieldOverflow {
                    field: "offset",
                    ..
                })
            ),
            "expected FieldOverflow for offset, got {err:?}"
        );
    }

    /// The boundary: exactly `u32::MAX` still round-trips in version 0.
    #[test]
    fn saio_v0_max_offset_round_trips() {
        let saio = SampleAuxInfoOffsetsBox {
            version: 0,
            flags: 0,
            aux_info_type: None,
            aux_info_type_parameter: None,
            offsets: alloc::vec![u64::from(u32::MAX)],
        };
        let bytes = saio.try_to_bytes().unwrap();
        let parsed = SampleAuxInfoOffsetsBox::parse_box(&bytes).unwrap();
        assert_eq!(parsed.offsets, alloc::vec![u64::from(u32::MAX)]);
    }

    // -----------------------------------------------------------------------
    // Audit 23 findings 24-29 — saio/schm/schi/sinf boundaries and labels
    // -----------------------------------------------------------------------

    fn full_box(fourcc: &[u8; 4], version: u8, flags: u32, body: &[u8]) -> alloc::vec::Vec<u8> {
        let mut out = ((body.len() + BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE) as u32)
            .to_be_bytes()
            .to_vec();
        out.extend_from_slice(fourcc);
        out.push(version);
        out.extend_from_slice(&flags.to_be_bytes()[1..]);
        out.extend_from_slice(body);
        out
    }

    fn container_box(fourcc: &[u8; 4], body: &[u8]) -> alloc::vec::Vec<u8> {
        let mut out = ((body.len() + BOX_HEADER_MIN_SIZE) as u32)
            .to_be_bytes()
            .to_vec();
        out.extend_from_slice(fourcc);
        out.extend_from_slice(body);
        out
    }

    fn saio_box_bytes(
        version: u8,
        flags: u32,
        aux: Option<(u32, u32)>,
        offsets: &[u64],
    ) -> alloc::vec::Vec<u8> {
        let mut body = alloc::vec::Vec::new();
        if let Some((ty, param)) = aux {
            body.extend_from_slice(&ty.to_be_bytes());
            body.extend_from_slice(&param.to_be_bytes());
        }
        body.extend_from_slice(&(offsets.len() as u32).to_be_bytes());
        for &off in offsets {
            if version == 0 {
                body.extend_from_slice(&(off as u32).to_be_bytes());
            } else {
                body.extend_from_slice(&off.to_be_bytes());
            }
        }
        full_box(b"saio", version, flags, &body)
    }

    fn assert_box_round_trips(parsed: &SampleAuxInfoOffsetsBox, bytes: &[u8]) {
        assert_eq!(parsed.serialized_len(), bytes.len());
        let mut out = alloc::vec![0u8; parsed.serialized_len()];
        let n = parsed.serialize_into(&mut out).unwrap();
        assert_eq!(n, bytes.len());
        assert_eq!(out, bytes);
    }

    /// `saio` version 0 with three 32-bit offsets. With zero or one offset the
    /// `i * 4` byte indices are indistinguishable from a wrong stride.
    #[test]
    fn saio_v0_three_offsets_round_trip() {
        let bytes = saio_box_bytes(0, 0, None, &[0x0102_0304, 0x0506_0708, 0x090A_0B0C]);
        let saio = SampleAuxInfoOffsetsBox::parse_box(&bytes).unwrap();
        assert_eq!(saio.version, 0);
        assert_eq!(saio.flags, 0);
        assert_eq!(saio.aux_info_type, None);
        assert_eq!(
            saio.offsets,
            alloc::vec![0x0102_0304u64, 0x0506_0708, 0x090A_0B0C]
        );
        assert_box_round_trips(&saio, &bytes);
    }

    /// `saio` version 1 with two 64-bit offsets, each byte distinct.
    #[test]
    fn saio_v1_two_offsets_round_trip() {
        let bytes = saio_box_bytes(1, 0, None, &[0x0102_0304_0506_0708, 0x1112_1314_1516_1718]);
        let saio = SampleAuxInfoOffsetsBox::parse_box(&bytes).unwrap();
        assert_eq!(saio.version, 1);
        assert_eq!(
            saio.offsets,
            alloc::vec![0x0102_0304_0506_0708u64, 0x1112_1314_1516_1718]
        );
        assert_box_round_trips(&saio, &bytes);
    }

    /// `saio` version 1 with the `aux_info_type`/`aux_info_type_parameter`
    /// pair before the table (flags bit 0).
    #[test]
    fn saio_v1_aux_info_type_and_parameter_round_trip() {
        let bytes = saio_box_bytes(
            1,
            1,
            Some((0x7365_6e63, 9)),
            &[0x0102_0304_0506_0708, 0x1112_1314_1516_1718],
        );
        let saio = SampleAuxInfoOffsetsBox::parse_box(&bytes).unwrap();
        assert_eq!(saio.flags, 1);
        assert_eq!(saio.aux_info_type, Some(0x7365_6e63));
        assert_eq!(saio.aux_info_type_parameter, Some(9));
        assert_eq!(
            saio.offsets,
            alloc::vec![0x0102_0304_0506_0708u64, 0x1112_1314_1516_1718]
        );
        assert_box_round_trips(&saio, &bytes);
    }

    /// A truncated `saio` header, body and a truncated `frma` must be Err, not
    /// index panics: each guard sits directly in front of a fixed-offset read.
    #[test]
    fn saio_and_frma_truncations_are_rejected() {
        let mut header = 18u32.to_be_bytes().to_vec();
        header.extend_from_slice(b"saio");
        header.extend_from_slice(&[0, 0]);
        assert_eq!(header.len(), 10);
        let err = SampleAuxInfoOffsetsBox::parse_box(&header)
            .expect_err("a 10-byte saio header must be rejected");
        assert!(matches!(err, Error::BufferTooShort(_)), "{err:?}");

        let err = SampleAuxInfoOffsetsBox::parse_body(&[0, 0, 0], 0, 0)
            .expect_err("a 3-byte saio body lacks entry_count");
        assert!(matches!(err, Error::BufferTooShort(_)), "{err:?}");

        let mut frma = 18u32.to_be_bytes().to_vec();
        frma.extend_from_slice(b"frma");
        frma.extend_from_slice(b"av");
        assert_eq!(frma.len(), 10);
        let err = OriginalFormatBox::parse(&frma).expect_err("a 10-byte frma lacks its four-CC");
        assert!(matches!(err, Error::BufferTooShort(_)), "{err:?}");
    }

    /// A `schm` with `flags` bit 0 set carries its `scheme_uri`; the serializer
    /// writes it at the right offset and reports the right length.
    #[test]
    fn schm_with_a_scheme_uri_round_trips() {
        let mut body = b"cenc".to_vec();
        body.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        body.extend_from_slice(b"urn:x\0");
        let schm = SchemeTypeBox::parse_body(&body, 0, 0x000001).unwrap();
        assert_eq!(&schm.scheme_type, b"cenc");
        assert_eq!(schm.scheme_version, 0x0001_0000);
        assert_eq!(schm.scheme_uri, Some(b"urn:x\0".to_vec()));

        let expected = full_box(b"schm", 0, 0x000001, &body);
        assert_eq!(schm.serialized_len(), expected.len());
        let mut out = alloc::vec![0u8; schm.serialized_len()];
        let n = schm.serialize_into(&mut out).unwrap();
        assert_eq!(n, expected.len());
        assert_eq!(out, expected);
    }

    fn schi_with_extra_boxes() -> alloc::vec::Vec<u8> {
        let tenc = tenc_v1_with_constant_iv();
        let mut tenc_bytes = alloc::vec![0u8; tenc.serialized_len()];
        tenc.serialize_into(&mut tenc_bytes).unwrap();
        let mut body = tenc_bytes;
        body.extend_from_slice(&container_box(b"free", &[]));
        body.extend_from_slice(&container_box(b"zzzz", &[0x7E; 292]));
        // 0x0001_0010 bytes: the size field's first two bytes are 0 and 1, so
        // a read of the wrong size byte changes the parse.
        body.extend_from_slice(&container_box(b"big!", &[0x55; 65_544]));
        container_box(b"schi", &body)
    }

    /// A `schi` carrying `tenc` plus three vendor boxes keeps them all, sizes
    /// the box and round-trips. The 300-byte `zzzz` pins the third size byte,
    /// and the 65 552-byte `big!` pins the second.
    #[test]
    fn schi_preserves_extra_boxes() {
        let bytes = schi_with_extra_boxes();
        let schi = SchemeInformationBox::parse(&bytes).unwrap();
        assert!(schi.tenc.is_some(), "tenc still parsed");
        assert_eq!(schi.extra_boxes.len(), 3);
        assert_eq!(&schi.extra_boxes[0].box_type, b"free");
        assert!(schi.extra_boxes[0].data.is_empty());
        assert_eq!(&schi.extra_boxes[1].box_type, b"zzzz");
        assert_eq!(schi.extra_boxes[1].data.len(), 292);
        assert_eq!(&schi.extra_boxes[2].box_type, b"big!");
        assert_eq!(schi.extra_boxes[2].data.len(), 65_544);

        assert_eq!(schi.serialized_len(), bytes.len());
        let mut out = alloc::vec![0u8; schi.serialized_len()];
        let n = schi.serialize_into(&mut out).unwrap();
        assert_eq!(n, bytes.len());
        assert_eq!(out, bytes);
    }

    fn sinf_with_extra_boxes() -> alloc::vec::Vec<u8> {
        let mut body = container_box(b"frma", b"avc1");
        let schm = SchemeTypeBox {
            version: 0,
            flags: 0,
            scheme_type: *b"cenc",
            scheme_version: 0x0001_0000,
            scheme_uri: None,
            trailing: alloc::vec::Vec::new(),
        };
        let mut schm_bytes = alloc::vec![0u8; schm.serialized_len()];
        schm.serialize_into(&mut schm_bytes).unwrap();
        body.extend_from_slice(&schm_bytes);
        body.extend_from_slice(&schi_with_extra_boxes());
        body.extend_from_slice(&container_box(b"free", &[]));
        body.extend_from_slice(&container_box(b"zzzz", &[0x7E; 292]));
        body.extend_from_slice(&container_box(b"big!", &[0x55; 65_544]));
        container_box(b"sinf", &body)
    }

    /// A `sinf` with `frma`/`schm`/`schi` plus three vendor boxes keeps them
    /// all and round-trips byte-exactly.
    #[test]
    fn sinf_preserves_extra_boxes() {
        let bytes = sinf_with_extra_boxes();
        let sinf = ProtectionSchemeInfoBox::parse(&bytes).unwrap();
        assert_eq!(
            &sinf.original_format.as_ref().expect("frma").data_format,
            b"avc1"
        );
        assert_eq!(
            sinf.scheme_type.as_ref().map(|s| s.scheme_type),
            Some(*b"cenc")
        );
        assert!(sinf.scheme_info.is_some(), "schi still parsed");
        assert_eq!(sinf.extra_boxes.len(), 3);
        assert_eq!(&sinf.extra_boxes[1].box_type, b"zzzz");
        assert_eq!(sinf.extra_boxes[1].data.len(), 292);
        assert_eq!(&sinf.extra_boxes[2].box_type, b"big!");
        assert_eq!(sinf.extra_boxes[2].data.len(), 65_544);

        assert_eq!(sinf.serialized_len(), bytes.len());
        let mut out = alloc::vec![0u8; sinf.serialized_len()];
        let n = sinf.serialize_into(&mut out).unwrap();
        assert_eq!(n, bytes.len());
        assert_eq!(out, bytes);
    }

    /// A `sinf` whose only child is the 12-byte `frma` is valid: `schm` and
    /// `schi` are optional.
    #[test]
    fn sinf_with_only_a_frma_child_parses() {
        let bytes = container_box(b"sinf", &container_box(b"frma", b"avc1"));
        let sinf = ProtectionSchemeInfoBox::parse(&bytes).unwrap();
        assert_eq!(
            &sinf.original_format.as_ref().expect("frma").data_format,
            b"avc1"
        );
        assert!(sinf.scheme_type.is_none());
        assert!(sinf.scheme_info.is_none());
        assert!(sinf.extra_boxes.is_empty());
        assert_eq!(sinf.serialized_len(), bytes.len());
        let mut out = alloc::vec![0u8; sinf.serialized_len()];
        let n = sinf.serialize_into(&mut out).unwrap();
        assert_eq!(n, bytes.len());
        assert_eq!(out, bytes);
    }

    /// A `frma` declaring 12 bytes inside a `sinf` body of 8 is kept as
    /// trailing bytes, with no invented payload.
    #[test]
    fn sinf_with_a_short_body_keeps_the_bytes() {
        let mut body = 12u32.to_be_bytes().to_vec();
        body.extend_from_slice(b"frma");
        let bytes = container_box(b"sinf", &body);
        assert_eq!(bytes.len(), 16);
        let parsed = ProtectionSchemeInfoBox::parse(&bytes).unwrap();
        assert!(parsed.original_format.is_none() && parsed.extra_boxes.is_empty());
        assert_eq!(parsed.trailing(), &bytes[8..]);
    }

    /// A `schm` declaring 20 bytes but ending after 10 is kept as trailing
    /// bytes, not sliced past the end.
    #[test]
    fn sinf_with_a_truncated_schm_is_kept() {
        let mut body = container_box(b"frma", b"avc1");
        body.extend_from_slice(&20u32.to_be_bytes());
        body.extend_from_slice(b"schm");
        body.extend_from_slice(&[0, 0]);
        let bytes = container_box(b"sinf", &body);
        let parsed = ProtectionSchemeInfoBox::parse(&bytes).expect("sinf parses");
        assert_eq!(parsed.trailing(), &bytes[8 + 12..]);
    }

    /// A `schm` of exactly 12 bytes carries its FullBox fields but no
    /// `scheme_type`/`scheme_version`; the shortfall comes from the `schm`
    /// body reader, not the `sinf` container guard.
    #[test]
    fn sinf_with_a_four_byte_schm_body_reports_the_schm_shortfall() {
        let mut body = container_box(b"frma", b"avc1");
        body.extend_from_slice(&container_box(b"schm", &[0, 0, 0, 0]));
        let bytes = container_box(b"sinf", &body);
        let b = buffer_too_short(ProtectionSchemeInfoBox::parse(&bytes).unwrap_err());
        assert_eq!((b.need, b.have, b.what), (8, 0, "schm body"));
    }
    /// Amd 1 clause 6 states the constant IV on `Per_Sample_IV_Size == 0`
    /// alone, without the `isProtected` condition of `tenc`: an unprotected
    /// single-key entry that ends in a constant IV reads it, and one that
    /// ends at the KID still reads as before.
    #[test]
    fn single_key_seig_reads_a_constant_iv_the_published_text_states_for_an_unprotected_entry() {
        let mut with_iv = alloc::vec![0, 0, 0, 0];
        with_iv.extend_from_slice(&[0x31; 16]);
        with_iv.push(8);
        with_iv.extend_from_slice(&[0x77; 8]);
        let entry = SampleEncryptionGroupEntry::parse(&with_iv).expect("seig");
        assert_eq!(
            entry.single_key().and_then(SeigKey::constant_iv),
            Some(&[0x77; 8][..])
        );
        assert!(entry.trailing().is_empty());
        assert_eq!(entry.try_to_bytes().expect("write"), with_iv);

        let bare = &with_iv[..20];
        let entry = SampleEncryptionGroupEntry::parse(bare).expect("seig");
        assert_eq!(entry.single_key().and_then(SeigKey::constant_iv), None);
        assert_eq!(entry.try_to_bytes().expect("write"), bare);
    }

    /// Hand-built from Amd 1 7.2.2 (version 1): the subsample count is always
    /// present, whatever the FullBox flags say.
    #[test]
    fn multi_key_senc_entry_always_carries_its_subsample_count() {
        let keys = [SeigKey::new(4, [1; 16], None)];
        let mut bytes = alloc::vec![0, 1, 0, 1, 9, 9, 9, 9];
        bytes.extend_from_slice(&1u32.to_be_bytes());
        bytes.extend_from_slice(&[0, 1, 0, 5, 0, 0, 0, 7]);
        let (info, next) =
            MultiKeySampleInfo::parse_at(&bytes, 0, &keys, KeyIndexWidth::Wide).expect("parse");
        assert_eq!(next, bytes.len());
        assert_eq!(info.ivs[0].initialization_vector, [9, 9, 9, 9]);
        assert_eq!(
            info.subsamples,
            [KeyedSubSample {
                key_index: 1,
                bytes_of_clear_data: 5,
                bytes_of_protected_data: 7,
            }]
        );
    }

    fn narrow_body(samples: u32) -> Vec<u8> {
        let mut body = samples.to_be_bytes().to_vec();
        for _ in 0..samples {
            body.extend_from_slice(&[0, 2]);
            body.extend_from_slice(&[1]);
            body.extend_from_slice(&[7; 16]);
            body.extend_from_slice(&[2]);
            body.extend_from_slice(&[8; 8]);
            body.extend_from_slice(&1u32.to_be_bytes());
            body.extend_from_slice(&[0, 1, 0, 5, 0, 0, 0, 16]);
        }
        body
    }

    fn wide_body(samples: u32) -> Vec<u8> {
        let mut body = samples.to_be_bytes().to_vec();
        for _ in 0..samples {
            body.extend_from_slice(&[0, 2]);
            body.extend_from_slice(&[0, 1]);
            body.extend_from_slice(&[7; 16]);
            body.extend_from_slice(&[0, 2]);
            body.extend_from_slice(&[8; 8]);
            body.extend_from_slice(&1u32.to_be_bytes());
            body.extend_from_slice(&[0, 1, 0, 5, 0, 0, 0, 16]);
        }
        body
    }

    fn two_key_layouts(count: usize) -> Vec<SencLayout<'static>> {
        let keys: &'static [SeigKey] = alloc::boxed::Box::leak(two_keys().into_boxed_slice());
        alloc::vec![SencLayout::Multi(keys, KeyIndexWidth::Wide); count]
    }

    /// Amd 1 7.2.2 prints the key index before each IV as 8 bits; MPEG's
    /// conformance files carry 16. The box's own size says which.
    #[test]
    fn the_key_index_width_is_the_one_that_adds_up_to_the_box_size() {
        for (body, want) in [
            (wide_body(3), KeyIndexWidth::Wide),
            (narrow_body(3), KeyIndexWidth::Narrow),
        ] {
            let layouts = two_key_layouts(3);
            let aux = read_aux_entries(&body, SENC_FLAG_USE_SUBSAMPLE_ENCRYPTION, &layouts)
                .expect("read");
            assert!(aux.width_settled, "{want}");
            assert_eq!(aux.entries.len(), 3);
            let info = aux.entries[0].multi_key.as_ref().expect("keyed");
            assert_eq!(info.ivs[0].key_index, 1);
            assert_eq!(info.ivs[1].key_index, 2);
            assert_eq!(info.ivs[0].initialization_vector, [7; 16]);
            assert_eq!(info.ivs[1].initialization_vector, [8; 8]);
            let (width, settled) = detect_key_index_width(body.len(), |width| {
                let mut offset = SENC_SAMPLE_COUNT_LEN;
                for layout in two_key_layouts(3) {
                    let SencLayout::Multi(keys, _) = layout else {
                        unreachable!("two_key_layouts builds multi-key layouts only")
                    };
                    offset = MultiKeySampleInfo::parse_at(&body, offset, keys, width)?.1;
                }
                Ok(offset)
            })
            .expect("detect");
            assert_eq!((width, settled), (want, true));
        }
    }

    /// A box that fits neither width is read as 16-bit and reported.
    #[test]
    fn a_box_that_fits_neither_key_index_width_is_read_wide_and_reported() {
        let mut body = wide_body(2);
        body.push(0);
        let aux = read_aux_entries(
            &body,
            SENC_FLAG_USE_SUBSAMPLE_ENCRYPTION,
            &two_key_layouts(2),
        )
        .expect("read");
        assert!(!aux.width_settled);
        assert_eq!(aux.entries.len(), 2);
        assert_eq!(
            aux.entries[1].multi_key.as_ref().expect("keyed").ivs[0].key_index,
            1
        );
    }

    /// A key-less box never consults the key index width.
    #[test]
    fn a_box_without_multi_key_entries_needs_no_width() {
        let mut body = 1u32.to_be_bytes().to_vec();
        body.extend_from_slice(&[9; 8]);
        let aux = read_aux_entries(&body, 0, &[SencLayout::Single(8)]).expect("read");
        assert!(aux.width_settled);
    }

    /// A version 1 `senc` is written with its version and the keyed entries.
    #[test]
    fn keyed_senc_writes_version_one() {
        let info = MultiKeySampleInfo {
            ivs: alloc::vec![KeyIv {
                key_index: 1,
                initialization_vector: alloc::vec![9; 4],
            }],
            subsamples: Vec::new(),
            index_width: KeyIndexWidth::Wide,
            width_guessed: false,
        };
        let senc =
            KeyedSampleEncryptionBox::new(SENC_FLAG_USE_SUBSAMPLE_ENCRYPTION, alloc::vec![info]);
        let bytes = senc.try_to_bytes().expect("write");
        assert_eq!(&bytes[4..8], b"senc");
        assert_eq!(bytes[8], SENC_VERSION_MULTI_KEY);
        assert_eq!(&bytes[9..12], [0, 0, 2]);
        assert_eq!(&bytes[12..16], 1u32.to_be_bytes());
        assert_eq!(&bytes[16..], [0, 1, 0, 1, 9, 9, 9, 9, 0, 0, 0, 0]);
    }
}

#[cfg(test)]
mod sinf_tests {
    use super::*;
    use alloc::vec;
    use broadcast_core::{Parse, Serialize};

    fn child(box_type: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = ((body.len() + BOX_HEADER_MIN_SIZE) as u32)
            .to_be_bytes()
            .to_vec();
        out.extend_from_slice(box_type);
        out.extend_from_slice(body);
        out
    }

    fn sinf(children: &[Vec<u8>], trailing: &[u8]) -> Vec<u8> {
        let mut body = Vec::new();
        for item in children {
            body.extend_from_slice(item);
        }
        body.extend_from_slice(trailing);
        child(b"sinf", &body)
    }

    fn round_trip(bytes: &[u8]) -> Vec<u8> {
        let parsed = ProtectionSchemeInfoBox::parse(bytes).unwrap();
        let mut out = vec![0u8; parsed.serialized_len()];
        let n = parsed.serialize_into(&mut out).unwrap();
        out.truncate(n);
        out
    }

    fn frma() -> Vec<u8> {
        child(b"frma", b"cenc")
    }

    fn schm() -> Vec<u8> {
        let mut body = vec![0, 0, 0, 0];
        body.extend_from_slice(b"cenc");
        body.extend_from_slice(&1u32.to_be_bytes());
        child(b"schm", &body)
    }

    #[test]
    fn sinf_keeps_the_wire_order_of_its_typed_children() {
        let bytes = sinf(&[schm(), frma(), child(b"schi", &[])], &[]);
        assert_eq!(round_trip(&bytes), bytes);
    }

    #[test]
    fn sinf_keeps_a_repeated_schm() {
        let bytes = sinf(&[frma(), schm(), schm()], &[]);
        assert_eq!(round_trip(&bytes), bytes);
    }

    #[test]
    fn sinf_keeps_bytes_after_its_last_child() {
        let bytes = sinf(&[frma()], &[0, 0, 0, 0]);
        assert_eq!(round_trip(&bytes), bytes);
    }
}
