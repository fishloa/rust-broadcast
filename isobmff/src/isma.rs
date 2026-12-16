//! The ISMACryp scheme information boxes — ISMA Encryption and
//! Authentication Specification 1.1, section 9.2.
//!
//! The `iKMS` key management system box and the `iSFM` sample format box
//! (9.2.2) and the optional `iSLT` salt box, children of the `schi` of a track
//! protected under the `iAEC` scheme (9.2.1).
//!
//! Source: `private/specs-verified/isma/isobmff/isma-ea-v1.1-boxes.md`. Every
//! reserved bit, unterminated string and trailing byte is carried as read.

use alloc::vec::Vec;

use broadcast_core::bits::{BitReader, BitWriter};
use broadcast_core::len::need_out;
use broadcast_core::wire::Reader;
use broadcast_core::{Parse, Serialize};

use crate::box_support::{full_box_body, put, take_c_string_terminated};
use crate::box_types::{
    BOX_TYPE_SIZE, BoxHeaderForm, FULLBOX_EXTRA_SIZE, box_len_for_form, header_form, parse_box,
    write_box_header_in_form, write_full_box_header_in_form,
};
use crate::error::{Error, Result};

/// `iKMS`, the ISMACryp key management system box (9.2.2).
pub const IKMS: [u8; BOX_TYPE_SIZE] = *b"iKMS";
/// `iSFM`, the ISMACryp sample format box (9.2.2).
pub const ISFM: [u8; BOX_TYPE_SIZE] = *b"iSFM";
/// `iSLT`, the ISMACryp salt box (9.2.2).
pub const ISLT: [u8; BOX_TYPE_SIZE] = *b"iSLT";
/// `iAEC`, the ISMACryp AES-CTR-128 scheme type (9.2.1).
pub const IAEC: [u8; BOX_TYPE_SIZE] = *b"iAEC";
/// The `iAEC` scheme_version (9.2.1).
pub const IAEC_SCHEME_VERSION: u32 = 1;
/// The `iKMS` version with only `KMS_URI`.
pub const KMS_VERSION_URI: u8 = 0;
/// The `iKMS` version with `KMS_ID` and `KMS_version` before the URI.
pub const KMS_VERSION_EXTENDED: u8 = 1;

const U32_LEN: usize = core::mem::size_of::<u32>();
const U64_LEN: usize = core::mem::size_of::<u64>();
const U8_LEN: usize = 1;
/// `selective_encryption` and its seven reserved bits.
const SELECTIVE_RESERVED_BITS: u32 = 7;
/// `selective_encryption`/reserved, `key_indicator_length` and `IV_length`.
const SAMPLE_FORMAT_LEN: usize = U8_LEN + U8_LEN + U8_LEN;

/// `iKMS`, the key management system box (9.2.2): where the keys come from.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct KmsBox {
    version: u8,
    flags: u32,
    kms_id: Option<(u32, u32)>,
    kms_uri: Vec<u8>,
    terminated: bool,
    trailing: Vec<u8>,
    header_form: BoxHeaderForm,
}

impl KmsBox {
    /// Build a version-0 box naming `kms_uri`.
    #[must_use]
    pub fn new(kms_uri: &[u8]) -> Self {
        Self {
            version: KMS_VERSION_URI,
            flags: 0,
            kms_id: None,
            kms_uri: kms_uri.to_vec(),
            terminated: true,
            trailing: Vec::new(),
            header_form: BoxHeaderForm::Compact,
        }
    }

    /// Make it a version-1 box with `KMS_ID` and `KMS_version`.
    #[must_use]
    pub fn with_kms_id(mut self, kms_id: u32, kms_version: u32) -> Self {
        self.version = KMS_VERSION_EXTENDED;
        self.kms_id = Some((kms_id, kms_version));
        self
    }

    /// The FullBox version (0 or 1).
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// The FullBox flags.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// `KMS_ID`, the four-CC of the KMS (version 1).
    #[must_use]
    pub fn kms_id(&self) -> Option<u32> {
        self.kms_id.map(|(id, _)| id)
    }

    /// `KMS_version` (version 1).
    #[must_use]
    pub fn kms_version(&self) -> Option<u32> {
        self.kms_id.map(|(_, version)| version)
    }

    /// `KMS_URI`, without its terminator.
    #[must_use]
    pub fn kms_uri(&self) -> &[u8] {
        &self.kms_uri
    }

    /// Whether the wire ended the URI with a NUL.
    #[must_use]
    pub const fn terminated(&self) -> bool {
        self.terminated
    }

    /// Bytes after the URI, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    fn payload_len(&self) -> usize {
        FULLBOX_EXTRA_SIZE
            + self.kms_id.map_or(0, |_| U32_LEN + U32_LEN)
            + self.kms_uri.len()
            + usize::from(self.terminated)
            + self.trailing.len()
    }

    /// The encoded `size` form this box was read with.
    #[must_use]
    pub const fn header_form(&self) -> BoxHeaderForm {
        self.header_form
    }
}

impl<'a> Parse<'a> for KmsBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "iKMS";
        let (version, flags, body) = full_box_body(bytes, &IKMS, what)?;
        let mut cursor = Reader::new(body);
        let kms_id = match version {
            KMS_VERSION_URI => None,
            KMS_VERSION_EXTENDED => {
                let fields = cursor.bytes(U32_LEN + U32_LEN, what)?;
                Some((
                    Reader::at(fields, 0).u32("u32 field")?,
                    Reader::at(fields, U32_LEN).u32("u32 field")?,
                ))
            }
            _ => return Err(Error::InvalidInput("iKMS version")),
        };
        let (kms_uri, terminated) = take_c_string_terminated(&mut cursor, what)?;
        Ok(Self {
            version,
            flags,
            kms_id,
            kms_uri,
            terminated,
            trailing: cursor.rest().to_vec(),
            header_form: header_form(bytes)?,
        })
    }
}

impl Serialize for KmsBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len_for_form(self.payload_len(), self.header_form)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        if (self.version == KMS_VERSION_EXTENDED) != self.kms_id.is_some() {
            return Err(Error::InvalidInput("iKMS version and KMS_ID disagree"));
        }
        let payload_len = self.payload_len();
        let need = box_len_for_form(payload_len, self.header_form);
        need_out(buf, need, "KmsBox")?;
        let mut cursor = write_full_box_header_in_form(
            buf,
            &IKMS,
            payload_len,
            self.version,
            self.flags,
            self.header_form,
        )?;
        if let Some((id, version)) = self.kms_id {
            put(buf, &mut cursor, &id.to_be_bytes());
            put(buf, &mut cursor, &version.to_be_bytes());
        }
        put(buf, &mut cursor, &self.kms_uri);
        if self.terminated {
            put(buf, &mut cursor, &[0]);
        }
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

/// `iSFM`, the sample format box (9.2.2): the shape of the header each
/// encrypted sample starts with.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SampleFormatBox {
    version: u8,
    flags: u32,
    selective_encryption: bool,
    reserved: u8,
    key_indicator_length: u8,
    iv_length: u8,
    trailing: Vec<u8>,
    header_form: BoxHeaderForm,
}

impl SampleFormatBox {
    /// Build one.
    #[must_use]
    pub const fn new(selective_encryption: bool, key_indicator_length: u8, iv_length: u8) -> Self {
        Self {
            version: 0,
            flags: 0,
            selective_encryption,
            reserved: 0,
            key_indicator_length,
            iv_length,
            trailing: Vec::new(),
            header_form: BoxHeaderForm::Compact,
        }
    }

    /// The FullBox version.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// The FullBox flags.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// `selective_encryption`: each sample says whether it is encrypted.
    #[must_use]
    pub const fn selective_encryption(&self) -> bool {
        self.selective_encryption
    }

    /// The seven reserved bits, as read.
    #[must_use]
    pub const fn reserved(&self) -> u8 {
        self.reserved
    }

    /// `key_indicator_length` in bytes.
    #[must_use]
    pub const fn key_indicator_length(&self) -> u8 {
        self.key_indicator_length
    }

    /// `IV_length` in bytes.
    #[must_use]
    pub const fn iv_length(&self) -> u8 {
        self.iv_length
    }

    /// Bytes after `IV_length`, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    fn payload_len(&self) -> usize {
        FULLBOX_EXTRA_SIZE + SAMPLE_FORMAT_LEN + self.trailing.len()
    }

    /// The encoded `size` form this box was read with.
    #[must_use]
    pub const fn header_form(&self) -> BoxHeaderForm {
        self.header_form
    }
}

impl<'a> Parse<'a> for SampleFormatBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "iSFM";
        let (version, flags, body) = full_box_body(bytes, &ISFM, what)?;
        let mut r = Reader::at(body, 0usize);
        let fields = r.bytes(SAMPLE_FORMAT_LEN, what)?;
        let mut bits = BitReader::new(fields);
        let selective_encryption = bits
            .read_bool("selective_encryption")
            .map_err(|_| Error::InvalidInput(what))?;
        let reserved = bits
            .read_bits(SELECTIVE_RESERVED_BITS, "reserved")
            .ok()
            .and_then(|v| u8::try_from(v).ok())
            .ok_or(Error::InvalidInput(what))?;
        Ok(Self {
            version,
            flags,
            selective_encryption,
            reserved,
            key_indicator_length: fields[U8_LEN],
            iv_length: fields[U8_LEN + U8_LEN],
            trailing: body[r.position()..].to_vec(),
            header_form: header_form(bytes)?,
        })
    }
}

impl Serialize for SampleFormatBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len_for_form(self.payload_len(), self.header_form)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let payload_len = self.payload_len();
        let need = box_len_for_form(payload_len, self.header_form);
        need_out(buf, need, "SampleFormatBox")?;
        let mut cursor = write_full_box_header_in_form(
            buf,
            &ISFM,
            payload_len,
            self.version,
            self.flags,
            self.header_form,
        )?;
        let mut first = [0u8; U8_LEN];
        let mut bits = BitWriter::new(&mut first);
        bits.write_bool(self.selective_encryption, "selective_encryption")
            .and_then(|()| {
                bits.write_bits(
                    u64::from(self.reserved),
                    SELECTIVE_RESERVED_BITS,
                    "reserved",
                )
            })
            .map_err(|_| Error::InvalidInput("iSFM reserved"))?;
        put(buf, &mut cursor, &first);
        put(
            buf,
            &mut cursor,
            &[self.key_indicator_length, self.iv_length],
        );
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

/// `iSLT`, the salt box (9.2.2): the salt of the media encryption.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SaltBox {
    salt: u64,
    trailing: Vec<u8>,
    header_form: BoxHeaderForm,
}

impl SaltBox {
    /// Build one.
    #[must_use]
    pub const fn new(salt: u64) -> Self {
        Self {
            salt,
            trailing: Vec::new(),
            header_form: BoxHeaderForm::Compact,
        }
    }

    /// `salt`.
    #[must_use]
    pub const fn salt(&self) -> u64 {
        self.salt
    }

    /// Bytes after `salt`, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    fn payload_len(&self) -> usize {
        U64_LEN + self.trailing.len()
    }

    /// The encoded `size` form this box was read with.
    #[must_use]
    pub const fn header_form(&self) -> BoxHeaderForm {
        self.header_form
    }
}

impl<'a> Parse<'a> for SaltBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "iSLT";
        let item = parse_box(bytes)?.0;
        if item.four_cc() != ISLT {
            return Err(Error::InvalidInput(what));
        }
        let mut r = Reader::at(item.body, 0usize);
        let salt = Reader::at(r.bytes(U64_LEN, what)?, 0).u64("u64 field")?;
        Ok(Self {
            salt,
            trailing: item.body[r.position()..].to_vec(),
            header_form: header_form(bytes)?,
        })
    }
}

impl Serialize for SaltBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len_for_form(self.payload_len(), self.header_form)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let payload_len = self.payload_len();
        let need = box_len_for_form(payload_len, self.header_form);
        need_out(buf, need, "SaltBox")?;
        let mut cursor = write_box_header_in_form(buf, &ISLT, need, self.header_form)?;
        put(buf, &mut cursor, &self.salt.to_be_bytes());
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes_of<T: Serialize<Error = Error>>(value: &T) -> Vec<u8> {
        let mut out = alloc::vec![0u8; value.serialized_len()];
        let n = value.serialize_into(&mut out).unwrap();
        assert_eq!(n, out.len());
        out
    }

    fn rewrap<T: Serialize<Error = Error>>(
        fourcc: [u8; 4],
        value: &T,
        form: BoxHeaderForm,
    ) -> Vec<u8> {
        let compact = bytes_of(value);
        let header_len = if form == BoxHeaderForm::Largesize {
            16
        } else {
            8
        };
        let total = header_len + compact.len() - 8;
        let mut out = alloc::vec::Vec::with_capacity(total);
        match form {
            BoxHeaderForm::Compact => out.extend_from_slice(&(total as u32).to_be_bytes()),
            BoxHeaderForm::Largesize => out.extend_from_slice(&1u32.to_be_bytes()),
            BoxHeaderForm::ToEnd => out.extend_from_slice(&0u32.to_be_bytes()),
        }
        out.extend_from_slice(&fourcc);
        if form == BoxHeaderForm::Largesize {
            out.extend_from_slice(&(total as u64).to_be_bytes());
        }
        out.extend_from_slice(&compact[8..]);
        out
    }

    #[test]
    fn kms_box_preserves_largesize_and_size_zero() {
        let built = KmsBox::new(b"uri");
        for form in [BoxHeaderForm::Largesize, BoxHeaderForm::ToEnd] {
            let bytes = rewrap(*b"iKMS", &built, form);
            let read = KmsBox::parse(&bytes).unwrap();
            assert_eq!(read.header_form(), form);
            assert_eq!(bytes_of(&read), bytes, "{form:?} iKMS form survives");
        }
    }

    #[test]
    fn sample_format_preserves_largesize_and_size_zero() {
        let built = SampleFormatBox::new(true, 4, 8);
        for form in [BoxHeaderForm::Largesize, BoxHeaderForm::ToEnd] {
            let bytes = rewrap(*b"iSFM", &built, form);
            let read = SampleFormatBox::parse(&bytes).unwrap();
            assert_eq!(read.header_form(), form);
            assert_eq!(bytes_of(&read), bytes, "{form:?} iSFM form survives");
        }
    }

    #[test]
    fn salt_box_honours_forced_largesize_seam() {
        let _guard = crate::box_types::ForceLargesize::on();
        let built = SaltBox::new(7);
        let bytes = bytes_of(&built);
        assert_eq!(&bytes[..4], &1u32.to_be_bytes());
        assert_eq!(bytes.len(), 24);
        let read = SaltBox::parse(&bytes).unwrap();
        assert_eq!(read.header_form(), BoxHeaderForm::Largesize);
        assert_eq!(bytes_of(&read), bytes);
    }

    #[test]
    fn salt_box_preserves_largesize_and_size_zero() {
        let built = SaltBox::new(0x0102_0304_0506_0708);
        for form in [BoxHeaderForm::Largesize, BoxHeaderForm::ToEnd] {
            let bytes = rewrap(*b"iSLT", &built, form);
            let read = SaltBox::parse(&bytes).unwrap();
            assert_eq!(read.header_form(), form);
            assert_eq!(bytes_of(&read), bytes, "{form:?} iSLT form survives");
        }
    }

    /// Constructed from ISMA E&A 1.1 9.2.2: no installed tool writes `iSLT`.
    #[test]
    fn salt_box_reads_its_64_bit_salt() {
        let bytes = bytes_of(&SaltBox::new(0x0102_0304_0506_0708));
        assert_eq!(
            bytes,
            [0, 0, 0, 16, b'i', b'S', b'L', b'T', 1, 2, 3, 4, 5, 6, 7, 8]
        );
        assert_eq!(
            SaltBox::parse(&bytes).unwrap().salt(),
            0x0102_0304_0506_0708
        );
    }

    /// Constructed from 9.2.2: GPAC writes only version 0.
    #[test]
    fn version_1_kms_carries_id_and_version() {
        let built = KmsBox::new(b"https://kms.example/").with_kms_id(0x6B6D_7331, 2);
        let bytes = bytes_of(&built);
        let read = KmsBox::parse(&bytes).unwrap();
        assert_eq!(read, built);
        assert_eq!(read.kms_id(), Some(0x6B6D_7331));
        assert_eq!(read.kms_version(), Some(2));
    }

    #[test]
    fn sample_format_keeps_its_reserved_bits() {
        let mut built = SampleFormatBox::new(true, 4, 8);
        built.reserved = 0x55;
        let bytes = bytes_of(&built);
        assert_eq!(bytes[12], 0x80 | 0x55);
        assert_eq!(SampleFormatBox::parse(&bytes).unwrap(), built);
    }
}
