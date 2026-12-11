use super::*;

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

    pub(super) fn parse_from(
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

    pub(super) fn serialized_len(&self) -> usize {
        1 + crate::box_types::KEY_ID_LEN + self.constant_iv.as_ref().map_or(0, |iv| 1 + iv.len())
    }

    pub(super) fn write_to(&self, buf: &mut [u8], mut c: usize) -> Result<usize> {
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
pub(super) const SEIG_MULTI_KEY_FLAG: u8 = 0x80;
/// Offset of the crypt/skip byte in a `seig` entry.
pub(super) const SEIG_PATTERN_OFFSET: usize = 1;
/// Offset of `isProtected` in a `seig` entry.
pub(super) const SEIG_IS_PROTECTED_OFFSET: usize = 2;
/// Offset of the first key of a single-key entry, which starts with its
/// `Per_Sample_IV_Size`.
pub(super) const SEIG_IV_SIZE_OFFSET: usize = 3;
/// Offset of the 16-bit key count of a multi-key entry.
pub(super) const SEIG_KEY_COUNT_OFFSET: usize = 3;
/// Offset of the first key of a multi-key entry.
pub(super) const SEIG_MULTI_KEYS_START: usize = 5;

// ---------------------------------------------------------------------------
