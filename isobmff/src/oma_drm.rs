//! The OMA DRM Content Format boxes — OMA-TS-DRM-DCF-V2_0_1-20080226-A
//! (DRM Content Format 2.0.1, Approved 2008-02-26).
//!
//! Common boxes (clause 5.2): the Common Headers box `ohdr` with its textual
//! headers and extended headers, the Group ID box `grpi`, the Mutable DRM
//! Information box `mdri` with the Transaction Tracking box `odtt` and the
//! Rights Object box `odrb`. Discrete Media profile (clause 6): the OMA DRM
//! Container `odrm`, the Discrete Media Headers box `odhe`, the Content Object
//! box `odda` and the `icnu`/`infu` user-data boxes. Continuous Media profile
//! (clause 7.1): the key management box `odkm` a `schi` carries and the access
//! unit format box `odaf`.
//!
//! Source: `private/specs/mp4-registered/oma-drm/OMA-TS-DRM_DCF-V2_0_1-20080226-A.pdf`.
//!
//! The encrypted content, the encrypted group key and a protected Rights
//! Object are opaque by definition of the format, so each is carried as its
//! bytes. Every reserved bit, extension box and trailing byte is carried as
//! read, and `odrm`/`odda` keep the 64-bit header form the format requires,
//! so a rewritten box is byte-identical.

use alloc::vec::Vec;

use broadcast_core::len::{fit_u8, fit_u16, need_in, need_out};
use broadcast_core::wire::Reader;
use broadcast_core::{Parse, ParseWith, Serialize};

use crate::box_support::{
    OpaqueBox, box_len_in_form, capture_children, full_box_body, put, same_bytes, typed_child,
    write_header_in_form,
};
use crate::box_types::{
    BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, BoxIter, FULLBOX_EXTRA_SIZE, FULLBOX_FLAGS_MASK, box_len,
    parse_box, write_full_box_header,
};
use crate::error::{Error, Result};
use crate::limits::Limits;
use crate::metadata::Udta;
use crate::metadata::udta::UdtaChild;

/// `ohdr`, the Common Headers box (5.2.1).
pub const OHDR: [u8; BOX_TYPE_SIZE] = *b"ohdr";
/// `grpi`, the Group ID box (5.2.3.1).
pub const GRPI: [u8; BOX_TYPE_SIZE] = *b"grpi";
/// `mdri`, the Mutable DRM Information box (5.2.4).
pub const MDRI: [u8; BOX_TYPE_SIZE] = *b"mdri";
/// `odtt`, the Transaction Tracking box (5.2.4.1).
pub const ODTT: [u8; BOX_TYPE_SIZE] = *b"odtt";
/// `odrb`, the Rights Object box (5.2.4.2).
pub const ODRB: [u8; BOX_TYPE_SIZE] = *b"odrb";
/// `odrm`, the OMA DRM Container box (6.3.1).
pub const ODRM: [u8; BOX_TYPE_SIZE] = *b"odrm";
/// `odhe`, the Discrete Media Headers box (6.3.2).
pub const ODHE: [u8; BOX_TYPE_SIZE] = *b"odhe";
/// `icnu`, the IconURI box (6.3.2.3.5).
pub const ICNU: [u8; BOX_TYPE_SIZE] = *b"icnu";
/// `infu`, the InfoURL box (6.3.2.3.6).
pub const INFU: [u8; BOX_TYPE_SIZE] = *b"infu";
/// `odda`, the Content Object box (6.3.3).
pub const ODDA: [u8; BOX_TYPE_SIZE] = *b"odda";
/// `odkm`, the OMA DRM key management box (7.1.3).
pub const ODKM: [u8; BOX_TYPE_SIZE] = *b"odkm";
/// `odaf`, the Access Unit Format box (7.1.3.2).
pub const ODAF: [u8; BOX_TYPE_SIZE] = *b"odaf";
/// `udta`, the user data box `odhe` may carry (6.3.2.3).
const UDTA: [u8; BOX_TYPE_SIZE] = *b"udta";
/// `ccid`, the OMA ContentID box (5.2.4.3.1).
pub const CCID: [u8; BOX_TYPE_SIZE] = *b"ccid";
/// `cvru`, the OMA CoverURI box (6.3.2.3.4).
pub const CVRU: [u8; BOX_TYPE_SIZE] = *b"cvru";
/// `lrcu`, the OMA LyricsURI box (6.3.2.3.5).
pub const LRCU: [u8; BOX_TYPE_SIZE] = *b"lrcu";

const U8_LEN: usize = 1;
const U16_LEN: usize = core::mem::size_of::<u16>();
const U64_LEN: usize = core::mem::size_of::<u64>();
/// `ohdr`'s fixed fields: method, padding, plaintext length and three
/// lengths.
const OHDR_FIXED_LEN: usize = U8_LEN + U8_LEN + U64_LEN + U16_LEN + U16_LEN + U16_LEN;
/// `grpi`'s fixed fields: `GroupIDLength`, `GKEncryptionMethod`, `GKLength`.
const GRPI_FIXED_LEN: usize = U16_LEN + U8_LEN + U16_LEN;
/// `odaf`'s three bytes.
const ODAF_LEN: usize = 3;
/// `TransactionID` is 16 characters.
pub const TRANSACTION_ID_LEN: usize = 16;
/// The `odhe` flag that says a user data box follows the common headers.
pub const ODHE_USER_DATA_FLAG: u32 = 0x00_0001;
/// The terminator of one textual header.
const NUL: u8 = 0;
/// The separator between a textual header's name and value.
const COLON: u8 = b':';
/// `SelectiveEncryption` is the top bit of `odaf`'s first byte.
const SELECTIVE_ENCRYPTION_BIT: u8 = 0x80;
/// The 7 reserved bits below it.
const ODAF_RESERVED_MASK: u8 = 0x7F;

const NULL_METHOD: u8 = 0x00;
const AES_128_CBC: u8 = 0x01;
const AES_128_CTR: u8 = 0x02;
const PADDING_NONE: u8 = 0x00;
const PADDING_RFC_2630: u8 = 0x01;

/// `EncryptionMethod` / `GKEncryptionMethod` (5.2.1.2, table 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum EncryptionMethod {
    /// `0x00`: no encryption.
    Null,
    /// `0x01`: AES-128 in CBC mode.
    Aes128Cbc,
    /// `0x02`: AES-128 in counter mode.
    Aes128Ctr,
    /// A value table 1 does not define.
    Reserved(u8),
}

impl EncryptionMethod {
    /// The method a wire value names.
    #[must_use]
    pub const fn from_value(value: u8) -> Self {
        match value {
            NULL_METHOD => Self::Null,
            AES_128_CBC => Self::Aes128Cbc,
            AES_128_CTR => Self::Aes128Ctr,
            other => Self::Reserved(other),
        }
    }

    /// The wire value.
    #[must_use]
    pub const fn value(self) -> u8 {
        match self {
            Self::Null => NULL_METHOD,
            Self::Aes128Cbc => AES_128_CBC,
            Self::Aes128Ctr => AES_128_CTR,
            Self::Reserved(v) => v,
        }
    }

    /// The table 1 algorithm id.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Null => "NULL",
            Self::Aes128Cbc => "AES_128_CBC",
            Self::Aes128Ctr => "AES_128_CTR",
            Self::Reserved(_) => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(EncryptionMethod, Reserved);

/// `PaddingScheme` (5.2.1.3, table 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum PaddingScheme {
    /// `0x00`: no padding.
    None,
    /// `0x01`: padding according to RFC 2630.
    Rfc2630,
    /// A value table 2 does not define.
    Reserved(u8),
}

impl PaddingScheme {
    /// The scheme a wire value names.
    #[must_use]
    pub const fn from_value(value: u8) -> Self {
        match value {
            PADDING_NONE => Self::None,
            PADDING_RFC_2630 => Self::Rfc2630,
            other => Self::Reserved(other),
        }
    }

    /// The wire value.
    #[must_use]
    pub const fn value(self) -> u8 {
        match self {
            Self::None => PADDING_NONE,
            Self::Rfc2630 => PADDING_RFC_2630,
            Self::Reserved(v) => v,
        }
    }

    /// The table 2 padding scheme.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Rfc2630 => "RFC_2630",
            Self::Reserved(_) => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(PaddingScheme, Reserved);

/// One textual header (5.2.2): a name and a value, both UTF-8.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct TextualHeader {
    name: Vec<u8>,
    value: Vec<u8>,
}

impl TextualHeader {
    /// Build one; the name must hold no colon and neither may hold a NUL.
    #[must_use]
    pub fn new(name: Vec<u8>, value: Vec<u8>) -> Self {
        Self { name, value }
    }

    /// The header name.
    #[must_use]
    pub fn header_name(&self) -> &[u8] {
        &self.name
    }

    /// The header value (everything after the first colon).
    #[must_use]
    pub fn value(&self) -> &[u8] {
        &self.value
    }
}

/// The `TextualHeaders` field of an `ohdr` (5.2.2).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum TextualHeaders {
    /// `Name:Value` pairs, each terminated by a NUL, in priority order.
    Headers(Vec<TextualHeader>),
    /// A field that does not follow the 5.2.2 grammar, kept as read.
    Unstructured(Vec<u8>),
}

impl TextualHeaders {
    /// Which form the field takes.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Headers(_) => "headers",
            Self::Unstructured(_) => "unstructured",
        }
    }

    fn parse(bytes: &[u8]) -> Self {
        let Some(body) = bytes.strip_suffix(&[NUL]) else {
            return if bytes.is_empty() {
                Self::Headers(Vec::new())
            } else {
                Self::Unstructured(bytes.to_vec())
            };
        };
        let mut headers = Vec::new();
        for pair in body.split(|b| *b == NUL) {
            let Some(at) = pair.iter().position(|b| *b == COLON) else {
                return Self::Unstructured(bytes.to_vec());
            };
            headers.push(TextualHeader {
                name: pair[..at].to_vec(),
                value: pair[at + 1..].to_vec(),
            });
        }
        Self::Headers(headers)
    }

    fn len(&self) -> usize {
        match self {
            Self::Headers(headers) => headers
                .iter()
                .map(|h| h.name.len() + U8_LEN + h.value.len() + U8_LEN)
                .sum(),
            Self::Unstructured(bytes) => bytes.len(),
        }
    }

    fn write(&self, buf: &mut [u8], cursor: &mut usize) -> Result<()> {
        match self {
            Self::Headers(headers) => {
                for header in headers {
                    if header.name.contains(&COLON)
                        || header.name.contains(&NUL)
                        || header.value.contains(&NUL)
                    {
                        return Err(Error::InvalidInput("textual header holds a separator"));
                    }
                    put(buf, cursor, &header.name);
                    put(buf, cursor, &[COLON]);
                    put(buf, cursor, &header.value);
                    put(buf, cursor, &[NUL]);
                }
            }
            Self::Unstructured(bytes) => put(buf, cursor, bytes),
        }
        Ok(())
    }
}

broadcast_core::impl_spec_display!(TextualHeaders);

// ---------------------------------------------------------------------------
// ccid, cvru, lrcu — OMA DRM DCF V2.1
// ---------------------------------------------------------------------------

/// `ccid`, the OMA DRM ContentID box (clause 5.2.4.3.1). A FullBox in
/// `udta` with a `ContentIDLength` (16 bits) and that many string bytes.
/// This is a different layout from ISO/IEC 14496-12:2026's `ccid`; the owning
/// container chooses which one is parsed.
///
/// The version is not fixed by the specification, but flags must be zero
/// and within the 24-bit FullBox width so serialization is parseable.
///
/// Spec-only: implemented from OMA DRM DCF V2.1, not yet verified against a
/// real file.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ContentIdBox {
    version: u8,
    flags: u32,
    content_id: Vec<u8>,
}

impl ContentIdBox {
    /// Build an OMA ContentID from its identity string.
    ///
    /// # Errors
    /// A `content_id` longer than its 16-bit length field.
    pub fn new(content_id: Vec<u8>) -> Result<Self> {
        fit_u16(content_id.len(), "ContentIDLength")?;
        Ok(Self {
            version: 0,
            flags: 0,
            content_id,
        })
    }

    /// Set the FullBox version.
    #[must_use]
    pub fn with_version(mut self, version: u8) -> Self {
        self.version = version;
        self
    }

    /// Set the FullBox flags. OMA DRM states zero, but the parser carries
    /// the flags verbatim, so any 24-bit value remains parseable.
    ///
    /// # Errors
    /// Flags wider than 24 bits.
    pub fn with_flags(mut self, flags: u32) -> Result<Self> {
        broadcast_core::len::fit_mask(flags, FULLBOX_FLAGS_MASK, "flags")?;
        self.flags = flags;
        Ok(self)
    }

    /// FullBox version.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// FullBox flags.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// `ContentID`, `ContentIDLength` bytes long on the wire.
    #[must_use]
    pub fn content_id(&self) -> &[u8] {
        &self.content_id
    }
}

impl<'a> Parse<'a> for ContentIdBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (version, flags, body) = full_box_body(bytes, &CCID, "ccid")?;
        need_in(body, U16_LEN, "ContentIDLength")?;
        let len = usize::from(Reader::at(body, 0).u16("ContentIDLength")?);
        need_in(body, U16_LEN + len, "ContentID")?;
        if body.len() != U16_LEN + len {
            return Err(Error::InvalidInput("ccid has bytes past ContentID"));
        }
        Ok(Self {
            version,
            flags,
            content_id: body[U16_LEN..].to_vec(),
        })
    }
}

impl Serialize for ContentIdBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + U16_LEN + self.content_id.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "ContentIdBox")?;
        let mut cursor = write_full_box_header(buf, &CCID, need, self.version, self.flags, false)?;
        let len = fit_u16(self.content_id.len(), "ContentIDLength")?;
        put(buf, &mut cursor, &len.to_be_bytes());
        put(buf, &mut cursor, &self.content_id);
        Ok(cursor)
    }
}

/// The two OMA DRM URI boxes: `cvru` (CoverURI) and `lrcu` (LyricsURI),
/// clauses 6.3.2.3.4 and 6.3.2.3.5.
///
/// Spec-only: implemented from OMA DRM DCF V2.1, not yet verified against a real file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum UriBoxKind {
    /// `cvru`, a URI for artwork.
    Cover,
    /// `lrcu`, a URI for lyrics text.
    Lyrics,
}

impl UriBoxKind {
    /// The spec label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Cover => "cvru",
            Self::Lyrics => "lrcu",
        }
    }

    /// The box four-CC.
    #[must_use]
    pub const fn fourcc(self) -> [u8; BOX_TYPE_SIZE] {
        match self {
            Self::Cover => CVRU,
            Self::Lyrics => LRCU,
        }
    }
}

broadcast_core::impl_spec_display!(UriBoxKind);

/// `cvru` / `lrcu`, the OMA DRM URI boxes (clauses 6.3.2.3.4 and
/// 6.3.2.3.5). A FullBox whose URI is UTF-8 and runs to the end of the
/// box; the standard specifies no terminator.
///
/// The version is not fixed by the specification, but flags must be zero
/// and within the 24-bit FullBox width so serialization is parseable.
///
/// Spec-only: implemented from OMA DRM DCF V2.1, not yet verified against a
/// real file.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct OmaUriBox {
    kind: UriBoxKind,
    version: u8,
    flags: u32,
    uri: Vec<u8>,
}

impl OmaUriBox {
    /// Build a `cvru`/`lrcu` from its box kind and UTF-8 URI.
    ///
    /// # Errors
    /// A URI that is not UTF-8.
    pub fn new(kind: UriBoxKind, uri: Vec<u8>) -> Result<Self> {
        core::str::from_utf8(&uri).map_err(|_| Error::InvalidInput("OMA URI is not UTF-8"))?;
        Ok(Self {
            kind,
            version: 0,
            flags: 0,
            uri,
        })
    }

    /// Set the FullBox version.
    #[must_use]
    pub fn with_version(mut self, version: u8) -> Self {
        self.version = version;
        self
    }

    /// Set the FullBox flags. OMA DRM states zero, but the parser carries
    /// the flags verbatim, so any 24-bit value remains parseable.
    ///
    /// # Errors
    /// Flags wider than 24 bits.
    pub fn with_flags(mut self, flags: u32) -> Result<Self> {
        broadcast_core::len::fit_mask(flags, FULLBOX_FLAGS_MASK, "flags")?;
        self.flags = flags;
        Ok(self)
    }

    /// Which URI box this is, selected by the containing `udta`.
    #[must_use]
    pub const fn kind(&self) -> UriBoxKind {
        self.kind
    }

    /// FullBox version.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// FullBox flags.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// The URI bytes, UTF-8 as the standard requires.
    #[must_use]
    pub fn uri(&self) -> &[u8] {
        &self.uri
    }

    /// Parse the body of a `cvru`/`lrcu` of the given kind.
    pub fn parse_body(kind: UriBoxKind, body: &[u8]) -> Result<Self> {
        need_in(body, FULLBOX_EXTRA_SIZE, kind.name())?;
        let uri = &body[FULLBOX_EXTRA_SIZE..];
        core::str::from_utf8(uri).map_err(|_| Error::InvalidInput("OMA URI is not UTF-8"))?;
        Ok(Self {
            kind,
            version: body[0],
            flags: Reader::at(body, 1).u24("flags")?,
            uri: uri.to_vec(),
        })
    }
}

impl<'a> Parse<'a> for OmaUriBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let item = parse_box(bytes)?.0;
        let kind = if item.four_cc() == CVRU {
            UriBoxKind::Cover
        } else if item.four_cc() == LRCU {
            UriBoxKind::Lyrics
        } else {
            return Err(Error::UnexpectedBox {
                expected: "cvru or lrcu",
            });
        };
        Self::parse_body(kind, item.body)
    }
}

impl Serialize for OmaUriBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + self.uri.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "OmaUriBox")?;
        let mut cursor = write_full_box_header(
            buf,
            &self.kind.fourcc(),
            need,
            self.version,
            self.flags,
            false,
        )?;
        put(buf, &mut cursor, &self.uri);
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// grpi — 5.2.3.1
// ---------------------------------------------------------------------------

/// `grpi`, the Group ID box (5.2.3.1).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct GroupIdBox {
    version: u8,
    flags: u32,
    gk_encryption_method: EncryptionMethod,
    group_id: Vec<u8>,
    group_key: Vec<u8>,
    trailing: Vec<u8>,
}

impl GroupIdBox {
    /// Build a version-0 box.
    #[must_use]
    pub fn new(
        gk_encryption_method: EncryptionMethod,
        group_id: Vec<u8>,
        group_key: Vec<u8>,
    ) -> Self {
        Self {
            version: 0,
            flags: 0,
            gk_encryption_method,
            group_id,
            group_key,
            trailing: Vec::new(),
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

    /// `GKEncryptionMethod`.
    #[must_use]
    pub const fn gk_encryption_method(&self) -> EncryptionMethod {
        self.gk_encryption_method
    }

    /// `GroupID`, a US-ASCII URI.
    #[must_use]
    pub fn group_id(&self) -> &[u8] {
        &self.group_id
    }

    /// `GroupKey`: the encrypted group key with its IV or counter.
    #[must_use]
    pub fn group_key(&self) -> &[u8] {
        &self.group_key
    }

    /// Bytes past `GroupKey`, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for GroupIdBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "grpi";
        let (version, flags, body) = full_box_body(bytes, &GRPI, what)?;
        let group_id_len = usize::from(Reader::at(body, 0).u16(what)?);
        let mut r = Reader::at(body, U16_LEN);
        let gk_encryption_method = EncryptionMethod::from_value(r.u8(what)?);
        let gk_len = usize::from(r.u16(what)?);
        let group_id = r.bytes(group_id_len, what)?.to_vec();
        let group_key = r.bytes(gk_len, what)?.to_vec();
        Ok(Self {
            version,
            flags,
            gk_encryption_method,
            group_id,
            group_key,
            trailing: body[r.position()..].to_vec(),
        })
    }
}

impl Serialize for GroupIdBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + FULLBOX_EXTRA_SIZE
                + GRPI_FIXED_LEN
                + self.group_id.len()
                + self.group_key.len()
                + self.trailing.len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "GroupIdBox")?;
        let mut cursor = write_full_box_header(buf, &GRPI, need, self.version, self.flags, false)?;
        put(
            buf,
            &mut cursor,
            &fit_u16(self.group_id.len(), "GroupIDLength")?.to_be_bytes(),
        );
        put(buf, &mut cursor, &[self.gk_encryption_method.value()]);
        put(
            buf,
            &mut cursor,
            &fit_u16(self.group_key.len(), "GKLength")?.to_be_bytes(),
        );
        put(buf, &mut cursor, &self.group_id);
        put(buf, &mut cursor, &self.group_key);
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

/// One box of an `ohdr`'s `ExtendedHeaders` (5.2.3).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum ExtendedHeader {
    /// The Group ID box.
    GroupId(GroupIdBox),
    /// Any other box, kept as read.
    Other(OpaqueBox),
}

impl ExtendedHeader {
    /// The box type as text.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::GroupId(_) => "grpi",
            Self::Other(_) => "other",
        }
    }
}

broadcast_core::impl_spec_display!(ExtendedHeader);

impl Serialize for ExtendedHeader {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        match self {
            Self::GroupId(b) => b.serialized_len(),
            Self::Other(b) => b.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::GroupId(b) => b.serialize_into(buf),
            Self::Other(b) => b.serialize_into(buf),
        }
    }
}

// ---------------------------------------------------------------------------
// ohdr — 5.2.1
// ---------------------------------------------------------------------------

/// `ohdr`, the Common Headers box (5.2.1).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct CommonHeadersBox {
    version: u8,
    flags: u32,
    encryption_method: EncryptionMethod,
    padding_scheme: PaddingScheme,
    plaintext_length: u64,
    content_id: Vec<u8>,
    rights_issuer_url: Vec<u8>,
    textual_headers: TextualHeaders,
    extended_headers: Vec<ExtendedHeader>,
    trailing: Vec<u8>,
}

impl CommonHeadersBox {
    /// Build a version-0 box with no textual or extended headers.
    #[must_use]
    pub fn new(
        encryption_method: EncryptionMethod,
        padding_scheme: PaddingScheme,
        plaintext_length: u64,
        content_id: Vec<u8>,
        rights_issuer_url: Vec<u8>,
    ) -> Self {
        Self {
            version: 0,
            flags: 0,
            encryption_method,
            padding_scheme,
            plaintext_length,
            content_id,
            rights_issuer_url,
            textual_headers: TextualHeaders::Headers(Vec::new()),
            extended_headers: Vec::new(),
            trailing: Vec::new(),
        }
    }

    /// Set the textual headers.
    #[must_use]
    pub fn with_textual_headers(mut self, headers: TextualHeaders) -> Self {
        self.textual_headers = headers;
        self
    }

    /// Append an extended header box.
    #[must_use]
    pub fn with_extended_header(mut self, header: ExtendedHeader) -> Self {
        self.extended_headers.push(header);
        self
    }

    /// The FullBox version (0 for 2.0.1).
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// The FullBox flags.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// `EncryptionMethod`.
    #[must_use]
    pub const fn encryption_method(&self) -> EncryptionMethod {
        self.encryption_method
    }

    /// `PaddingScheme`.
    #[must_use]
    pub const fn padding_scheme(&self) -> PaddingScheme {
        self.padding_scheme
    }

    /// `PlaintextLength`.
    #[must_use]
    pub const fn plaintext_length(&self) -> u64 {
        self.plaintext_length
    }

    /// `ContentID`, a US-ASCII `cid` URL.
    #[must_use]
    pub fn content_id(&self) -> &[u8] {
        &self.content_id
    }

    /// `RightsIssuerURL`, US-ASCII.
    #[must_use]
    pub fn rights_issuer_url(&self) -> &[u8] {
        &self.rights_issuer_url
    }

    /// `TextualHeaders`.
    #[must_use]
    pub const fn textual_headers(&self) -> &TextualHeaders {
        &self.textual_headers
    }

    /// `ExtendedHeaders`, in wire order.
    #[must_use]
    pub fn extended_headers(&self) -> &[ExtendedHeader] {
        &self.extended_headers
    }

    /// The Group ID box among the extended headers.
    #[must_use]
    pub fn group_id(&self) -> Option<&GroupIdBox> {
        self.extended_headers.iter().find_map(|h| match h {
            ExtendedHeader::GroupId(g) => Some(g),
            ExtendedHeader::Other(_) => None,
        })
    }

    /// Bytes after the extended headers that are not a complete box.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for CommonHeadersBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "ohdr";
        let (version, flags, body) = full_box_body(bytes, &OHDR, what)?;
        let mut r = Reader::at(body, 0usize);
        let encryption_method = EncryptionMethod::from_value(r.u8(what)?);
        let padding_scheme = PaddingScheme::from_value(r.u8(what)?);
        let plaintext_length = r.u64(what)?;
        let content_id_len = usize::from(r.u16(what)?);
        let rights_issuer_len = usize::from(r.u16(what)?);
        let textual_len = usize::from(r.u16(what)?);
        let content_id = r.bytes(content_id_len, what)?.to_vec();
        let rights_issuer_url = r.bytes(rights_issuer_len, what)?.to_vec();
        let textual_headers = TextualHeaders::parse(r.bytes(textual_len, what)?);
        let (boxes, trailing) = capture_children(&body[r.position()..]).into_parts();
        let extended_headers = boxes
            .into_iter()
            .map(|opaque| {
                if opaque.box_type == GRPI
                    && let Some(group) = typed_child::<GroupIdBox>(&opaque)
                {
                    return ExtendedHeader::GroupId(group);
                }
                ExtendedHeader::Other(opaque)
            })
            .collect();
        Ok(Self {
            version,
            flags,
            encryption_method,
            padding_scheme,
            plaintext_length,
            content_id,
            rights_issuer_url,
            textual_headers,
            extended_headers,
            trailing,
        })
    }
}

impl Serialize for CommonHeadersBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + FULLBOX_EXTRA_SIZE
                + OHDR_FIXED_LEN
                + self.content_id.len()
                + self.rights_issuer_url.len()
                + self.textual_headers.len()
                + self
                    .extended_headers
                    .iter()
                    .map(Serialize::serialized_len)
                    .sum::<usize>()
                + self.trailing.len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "CommonHeadersBox")?;
        let mut cursor = write_full_box_header(buf, &OHDR, need, self.version, self.flags, false)?;
        put(
            buf,
            &mut cursor,
            &[self.encryption_method.value(), self.padding_scheme.value()],
        );
        put(buf, &mut cursor, &self.plaintext_length.to_be_bytes());
        for (len, what) in [
            (self.content_id.len(), "ContentIDLength"),
            (self.rights_issuer_url.len(), "RightsIssuerURLLength"),
            (self.textual_headers.len(), "TextualHeadersLength"),
        ] {
            put(buf, &mut cursor, &fit_u16(len, what)?.to_be_bytes());
        }
        put(buf, &mut cursor, &self.content_id);
        put(buf, &mut cursor, &self.rights_issuer_url);
        self.textual_headers.write(buf, &mut cursor)?;
        for header in &self.extended_headers {
            cursor += header.serialize_into(&mut buf[cursor..])?;
        }
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// odaf / odkm — 7.1.3
// ---------------------------------------------------------------------------

/// `odaf`, the Access Unit Format box (7.1.3.2): the layout of the
/// `OMADRMAUHeader` before each access unit.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct AuFormatBox {
    version: u8,
    flags: u32,
    selective_encryption: bool,
    reserved: u8,
    key_indicator_length: u8,
    iv_length: u8,
    trailing: Vec<u8>,
}

impl AuFormatBox {
    /// Build a version-0 box.
    #[must_use]
    pub fn new(selective_encryption: bool, key_indicator_length: u8, iv_length: u8) -> Self {
        Self {
            version: 0,
            flags: 0,
            selective_encryption,
            reserved: 0,
            key_indicator_length,
            iv_length,
            trailing: Vec::new(),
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

    /// `SelectiveEncryption`.
    #[must_use]
    pub const fn selective_encryption(&self) -> bool {
        self.selective_encryption
    }

    /// The 7 reserved bits, as read.
    #[must_use]
    pub const fn reserved(&self) -> u8 {
        self.reserved
    }

    /// `KeyIndicatorLength`, in bytes.
    #[must_use]
    pub const fn key_indicator_length(&self) -> u8 {
        self.key_indicator_length
    }

    /// `IVLength`, in bytes.
    #[must_use]
    pub const fn iv_length(&self) -> u8 {
        self.iv_length
    }

    /// Bytes past the declared fields, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for AuFormatBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "odaf";
        let (version, flags, body) = full_box_body(bytes, &ODAF, what)?;
        let mut r = Reader::at(body, 0usize);
        let fields = r.bytes(ODAF_LEN, what)?;
        Ok(Self {
            version,
            flags,
            selective_encryption: fields[0] & SELECTIVE_ENCRYPTION_BIT != 0,
            reserved: fields[0] & ODAF_RESERVED_MASK,
            key_indicator_length: fields[1],
            iv_length: fields[ODAF_LEN - 1],
            trailing: body[r.position()..].to_vec(),
        })
    }
}

impl Serialize for AuFormatBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + ODAF_LEN + self.trailing.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "AuFormatBox")?;
        if self.reserved > ODAF_RESERVED_MASK {
            return Err(Error::InvalidInput("odaf reserved wider than 7 bits"));
        }
        let mut cursor = write_full_box_header(buf, &ODAF, need, self.version, self.flags, false)?;
        let first = if self.selective_encryption {
            SELECTIVE_ENCRYPTION_BIT
        } else {
            0
        } | self.reserved;
        put(
            buf,
            &mut cursor,
            &[first, self.key_indicator_length, self.iv_length],
        );
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

/// One child of an `odkm` box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum KmsChild {
    /// The common headers.
    Headers(CommonHeadersBox),
    /// The access unit format.
    AuFormat(AuFormatBox),
    /// Any other box, kept as read.
    Other(OpaqueBox),
}

impl KmsChild {
    /// The box type as text.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Headers(_) => "ohdr",
            Self::AuFormat(_) => "odaf",
            Self::Other(_) => "other",
        }
    }
}

broadcast_core::impl_spec_display!(KmsChild);

impl Serialize for KmsChild {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        match self {
            Self::Headers(b) => b.serialized_len(),
            Self::AuFormat(b) => b.serialized_len(),
            Self::Other(b) => b.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::Headers(b) => b.serialize_into(buf),
            Self::AuFormat(b) => b.serialize_into(buf),
            Self::Other(b) => b.serialize_into(buf),
        }
    }
}

/// `odkm`, the OMA DRM key management box (7.1.3): the first box of a PDCF
/// track's `schi`.
///
/// 7.1.3 places the common headers first and the access unit format second;
/// Bento4's `mp4encrypt` writes them the other way round, so the children
/// are kept in wire order and found by type.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct KmsBox {
    version: u8,
    flags: u32,
    children: Vec<KmsChild>,
    trailing: Vec<u8>,
}

impl KmsBox {
    /// Build a version-0 box with the common headers first and the access
    /// unit format, when given, second.
    #[must_use]
    pub fn new(headers: CommonHeadersBox, au_format: Option<AuFormatBox>) -> Self {
        let mut children = alloc::vec![KmsChild::Headers(headers)];
        children.extend(au_format.map(KmsChild::AuFormat));
        Self {
            version: 0,
            flags: 0,
            children,
            trailing: Vec::new(),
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
    pub fn children(&self) -> &[KmsChild] {
        &self.children
    }

    /// The common headers.
    #[must_use]
    pub fn headers(&self) -> Option<&CommonHeadersBox> {
        self.children.iter().find_map(|c| match c {
            KmsChild::Headers(h) => Some(h),
            _ => None,
        })
    }

    /// The access unit format.
    #[must_use]
    pub fn au_format(&self) -> Option<&AuFormatBox> {
        self.children.iter().find_map(|c| match c {
            KmsChild::AuFormat(a) => Some(a),
            _ => None,
        })
    }

    /// Bytes after the boxes that are not a complete box.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for KmsBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (version, flags, body) = full_box_body(bytes, &ODKM, "odkm")?;
        let (boxes, trailing) = capture_children(body).into_parts();
        let children = boxes
            .into_iter()
            .map(|child| match child.box_type {
                OHDR => typed_child::<CommonHeadersBox>(&child)
                    .map_or(KmsChild::Other(child), KmsChild::Headers),
                ODAF => typed_child::<AuFormatBox>(&child)
                    .map_or(KmsChild::Other(child), KmsChild::AuFormat),
                _ => KmsChild::Other(child),
            })
            .collect();
        Ok(Self {
            version,
            flags,
            children,
            trailing,
        })
    }
}

impl Serialize for KmsBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + FULLBOX_EXTRA_SIZE
                + self
                    .children
                    .iter()
                    .map(Serialize::serialized_len)
                    .sum::<usize>()
                + self.trailing.len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "KmsBox")?;
        let mut cursor = write_full_box_header(buf, &ODKM, need, self.version, self.flags, false)?;
        for child in &self.children {
            cursor += child.serialize_into(&mut buf[cursor..])?;
        }
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// icnu / infu — 6.3.2.3.5, 6.3.2.3.6
// ---------------------------------------------------------------------------

/// Which of the two URI user-data boxes a [`UriUserDataBox`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum UriUserDataKind {
    /// `icnu`: where an icon for the content may be retrieved.
    IconUri,
    /// `infu`: where more information about the content is.
    InfoUrl,
}

impl UriUserDataKind {
    /// The box type.
    #[must_use]
    pub const fn fourcc(self) -> [u8; BOX_TYPE_SIZE] {
        match self {
            Self::IconUri => ICNU,
            Self::InfoUrl => INFU,
        }
    }

    /// The box type as text.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::IconUri => "icnu",
            Self::InfoUrl => "infu",
        }
    }
}

broadcast_core::impl_spec_display!(UriUserDataKind);

/// `icnu` (`OMADRMIconURI`, 6.3.2.3.5) or `infu` (`OMADRMInfoURL`,
/// 6.3.2.3.6): a UTF-8 URI running to the end of the box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct UriUserDataBox {
    kind: UriUserDataKind,
    version: u8,
    flags: u32,
    uri: Vec<u8>,
}

impl UriUserDataBox {
    /// Build a version-0 box.
    #[must_use]
    pub fn new(kind: UriUserDataKind, uri: Vec<u8>) -> Self {
        Self {
            kind,
            version: 0,
            flags: 0,
            uri,
        }
    }

    /// Icon URI or info URL.
    #[must_use]
    pub const fn kind(&self) -> UriUserDataKind {
        self.kind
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

    /// The URI.
    #[must_use]
    pub fn uri(&self) -> &[u8] {
        &self.uri
    }

    /// Parse a box of the given kind from its body (after the box header).
    pub fn parse_body(kind: UriUserDataKind, body: &[u8]) -> Result<Self> {
        let what = "icnu/infu";
        let version = *body.first().ok_or(Error::InvalidInput(what))?;
        let mut r = Reader::at(body, 0usize);
        let head = r.bytes(FULLBOX_EXTRA_SIZE, what)?;
        Ok(Self {
            kind,
            version,
            flags: Reader::at(head, U8_LEN).u24("u24 field")?,
            uri: body[r.position()..].to_vec(),
        })
    }
}

impl<'a> Parse<'a> for UriUserDataBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let item = parse_box(bytes)?.0;
        let kind = match &item.four_cc() {
            b"icnu" => UriUserDataKind::IconUri,
            b"infu" => UriUserDataKind::InfoUrl,
            _ => return Err(Error::InvalidInput("icnu/infu")),
        };
        Self::parse_body(kind, item.body)
    }
}

impl Serialize for UriUserDataBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + self.uri.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "UriUserDataBox")?;
        let mut cursor = write_full_box_header(
            buf,
            &self.kind.fourcc(),
            need,
            self.version,
            self.flags,
            false,
        )?;
        put(buf, &mut cursor, &self.uri);
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// odhe — 6.3.2
// ---------------------------------------------------------------------------

/// `odhe`, the Discrete Media Headers box (6.3.2).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct DiscreteHeadersBox {
    version: u8,
    flags: u32,
    content_type: Vec<u8>,
    common_headers: CommonHeadersBox,
    user_data: Option<Udta>,
    trailing: Vec<u8>,
}

impl DiscreteHeadersBox {
    /// Build a version-0 box; a user data box sets flag `0x000001`.
    #[must_use]
    pub fn new(
        content_type: Vec<u8>,
        common_headers: CommonHeadersBox,
        user_data: Option<Udta>,
    ) -> Self {
        Self {
            version: 0,
            flags: if user_data.is_some() {
                ODHE_USER_DATA_FLAG
            } else {
                0
            },
            content_type,
            common_headers,
            user_data,
            trailing: Vec::new(),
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

    /// `ContentType`, the plaintext's MIME type in US-ASCII.
    #[must_use]
    pub fn content_type(&self) -> &[u8] {
        &self.content_type
    }

    /// `CommonHeaders`.
    #[must_use]
    pub const fn common_headers(&self) -> &CommonHeadersBox {
        &self.common_headers
    }

    /// `UserData`, present when flag `0x000001` is set.
    #[must_use]
    pub const fn user_data(&self) -> Option<&Udta> {
        self.user_data.as_ref()
    }

    /// Bytes after the declared boxes, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> ParseWith<'a> for DiscreteHeadersBox {
    type Limits = Limits;
    type Error = Error;

    fn parse_with(bytes: &'a [u8], limits: &Limits) -> Result<Self> {
        let what = "odhe";
        let (version, flags, body) = full_box_body(bytes, &ODHE, what)?;
        let mut cursor = Reader::new(body);
        let content_type_len = usize::from(cursor.u8(what)?);
        let content_type = cursor.bytes(content_type_len, what)?.to_vec();
        let (headers_item, used) = parse_box(cursor.clone().rest())?;
        let common_headers = CommonHeadersBox::parse(headers_item.bytes)?;
        if !same_bytes(&common_headers, headers_item.bytes) {
            return Err(Error::InvalidInput("odhe common headers do not reproduce"));
        }
        cursor.skip(used, what)?;
        let user_data = if flags & ODHE_USER_DATA_FLAG != 0 {
            let (item, used) = parse_box(cursor.clone().rest())?;
            if item.four_cc() != UDTA {
                return Err(Error::InvalidInput("odhe flag 1 without a udta"));
            }
            let udta = Udta::parse_with(item.bytes, limits)?;
            if !same_bytes(&udta, item.bytes) {
                return Err(Error::InvalidInput("odhe udta does not reproduce"));
            }
            cursor.skip(used, what)?;
            Some(udta)
        } else {
            None
        };
        Ok(Self {
            version,
            flags,
            content_type,
            common_headers,
            user_data,
            trailing: cursor.rest().to_vec(),
        })
    }
}

impl Serialize for DiscreteHeadersBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + FULLBOX_EXTRA_SIZE
                + U8_LEN
                + self.content_type.len()
                + self.common_headers.serialized_len()
                + self.user_data.as_ref().map_or(0, Serialize::serialized_len)
                + self.trailing.len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "DiscreteHeadersBox")?;
        if (self.flags & ODHE_USER_DATA_FLAG != 0) != self.user_data.is_some() {
            return Err(Error::InvalidInput("odhe flag 1 disagrees with its udta"));
        }
        let mut cursor = write_full_box_header(buf, &ODHE, need, self.version, self.flags, false)?;
        put(
            buf,
            &mut cursor,
            &[fit_u8(self.content_type.len(), "ContentTypeLength")?],
        );
        put(buf, &mut cursor, &self.content_type);
        cursor += self.common_headers.serialize_into(&mut buf[cursor..])?;
        if let Some(udta) = &self.user_data {
            cursor += udta.serialize_into(&mut buf[cursor..])?;
        }
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// odda — 6.3.3
// ---------------------------------------------------------------------------

/// `odda`, the Content Object box (6.3.3): the encrypted content.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ContentObjectBox {
    largesize: bool,
    version: u8,
    flags: u32,
    data: Vec<u8>,
    trailing: Vec<u8>,
}

impl ContentObjectBox {
    /// Build a version-0 box in the 64-bit header form 6.3.3 requires.
    #[must_use]
    pub fn new(data: Vec<u8>) -> Self {
        Self {
            largesize: true,
            version: 0,
            flags: 0,
            data,
            trailing: Vec::new(),
        }
    }

    /// Whether the box header uses the 64-bit `largesize` form.
    #[must_use]
    pub const fn largesize(&self) -> bool {
        self.largesize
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

    /// `OMADRMData`: IV, ciphertext and padding, `OMADRMDataLength` bytes.
    #[must_use]
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// Bytes past `OMADRMDataLength` (a later revision's fields), as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for ContentObjectBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "odda";
        let item = parse_box(bytes)?.0;
        if item.to_end() {
            return Err(Error::InvalidInput("odda states no size"));
        }
        let (version, flags, body) = full_box_body(bytes, &ODDA, what)?;
        let data_len = usize::try_from(Reader::at(body, 0).u64(what)?)
            .map_err(|_| Error::InvalidInput(what))?;
        let mut r = Reader::at(body, U64_LEN);
        let data = r.bytes(data_len, what)?.to_vec();
        Ok(Self {
            largesize: item.has_largesize(),
            version,
            flags,
            data,
            trailing: body[r.position()..].to_vec(),
        })
    }
}

impl Serialize for ContentObjectBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len_in_form(
            FULLBOX_EXTRA_SIZE + U64_LEN + self.data.len() + self.trailing.len(),
            self.largesize,
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "ContentObjectBox")?;
        let mut cursor = write_header_in_form(buf, &ODDA, need, self.largesize)?;
        put(buf, &mut cursor, &[self.version]);
        put(buf, &mut cursor, &self.flags.to_be_bytes()[U8_LEN..]);
        put(buf, &mut cursor, &(self.data.len() as u64).to_be_bytes());
        put(buf, &mut cursor, &self.data);
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// odrm — 6.3.1
// ---------------------------------------------------------------------------

/// `odrm`, the OMA DRM Container box (6.3.1): one Discrete Media content
/// object at the top level of a DCF.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ContainerBox {
    largesize: bool,
    version: u8,
    flags: u32,
    headers: DiscreteHeadersBox,
    content: ContentObjectBox,
    extensions: Vec<OpaqueBox>,
    trailing: Vec<u8>,
}

impl ContainerBox {
    /// Build a version-0 container in the 64-bit header form 6.3.1 requires.
    #[must_use]
    pub fn new(headers: DiscreteHeadersBox, content: ContentObjectBox) -> Self {
        Self {
            largesize: true,
            version: 0,
            flags: 0,
            headers,
            content,
            extensions: Vec::new(),
            trailing: Vec::new(),
        }
    }

    /// Whether the box header uses the 64-bit `largesize` form.
    #[must_use]
    pub const fn largesize(&self) -> bool {
        self.largesize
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

    /// `ContentHeaders`.
    #[must_use]
    pub const fn headers(&self) -> &DiscreteHeadersBox {
        &self.headers
    }

    /// `DRMContent`.
    #[must_use]
    pub const fn content(&self) -> &ContentObjectBox {
        &self.content
    }

    /// `Extensions`, in wire order.
    #[must_use]
    pub fn extensions(&self) -> &[OpaqueBox] {
        &self.extensions
    }

    /// Bytes after the extensions that are not a complete box.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> ParseWith<'a> for ContainerBox {
    type Limits = Limits;
    type Error = Error;

    fn parse_with(bytes: &'a [u8], limits: &Limits) -> Result<Self> {
        let what = "odrm";
        let item = parse_box(bytes)?.0;
        if item.to_end() {
            return Err(Error::InvalidInput("odrm states no size"));
        }
        let (version, flags, body) = full_box_body(bytes, &ODRM, what)?;
        let (headers_item, used) = parse_box(body)?;
        let headers = DiscreteHeadersBox::parse_with(headers_item.bytes, limits)?;
        if !same_bytes(&headers, headers_item.bytes) {
            return Err(Error::InvalidInput("odhe does not reproduce"));
        }
        let mut cursor = used;
        let (content_item, used) = parse_box(&body[cursor..])?;
        let content = ContentObjectBox::parse(content_item.bytes)?;
        if !same_bytes(&content, content_item.bytes) {
            return Err(Error::InvalidInput("odda does not reproduce"));
        }
        cursor += used;
        let (extensions, trailing) = capture_children(&body[cursor..]).into_parts();
        Ok(Self {
            largesize: item.has_largesize(),
            version,
            flags,
            headers,
            content,
            extensions,
            trailing,
        })
    }
}

impl Serialize for ContainerBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len_in_form(
            FULLBOX_EXTRA_SIZE
                + self.headers.serialized_len()
                + self.content.serialized_len()
                + self
                    .extensions
                    .iter()
                    .map(Serialize::serialized_len)
                    .sum::<usize>()
                + self.trailing.len(),
            self.largesize,
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "ContainerBox")?;
        let mut cursor = write_header_in_form(buf, &ODRM, need, self.largesize)?;
        put(buf, &mut cursor, &[self.version]);
        put(buf, &mut cursor, &self.flags.to_be_bytes()[U8_LEN..]);
        cursor += self.headers.serialize_into(&mut buf[cursor..])?;
        cursor += self.content.serialize_into(&mut buf[cursor..])?;
        for child in &self.extensions {
            cursor += child.serialize_into(&mut buf[cursor..])?;
        }
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// odtt / odrb / mdri — 5.2.4
// ---------------------------------------------------------------------------

/// `odtt`, the Transaction Tracking box (5.2.4.1).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct TransactionTrackingBox {
    version: u8,
    flags: u32,
    transaction_id: [u8; TRANSACTION_ID_LEN],
    trailing: Vec<u8>,
}

impl TransactionTrackingBox {
    /// Build a version-0 box.
    #[must_use]
    pub fn new(transaction_id: [u8; TRANSACTION_ID_LEN]) -> Self {
        Self {
            version: 0,
            flags: 0,
            transaction_id,
            trailing: Vec::new(),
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

    /// `TransactionID`.
    #[must_use]
    pub const fn transaction_id(&self) -> [u8; TRANSACTION_ID_LEN] {
        self.transaction_id
    }

    /// Bytes past `TransactionID`, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for TransactionTrackingBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "odtt";
        let (version, flags, body) = full_box_body(bytes, &ODTT, what)?;
        let mut r = Reader::at(body, 0usize);
        let mut transaction_id = [0u8; TRANSACTION_ID_LEN];
        transaction_id.copy_from_slice(r.bytes(TRANSACTION_ID_LEN, what)?);
        Ok(Self {
            version,
            flags,
            transaction_id,
            trailing: body[r.position()..].to_vec(),
        })
    }
}

impl Serialize for TransactionTrackingBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + TRANSACTION_ID_LEN + self.trailing.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "TransactionTrackingBox")?;
        let mut cursor = write_full_box_header(buf, &ODTT, need, self.version, self.flags, false)?;
        put(buf, &mut cursor, &self.transaction_id);
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

/// `odrb`, the Rights Object box (5.2.4.2): one protected Rights Object as
/// binary data.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct RightsObjectBox {
    version: u8,
    flags: u32,
    data: Vec<u8>,
}

impl RightsObjectBox {
    /// Build a version-0 box.
    #[must_use]
    pub fn new(data: Vec<u8>) -> Self {
        Self {
            version: 0,
            flags: 0,
            data,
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

    /// The Rights Object.
    #[must_use]
    pub fn data(&self) -> &[u8] {
        &self.data
    }
}

impl<'a> Parse<'a> for RightsObjectBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (version, flags, body) = full_box_body(bytes, &ODRB, "odrb")?;
        Ok(Self {
            version,
            flags,
            data: body.to_vec(),
        })
    }
}

impl Serialize for RightsObjectBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + self.data.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "RightsObjectBox")?;
        let mut cursor = write_full_box_header(buf, &ODRB, need, self.version, self.flags, false)?;
        put(buf, &mut cursor, &self.data);
        Ok(cursor)
    }
}

/// Parse OMA user data without caller limits: children that need a limit
/// (`meta`, `GPMF`) are kept opaque, while the DCF boxes `ccid`/`cvru`/`lrcu`
/// become typed `Udta` children.
fn parse_udta_for_mdri(body: &[u8]) -> Result<Udta> {
    let mut udta = Udta::new();
    for child in BoxIter::new(body) {
        let child = child?;
        let fourcc = child.four_cc();
        let typed = match fourcc {
            CCID => ContentIdBox::parse(child.bytes)
                .ok()
                .map(UdtaChild::OmaContentId),
            CVRU | LRCU => {
                let kind = if fourcc == CVRU {
                    UriBoxKind::Cover
                } else {
                    UriBoxKind::Lyrics
                };
                OmaUriBox::parse_body(kind, child.body)
                    .ok()
                    .map(UdtaChild::OmaDrmUri)
            }
            _ => None,
        };
        udta.children.push(typed.unwrap_or_else(|| {
            let mut opaque = OpaqueBox::new(fourcc, child.payload().to_vec());
            opaque.to_end = child.to_end();
            opaque.largesize = child.has_largesize();
            UdtaChild::Opaque(opaque)
        }));
    }
    Ok(udta)
}

fn typed_udta_child(child: &OpaqueBox) -> Option<Udta> {
    let mut whole = alloc::vec![0u8; child.serialized_len()];
    child.serialize_into(&mut whole).ok()?;
    let item = parse_box(&whole).ok()?.0;
    if item.four_cc() != UDTA {
        return None;
    }
    let udta = parse_udta_for_mdri(item.body).ok()?;
    same_bytes(&udta, &whole).then_some(udta)
}

/// One child of an `mdri` box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum MutableDrmChild {
    /// A Transaction Tracking box.
    TransactionTracking(TransactionTrackingBox),
    /// A Rights Object box.
    RightsObject(RightsObjectBox),
    /// A user-data box, typed so its OMA `ccid`/`cvru`/`lrcu` children are reached.
    UserData(Udta),
    /// Any other box (free space included), kept as read.
    Other(OpaqueBox),
}

impl MutableDrmChild {
    /// The box type as text.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::TransactionTracking(_) => "odtt",
            Self::RightsObject(_) => "odrb",
            Self::UserData(_) => "udta",
            Self::Other(_) => "other",
        }
    }
}

broadcast_core::impl_spec_display!(MutableDrmChild);

impl Serialize for MutableDrmChild {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        match self {
            Self::TransactionTracking(b) => b.serialized_len(),
            Self::RightsObject(b) => b.serialized_len(),
            Self::UserData(b) => b.serialized_len(),
            Self::Other(b) => b.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::TransactionTracking(b) => b.serialize_into(buf),
            Self::RightsObject(b) => b.serialize_into(buf),
            Self::UserData(b) => b.serialize_into(buf),
            Self::Other(b) => b.serialize_into(buf),
        }
    }
}

/// `mdri`, the Mutable DRM Information box (5.2.4), a top-level box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct MutableDrmInformationBox {
    largesize: bool,
    children: Vec<MutableDrmChild>,
    trailing: Vec<u8>,
}

impl MutableDrmInformationBox {
    /// Build one from its children.
    #[must_use]
    pub fn new(children: Vec<MutableDrmChild>) -> Self {
        Self {
            largesize: false,
            children,
            trailing: Vec::new(),
        }
    }

    /// Whether the box header uses the 64-bit `largesize` form.
    #[must_use]
    pub const fn largesize(&self) -> bool {
        self.largesize
    }

    /// The children, in wire order.
    #[must_use]
    pub fn children(&self) -> &[MutableDrmChild] {
        &self.children
    }

    /// Bytes after the children that are not a complete box.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for MutableDrmInformationBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let item = parse_box(bytes)?.0;
        if item.four_cc() != MDRI || item.to_end() {
            return Err(Error::InvalidInput("mdri"));
        }
        let (boxes, trailing) = capture_children(item.body).into_parts();
        let children = boxes
            .into_iter()
            .map(|child| match child.box_type {
                ODTT => typed_child::<TransactionTrackingBox>(&child).map_or(
                    MutableDrmChild::Other(child),
                    MutableDrmChild::TransactionTracking,
                ),
                ODRB => typed_child::<RightsObjectBox>(&child)
                    .map_or(MutableDrmChild::Other(child), MutableDrmChild::RightsObject),
                UDTA => typed_udta_child(&child)
                    .map_or(MutableDrmChild::Other(child), MutableDrmChild::UserData),
                _ => MutableDrmChild::Other(child),
            })
            .collect();
        Ok(Self {
            largesize: item.has_largesize(),
            children,
            trailing,
        })
    }
}

impl Serialize for MutableDrmInformationBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len_in_form(
            self.children
                .iter()
                .map(Serialize::serialized_len)
                .sum::<usize>()
                + self.trailing.len(),
            self.largesize,
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "MutableDrmInformationBox")?;
        let mut cursor = write_header_in_form(buf, &MDRI, need, self.largesize)?;
        for child in &self.children {
            cursor += child.serialize_into(&mut buf[cursor..])?;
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
        out.truncate(n);
        out
    }

    fn headers() -> CommonHeadersBox {
        CommonHeadersBox::new(
            EncryptionMethod::Aes128Cbc,
            PaddingScheme::Rfc2630,
            1234,
            b"cid:a@b".to_vec(),
            b"http://ri".to_vec(),
        )
        .with_textual_headers(TextualHeaders::Headers(alloc::vec![
            TextualHeader::new(b"Silent".to_vec(), b"on-demand;http://x".to_vec()),
            TextualHeader::new(b"Preview".to_vec(), b"instant;cid:1@x".to_vec()),
        ]))
        .with_extended_header(ExtendedHeader::GroupId(GroupIdBox::new(
            EncryptionMethod::Aes128Ctr,
            b"urn:g".to_vec(),
            alloc::vec![9; 32],
        )))
    }

    #[test]
    fn common_headers_round_trip_with_group_id() {
        let value = headers();
        let bytes = bytes_of(&value);
        let parsed = CommonHeadersBox::parse(&bytes).unwrap();
        assert_eq!(parsed, value);
        assert_eq!(parsed.group_id().unwrap().group_id(), b"urn:g");
        match parsed.textual_headers() {
            TextualHeaders::Headers(h) => assert_eq!(h[1].value(), b"instant;cid:1@x"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn irregular_textual_headers_are_kept_as_read() {
        assert_eq!(
            TextualHeaders::parse(b"NoColon\0"),
            TextualHeaders::Unstructured(b"NoColon\0".to_vec())
        );
        assert_eq!(
            TextualHeaders::parse(b"A:b"),
            TextualHeaders::Unstructured(b"A:b".to_vec())
        );
    }

    #[test]
    fn dcf_container_keeps_the_largesize_form() {
        let mut udta = Udta::new();
        udta.children
            .push(crate::metadata::UdtaChild::Opaque(OpaqueBox::new(
                *b"titl",
                alloc::vec![0, 0, 0, 0, 0x15, 0xC7, b'x', 0],
            )));
        let value = ContainerBox::new(
            DiscreteHeadersBox::new(b"image/jpeg".to_vec(), headers(), Some(udta)),
            ContentObjectBox::new(alloc::vec![7; 48]),
        );
        let bytes = bytes_of(&value);
        assert_eq!(&bytes[..4], &[0, 0, 0, 1]);
        let parsed = ContainerBox::parse_with(&bytes, &crate::limits::TEST_LIMITS).unwrap();
        assert!(parsed.largesize() && parsed.content().largesize());
        assert_eq!(parsed, value);
        assert_eq!(bytes_of(&parsed), bytes);
    }

    #[test]
    fn kms_box_reads_its_au_format_and_reserved_bits() {
        let mut au = AuFormatBox::new(true, 0, 16);
        au.reserved = 0x55;
        let value = KmsBox::new(headers(), Some(au));
        let bytes = bytes_of(&value);
        let parsed = KmsBox::parse(&bytes).unwrap();
        assert_eq!(parsed.au_format().unwrap().reserved(), 0x55);
        assert_eq!(parsed, value);
    }

    #[test]
    fn mutable_information_types_its_children() {
        let value = MutableDrmInformationBox::new(alloc::vec![
            MutableDrmChild::TransactionTracking(TransactionTrackingBox::new(*b"0123456789abcdef")),
            MutableDrmChild::RightsObject(RightsObjectBox::new(alloc::vec![1, 2, 3])),
            MutableDrmChild::Other(OpaqueBox::new(*b"free", alloc::vec![0; 4])),
        ]);
        let bytes = bytes_of(&value);
        assert_eq!(MutableDrmInformationBox::parse(&bytes).unwrap(), value);
    }
}
