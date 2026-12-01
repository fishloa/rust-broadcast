//! DIMS (Dynamic and Interactive Multimedia Scenes) in the ISO file format —
//! 3GPP TS 26.142 V19.0.0 §7.2.
//!
//! Transcription: `private/specs-verified/3gpp/isobmff/ts-126-142-dims.md`
//! (§7.2.5).
//!
//! | Code | Type | Clause |
//! |------|------|--------|
//! | `dims` | [`DimsSampleEntry`] | §7.2.5 |
//! | `dimC` | [`SceneConfigurationBox`] | §7.2.5 |
//! | `diST` | [`DimsScriptTypesBox`] | §7.2.5 |
//!
//! `btrt` is the crate's [`BitRateBox`]. §7.2.5 declares `dimC` a FullBox, but
//! GPAC writes it with no version and flags (`MP4Box -add` of a DIMS NHML
//! stream, `fixtures/mp4/dims/gpac-dims.mp4`: an 18-byte box whose body starts
//! with `profile`). [`SceneConfigurationBox`]
//! reads both forms, recording which in [`SceneConfigForm`]: the FullBox form
//! when the body starts with four zero bytes (version 0, flags 0) and is long
//! enough to hold that form's fields and two string terminators, the form
//! without version and flags otherwise. Each string keeps whether it ended in
//! its NUL, and bytes after the last field are kept, so either form writes
//! back byte for byte.
//!
//! These boxes are written in the 32-bit size header form. A caller that
//! must reproduce a box read with a 64-bit `largesize` or a to-the-end header
//! reads it through [`crate::framed::Framed`], which carries that header form
//! once for every typed box.

use alloc::vec::Vec;
use broadcast_core::bits::{BitBuf, BitReader};
use broadcast_core::len::need_out;
use broadcast_core::wire::{Reader, read_u8};
use broadcast_core::{Parse, Serialize};

use crate::box_support::{
    OpaqueBox, capture_children, put, take_c_string_terminated, typed_child,
    write_c_string_terminated,
};
use crate::box_types::{
    BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, FULLBOX_EXTRA_SIZE, box_len, write_box_header,
};
use crate::error::{Error, Result};
use crate::sample_entries::{BTRT, BitRateBox, SAMPLE_ENTRY_RESERVED_LEN};

/// `dims`: the DIMS sample entry.
pub const DIMS: [u8; BOX_TYPE_SIZE] = *b"dims";
/// `dimC`: the scene configuration box.
pub const DIMC: [u8; BOX_TYPE_SIZE] = *b"dimC";
/// `diST`: the script types box.
pub const DIST: [u8; BOX_TYPE_SIZE] = *b"diST";

/// `SampleEntry` fixed fields: `reserved[6]` + `data_reference_index`.
const BASE_ENTRY_FIXED: usize = SAMPLE_ENTRY_RESERVED_LEN + core::mem::size_of::<u16>();
/// `data_reference_index` naming the file itself.
const DATA_REFERENCE_INDEX_SELF: u16 = 1;

/// Bytes of `profile`, `level` and the packed byte.
const CONFIG_FIXED_LEN: usize = 3;
/// Two empty strings: one NUL each.
const STRING_TERMINATORS_LEN: usize = 2;
/// The shortest FullBox-form body: version and flags, the fixed fields, two
/// empty strings.
const FULL_FORM_MIN_LEN: usize = FULLBOX_EXTRA_SIZE + CONFIG_FIXED_LEN + STRING_TERMINATORS_LEN;
/// Bits of `pathComponents`.
const PATH_COMPONENTS_BITS: u32 = 4;
/// Bits of `contains_redundant`.
const CONTAINS_REDUNDANT_BITS: u32 = 2;

/// `contains_redundant` values (§7.2.5 semantics).
const REDUNDANT_RESERVED: u8 = 0;
const REDUNDANT_MAIN: u8 = 1;
const REDUNDANT_ONLY: u8 = 2;
const REDUNDANT_BOTH: u8 = 3;

/// How a `dimC` box was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum SceneConfigForm {
    /// As §7.2.5 declares it: a FullBox, carrying its version and flags.
    FullBox {
        /// `version`.
        version: u8,
        /// `flags`.
        flags: u32,
    },
    /// With no version and flags, as GPAC writes it.
    NoVersionFlags,
}

impl SceneConfigForm {
    /// The form's label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::FullBox { .. } => "FullBox",
            Self::NoVersionFlags => "no version and flags",
        }
    }

    const fn header_len(self) -> usize {
        match self {
            Self::FullBox { .. } => FULLBOX_EXTRA_SIZE,
            Self::NoVersionFlags => 0,
        }
    }
}

broadcast_core::impl_spec_display!(SceneConfigForm);

/// `stream_type` (§7.2.5 semantics).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum DimsStreamType {
    /// 0: a secondary stream.
    Secondary,
    /// 1: a primary stream.
    Primary,
}

impl DimsStreamType {
    /// The stream type a `stream_type` bit names.
    #[must_use]
    pub const fn from_bit(bit: bool) -> Self {
        if bit { Self::Primary } else { Self::Secondary }
    }

    /// The `stream_type` bit.
    #[must_use]
    pub const fn bit(self) -> bool {
        matches!(self, Self::Primary)
    }

    /// The value's label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Secondary => "secondary",
            Self::Primary => "primary",
        }
    }
}

broadcast_core::impl_spec_display!(DimsStreamType);

/// `contains_redundant` (§7.2.5 semantics).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum ContainsRedundant {
    /// 0: reserved.
    Reserved,
    /// 1: main data only.
    Main,
    /// 2: redundant data only.
    Redundant,
    /// 3: both main and redundant data.
    MainAndRedundant,
}

impl ContainsRedundant {
    /// The value a two-bit `contains_redundant` field names; bits above the
    /// field are ignored.
    #[must_use]
    pub const fn from_code(code: u8) -> Self {
        match code {
            REDUNDANT_MAIN => Self::Main,
            REDUNDANT_ONLY => Self::Redundant,
            REDUNDANT_BOTH => Self::MainAndRedundant,
            _ => Self::Reserved,
        }
    }

    /// The `contains_redundant` value.
    #[must_use]
    pub const fn code(self) -> u8 {
        match self {
            Self::Reserved => REDUNDANT_RESERVED,
            Self::Main => REDUNDANT_MAIN,
            Self::Redundant => REDUNDANT_ONLY,
            Self::MainAndRedundant => REDUNDANT_BOTH,
        }
    }

    /// The value's label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Reserved => "reserved",
            Self::Main => "main",
            Self::Redundant => "redundant",
            Self::MainAndRedundant => "main+redundant",
        }
    }
}

broadcast_core::impl_spec_display!(ContainsRedundant);

/// A NUL-terminated `string` field, and whether the NUL was on the wire.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
struct WireString {
    value: Vec<u8>,
    terminated: bool,
}

impl WireString {
    fn new(value: &str) -> Self {
        Self {
            value: value.as_bytes().to_vec(),
            terminated: true,
        }
    }

    fn read(bytes: &[u8], c: &mut usize, what: &'static str) -> Result<Self> {
        let (value, terminated) = take_c_string_terminated(bytes, c, what)?;
        Ok(Self { value, terminated })
    }

    fn len(&self) -> usize {
        self.value.len() + usize::from(self.terminated)
    }

    fn write(&self, buf: &mut [u8], c: &mut usize) -> Result<()> {
        *c += write_c_string_terminated(buf, *c, &self.value, self.terminated)?;
        Ok(())
    }
}

/// The scene configuration box (`dimC`, `SceneConfiguration`) — §7.2.5.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SceneConfigurationBox {
    form: SceneConfigForm,
    profile: u8,
    level: u8,
    path_components: u8,
    use_full_request_host: bool,
    stream_type: DimsStreamType,
    contains_redundant: u8,
    text_encoding: WireString,
    content_coding: WireString,
    trailing: Vec<u8>,
}

impl SceneConfigurationBox {
    /// A FullBox-form box (version 0, flags 0) with both strings empty.
    ///
    /// # Errors
    /// `path_components` does not fit its four bits.
    pub fn new(
        profile: u8,
        level: u8,
        path_components: u8,
        stream_type: DimsStreamType,
        contains_redundant: ContainsRedundant,
    ) -> Result<Self> {
        broadcast_core::len::fit_bits(
            u64::from(path_components),
            PATH_COMPONENTS_BITS,
            "dimC pathComponents",
        )?;
        Ok(Self {
            form: SceneConfigForm::FullBox {
                version: 0,
                flags: 0,
            },
            profile,
            level,
            path_components,
            use_full_request_host: false,
            stream_type,
            contains_redundant: contains_redundant.code(),
            text_encoding: WireString::new(""),
            content_coding: WireString::new(""),
            trailing: Vec::new(),
        })
    }

    /// Set `useFullRequestHost`.
    #[must_use]
    pub const fn with_use_full_request_host(mut self, value: bool) -> Self {
        self.use_full_request_host = value;
        self
    }

    /// Set `text_encoding`.
    #[must_use]
    pub fn with_text_encoding(mut self, value: &str) -> Self {
        self.text_encoding = WireString::new(value);
        self
    }

    /// Set `content_coding`.
    #[must_use]
    pub fn with_content_coding(mut self, value: &str) -> Self {
        self.content_coding = WireString::new(value);
        self
    }

    /// Write the box in `form`.
    #[must_use]
    pub const fn with_form(mut self, form: SceneConfigForm) -> Self {
        self.form = form;
        self
    }

    /// How the box was written.
    #[must_use]
    pub const fn form(&self) -> SceneConfigForm {
        self.form
    }

    /// `profile`.
    #[must_use]
    pub const fn profile(&self) -> u8 {
        self.profile
    }

    /// `level`.
    #[must_use]
    pub const fn level(&self) -> u8 {
        self.level
    }

    /// `pathComponents`.
    #[must_use]
    pub const fn path_components(&self) -> u8 {
        self.path_components
    }

    /// `useFullRequestHost`.
    #[must_use]
    pub const fn use_full_request_host(&self) -> bool {
        self.use_full_request_host
    }

    /// `stream_type`.
    #[must_use]
    pub const fn stream_type(&self) -> DimsStreamType {
        self.stream_type
    }

    /// `contains_redundant`.
    #[must_use]
    pub const fn contains_redundant(&self) -> ContainsRedundant {
        ContainsRedundant::from_code(self.contains_redundant)
    }

    /// `text_encoding`, without its NUL.
    #[must_use]
    pub fn text_encoding(&self) -> &[u8] {
        &self.text_encoding.value
    }

    /// `content_coding`, without its NUL.
    #[must_use]
    pub fn content_coding(&self) -> &[u8] {
        &self.content_coding.value
    }

    /// Bytes after `content_coding`, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    /// Parse the body (after the box header), choosing the form as the module
    /// documentation describes.
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        let what = "dimC";
        let full =
            body.len() >= FULL_FORM_MIN_LEN && body[..FULLBOX_EXTRA_SIZE].iter().all(|b| *b == 0);
        let (form, mut c) = if full {
            (
                SceneConfigForm::FullBox {
                    version: body[0],
                    flags: Reader::at(body, 1).u24("u24 field")?,
                },
                FULLBOX_EXTRA_SIZE,
            )
        } else {
            (SceneConfigForm::NoVersionFlags, 0)
        };
        let profile = read_u8(body, &mut c, what)?;
        let level = read_u8(body, &mut c, what)?;
        let packed = read_u8(body, &mut c, what)?;
        let packed_bytes = [packed];
        let mut reader = BitReader::new(&packed_bytes);
        let path_components = bits(&mut reader, PATH_COMPONENTS_BITS)?;
        let use_full_request_host = bits(&mut reader, 1)? != 0;
        let stream_type = DimsStreamType::from_bit(bits(&mut reader, 1)? != 0);
        let contains_redundant = bits(&mut reader, CONTAINS_REDUNDANT_BITS)?;
        let text_encoding = WireString::read(body, &mut c, "dimC text_encoding")?;
        let content_coding = WireString::read(body, &mut c, "dimC content_coding")?;
        Ok(Self {
            form,
            profile,
            level,
            path_components,
            use_full_request_host,
            stream_type,
            contains_redundant,
            text_encoding,
            content_coding,
            trailing: body.get(c..).unwrap_or_default().to_vec(),
        })
    }

    fn body_len(&self) -> usize {
        self.form.header_len()
            + CONFIG_FIXED_LEN
            + self.text_encoding.len()
            + self.content_coding.len()
            + self.trailing.len()
    }

    fn packed(&self) -> Result<u8> {
        let mut writer = BitBuf::new();
        let overflow = |_| Error::InvalidInput("dimC packed field out of range");
        writer
            .write_bits(
                u64::from(self.path_components),
                PATH_COMPONENTS_BITS,
                "path_components",
            )
            .map_err(overflow)?;
        writer
            .write_bool(self.use_full_request_host, "use_full_request_host")
            .map_err(overflow)?;
        writer
            .write_bool(self.stream_type.bit(), "stream_type")
            .map_err(overflow)?;
        writer
            .write_bits(
                u64::from(self.contains_redundant),
                CONTAINS_REDUNDANT_BITS,
                "contains_redundant",
            )
            .map_err(overflow)?;
        writer
            .as_bytes()
            .first()
            .copied()
            .ok_or(Error::InvalidInput("dimC packed field"))
    }
}

fn bits(reader: &mut BitReader<'_>, n: u32) -> Result<u8> {
    let value = reader
        .read_bits(n, "value")
        .map_err(|_| Error::InvalidInput("dimC packed field"))?;
    u8::try_from(value).map_err(|_| Error::InvalidInput("dimC packed field"))
}

impl<'a> Parse<'a> for SceneConfigurationBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (item, _) = crate::box_types::parse_box(bytes)?;
        if item.four_cc() != DIMC {
            return Err(Error::UnexpectedBox { expected: "dimC" });
        }
        Self::parse_body(item.payload())
    }
}

impl Serialize for SceneConfigurationBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.body_len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "SceneConfigurationBox")?;
        let packed = self.packed()?;
        let mut c = match self.form {
            SceneConfigForm::FullBox { version, flags } => {
                crate::box_types::write_full_box_header(buf, &DIMC, need, version, flags, false)?
            }
            SceneConfigForm::NoVersionFlags => write_box_header(buf, &DIMC, need)?,
        };
        put(buf, &mut c, &[self.profile, self.level, packed]);
        self.text_encoding.write(buf, &mut c)?;
        self.content_coding.write(buf, &mut c)?;
        put(buf, &mut c, &self.trailing);
        Ok(c)
    }
}

/// The script types box (`diST`, `DIMSScriptTypes`) — §7.2.5.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct DimsScriptTypesBox {
    content_script_types: WireString,
    trailing: Vec<u8>,
}

impl DimsScriptTypesBox {
    /// A box naming `content_script_types` (a comma-separated MIME type list).
    #[must_use]
    pub fn new(content_script_types: &str) -> Self {
        Self {
            content_script_types: WireString::new(content_script_types),
            trailing: Vec::new(),
        }
    }

    /// `content_script_types`, without its NUL.
    #[must_use]
    pub fn content_script_types(&self) -> &[u8] {
        &self.content_script_types.value
    }

    /// Bytes after the string, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    /// Parse the body (after the box header).
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        let mut c = 0usize;
        let content_script_types = WireString::read(body, &mut c, "diST content_script_types")?;
        Ok(Self {
            content_script_types,
            trailing: body.get(c..).unwrap_or_default().to_vec(),
        })
    }
}

impl<'a> Parse<'a> for DimsScriptTypesBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (item, _) = crate::box_types::parse_box(bytes)?;
        if item.four_cc() != DIST {
            return Err(Error::UnexpectedBox { expected: "diST" });
        }
        Self::parse_body(item.payload())
    }
}

impl Serialize for DimsScriptTypesBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.content_script_types.len() + self.trailing.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "DimsScriptTypesBox")?;
        let mut c = write_box_header(buf, &DIST, need)?;
        self.content_script_types.write(buf, &mut c)?;
        put(buf, &mut c, &self.trailing);
        Ok(c)
    }
}

/// A child box of a `dims` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum DimsChild {
    /// `dimC`.
    Config(SceneConfigurationBox),
    /// `diST`.
    Scripts(DimsScriptTypesBox),
    /// `btrt`.
    BitRate(BitRateBox),
    /// Any other box, or one of the three this crate could not type, kept as
    /// read.
    Other(OpaqueBox),
}

impl DimsChild {
    fn from_opaque(child: OpaqueBox) -> Self {
        if child.to_end || child.largesize {
            return Self::Other(child);
        }
        let typed = match child.box_type {
            DIMC => SceneConfigurationBox::parse_body(&child.data)
                .ok()
                .map(Self::Config),
            DIST => DimsScriptTypesBox::parse_body(&child.data)
                .ok()
                .map(Self::Scripts),
            BTRT => typed_child::<BitRateBox>(&child).map(Self::BitRate),
            _ => None,
        };
        typed.unwrap_or(Self::Other(child))
    }

    /// The child's box name.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Config(_) => "dimC",
            Self::Scripts(_) => "diST",
            Self::BitRate(_) => "btrt",
            Self::Other(_) => "other box",
        }
    }

    fn serialized_len(&self) -> usize {
        match self {
            Self::Config(b) => b.serialized_len(),
            Self::Scripts(b) => b.serialized_len(),
            Self::BitRate(b) => b.serialized_len(),
            Self::Other(b) => b.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::Config(b) => b.serialize_into(buf),
            Self::Scripts(b) => b.serialize_into(buf),
            Self::BitRate(b) => b.serialize_into(buf),
            Self::Other(b) => b.serialize_into(buf),
        }
    }
}

broadcast_core::impl_spec_display!(DimsChild);

/// The DIMS sample entry (`dims`, `DIMSSampleEntry`) — §7.2.5.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct DimsSampleEntry {
    reserved: [u8; SAMPLE_ENTRY_RESERVED_LEN],
    data_reference_index: u16,
    children: Vec<DimsChild>,
    trailing: Vec<u8>,
}

impl DimsSampleEntry {
    /// An entry holding `config`, with `data_reference_index` 1.
    #[must_use]
    pub fn new(config: SceneConfigurationBox) -> Self {
        Self {
            reserved: [0; SAMPLE_ENTRY_RESERVED_LEN],
            data_reference_index: DATA_REFERENCE_INDEX_SELF,
            children: alloc::vec![DimsChild::Config(config)],
            trailing: Vec::new(),
        }
    }

    /// Append the optional `diST`.
    #[must_use]
    pub fn with_scripts(mut self, scripts: DimsScriptTypesBox) -> Self {
        self.children.push(DimsChild::Scripts(scripts));
        self
    }

    /// Append the optional `btrt`.
    #[must_use]
    pub fn with_bit_rate(mut self, bit_rate: BitRateBox) -> Self {
        self.children.push(DimsChild::BitRate(bit_rate));
        self
    }

    /// `data_reference_index`.
    #[must_use]
    pub const fn data_reference_index(&self) -> u16 {
        self.data_reference_index
    }

    /// The `SampleEntry` reserved bytes, as read.
    #[must_use]
    pub const fn reserved(&self) -> [u8; SAMPLE_ENTRY_RESERVED_LEN] {
        self.reserved
    }

    /// The children in wire order.
    #[must_use]
    pub fn children(&self) -> &[DimsChild] {
        &self.children
    }

    /// Bytes after the last complete child, kept as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    /// The mandatory `dimC`, when present and typed.
    #[must_use]
    pub fn config(&self) -> Option<&SceneConfigurationBox> {
        self.children.iter().find_map(|c| match c {
            DimsChild::Config(b) => Some(b),
            _ => None,
        })
    }

    /// The optional `diST`.
    #[must_use]
    pub fn scripts(&self) -> Option<&DimsScriptTypesBox> {
        self.children.iter().find_map(|c| match c {
            DimsChild::Scripts(b) => Some(b),
            _ => None,
        })
    }

    /// The optional `btrt`.
    #[must_use]
    pub fn bit_rate(&self) -> Option<&BitRateBox> {
        self.children.iter().find_map(|c| match c {
            DimsChild::BitRate(b) => Some(b),
            _ => None,
        })
    }

    /// Parse a whole entry, box header included. Only the fixed part can fail;
    /// a child that does not parse is kept as [`DimsChild::Other`].
    pub fn parse_box(bytes: &[u8]) -> Result<Self> {
        let compact = crate::box_types::compact_form(bytes)?;
        let bytes: &[u8] = &compact;
        if crate::box_types::parse_box(bytes)?.0.four_cc() != DIMS {
            return Err(Error::UnexpectedBox { expected: "dims" });
        }
        let body = crate::box_types::box_body(bytes, BASE_ENTRY_FIXED, "dims")?;
        let mut reserved = [0u8; SAMPLE_ENTRY_RESERVED_LEN];
        reserved.copy_from_slice(&body[..SAMPLE_ENTRY_RESERVED_LEN]);
        let (boxes, trailing) = capture_children(&body[BASE_ENTRY_FIXED..]).into_parts();
        Ok(Self {
            reserved,
            data_reference_index: Reader::at(body, SAMPLE_ENTRY_RESERVED_LEN).u16("u16 field")?,
            children: boxes.into_iter().map(DimsChild::from_opaque).collect(),
            trailing,
        })
    }
}

impl<'a> Parse<'a> for DimsSampleEntry {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_box(bytes)
    }
}

impl Serialize for DimsSampleEntry {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + BASE_ENTRY_FIXED
                + self
                    .children
                    .iter()
                    .map(DimsChild::serialized_len)
                    .sum::<usize>()
                + self.trailing.len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "DimsSampleEntry")?;
        let mut c = write_box_header(buf, &DIMS, need)?;
        put(buf, &mut c, &self.reserved);
        put(buf, &mut c, &self.data_reference_index.to_be_bytes());
        for child in &self.children {
            c += child.serialize_into(&mut buf[c..])?;
        }
        put(buf, &mut c, &self.trailing);
        Ok(c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bytes_of<T: Serialize<Error = Error>>(value: &T) -> Vec<u8> {
        let mut out = alloc::vec![0u8; value.serialized_len()];
        let n = value.serialize_into(&mut out).expect("serialize");
        assert_eq!(n, out.len());
        out
    }

    #[test]
    fn the_full_box_form_reads_and_writes_back() {
        let config = SceneConfigurationBox::new(
            10,
            20,
            3,
            DimsStreamType::Primary,
            ContainsRedundant::MainAndRedundant,
        )
        .expect("config")
        .with_use_full_request_host(true)
        .with_text_encoding("UTF-8")
        .with_content_coding("deflate");
        let bytes = bytes_of(&config);
        assert_eq!(&bytes[8..12], &[0, 0, 0, 0]);
        assert_eq!(&bytes[12..15], &[10, 20, 0x3F]);
        let parsed = SceneConfigurationBox::parse(&bytes).expect("dimC");
        assert_eq!(parsed, config);
        assert_eq!(parsed.content_coding(), b"deflate");
    }

    #[test]
    fn the_form_without_version_and_flags_is_kept() {
        let bytes = [
            0, 0, 0, 18, b'd', b'i', b'm', b'C', 0x0A, 0x14, 0x3D, b'U', b'T', b'F', b'-', b'8', 0,
            0,
        ];
        let parsed = SceneConfigurationBox::parse(&bytes).expect("dimC");
        assert_eq!(parsed.form(), SceneConfigForm::NoVersionFlags);
        assert_eq!(parsed.profile(), 10);
        assert_eq!(parsed.contains_redundant(), ContainsRedundant::Main);
        assert_eq!(bytes_of(&parsed), bytes);
    }

    #[test]
    fn an_out_of_range_path_components_is_refused() {
        assert!(
            SceneConfigurationBox::new(0, 0, 16, DimsStreamType::Primary, ContainsRedundant::Main)
                .is_err()
        );
    }
}
