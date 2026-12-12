use super::*;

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
        let (version, flags) = super::fullbox_version_flags(&bytes[FULLBOX_VERSION_OFFSET..]);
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
