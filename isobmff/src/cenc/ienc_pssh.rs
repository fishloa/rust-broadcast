use super::*;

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
pub(super) const IENC_HEAD_LEN: usize = 2;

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
pub(super) fn fullbox_header<'a>(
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
pub(super) const SAIZ_VERSION_MAX: u8 = 2;

pub(super) fn saiz_size_width(version: u8) -> Result<usize> {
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

pub(super) fn read_be(bytes: &[u8]) -> u32 {
    bytes
        .iter()
        .fold(0u32, |acc, b| (acc << u8::BITS) | u32::from(*b))
}

pub(super) fn write_be(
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
