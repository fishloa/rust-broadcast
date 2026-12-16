//! The Adobe F4V protection and HTTP Dynamic Streaming boxes — Adobe Flash
//! Video File Format Specification 10.1, sections 2.8.8.8 and 2.11.
//!
//! The Adobe DRM key management system box `adkm` and its descendants `ahdr`,
//! `aprm`, `aeib`, `akey`, `flxs` and `adaf` (2.8.8.8.1-2.8.8.8.7), children of
//! the `schi` of a track protected under the `adkm` scheme; and the HTTP
//! streaming boxes: the bootstrap info box `abst` (2.11.2) with its segment
//! and fragment run tables `asrt` and `afrt` (2.11.2.1, 2.11.2.2), and the
//! fragment random access box `afra` (2.11.1).
//!
//! Source: `private/specs-verified/adobe/isobmff/f4v-v10-1-hds-drm-boxes.md`.
//! `AdobeSignatureBox`, `APSParamsBox` and `FMRMSv2ParamsBox` are not described
//! there and stay opaque children. Every reserved bit, unterminated string and
//! trailing byte is carried as read, so a rewritten box is byte-identical.
//!
//! GPAC 26.07 (`MP4Box -crypt` with an `ADOBE` DRM file) writes the `adaf`
//! first byte as `0x10` and its dump reports `SelectiveEncryption="1"`; the
//! F4V table puts `SelectiveEncryption` in the top bit of that byte, so this
//! crate reads `0x10` as selective encryption off with reserved bits `0x10`,
//! and the byte round-trips either way.

use alloc::vec::Vec;

use broadcast_core::bits::{BitReader, BitWriter};
use broadcast_core::len::{fit_u8, fit_u16, fit_u32, need_out};
use broadcast_core::wire::Reader;
use broadcast_core::{Parse, Serialize};

use crate::box_support::{
    OpaqueBox, capture_children, full_box_body, put, take_c_string_terminated, typed_child,
};
use crate::box_types::{
    BOX_TYPE_SIZE, BoxHeaderForm, FULLBOX_EXTRA_SIZE, box_len_for_form, header_form, parse_box,
    write_box_header_in_form, write_full_box_header_in_form,
};
use crate::error::{Error, Result};

/// `adkm`, the Adobe DRM key management system box (2.8.8.8.1); also the
/// scheme type of a track it protects.
pub const ADKM: [u8; BOX_TYPE_SIZE] = *b"adkm";
/// `ahdr`, the Adobe DRM header box (2.8.8.8.2).
pub const AHDR: [u8; BOX_TYPE_SIZE] = *b"ahdr";
/// `aprm`, the standard encryption params box (2.8.8.8.3).
pub const APRM: [u8; BOX_TYPE_SIZE] = *b"aprm";
/// `aeib`, the encryption information box (2.8.8.8.4).
pub const AEIB: [u8; BOX_TYPE_SIZE] = *b"aeib";
/// `akey`, the key information box (2.8.8.8.5).
pub const AKEY: [u8; BOX_TYPE_SIZE] = *b"akey";
/// `flxs`, the Flash Access params box (2.8.8.8.6).
pub const FLXS: [u8; BOX_TYPE_SIZE] = *b"flxs";
/// `adaf`, the Adobe DRM access unit format box (2.8.8.8.7).
pub const ADAF: [u8; BOX_TYPE_SIZE] = *b"adaf";
/// `abst`, the bootstrap info box (2.11.2).
pub const ABST: [u8; BOX_TYPE_SIZE] = *b"abst";
/// `asrt`, the segment run table box (2.11.2.1).
pub const ASRT: [u8; BOX_TYPE_SIZE] = *b"asrt";
/// `afrt`, the fragment run table box (2.11.2.2).
pub const AFRT: [u8; BOX_TYPE_SIZE] = *b"afrt";
/// `afra`, the fragment random access box (2.11.1).
pub const AFRA: [u8; BOX_TYPE_SIZE] = *b"afra";

/// The `ahdr` version of FMRMS 1.x content (2.8.8.8.2).
pub const AHDR_VERSION_FMRMS: u8 = 1;
/// The `ahdr` version of Flash Access 2.0 content (2.8.8.8.2).
pub const AHDR_VERSION_FLASH_ACCESS: u8 = 2;
/// The version `adkm`, `aprm`, `aeib` and `akey` carry (2.8.8.8).
pub const DRM_BOX_VERSION: u8 = 1;
/// The run-table flag marking an update to an earlier table (2.11.2.1,
/// 2.11.2.2).
pub const RUN_TABLE_UPDATE: u32 = 1;

const U8_LEN: usize = 1;
const U16_LEN: usize = core::mem::size_of::<u16>();
const U32_LEN: usize = core::mem::size_of::<u32>();
const U64_LEN: usize = core::mem::size_of::<u64>();
/// `SelectiveEncryption` and its seven reserved bits.
const ADAF_RESERVED_BITS: u32 = 7;
/// `adaf`: the flag byte, the reserved byte and `IVLength`.
const ADAF_FIELDS_LEN: usize = U8_LEN + U8_LEN + U8_LEN;
const PROFILE_BITS: u32 = 2;
const ABST_RESERVED_BITS: u32 = 4;
const AFRA_RESERVED_BITS: u32 = 5;
/// `FirstSegment` and `FragmentsPerSegment`.
const SEGMENT_RUN_ENTRY_LEN: usize = U32_LEN + U32_LEN;
/// `FirstFragment`, `FirstFragmentTimestamp` and `FragmentDuration`.
const FRAGMENT_RUN_ENTRY_MIN_LEN: usize = U32_LEN + U64_LEN + U32_LEN;
const BODY_LEN_SEGMENT_RUN_TABLE: usize = FULLBOX_EXTRA_SIZE + U8_LEN + U32_LEN;
const BODY_LEN_FRAGMENT_RUN_TABLE: usize = FULLBOX_EXTRA_SIZE + U32_LEN + U8_LEN + U32_LEN;
const BODY_LEN_BOOTSTRAP: usize = FULLBOX_EXTRA_SIZE
    + U32_LEN
    + U8_LEN
    + U32_LEN
    + U64_LEN
    + U64_LEN
    + U8_LEN
    + U8_LEN
    + U8_LEN
    + U8_LEN;
const PROFILE_NAMED_ACCESS: u8 = 0;
const PROFILE_RANGE_ACCESS: u8 = 1;
const DISCONTINUITY_END: u8 = 0;
const DISCONTINUITY_FRAGMENT_NUMBERING: u8 = 1;
const DISCONTINUITY_TIMESTAMPS: u8 = 2;
const DISCONTINUITY_BOTH: u8 = 3;

fn bit_error(what: &'static str) -> impl FnOnce(broadcast_core::bits::BitError) -> Error {
    move |_| Error::InvalidInput(what)
}

fn narrow_u8(value: u64, what: &'static str) -> Result<u8> {
    u8::try_from(value).map_err(|_| Error::InvalidInput(what))
}

/// A `STRING`: UTF-8 bytes and whether a NUL ended them on the wire.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct AdobeString {
    value: Vec<u8>,
    terminated: bool,
}

impl AdobeString {
    /// A NUL-terminated string.
    #[must_use]
    pub fn new(value: &[u8]) -> Self {
        Self {
            value: value.to_vec(),
            terminated: true,
        }
    }

    /// The string's bytes, without the terminator.
    #[must_use]
    pub fn value(&self) -> &[u8] {
        &self.value
    }

    /// Whether the wire ended the string with a NUL.
    #[must_use]
    pub const fn terminated(&self) -> bool {
        self.terminated
    }

    fn read(cursor: &mut Reader<'_>, what: &'static str) -> Result<Self> {
        let (value, terminated) = take_c_string_terminated(cursor, what)?;
        Ok(Self { value, terminated })
    }

    fn len(&self) -> usize {
        self.value.len() + usize::from(self.terminated)
    }

    fn write(&self, buf: &mut [u8], cursor: &mut usize) {
        put(buf, cursor, &self.value);
        if self.terminated {
            put(buf, cursor, &[0]);
        }
    }
}

fn read_strings(
    cursor: &mut Reader<'_>,
    count: usize,
    what: &'static str,
) -> Result<Vec<AdobeString>> {
    (0..count)
        .map(|_| AdobeString::read(cursor, what))
        .collect()
}

fn strings_len(strings: &[AdobeString]) -> usize {
    strings.iter().map(AdobeString::len).sum()
}

fn write_counted_strings(
    buf: &mut [u8],
    cursor: &mut usize,
    strings: &[AdobeString],
    what: &'static str,
) -> Result<()> {
    put(buf, cursor, &[fit_u8(strings.len(), what)?]);
    for string in strings {
        string.write(buf, cursor);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Adobe DRM — 2.8.8.8
// ---------------------------------------------------------------------------

/// One child of an Adobe DRM container box (`adkm`, `ahdr`, `aprm`, `akey`).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum AdobeDrmChild {
    /// `ahdr`.
    Header(AdobeDrmHeaderBox),
    /// `aprm`.
    StdEncryptionParams(StdEncryptionParamsBox),
    /// `aeib`.
    EncryptionInfo(EncryptionInfoBox),
    /// `akey`.
    KeyInfo(KeyInfoBox),
    /// `flxs`.
    FlashAccessParams(FlashAccessParamsBox),
    /// `adaf`.
    AuFormat(AuFormatBox),
    /// Any other box (`AdobeSignatureBox`, `APSParamsBox`, ...), kept as read.
    Other(OpaqueBox),
}

impl AdobeDrmChild {
    /// The box type as text.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Header(_) => "ahdr",
            Self::StdEncryptionParams(_) => "aprm",
            Self::EncryptionInfo(_) => "aeib",
            Self::KeyInfo(_) => "akey",
            Self::FlashAccessParams(_) => "flxs",
            Self::AuFormat(_) => "adaf",
            Self::Other(_) => "other",
        }
    }

    fn from_opaque(child: OpaqueBox) -> Self {
        let typed = match child.box_type {
            AHDR => typed_child(&child).map(Self::Header),
            APRM => typed_child(&child).map(Self::StdEncryptionParams),
            AEIB => typed_child(&child).map(Self::EncryptionInfo),
            AKEY => typed_child(&child).map(Self::KeyInfo),
            FLXS => typed_child(&child).map(Self::FlashAccessParams),
            ADAF => typed_child(&child).map(Self::AuFormat),
            _ => None,
        };
        typed.unwrap_or(Self::Other(child))
    }
}

broadcast_core::impl_spec_display!(AdobeDrmChild);

impl Serialize for AdobeDrmChild {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        match self {
            Self::Header(b) => b.serialized_len(),
            Self::StdEncryptionParams(b) => b.serialized_len(),
            Self::EncryptionInfo(b) => b.serialized_len(),
            Self::KeyInfo(b) => b.serialized_len(),
            Self::FlashAccessParams(b) => b.serialized_len(),
            Self::AuFormat(b) => b.serialized_len(),
            Self::Other(b) => b.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::Header(b) => b.serialize_into(buf),
            Self::StdEncryptionParams(b) => b.serialize_into(buf),
            Self::EncryptionInfo(b) => b.serialize_into(buf),
            Self::KeyInfo(b) => b.serialize_into(buf),
            Self::FlashAccessParams(b) => b.serialize_into(buf),
            Self::AuFormat(b) => b.serialize_into(buf),
            Self::Other(b) => b.serialize_into(buf),
        }
    }
}

macro_rules! drm_container {
    ($(#[$doc:meta])* $name:ident, $fourcc:ident, $what:literal, $version:expr) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq)]
        #[cfg_attr(feature = "serde", derive(serde::Serialize))]
        #[non_exhaustive]
        pub struct $name {
            version: u8,
            flags: u32,
            children: Vec<AdobeDrmChild>,
            trailing: Vec<u8>,
            header_form: BoxHeaderForm,
        }

        impl $name {
            /// Build one from its children, in wire order.
            #[must_use]
            pub fn new(children: Vec<AdobeDrmChild>) -> Self {
                Self {
                    version: $version,
                    flags: 0,
                    children,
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

            /// The children, in wire order.
            #[must_use]
            pub fn children(&self) -> &[AdobeDrmChild] {
                &self.children
            }

            /// Bytes after the children that are not a complete box.
            #[must_use]
            pub fn trailing(&self) -> &[u8] {
                &self.trailing
            }

            fn payload_len(&self) -> usize {
                FULLBOX_EXTRA_SIZE
                    + self.children.iter().map(Serialize::serialized_len).sum::<usize>()
                    + self.trailing.len()
            }

            /// The encoded `size` form this box was read with.
            #[must_use]
            pub const fn header_form(&self) -> BoxHeaderForm {
                self.header_form
            }
        }

        impl<'a> Parse<'a> for $name {
            type Error = Error;

            fn parse(bytes: &'a [u8]) -> Result<Self> {
                let (version, flags, body) = full_box_body(bytes, &$fourcc, $what)?;
                let (boxes, trailing) = capture_children(body).into_parts();
                Ok(Self {
                    version,
                    flags,
                    children: boxes.into_iter().map(AdobeDrmChild::from_opaque).collect(),
                    trailing,
                    header_form: header_form(bytes)?,
                })
            }
        }

        impl Serialize for $name {
            type Error = Error;

            fn serialized_len(&self) -> usize {
                box_len_for_form(self.payload_len(), self.header_form)
            }

            fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
                let payload_len = self.payload_len();
                let need = box_len_for_form(payload_len, self.header_form);
                need_out(buf, need, stringify!($name))?;
                let mut cursor = write_full_box_header_in_form(
                    buf,
                    &$fourcc,
                    payload_len,
                    self.version,
                    self.flags,
                    self.header_form,
                )?;
                for child in &self.children {
                    cursor += child.serialize_into(&mut buf[cursor..])?;
                }
                put(buf, &mut cursor, &self.trailing);
                Ok(cursor)
            }
        }
    };
}

drm_container!(
    /// `adkm`, the Adobe DRM key management system box (2.8.8.8.1): the
    /// header and the access unit format of a protected track.
    AdobeKmsBox,
    ADKM,
    "adkm",
    DRM_BOX_VERSION
);
drm_container!(
    /// `ahdr`, the Adobe DRM header box (2.8.8.8.2): the encryption format
    /// version and its standard encryption params (and, in version 1, the
    /// undescribed signature box).
    AdobeDrmHeaderBox,
    AHDR,
    "ahdr",
    AHDR_VERSION_FLASH_ACCESS
);
drm_container!(
    /// `aprm`, the standard encryption params box (2.8.8.8.3): the
    /// encryption information and the key information.
    StdEncryptionParamsBox,
    APRM,
    "aprm",
    DRM_BOX_VERSION
);
drm_container!(
    /// `akey`, the key information box (2.8.8.8.5): the Flash Access params
    /// (or, for version 1 headers, the undescribed `APSParamsBox`).
    KeyInfoBox,
    AKEY,
    "akey",
    DRM_BOX_VERSION
);

fn find_child<T>(
    children: &[AdobeDrmChild],
    pick: impl Fn(&AdobeDrmChild) -> Option<&T>,
) -> Option<&T> {
    children.iter().find_map(pick)
}

impl AdobeKmsBox {
    /// The `ahdr` child.
    #[must_use]
    pub fn header(&self) -> Option<&AdobeDrmHeaderBox> {
        find_child(&self.children, |c| match c {
            AdobeDrmChild::Header(b) => Some(b),
            _ => None,
        })
    }

    /// The `adaf` child.
    #[must_use]
    pub fn au_format(&self) -> Option<&AuFormatBox> {
        find_child(&self.children, |c| match c {
            AdobeDrmChild::AuFormat(b) => Some(b),
            _ => None,
        })
    }
}

impl AdobeDrmHeaderBox {
    /// The `aprm` child.
    #[must_use]
    pub fn std_encryption_params(&self) -> Option<&StdEncryptionParamsBox> {
        find_child(&self.children, |c| match c {
            AdobeDrmChild::StdEncryptionParams(b) => Some(b),
            _ => None,
        })
    }
}

impl StdEncryptionParamsBox {
    /// The `aeib` child.
    #[must_use]
    pub fn encryption_info(&self) -> Option<&EncryptionInfoBox> {
        find_child(&self.children, |c| match c {
            AdobeDrmChild::EncryptionInfo(b) => Some(b),
            _ => None,
        })
    }

    /// The `akey` child.
    #[must_use]
    pub fn key_info(&self) -> Option<&KeyInfoBox> {
        find_child(&self.children, |c| match c {
            AdobeDrmChild::KeyInfo(b) => Some(b),
            _ => None,
        })
    }
}

impl KeyInfoBox {
    /// The `flxs` child.
    #[must_use]
    pub fn flash_access_params(&self) -> Option<&FlashAccessParamsBox> {
        find_child(&self.children, |c| match c {
            AdobeDrmChild::FlashAccessParams(b) => Some(b),
            _ => None,
        })
    }
}

/// `aeib`, the encryption information box (2.8.8.8.4).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct EncryptionInfoBox {
    version: u8,
    flags: u32,
    encryption_algorithm: AdobeString,
    key_length: u8,
    trailing: Vec<u8>,
    header_form: BoxHeaderForm,
}

impl EncryptionInfoBox {
    /// Build one.
    #[must_use]
    pub fn new(encryption_algorithm: &[u8], key_length: u8) -> Self {
        Self {
            version: DRM_BOX_VERSION,
            flags: 0,
            encryption_algorithm: AdobeString::new(encryption_algorithm),
            key_length,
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

    /// `EncryptionAlgorithm` (`AES-CBC`).
    #[must_use]
    pub const fn encryption_algorithm(&self) -> &AdobeString {
        &self.encryption_algorithm
    }

    /// `KeyLength` in bytes.
    #[must_use]
    pub const fn key_length(&self) -> u8 {
        self.key_length
    }

    /// Bytes after `KeyLength`, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    fn payload_len(&self) -> usize {
        FULLBOX_EXTRA_SIZE + self.encryption_algorithm.len() + U8_LEN + self.trailing.len()
    }

    /// The encoded `size` form this box was read with.
    #[must_use]
    pub const fn header_form(&self) -> BoxHeaderForm {
        self.header_form
    }
}

impl<'a> Parse<'a> for EncryptionInfoBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "aeib";
        let (version, flags, body) = full_box_body(bytes, &AEIB, what)?;
        let mut cursor = Reader::new(body);
        let encryption_algorithm = AdobeString::read(&mut cursor, what)?;
        let key_length = cursor.u8(what)?;
        Ok(Self {
            version,
            flags,
            encryption_algorithm,
            key_length,
            trailing: cursor.rest().to_vec(),
            header_form: header_form(bytes)?,
        })
    }
}

impl Serialize for EncryptionInfoBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len_for_form(self.payload_len(), self.header_form)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let payload_len = self.payload_len();
        let need = box_len_for_form(payload_len, self.header_form);
        need_out(buf, need, "EncryptionInfoBox")?;
        let mut cursor = write_full_box_header_in_form(
            buf,
            &AEIB,
            payload_len,
            self.version,
            self.flags,
            self.header_form,
        )?;
        self.encryption_algorithm.write(buf, &mut cursor);
        put(buf, &mut cursor, &[self.key_length]);
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

/// `flxs`, the Flash Access params box (2.8.8.8.6): a plain box carrying the
/// base64 metadata the DRM client retrieves the key with.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct FlashAccessParamsBox {
    fmrms_v2_metadata: AdobeString,
    trailing: Vec<u8>,
    header_form: BoxHeaderForm,
}

impl FlashAccessParamsBox {
    /// Build one.
    #[must_use]
    pub fn new(fmrms_v2_metadata: &[u8]) -> Self {
        Self {
            fmrms_v2_metadata: AdobeString::new(fmrms_v2_metadata),
            trailing: Vec::new(),
            header_form: BoxHeaderForm::Compact,
        }
    }

    /// `FmrmsV2Metadata`.
    #[must_use]
    pub const fn fmrms_v2_metadata(&self) -> &AdobeString {
        &self.fmrms_v2_metadata
    }

    /// Bytes after the string, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    fn payload_len(&self) -> usize {
        self.fmrms_v2_metadata.len() + self.trailing.len()
    }

    /// The encoded `size` form this box was read with.
    #[must_use]
    pub const fn header_form(&self) -> BoxHeaderForm {
        self.header_form
    }
}

impl<'a> Parse<'a> for FlashAccessParamsBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "flxs";
        let item = parse_box(bytes)?.0;
        if item.four_cc() != FLXS {
            return Err(Error::InvalidInput(what));
        }
        let mut cursor = Reader::new(item.body);
        let fmrms_v2_metadata = AdobeString::read(&mut cursor, what)?;
        Ok(Self {
            fmrms_v2_metadata,
            trailing: cursor.rest().to_vec(),
            header_form: header_form(bytes)?,
        })
    }
}

impl Serialize for FlashAccessParamsBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len_for_form(self.payload_len(), self.header_form)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let payload_len = self.payload_len();
        let need = box_len_for_form(payload_len, self.header_form);
        need_out(buf, need, "FlashAccessParamsBox")?;
        let mut cursor = write_box_header_in_form(buf, &FLXS, payload_len, self.header_form)?;
        self.fmrms_v2_metadata.write(buf, &mut cursor);
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

/// `adaf`, the Adobe DRM access unit format box (2.8.8.8.7): the header each
/// sample starts with.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct AuFormatBox {
    version: u8,
    flags: u32,
    selective_encryption: bool,
    reserved_bits: u8,
    reserved: u8,
    iv_length: u8,
    trailing: Vec<u8>,
    header_form: BoxHeaderForm,
}

impl AuFormatBox {
    /// Build one.
    #[must_use]
    pub const fn new(selective_encryption: bool, iv_length: u8) -> Self {
        Self {
            version: 0,
            flags: 0,
            selective_encryption,
            reserved_bits: 0,
            reserved: 0,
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

    /// `SelectiveEncryption`: only some samples are encrypted.
    #[must_use]
    pub const fn selective_encryption(&self) -> bool {
        self.selective_encryption
    }

    /// The seven reserved bits after `SelectiveEncryption`, as read.
    #[must_use]
    pub const fn reserved_bits(&self) -> u8 {
        self.reserved_bits
    }

    /// The reserved byte, as read.
    #[must_use]
    pub const fn reserved(&self) -> u8 {
        self.reserved
    }

    /// `IVLength` in bytes.
    #[must_use]
    pub const fn iv_length(&self) -> u8 {
        self.iv_length
    }

    /// Bytes after `IVLength`, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    fn payload_len(&self) -> usize {
        FULLBOX_EXTRA_SIZE + ADAF_FIELDS_LEN + self.trailing.len()
    }

    /// The encoded `size` form this box was read with.
    #[must_use]
    pub const fn header_form(&self) -> BoxHeaderForm {
        self.header_form
    }
}

impl<'a> Parse<'a> for AuFormatBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "adaf";
        let (version, flags, body) = full_box_body(bytes, &ADAF, what)?;
        let mut r = Reader::at(body, 0usize);
        let fields = r.bytes(ADAF_FIELDS_LEN, what)?;
        let mut bits = BitReader::new(fields);
        let selective_encryption = bits
            .read_bool("selective_encryption")
            .map_err(bit_error(what))?;
        let reserved_bits = narrow_u8(
            bits.read_bits(ADAF_RESERVED_BITS, "reserved_bits")
                .map_err(bit_error(what))?,
            what,
        )?;
        Ok(Self {
            version,
            flags,
            selective_encryption,
            reserved_bits,
            reserved: fields[U8_LEN],
            iv_length: fields[U8_LEN + U8_LEN],
            trailing: body[r.position()..].to_vec(),
            header_form: header_form(bytes)?,
        })
    }
}

impl Serialize for AuFormatBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len_for_form(self.payload_len(), self.header_form)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let payload_len = self.payload_len();
        let need = box_len_for_form(payload_len, self.header_form);
        need_out(buf, need, "AuFormatBox")?;
        let mut cursor = write_full_box_header_in_form(
            buf,
            &ADAF,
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
                    u64::from(self.reserved_bits),
                    ADAF_RESERVED_BITS,
                    "reserved_bits",
                )
            })
            .map_err(bit_error("adaf reserved bits"))?;
        put(buf, &mut cursor, &first);
        put(buf, &mut cursor, &[self.reserved, self.iv_length]);
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// HTTP streaming — 2.11
// ---------------------------------------------------------------------------

/// The `abst` `Profile` (2.11.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum BootstrapProfile {
    /// `0`: the named access profile.
    NamedAccess,
    /// `1`: the range access profile.
    RangeAccess,
    /// Any other value.
    Reserved(u8),
}

impl BootstrapProfile {
    /// The profile a two-bit value names.
    #[must_use]
    pub const fn from_value(value: u8) -> Self {
        match value {
            PROFILE_NAMED_ACCESS => Self::NamedAccess,
            PROFILE_RANGE_ACCESS => Self::RangeAccess,
            other => Self::Reserved(other),
        }
    }

    /// The two-bit value.
    #[must_use]
    pub const fn value(self) -> u8 {
        match self {
            Self::NamedAccess => PROFILE_NAMED_ACCESS,
            Self::RangeAccess => PROFILE_RANGE_ACCESS,
            Self::Reserved(value) => value,
        }
    }

    /// The profile as text.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::NamedAccess => "named access",
            Self::RangeAccess => "range access",
            Self::Reserved(_) => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(BootstrapProfile, Reserved);

/// A `DiscontinuityIndicator` (2.11.2.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Discontinuity {
    /// `0`: end of presentation.
    EndOfPresentation,
    /// `1`: a discontinuity in fragment numbering.
    FragmentNumbering,
    /// `2`: a discontinuity in timestamps.
    Timestamps,
    /// `3`: a discontinuity in both.
    TimestampsAndFragmentNumbering,
    /// Any other value.
    Reserved(u8),
}

impl Discontinuity {
    /// The indicator a byte names.
    #[must_use]
    pub const fn from_value(value: u8) -> Self {
        match value {
            DISCONTINUITY_END => Self::EndOfPresentation,
            DISCONTINUITY_FRAGMENT_NUMBERING => Self::FragmentNumbering,
            DISCONTINUITY_TIMESTAMPS => Self::Timestamps,
            DISCONTINUITY_BOTH => Self::TimestampsAndFragmentNumbering,
            other => Self::Reserved(other),
        }
    }

    /// The byte.
    #[must_use]
    pub const fn value(self) -> u8 {
        match self {
            Self::EndOfPresentation => DISCONTINUITY_END,
            Self::FragmentNumbering => DISCONTINUITY_FRAGMENT_NUMBERING,
            Self::Timestamps => DISCONTINUITY_TIMESTAMPS,
            Self::TimestampsAndFragmentNumbering => DISCONTINUITY_BOTH,
            Self::Reserved(value) => value,
        }
    }

    /// The indicator as text.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::EndOfPresentation => "end of presentation",
            Self::FragmentNumbering => "fragment numbering",
            Self::Timestamps => "timestamps",
            Self::TimestampsAndFragmentNumbering => "timestamps and fragment numbering",
            Self::Reserved(_) => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(Discontinuity, Reserved);

/// One `SEGMENTRUNENTRY` (2.11.2.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SegmentRunEntry {
    first_segment: u32,
    fragments_per_segment: u32,
}

impl SegmentRunEntry {
    /// Build one.
    #[must_use]
    pub const fn new(first_segment: u32, fragments_per_segment: u32) -> Self {
        Self {
            first_segment,
            fragments_per_segment,
        }
    }

    /// `FirstSegment`.
    #[must_use]
    pub const fn first_segment(&self) -> u32 {
        self.first_segment
    }

    /// `FragmentsPerSegment`.
    #[must_use]
    pub const fn fragments_per_segment(&self) -> u32 {
        self.fragments_per_segment
    }
}

/// `asrt`, the segment run table box (2.11.2.1).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SegmentRunTableBox {
    version: u8,
    flags: u32,
    quality_segment_url_modifiers: Vec<AdobeString>,
    entries: Vec<SegmentRunEntry>,
    trailing: Vec<u8>,
    header_form: BoxHeaderForm,
}

impl SegmentRunTableBox {
    /// Build a full (not update) table.
    #[must_use]
    pub fn new(
        quality_segment_url_modifiers: Vec<AdobeString>,
        entries: Vec<SegmentRunEntry>,
    ) -> Self {
        Self {
            version: 0,
            flags: 0,
            quality_segment_url_modifiers,
            entries,
            trailing: Vec::new(),
            header_form: BoxHeaderForm::Compact,
        }
    }

    /// The FullBox version.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// The FullBox flags ([`RUN_TABLE_UPDATE`] marks an update).
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// `QualitySegmentUrlModifiers`.
    #[must_use]
    pub fn quality_segment_url_modifiers(&self) -> &[AdobeString] {
        &self.quality_segment_url_modifiers
    }

    /// `SegmentRunEntryTable`.
    #[must_use]
    pub fn entries(&self) -> &[SegmentRunEntry] {
        &self.entries
    }

    /// Bytes after the entries, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    /// The encoded `size` form this box was read with.
    #[must_use]
    pub const fn header_form(&self) -> BoxHeaderForm {
        self.header_form
    }
}

impl<'a> Parse<'a> for SegmentRunTableBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "asrt";
        let (version, flags, body) = full_box_body(bytes, &ASRT, what)?;
        let mut cursor = Reader::new(body);
        let quality_count = usize::from(cursor.u8(what)?);
        let quality_segment_url_modifiers = read_strings(&mut cursor, quality_count, what)?;
        let count = cursor.u32("count")? as usize;
        let rows = cursor.bytes(count.saturating_mul(SEGMENT_RUN_ENTRY_LEN), what)?;
        let entries = rows
            .chunks_exact(SEGMENT_RUN_ENTRY_LEN)
            .map(|row| {
                Ok(SegmentRunEntry::new(
                    Reader::at(row, 0).u32("quality_segment_url_modifiers")?,
                    Reader::at(row, U32_LEN).u32("segment_run_entry")?,
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Self {
            version,
            flags,
            quality_segment_url_modifiers,
            entries,
            trailing: cursor.rest().to_vec(),
            header_form: header_form(bytes)?,
        })
    }
}

impl Serialize for SegmentRunTableBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len_for_form(
            BODY_LEN_SEGMENT_RUN_TABLE
                + strings_len(&self.quality_segment_url_modifiers)
                + self.entries.len() * SEGMENT_RUN_ENTRY_LEN
                + self.trailing.len(),
            self.header_form,
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let payload_len = BODY_LEN_SEGMENT_RUN_TABLE
            + strings_len(&self.quality_segment_url_modifiers)
            + self.entries.len() * SEGMENT_RUN_ENTRY_LEN
            + self.trailing.len();
        let need = box_len_for_form(payload_len, self.header_form);
        need_out(buf, need, "SegmentRunTableBox")?;
        let mut cursor = write_full_box_header_in_form(
            buf,
            &ASRT,
            payload_len,
            self.version,
            self.flags,
            self.header_form,
        )?;
        write_counted_strings(
            buf,
            &mut cursor,
            &self.quality_segment_url_modifiers,
            "QualityEntryCount",
        )?;
        put(
            buf,
            &mut cursor,
            &fit_u32(self.entries.len(), "SegmentRunEntryCount")?.to_be_bytes(),
        );
        for entry in &self.entries {
            put(buf, &mut cursor, &entry.first_segment.to_be_bytes());
            put(buf, &mut cursor, &entry.fragments_per_segment.to_be_bytes());
        }
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

/// One `FRAGMENTRUNENTRY` (2.11.2.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct FragmentRunEntry {
    first_fragment: u32,
    first_fragment_timestamp: u64,
    fragment_duration: u32,
    discontinuity_indicator: Option<u8>,
}

impl FragmentRunEntry {
    /// A run of fragments of `fragment_duration` (non-zero) each.
    #[must_use]
    pub const fn new(
        first_fragment: u32,
        first_fragment_timestamp: u64,
        fragment_duration: u32,
    ) -> Self {
        Self {
            first_fragment,
            first_fragment_timestamp,
            fragment_duration,
            discontinuity_indicator: None,
        }
    }

    /// A zero-duration entry signalling `discontinuity`.
    #[must_use]
    pub const fn discontinuity(
        first_fragment: u32,
        first_fragment_timestamp: u64,
        discontinuity: Discontinuity,
    ) -> Self {
        Self {
            first_fragment,
            first_fragment_timestamp,
            fragment_duration: 0,
            discontinuity_indicator: Some(discontinuity.value()),
        }
    }

    /// `FirstFragment`.
    #[must_use]
    pub const fn first_fragment(&self) -> u32 {
        self.first_fragment
    }

    /// `FirstFragmentTimestamp`.
    #[must_use]
    pub const fn first_fragment_timestamp(&self) -> u64 {
        self.first_fragment_timestamp
    }

    /// `FragmentDuration`.
    #[must_use]
    pub const fn fragment_duration(&self) -> u32 {
        self.fragment_duration
    }

    /// `DiscontinuityIndicator`, present when `FragmentDuration` is zero.
    #[must_use]
    pub fn discontinuity_indicator(&self) -> Option<Discontinuity> {
        self.discontinuity_indicator.map(Discontinuity::from_value)
    }

    fn len(&self) -> usize {
        FRAGMENT_RUN_ENTRY_MIN_LEN + self.discontinuity_indicator.map_or(0, |_| U8_LEN)
    }
}

/// `afrt`, the fragment run table box (2.11.2.2).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct FragmentRunTableBox {
    version: u8,
    flags: u32,
    time_scale: u32,
    quality_segment_url_modifiers: Vec<AdobeString>,
    entries: Vec<FragmentRunEntry>,
    trailing: Vec<u8>,
    header_form: BoxHeaderForm,
}

impl FragmentRunTableBox {
    /// Build a full (not update) table.
    #[must_use]
    pub fn new(
        time_scale: u32,
        quality_segment_url_modifiers: Vec<AdobeString>,
        entries: Vec<FragmentRunEntry>,
    ) -> Self {
        Self {
            version: 0,
            flags: 0,
            time_scale,
            quality_segment_url_modifiers,
            entries,
            trailing: Vec::new(),
            header_form: BoxHeaderForm::Compact,
        }
    }

    /// The FullBox version.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// The FullBox flags ([`RUN_TABLE_UPDATE`] marks an update).
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// `TimeScale`.
    #[must_use]
    pub const fn time_scale(&self) -> u32 {
        self.time_scale
    }

    /// `QualitySegmentUrlModifiers`.
    #[must_use]
    pub fn quality_segment_url_modifiers(&self) -> &[AdobeString] {
        &self.quality_segment_url_modifiers
    }

    /// `FragmentRunEntryTable`.
    #[must_use]
    pub fn entries(&self) -> &[FragmentRunEntry] {
        &self.entries
    }

    /// Bytes after the entries, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    /// The encoded `size` form this box was read with.
    #[must_use]
    pub const fn header_form(&self) -> BoxHeaderForm {
        self.header_form
    }
}

impl<'a> Parse<'a> for FragmentRunTableBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "afrt";
        let (version, flags, body) = full_box_body(bytes, &AFRT, what)?;
        let mut cursor = Reader::new(body);
        let time_scale = cursor.u32("time_scale")?;
        let quality_count = usize::from(cursor.u8(what)?);
        let quality_segment_url_modifiers = read_strings(&mut cursor, quality_count, what)?;
        let count = cursor.u32("count")? as usize;
        if count.saturating_mul(FRAGMENT_RUN_ENTRY_MIN_LEN) > cursor.remaining() {
            return Err(Error::InvalidInput(
                "afrt FragmentRunEntryCount exceeds the box",
            ));
        }
        let mut entries = Vec::with_capacity(count);
        for _ in 0..count {
            let row = cursor.bytes(FRAGMENT_RUN_ENTRY_MIN_LEN, what)?;
            let fragment_duration = Reader::at(row, U32_LEN + U64_LEN).u32("fragment_duration")?;
            let discontinuity_indicator = if fragment_duration == 0 {
                Some(cursor.u8(what)?)
            } else {
                None
            };
            entries.push(FragmentRunEntry {
                first_fragment: Reader::at(row, 0).u32("first_fragment")?,
                first_fragment_timestamp: Reader::at(row, U32_LEN)
                    .u64("first_fragment_timestamp")?,
                fragment_duration,
                discontinuity_indicator,
            });
        }
        Ok(Self {
            version,
            flags,
            time_scale,
            quality_segment_url_modifiers,
            entries,
            trailing: cursor.rest().to_vec(),
            header_form: header_form(bytes)?,
        })
    }
}

impl Serialize for FragmentRunTableBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len_for_form(
            BODY_LEN_FRAGMENT_RUN_TABLE
                + strings_len(&self.quality_segment_url_modifiers)
                + self
                    .entries
                    .iter()
                    .map(FragmentRunEntry::len)
                    .sum::<usize>()
                + self.trailing.len(),
            self.header_form,
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let payload_len = BODY_LEN_FRAGMENT_RUN_TABLE
            + strings_len(&self.quality_segment_url_modifiers)
            + self
                .entries
                .iter()
                .map(FragmentRunEntry::len)
                .sum::<usize>()
            + self.trailing.len();
        let need = box_len_for_form(payload_len, self.header_form);
        need_out(buf, need, "FragmentRunTableBox")?;
        let mut cursor = write_full_box_header_in_form(
            buf,
            &AFRT,
            payload_len,
            self.version,
            self.flags,
            self.header_form,
        )?;
        put(buf, &mut cursor, &self.time_scale.to_be_bytes());
        write_counted_strings(
            buf,
            &mut cursor,
            &self.quality_segment_url_modifiers,
            "QualityEntryCount",
        )?;
        put(
            buf,
            &mut cursor,
            &fit_u32(self.entries.len(), "FragmentRunEntryCount")?.to_be_bytes(),
        );
        for entry in &self.entries {
            if (entry.fragment_duration == 0) != entry.discontinuity_indicator.is_some() {
                return Err(Error::InvalidInput(
                    "afrt DiscontinuityIndicator is present exactly when FragmentDuration is 0",
                ));
            }
            put(buf, &mut cursor, &entry.first_fragment.to_be_bytes());
            put(
                buf,
                &mut cursor,
                &entry.first_fragment_timestamp.to_be_bytes(),
            );
            put(buf, &mut cursor, &entry.fragment_duration.to_be_bytes());
            if let Some(indicator) = entry.discontinuity_indicator {
                put(buf, &mut cursor, &[indicator]);
            }
        }
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

trait RunTable: for<'a> Parse<'a, Error = Error> {
    fn set_header_form(&mut self, form: BoxHeaderForm);
}

impl RunTable for SegmentRunTableBox {
    fn set_header_form(&mut self, form: BoxHeaderForm) {
        self.header_form = form;
    }
}

impl RunTable for FragmentRunTableBox {
    fn set_header_form(&mut self, form: BoxHeaderForm) {
        self.header_form = form;
    }
}

/// Read `count` boxes of type `T` laid end to end.
fn read_boxes<T: RunTable>(
    cursor: &mut Reader<'_>,
    count: usize,
    what: &'static str,
) -> Result<Vec<T>> {
    let mut out = Vec::new();
    for _ in 0..count {
        let item = parse_box(cursor.clone().rest())?.0;
        let form = header_form(item.bytes)?;
        let mut table = T::parse(item.bytes)?;
        table.set_header_form(form);
        out.push(table);
        cursor.skip(item.bytes.len(), what)?;
    }
    Ok(out)
}

/// `abst`, the bootstrap info box (2.11.2): the server, movie, quality and
/// run-table information a client needs to request fragments.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct BootstrapInfoBox {
    version: u8,
    flags: u32,
    bootstrap_info_version: u32,
    profile: u8,
    live: bool,
    update: bool,
    reserved: u8,
    time_scale: u32,
    current_media_time: u64,
    smpte_time_code_offset: u64,
    movie_identifier: AdobeString,
    server_entries: Vec<AdobeString>,
    quality_entries: Vec<AdobeString>,
    drm_data: AdobeString,
    meta_data: AdobeString,
    segment_run_tables: Vec<SegmentRunTableBox>,
    fragment_run_tables: Vec<FragmentRunTableBox>,
    trailing: Vec<u8>,
    header_form: BoxHeaderForm,
}

impl BootstrapInfoBox {
    /// Build a full (not update) named-access bootstrap with empty server,
    /// quality, DRM and metadata strings.
    #[must_use]
    pub fn new(
        bootstrap_info_version: u32,
        live: bool,
        time_scale: u32,
        current_media_time: u64,
        movie_identifier: &[u8],
        segment_run_tables: Vec<SegmentRunTableBox>,
        fragment_run_tables: Vec<FragmentRunTableBox>,
    ) -> Self {
        Self {
            version: 0,
            flags: 0,
            bootstrap_info_version,
            profile: PROFILE_NAMED_ACCESS,
            live,
            update: false,
            reserved: 0,
            time_scale,
            current_media_time,
            smpte_time_code_offset: 0,
            movie_identifier: AdobeString::new(movie_identifier),
            server_entries: Vec::new(),
            quality_entries: Vec::new(),
            drm_data: AdobeString::new(&[]),
            meta_data: AdobeString::new(&[]),
            segment_run_tables,
            fragment_run_tables,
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

    /// `BootstrapinfoVersion`.
    #[must_use]
    pub const fn bootstrap_info_version(&self) -> u32 {
        self.bootstrap_info_version
    }

    /// `Profile`.
    #[must_use]
    pub const fn profile(&self) -> BootstrapProfile {
        BootstrapProfile::from_value(self.profile)
    }

    /// `Live`.
    #[must_use]
    pub const fn live(&self) -> bool {
        self.live
    }

    /// `Update`: this box updates an earlier full one.
    #[must_use]
    pub const fn update(&self) -> bool {
        self.update
    }

    /// The four reserved bits, as read.
    #[must_use]
    pub const fn reserved(&self) -> u8 {
        self.reserved
    }

    /// `TimeScale`.
    #[must_use]
    pub const fn time_scale(&self) -> u32 {
        self.time_scale
    }

    /// `CurrentMediaTime`.
    #[must_use]
    pub const fn current_media_time(&self) -> u64 {
        self.current_media_time
    }

    /// `SmpteTimeCodeOffset`, in milliseconds.
    #[must_use]
    pub const fn smpte_time_code_offset(&self) -> u64 {
        self.smpte_time_code_offset
    }

    /// `MovieIdentifier`.
    #[must_use]
    pub const fn movie_identifier(&self) -> &AdobeString {
        &self.movie_identifier
    }

    /// `ServerEntryTable`: server base URLs, most preferred first.
    #[must_use]
    pub fn server_entries(&self) -> &[AdobeString] {
        &self.server_entries
    }

    /// `QualityEntryTable`: quality segment URL modifiers, highest first.
    #[must_use]
    pub fn quality_entries(&self) -> &[AdobeString] {
        &self.quality_entries
    }

    /// `DrmData`.
    #[must_use]
    pub const fn drm_data(&self) -> &AdobeString {
        &self.drm_data
    }

    /// `MetaData`.
    #[must_use]
    pub const fn meta_data(&self) -> &AdobeString {
        &self.meta_data
    }

    /// `SegmentRunTableEntries`.
    #[must_use]
    pub fn segment_run_tables(&self) -> &[SegmentRunTableBox] {
        &self.segment_run_tables
    }

    /// `FragmentRunTableEntries`.
    #[must_use]
    pub fn fragment_run_tables(&self) -> &[FragmentRunTableBox] {
        &self.fragment_run_tables
    }

    /// Bytes after the fragment run tables, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    /// The encoded `size` form this box was read with.
    #[must_use]
    pub const fn header_form(&self) -> BoxHeaderForm {
        self.header_form
    }
}

impl<'a> Parse<'a> for BootstrapInfoBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "abst";
        let (version, flags, body) = full_box_body(bytes, &ABST, what)?;
        let mut cursor = Reader::new(body);
        let bootstrap_info_version = cursor.u32("bootstrap_info_version")?;
        let mut bits = BitReader::new(cursor.bytes(U8_LEN, what)?);
        let profile = narrow_u8(
            bits.read_bits(PROFILE_BITS, "profile")
                .map_err(bit_error(what))?,
            what,
        )?;
        let live = bits.read_bool("live").map_err(bit_error(what))?;
        let update = bits.read_bool("update").map_err(bit_error(what))?;
        let reserved = narrow_u8(
            bits.read_bits(ABST_RESERVED_BITS, "reserved")
                .map_err(bit_error(what))?,
            what,
        )?;
        let time_scale = cursor.u32("time_scale")?;
        let current_media_time = cursor.u64("current_media_time")?;
        let smpte_time_code_offset = cursor.u64("smpte_time_code_offset")?;
        let movie_identifier = AdobeString::read(&mut cursor, what)?;
        let server_count = usize::from(cursor.u8(what)?);
        let server_entries = read_strings(&mut cursor, server_count, what)?;
        let quality_count = usize::from(cursor.u8(what)?);
        let quality_entries = read_strings(&mut cursor, quality_count, what)?;
        let drm_data = AdobeString::read(&mut cursor, what)?;
        let meta_data = AdobeString::read(&mut cursor, what)?;
        let segment_count = usize::from(cursor.u8(what)?);
        let segment_run_tables = read_boxes(&mut cursor, segment_count, what)?;
        let fragment_count = usize::from(cursor.u8(what)?);
        let fragment_run_tables = read_boxes(&mut cursor, fragment_count, what)?;
        Ok(Self {
            version,
            flags,
            bootstrap_info_version,
            profile,
            live,
            update,
            reserved,
            time_scale,
            current_media_time,
            smpte_time_code_offset,
            movie_identifier,
            server_entries,
            quality_entries,
            drm_data,
            meta_data,
            segment_run_tables,
            fragment_run_tables,
            trailing: cursor.rest().to_vec(),
            header_form: header_form(bytes)?,
        })
    }
}

impl Serialize for BootstrapInfoBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len_for_form(
            BODY_LEN_BOOTSTRAP
                + self.movie_identifier.len()
                + strings_len(&self.server_entries)
                + strings_len(&self.quality_entries)
                + self.drm_data.len()
                + self.meta_data.len()
                + self
                    .segment_run_tables
                    .iter()
                    .map(Serialize::serialized_len)
                    .sum::<usize>()
                + self
                    .fragment_run_tables
                    .iter()
                    .map(Serialize::serialized_len)
                    .sum::<usize>()
                + self.trailing.len(),
            self.header_form,
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let payload_len = BODY_LEN_BOOTSTRAP
            + self.movie_identifier.len()
            + strings_len(&self.server_entries)
            + strings_len(&self.quality_entries)
            + self.drm_data.len()
            + self.meta_data.len()
            + self
                .segment_run_tables
                .iter()
                .map(Serialize::serialized_len)
                .sum::<usize>()
            + self
                .fragment_run_tables
                .iter()
                .map(Serialize::serialized_len)
                .sum::<usize>()
            + self.trailing.len();
        let need = box_len_for_form(payload_len, self.header_form);
        need_out(buf, need, "BootstrapInfoBox")?;
        let mut cursor = write_full_box_header_in_form(
            buf,
            &ABST,
            payload_len,
            self.version,
            self.flags,
            self.header_form,
        )?;
        put(buf, &mut cursor, &self.bootstrap_info_version.to_be_bytes());
        let mut packed = [0u8; U8_LEN];
        let mut bits = BitWriter::new(&mut packed);
        bits.write_bits(u64::from(self.profile), PROFILE_BITS, "profile")
            .and_then(|()| bits.write_bool(self.live, "live"))
            .and_then(|()| bits.write_bool(self.update, "update"))
            .and_then(|()| {
                bits.write_bits(u64::from(self.reserved), ABST_RESERVED_BITS, "reserved")
            })
            .map_err(bit_error("abst Profile/Live/Update/Reserved"))?;
        put(buf, &mut cursor, &packed);
        put(buf, &mut cursor, &self.time_scale.to_be_bytes());
        put(buf, &mut cursor, &self.current_media_time.to_be_bytes());
        put(buf, &mut cursor, &self.smpte_time_code_offset.to_be_bytes());
        self.movie_identifier.write(buf, &mut cursor);
        write_counted_strings(buf, &mut cursor, &self.server_entries, "ServerEntryCount")?;
        write_counted_strings(buf, &mut cursor, &self.quality_entries, "QualityEntryCount")?;
        self.drm_data.write(buf, &mut cursor);
        self.meta_data.write(buf, &mut cursor);
        put(
            buf,
            &mut cursor,
            &[fit_u8(
                self.segment_run_tables.len(),
                "SegmentRunTableCount",
            )?],
        );
        for table in &self.segment_run_tables {
            cursor += table.serialize_into(&mut buf[cursor..])?;
        }
        put(
            buf,
            &mut cursor,
            &[fit_u8(
                self.fragment_run_tables.len(),
                "FragmentRunTableCount",
            )?],
        );
        for table in &self.fragment_run_tables {
            cursor += table.serialize_into(&mut buf[cursor..])?;
        }
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

/// One `AFRAENTRY` (2.11.1): a random access sample in this fragment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct AfraEntry {
    time: u64,
    offset: u64,
}

impl AfraEntry {
    /// Build one.
    #[must_use]
    pub const fn new(time: u64, offset: u64) -> Self {
        Self { time, offset }
    }

    /// `Time`, in `TimeScale` units.
    #[must_use]
    pub const fn time(&self) -> u64 {
        self.time
    }

    /// `Offset` from the `afra` box to the sample.
    #[must_use]
    pub const fn offset(&self) -> u64 {
        self.offset
    }
}

/// One `GLOBALAFRAENTRY` (2.11.1): a random access sample in another
/// fragment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct GlobalAfraEntry {
    time: u64,
    segment: u32,
    fragment: u32,
    afra_offset: u64,
    offset_from_afra: u64,
}

impl GlobalAfraEntry {
    /// Build one.
    #[must_use]
    pub const fn new(
        time: u64,
        segment: u32,
        fragment: u32,
        afra_offset: u64,
        offset_from_afra: u64,
    ) -> Self {
        Self {
            time,
            segment,
            fragment,
            afra_offset,
            offset_from_afra,
        }
    }

    /// `Time`, in `TimeScale` units.
    #[must_use]
    pub const fn time(&self) -> u64 {
        self.time
    }

    /// `Segment`.
    #[must_use]
    pub const fn segment(&self) -> u32 {
        self.segment
    }

    /// `Fragment`.
    #[must_use]
    pub const fn fragment(&self) -> u32 {
        self.fragment
    }

    /// `AfraOffset`: from the segment start to the associated `afra`.
    #[must_use]
    pub const fn afra_offset(&self) -> u64 {
        self.afra_offset
    }

    /// `OffsetFromAfra`: from that `afra` to the sample.
    #[must_use]
    pub const fn offset_from_afra(&self) -> u64 {
        self.offset_from_afra
    }
}

/// `afra`, the fragment random access box (2.11.1).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct FragmentRandomAccessBox {
    version: u8,
    flags: u32,
    long_ids: bool,
    long_offsets: bool,
    global_entries_present: bool,
    reserved: u8,
    time_scale: u32,
    entries: Vec<AfraEntry>,
    global_entries: Vec<GlobalAfraEntry>,
    trailing: Vec<u8>,
    header_form: BoxHeaderForm,
}

impl FragmentRandomAccessBox {
    /// Build one with 32-bit ids and offsets; the global entries are written
    /// when `global_entries` is not empty.
    #[must_use]
    pub fn new(
        time_scale: u32,
        entries: Vec<AfraEntry>,
        global_entries: Vec<GlobalAfraEntry>,
    ) -> Self {
        Self {
            version: 0,
            flags: 0,
            long_ids: true,
            long_offsets: true,
            global_entries_present: !global_entries.is_empty(),
            reserved: 0,
            time_scale,
            entries,
            global_entries,
            trailing: Vec::new(),
            header_form: BoxHeaderForm::Compact,
        }
    }

    /// Write `Segment`/`Fragment` as 16-bit and the offsets as 32-bit fields.
    #[must_use]
    pub fn with_short_fields(mut self) -> Self {
        self.long_ids = false;
        self.long_offsets = false;
        self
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

    /// `LongIDs`: `Segment` and `Fragment` are 32-bit.
    #[must_use]
    pub const fn long_ids(&self) -> bool {
        self.long_ids
    }

    /// `LongOffsets`: the offsets are 64-bit.
    #[must_use]
    pub const fn long_offsets(&self) -> bool {
        self.long_offsets
    }

    /// `GlobalEntries`: `GlobalEntryCount` is present.
    #[must_use]
    pub const fn global_entries_present(&self) -> bool {
        self.global_entries_present
    }

    /// The five reserved bits, as read.
    #[must_use]
    pub const fn reserved(&self) -> u8 {
        self.reserved
    }

    /// `TimeScale`.
    #[must_use]
    pub const fn time_scale(&self) -> u32 {
        self.time_scale
    }

    /// `LocalAccessEntries`.
    #[must_use]
    pub fn entries(&self) -> &[AfraEntry] {
        &self.entries
    }

    /// `GlobalAccessEntries`.
    #[must_use]
    pub fn global_entries(&self) -> &[GlobalAfraEntry] {
        &self.global_entries
    }

    /// Bytes after the entries, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    fn payload_len(&self) -> usize {
        let global = if self.global_entries_present {
            U32_LEN
                + self.global_entries.len()
                    * (U64_LEN
                        + self.id_len()
                        + self.id_len()
                        + self.offset_len()
                        + self.offset_len())
        } else {
            0
        };
        FULLBOX_EXTRA_SIZE
            + U8_LEN
            + U32_LEN
            + U32_LEN
            + self.entries.len() * (U64_LEN + self.offset_len())
            + global
            + self.trailing.len()
    }

    /// The encoded `size` form this box was read with.
    #[must_use]
    pub const fn header_form(&self) -> BoxHeaderForm {
        self.header_form
    }

    const fn id_len(&self) -> usize {
        if self.long_ids { U32_LEN } else { U16_LEN }
    }

    const fn offset_len(&self) -> usize {
        if self.long_offsets { U64_LEN } else { U32_LEN }
    }

    fn read_id(&self, cursor: &mut Reader<'_>, what: &'static str) -> Result<u32> {
        Ok(if self.long_ids {
            cursor.u32(what)?
        } else {
            u32::from(cursor.u16(what)?)
        })
    }

    fn read_offset(&self, cursor: &mut Reader<'_>, what: &'static str) -> Result<u64> {
        Ok(if self.long_offsets {
            cursor.u64(what)?
        } else {
            u64::from(cursor.u32(what)?)
        })
    }

    fn write_id(
        &self,
        buf: &mut [u8],
        cursor: &mut usize,
        value: u32,
        what: &'static str,
    ) -> Result<()> {
        if self.long_ids {
            put(buf, cursor, &value.to_be_bytes());
        } else {
            let value = usize::try_from(value).map_err(|_| Error::InvalidInput(what))?;
            put(buf, cursor, &fit_u16(value, what)?.to_be_bytes());
        }
        Ok(())
    }

    fn write_offset(
        &self,
        buf: &mut [u8],
        cursor: &mut usize,
        value: u64,
        what: &'static str,
    ) -> Result<()> {
        if self.long_offsets {
            put(buf, cursor, &value.to_be_bytes());
        } else {
            let value = u32::try_from(value).map_err(|_| Error::InvalidInput(what))?;
            put(buf, cursor, &value.to_be_bytes());
        }
        Ok(())
    }
}

impl<'a> Parse<'a> for FragmentRandomAccessBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "afra";
        let (version, flags, body) = full_box_body(bytes, &AFRA, what)?;
        let mut cursor = Reader::new(body);
        let mut bits = BitReader::new(cursor.bytes(U8_LEN, what)?);
        let long_ids = bits.read_bool("long_ids").map_err(bit_error(what))?;
        let long_offsets = bits.read_bool("long_offsets").map_err(bit_error(what))?;
        let global_entries_present = bits
            .read_bool("global_entries_present")
            .map_err(bit_error(what))?;
        let reserved = narrow_u8(
            bits.read_bits(AFRA_RESERVED_BITS, "reserved")
                .map_err(bit_error(what))?,
            what,
        )?;
        let time_scale = cursor.u32("time_scale")?;
        let mut shell = Self {
            version,
            flags,
            long_ids,
            long_offsets,
            global_entries_present,
            reserved,
            time_scale,
            entries: Vec::new(),
            global_entries: Vec::new(),
            trailing: Vec::new(),
            header_form: header_form(bytes)?,
        };
        let count = cursor.u32("count")? as usize;
        if count.saturating_mul(U64_LEN + shell.offset_len()) > cursor.remaining() {
            return Err(Error::InvalidInput("afra EntryCount exceeds the box"));
        }
        let mut entries = Vec::with_capacity(count);
        for _ in 0..count {
            let time = cursor.u64("time")?;
            let offset = shell.read_offset(&mut cursor, what)?;
            entries.push(AfraEntry::new(time, offset));
        }
        let mut global_entries = Vec::new();
        if global_entries_present {
            let count = cursor.u32("count")? as usize;
            let min =
                U64_LEN + shell.id_len() + shell.id_len() + shell.offset_len() + shell.offset_len();
            if count.saturating_mul(min) > cursor.remaining() {
                return Err(Error::InvalidInput("afra GlobalEntryCount exceeds the box"));
            }
            global_entries.reserve(count);
            for _ in 0..count {
                let time = cursor.u64("time")?;
                let segment = shell.read_id(&mut cursor, what)?;
                let fragment = shell.read_id(&mut cursor, what)?;
                let afra_offset = shell.read_offset(&mut cursor, what)?;
                let offset_from_afra = shell.read_offset(&mut cursor, what)?;
                global_entries.push(GlobalAfraEntry::new(
                    time,
                    segment,
                    fragment,
                    afra_offset,
                    offset_from_afra,
                ));
            }
        }
        shell.entries = entries;
        shell.global_entries = global_entries;
        shell.trailing = cursor.rest().to_vec();
        Ok(shell)
    }
}

impl Serialize for FragmentRandomAccessBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len_for_form(self.payload_len(), self.header_form)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        if !self.global_entries_present && !self.global_entries.is_empty() {
            return Err(Error::InvalidInput(
                "afra global entries need the GlobalEntries flag",
            ));
        }
        let payload_len = self.payload_len();
        let need = box_len_for_form(payload_len, self.header_form);
        need_out(buf, need, "FragmentRandomAccessBox")?;
        let mut cursor = write_full_box_header_in_form(
            buf,
            &AFRA,
            payload_len,
            self.version,
            self.flags,
            self.header_form,
        )?;
        let mut packed = [0u8; U8_LEN];
        let mut bits = BitWriter::new(&mut packed);
        bits.write_bool(self.long_ids, "long_ids")
            .and_then(|()| bits.write_bool(self.long_offsets, "long_offsets"))
            .and_then(|()| bits.write_bool(self.global_entries_present, "global_entries_present"))
            .and_then(|()| {
                bits.write_bits(u64::from(self.reserved), AFRA_RESERVED_BITS, "reserved")
            })
            .map_err(bit_error("afra LongIDs/LongOffsets/GlobalEntries/Reserved"))?;
        put(buf, &mut cursor, &packed);
        put(buf, &mut cursor, &self.time_scale.to_be_bytes());
        put(
            buf,
            &mut cursor,
            &fit_u32(self.entries.len(), "EntryCount")?.to_be_bytes(),
        );
        for entry in &self.entries {
            put(buf, &mut cursor, &entry.time.to_be_bytes());
            self.write_offset(buf, &mut cursor, entry.offset, "Offset")?;
        }
        if self.global_entries_present {
            put(
                buf,
                &mut cursor,
                &fit_u32(self.global_entries.len(), "GlobalEntryCount")?.to_be_bytes(),
            );
            for entry in &self.global_entries {
                put(buf, &mut cursor, &entry.time.to_be_bytes());
                self.write_id(buf, &mut cursor, entry.segment, "Segment")?;
                self.write_id(buf, &mut cursor, entry.fragment, "Fragment")?;
                self.write_offset(buf, &mut cursor, entry.afra_offset, "AfraOffset")?;
                self.write_offset(buf, &mut cursor, entry.offset_from_afra, "OffsetFromAfra")?;
            }
        }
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

    /// Constructed from F4V 10.1 2.11.1: no installed tool writes `afra`.
    #[test]
    fn afra_short_fields_and_global_entries_round_trip() {
        let built = FragmentRandomAccessBox::new(
            1000,
            alloc::vec![AfraEntry::new(0, 0x100), AfraEntry::new(2000, 0x2000)],
            alloc::vec![GlobalAfraEntry::new(4000, 2, 7, 0x40, 0x80)],
        )
        .with_short_fields();
        let bytes = bytes_of(&built);
        assert_eq!(bytes[12], 0b0010_0000);
        assert_eq!(
            bytes.len(),
            8 + 4 + 1 + 4 + 4 + 2 * (8 + 4) + 4 + (8 + 2 + 2 + 4 + 4)
        );
        let read = FragmentRandomAccessBox::parse(&bytes).unwrap();
        assert_eq!(read, built);
        assert_eq!(read.global_entries()[0].fragment(), 7);
        let long = FragmentRandomAccessBox::new(
            1,
            alloc::vec![AfraEntry::new(1, u64::MAX)],
            alloc::vec![],
        );
        assert_eq!(
            FragmentRandomAccessBox::parse(&bytes_of(&long)).unwrap(),
            long
        );
        assert!(
            FragmentRandomAccessBox::new(
                1,
                alloc::vec![AfraEntry::new(1, u64::MAX)],
                alloc::vec![]
            )
            .with_short_fields()
            .serialize_into(&mut [0u8; 64])
            .is_err()
        );
    }

    /// Constructed from 2.11.2.2: a zero-duration entry carries its
    /// discontinuity indicator.
    #[test]
    fn afrt_discontinuity_entry_round_trips() {
        let built = FragmentRunTableBox::new(
            1000,
            alloc::vec![AdobeString::new(b"hi")],
            alloc::vec![
                FragmentRunEntry::new(1, 0, 4000),
                FragmentRunEntry::discontinuity(0, 0, Discontinuity::EndOfPresentation),
            ],
        );
        let bytes = bytes_of(&built);
        let read = FragmentRunTableBox::parse(&bytes).unwrap();
        assert_eq!(read, built);
        assert_eq!(
            read.entries()[1].discontinuity_indicator(),
            Some(Discontinuity::EndOfPresentation)
        );
        assert_eq!(read.entries()[0].discontinuity_indicator(), None);
    }

    fn rewrap(fourcc: [u8; 4], body: &[u8], form: BoxHeaderForm) -> Vec<u8> {
        let header_len = if form == BoxHeaderForm::Largesize {
            16
        } else {
            8
        };
        let total = header_len + body.len();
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
        out.extend_from_slice(body);
        out
    }

    #[test]
    fn abst_header_forms_round_trip() {
        let built = BootstrapInfoBox::new(1, false, 1000, 0, b"", alloc::vec![], alloc::vec![]);
        let compact = bytes_of(&built);
        for form in [
            BoxHeaderForm::Compact,
            BoxHeaderForm::Largesize,
            BoxHeaderForm::ToEnd,
        ] {
            let bytes = rewrap(*b"abst", &compact[8..], form);
            let parsed = BootstrapInfoBox::parse(&bytes).unwrap();
            assert_eq!(parsed.header_form(), form);
            assert_eq!(bytes_of(&parsed), bytes, "{form:?} outer form survives");
        }
    }

    #[test]
    fn abst_afrt_child_header_forms_round_trip() {
        let child = FragmentRunTableBox::new(
            1000,
            alloc::vec![],
            alloc::vec![FragmentRunEntry::new(1, 0, 4000)],
        );
        let built =
            BootstrapInfoBox::new(1, false, 1000, 0, b"", alloc::vec![], alloc::vec![child]);
        let compact = bytes_of(&built);
        let at = compact
            .windows(4)
            .position(|window| window == b"afrt")
            .unwrap();
        let prefix = compact[8..at - 4].to_vec();
        let child_body = compact[at + 4..].to_vec();
        for form in [
            BoxHeaderForm::Compact,
            BoxHeaderForm::Largesize,
            BoxHeaderForm::ToEnd,
        ] {
            let mut body = prefix.clone();
            body.extend_from_slice(&rewrap(*b"afrt", &child_body, form));
            let bytes = rewrap(*b"abst", &body, BoxHeaderForm::Compact);
            let parsed = BootstrapInfoBox::parse(&bytes).unwrap();
            assert_eq!(parsed.fragment_run_tables()[0].header_form(), form);
            assert_eq!(bytes_of(&parsed), bytes, "{form:?} child form survives");
        }
    }

    #[test]
    fn asrt_header_forms_round_trip() {
        let body = [0u8; 9];
        for form in [
            BoxHeaderForm::Compact,
            BoxHeaderForm::Largesize,
            BoxHeaderForm::ToEnd,
        ] {
            let bytes = rewrap(*b"asrt", &body, form);
            let parsed = SegmentRunTableBox::parse(&bytes).unwrap();
            assert_eq!(parsed.header_form(), form);
            assert_eq!(bytes_of(&parsed), bytes, "{form:?} asrt form survives");
        }
    }

    #[test]
    fn labels_are_lossless() {
        assert_eq!(BootstrapProfile::from_value(1).to_string(), "range access");
        assert_eq!(
            BootstrapProfile::from_value(3).to_string(),
            "reserved(0x03)"
        );
        assert_eq!(Discontinuity::from_value(9).to_string(), "reserved(0x09)");
    }
}
