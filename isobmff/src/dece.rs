//! The DECE Common File Format boxes — DECE Common File Format & Media
//! Formats Specification Version 2.2.
//!
//! The Content Information box `coin` (2.2.2), the AVC NAL Unit Storage box
//! `avcn` (2.2.3) and the Trick Play box `trik` (2.2.4) of the `ccff` brand,
//! and the Base Location box `bloc` (Annex E.1.1.1) and Asset Information box
//! `ainf` (Annex E.1.1.2) of the `uvvu` brand.
//!
//! Source: `private/specs/mp4-registered/dece/dece_cff_media_format_2.2.pdf`.
//!
//! Every reserved field, unterminated string and trailing byte is carried as
//! read, so a rewritten box is byte-identical; an `avcn` whose record would
//! not write back to its own bytes is refused, so a reader keeps it opaque.

use alloc::vec::Vec;

use broadcast_core::len::{fit_u8, need_out};
use broadcast_core::wire::{Reader, take};
use broadcast_core::{Parse, Serialize};

use crate::avc_config::AVCDecoderConfigurationRecord;
use crate::box_support::{
    OpaqueBox, capture_children, full_box_body, put, take_c_string_terminated,
};
use crate::box_types::{
    BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, FULLBOX_EXTRA_SIZE, box_len, parse_box, write_box_header,
    write_full_box_header,
};
use crate::error::{Error, Result};

/// `coin`, the Content Information box (2.2.2).
pub const COIN: [u8; BOX_TYPE_SIZE] = *b"coin";
/// `avcn`, the AVC NAL Unit Storage box (2.2.3).
pub const AVCN: [u8; BOX_TYPE_SIZE] = *b"avcn";
/// `trik`, the Trick Play box (2.2.4).
pub const TRIK: [u8; BOX_TYPE_SIZE] = *b"trik";
/// `bloc`, the Base Location box (E.1.1.1).
pub const BLOC: [u8; BOX_TYPE_SIZE] = *b"bloc";
/// `ainf`, the Asset Information box (E.1.1.2).
pub const AINF: [u8; BOX_TYPE_SIZE] = *b"ainf";

/// `baseLocation` and `basePurlLocation` are each 256 bytes.
pub const LOCATION_LEN: usize = 256;
/// `bloc`'s reserved field is 512 bytes.
pub const BLOC_RESERVED_LEN: usize = 512;
/// The `ainf` flag that hides the file from the user.
pub const AINF_HIDDEN_FLAG: u32 = 0x00_0001;
const U32_LEN: usize = core::mem::size_of::<u32>();
const U8_LEN: usize = 1;
/// `coin`'s five leading strings, `mime_subtype_name` to `languages`.
const COIN_STRING_COUNT: usize = 5;
/// One `coin` brand entry: `iso_brand` and `version`.
const BRAND_ENTRY_LEN: usize = BOX_TYPE_SIZE + U32_LEN;
/// `pic_type` occupies the top two bits of a `trik` entry.
const PIC_TYPE_SHIFT: u32 = 6;
/// `dependency_level` occupies the low six bits.
const DEPENDENCY_LEVEL_MASK: u8 = 0x3F;
/// `profile_version`: the profile is its top 8 bits.
const PROFILE_SHIFT: u32 = 24;
/// The DMedia version in its low 24 bits.
const DMEDIA_VERSION_MASK: u32 = 0x00FF_FFFF;
const PIC_UNKNOWN: u8 = 0;
const PIC_IDR: u8 = 1;
const PIC_RANDOM_ACCESS_I: u8 = 2;
const PIC_UNCONSTRAINED_I: u8 = 3;

/// One `utf8string` as read: its bytes and whether a NUL ended it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct DeceString {
    value: Vec<u8>,
    terminated: bool,
}

impl DeceString {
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

    fn read(bytes: &[u8], cursor: &mut usize, what: &'static str) -> Result<Self> {
        let (value, terminated) = take_c_string_terminated(bytes, cursor, what)?;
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

/// One `coin` asset identifier: a namespace and an id within it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct AssetId {
    namespace: DeceString,
    asset_id: DeceString,
}

impl AssetId {
    /// Build one.
    #[must_use]
    pub fn new(namespace: &[u8], asset_id: &[u8]) -> Self {
        Self {
            namespace: DeceString::new(namespace),
            asset_id: DeceString::new(asset_id),
        }
    }

    /// `namespace` / `dependent_namespace`.
    #[must_use]
    pub const fn namespace(&self) -> &DeceString {
        &self.namespace
    }

    /// `asset_id` / `dependent_asset_id`.
    #[must_use]
    pub const fn asset_id(&self) -> &DeceString {
        &self.asset_id
    }
}

/// One `coin` brand entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct BrandEntry {
    /// `iso_brand`.
    pub iso_brand: [u8; BOX_TYPE_SIZE],
    /// `version` of the specification behind the brand.
    pub version: u32,
}

impl BrandEntry {
    /// Build one.
    #[must_use]
    pub const fn new(iso_brand: [u8; BOX_TYPE_SIZE], version: u32) -> Self {
        Self { iso_brand, version }
    }

    /// The brand as a typed value.
    #[must_use]
    pub const fn brand(&self) -> crate::registered::Brand {
        crate::registered::Brand::from_fourcc(self.iso_brand)
    }
}

/// `coin`, the Content Information box (2.2.2), in the `moov`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ContentInformationBox {
    version: u8,
    flags: u32,
    mime_subtype_name: DeceString,
    profile_level_idc: DeceString,
    codecs: DeceString,
    protection: DeceString,
    languages: DeceString,
    brands: Vec<BrandEntry>,
    ids: Vec<AssetId>,
    dependent_ids: Vec<AssetId>,
    trailing: Vec<u8>,
}

impl ContentInformationBox {
    /// Build a version-1 box.
    #[must_use]
    pub fn new(
        mime_subtype_name: &[u8],
        profile_level_idc: &[u8],
        codecs: &[u8],
        protection: &[u8],
        languages: &[u8],
    ) -> Self {
        Self {
            version: 1,
            flags: 0,
            mime_subtype_name: DeceString::new(mime_subtype_name),
            profile_level_idc: DeceString::new(profile_level_idc),
            codecs: DeceString::new(codecs),
            protection: DeceString::new(protection),
            languages: DeceString::new(languages),
            brands: Vec::new(),
            ids: Vec::new(),
            dependent_ids: Vec::new(),
            trailing: Vec::new(),
        }
    }

    /// Set the brand, asset id and dependent asset id lists.
    #[must_use]
    pub fn with_entries(
        mut self,
        brands: Vec<BrandEntry>,
        ids: Vec<AssetId>,
        dependent_ids: Vec<AssetId>,
    ) -> Self {
        self.brands = brands;
        self.ids = ids;
        self.dependent_ids = dependent_ids;
        self
    }

    /// The FullBox version (1 in 2.2).
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// The FullBox flags.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// `mime_subtype_name`.
    #[must_use]
    pub const fn mime_subtype_name(&self) -> &DeceString {
        &self.mime_subtype_name
    }

    /// `profile-level-idc`.
    #[must_use]
    pub const fn profile_level_idc(&self) -> &DeceString {
        &self.profile_level_idc
    }

    /// `codecs`.
    #[must_use]
    pub const fn codecs(&self) -> &DeceString {
        &self.codecs
    }

    /// `protection`.
    #[must_use]
    pub const fn protection(&self) -> &DeceString {
        &self.protection
    }

    /// `languages`.
    #[must_use]
    pub const fn languages(&self) -> &DeceString {
        &self.languages
    }

    /// The brand entries, in wire order.
    #[must_use]
    pub fn brands(&self) -> &[BrandEntry] {
        &self.brands
    }

    /// The asset identifiers, in wire order.
    #[must_use]
    pub fn ids(&self) -> &[AssetId] {
        &self.ids
    }

    /// The dependent asset identifiers, in wire order.
    #[must_use]
    pub fn dependent_ids(&self) -> &[AssetId] {
        &self.dependent_ids
    }

    /// Bytes after the last list, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    fn read_ids(body: &[u8], cursor: &mut usize, what: &'static str) -> Result<Vec<AssetId>> {
        let count = usize::from(take(body, cursor, U8_LEN, what)?[0]);
        (0..count)
            .map(|_| {
                Ok(AssetId {
                    namespace: DeceString::read(body, cursor, what)?,
                    asset_id: DeceString::read(body, cursor, what)?,
                })
            })
            .collect()
    }

    fn ids_len(ids: &[AssetId]) -> usize {
        U8_LEN
            + ids
                .iter()
                .map(|id| id.namespace.len() + id.asset_id.len())
                .sum::<usize>()
    }

    fn write_ids(
        buf: &mut [u8],
        cursor: &mut usize,
        ids: &[AssetId],
        what: &'static str,
    ) -> Result<()> {
        put(buf, cursor, &[fit_u8(ids.len(), what)?]);
        for id in ids {
            id.namespace.write(buf, cursor);
            id.asset_id.write(buf, cursor);
        }
        Ok(())
    }

    fn strings(&self) -> [&DeceString; COIN_STRING_COUNT] {
        [
            &self.mime_subtype_name,
            &self.profile_level_idc,
            &self.codecs,
            &self.protection,
            &self.languages,
        ]
    }
}

impl<'a> Parse<'a> for ContentInformationBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "coin";
        let (version, flags, body) = full_box_body(bytes, &COIN, what)?;
        let mut cursor = 0usize;
        let mime_subtype_name = DeceString::read(body, &mut cursor, what)?;
        let profile_level_idc = DeceString::read(body, &mut cursor, what)?;
        let codecs = DeceString::read(body, &mut cursor, what)?;
        let protection = DeceString::read(body, &mut cursor, what)?;
        let languages = DeceString::read(body, &mut cursor, what)?;
        let brand_count = usize::from(take(body, &mut cursor, U8_LEN, what)?[0]);
        let brands = take(body, &mut cursor, brand_count * BRAND_ENTRY_LEN, what)?
            .chunks_exact(BRAND_ENTRY_LEN)
            .map(|entry| {
                let mut entry = Reader::new(entry);
                Ok(BrandEntry {
                    iso_brand: entry.fourcc(what)?,
                    version: entry.u32(what)?,
                })
            })
            .collect::<Result<_>>()?;
        let ids = Self::read_ids(body, &mut cursor, what)?;
        let dependent_ids = Self::read_ids(body, &mut cursor, what)?;
        Ok(Self {
            version,
            flags,
            mime_subtype_name,
            profile_level_idc,
            codecs,
            protection,
            languages,
            brands,
            ids,
            dependent_ids,
            trailing: body[cursor..].to_vec(),
        })
    }
}

impl Serialize for ContentInformationBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + FULLBOX_EXTRA_SIZE
                + self.strings().iter().map(|s| s.len()).sum::<usize>()
                + U8_LEN
                + self.brands.len() * BRAND_ENTRY_LEN
                + Self::ids_len(&self.ids)
                + Self::ids_len(&self.dependent_ids)
                + self.trailing.len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "ContentInformationBox")?;
        let mut cursor = write_full_box_header(buf, &COIN, need, self.version, self.flags, false)?;
        for string in self.strings() {
            string.write(buf, &mut cursor);
        }
        put(
            buf,
            &mut cursor,
            &[fit_u8(self.brands.len(), "brand_entry_count")?],
        );
        for entry in &self.brands {
            put(buf, &mut cursor, &entry.iso_brand);
            put(buf, &mut cursor, &entry.version.to_be_bytes());
        }
        Self::write_ids(buf, &mut cursor, &self.ids, "id_entry_count")?;
        Self::write_ids(
            buf,
            &mut cursor,
            &self.dependent_ids,
            "id_dependent_entry_count",
        )?;
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// avcn — 2.2.3
// ---------------------------------------------------------------------------

/// `avcn`, the AVC NAL Unit Storage box (2.2.3): the parameter sets a track
/// fragment's samples use, as an `AVCDecoderConfigurationRecord`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct AvcNalBox {
    config: AVCDecoderConfigurationRecord,
}

impl AvcNalBox {
    /// Build one.
    #[must_use]
    pub const fn new(config: AVCDecoderConfigurationRecord) -> Self {
        Self { config }
    }

    /// `AVCConfig`.
    #[must_use]
    pub const fn config(&self) -> &AVCDecoderConfigurationRecord {
        &self.config
    }
}

impl<'a> Parse<'a> for AvcNalBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let item = parse_box(bytes)?.0;
        if item.four_cc() != AVCN {
            return Err(Error::InvalidInput("avcn"));
        }
        let config = AVCDecoderConfigurationRecord::parse(item.body)?;
        let mut again = alloc::vec![0u8; config.serialized_len()];
        let n = config.serialize_into(&mut again)?;
        if again.get(..n) != Some(item.body) {
            return Err(Error::InvalidInput(
                "avcn record does not write back to its bytes",
            ));
        }
        Ok(Self { config })
    }
}

impl Serialize for AvcNalBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.config.serialized_len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "AvcNalBox")?;
        let cursor = write_box_header(buf, &AVCN, need)?;
        Ok(cursor + self.config.serialize_into(&mut buf[cursor..])?)
    }
}

// ---------------------------------------------------------------------------
// trik — 2.2.4
// ---------------------------------------------------------------------------

/// `pic_type` of a `trik` entry (2.2.4.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum PicType {
    /// `0`: unknown.
    Unknown,
    /// `1`: an IDR picture.
    Idr,
    /// `2`: a random access I-picture.
    RandomAccessI,
    /// `3`: an unconstrained I-picture.
    UnconstrainedI,
}

impl PicType {
    /// The type a two-bit value names.
    #[must_use]
    pub const fn from_value(value: u8) -> Self {
        match value >> PIC_TYPE_SHIFT {
            PIC_IDR => Self::Idr,
            PIC_RANDOM_ACCESS_I => Self::RandomAccessI,
            PIC_UNCONSTRAINED_I => Self::UnconstrainedI,
            _ => Self::Unknown,
        }
    }

    /// The two-bit value.
    #[must_use]
    pub const fn value(self) -> u8 {
        match self {
            Self::Unknown => PIC_UNKNOWN,
            Self::Idr => PIC_IDR,
            Self::RandomAccessI => PIC_RANDOM_ACCESS_I,
            Self::UnconstrainedI => PIC_UNCONSTRAINED_I,
        }
    }

    /// The 2.2.4.2 description.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Idr => "IDR picture",
            Self::RandomAccessI => "random access I-picture",
            Self::UnconstrainedI => "unconstrained I-picture",
        }
    }
}

broadcast_core::impl_spec_display!(PicType);

/// One `trik` entry: a sample's picture type and dependency level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct TrickPlayEntry {
    /// `pic_type`.
    pub pic_type: PicType,
    /// `dependency_level` (6 bits; `0x3F` is reserved).
    pub dependency_level: u8,
}

impl TrickPlayEntry {
    /// Build one; `dependency_level` must fit six bits.
    #[must_use]
    pub const fn new(pic_type: PicType, dependency_level: u8) -> Self {
        Self {
            pic_type,
            dependency_level,
        }
    }
}

/// `trik`, the Trick Play box (2.2.4): one entry per sample of the track
/// fragment's `trun`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct TrickPlayBox {
    version: u8,
    flags: u32,
    entries: Vec<TrickPlayEntry>,
}

impl TrickPlayBox {
    /// Build a version-0 box.
    #[must_use]
    pub fn new(entries: Vec<TrickPlayEntry>) -> Self {
        Self {
            version: 0,
            flags: 0,
            entries,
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

    /// The per-sample entries.
    #[must_use]
    pub fn entries(&self) -> &[TrickPlayEntry] {
        &self.entries
    }
}

impl<'a> Parse<'a> for TrickPlayBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let (version, flags, body) = full_box_body(bytes, &TRIK, "trik")?;
        Ok(Self {
            version,
            flags,
            entries: body
                .iter()
                .map(|b| TrickPlayEntry {
                    pic_type: PicType::from_value(*b),
                    dependency_level: b & DEPENDENCY_LEVEL_MASK,
                })
                .collect(),
        })
    }
}

impl Serialize for TrickPlayBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + self.entries.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "TrickPlayBox")?;
        let mut cursor = write_full_box_header(buf, &TRIK, need, self.version, self.flags, false)?;
        for entry in &self.entries {
            if entry.dependency_level > DEPENDENCY_LEVEL_MASK {
                return Err(Error::InvalidInput(
                    "trik dependency_level wider than 6 bits",
                ));
            }
            put(
                buf,
                &mut cursor,
                &[(entry.pic_type.value() << PIC_TYPE_SHIFT) | entry.dependency_level],
            );
        }
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// bloc — E.1.1.1
// ---------------------------------------------------------------------------

/// `bloc`, the Base Location box (E.1.1.1), a top-level box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct BaseLocationBox {
    version: u8,
    flags: u32,
    base_location: Vec<u8>,
    base_purl_location: Vec<u8>,
    reserved: Vec<u8>,
    trailing: Vec<u8>,
}

fn padded(value: &[u8]) -> Vec<u8> {
    let mut out = value.to_vec();
    out.resize(LOCATION_LEN.max(value.len()), 0);
    out
}

fn unpadded(field: &[u8]) -> &[u8] {
    let end = field.iter().rposition(|b| *b != 0).map_or(0, |i| i + 1);
    &field[..end]
}

impl BaseLocationBox {
    /// Build a version-0 box; each location is padded with NULs to 256
    /// bytes and must not be longer.
    #[must_use]
    pub fn new(base_location: &[u8], base_purl_location: &[u8]) -> Self {
        Self {
            version: 0,
            flags: 0,
            base_location: padded(base_location),
            base_purl_location: padded(base_purl_location),
            reserved: alloc::vec![0; BLOC_RESERVED_LEN],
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

    /// `baseLocation`, its NUL padding removed.
    #[must_use]
    pub fn base_location(&self) -> &[u8] {
        unpadded(&self.base_location)
    }

    /// `basePurlLocation`, its NUL padding removed (empty when absent).
    #[must_use]
    pub fn base_purl_location(&self) -> &[u8] {
        unpadded(&self.base_purl_location)
    }

    /// The 512 reserved bytes, as read.
    #[must_use]
    pub fn reserved(&self) -> &[u8] {
        &self.reserved
    }

    /// Bytes past the reserved field, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for BaseLocationBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "bloc";
        let (version, flags, body) = full_box_body(bytes, &BLOC, what)?;
        let mut cursor = 0usize;
        let base_location = take(body, &mut cursor, LOCATION_LEN, what)?.to_vec();
        let base_purl_location = take(body, &mut cursor, LOCATION_LEN, what)?.to_vec();
        let reserved = take(body, &mut cursor, BLOC_RESERVED_LEN, what)?.to_vec();
        Ok(Self {
            version,
            flags,
            base_location,
            base_purl_location,
            reserved,
            trailing: body[cursor..].to_vec(),
        })
    }
}

impl Serialize for BaseLocationBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + FULLBOX_EXTRA_SIZE
                + LOCATION_LEN
                + LOCATION_LEN
                + BLOC_RESERVED_LEN
                + self.trailing.len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "BaseLocationBox")?;
        if self.base_location.len() != LOCATION_LEN
            || self.base_purl_location.len() != LOCATION_LEN
            || self.reserved.len() != BLOC_RESERVED_LEN
        {
            return Err(Error::InvalidInput("bloc field is not its fixed size"));
        }
        let mut cursor = write_full_box_header(buf, &BLOC, need, self.version, self.flags, false)?;
        put(buf, &mut cursor, &self.base_location);
        put(buf, &mut cursor, &self.base_purl_location);
        put(buf, &mut cursor, &self.reserved);
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// ainf — E.1.1.2
// ---------------------------------------------------------------------------

/// `ainf`, the Asset Information box (E.1.1.2), in the `moov`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct AssetInformationBox {
    version: u8,
    flags: u32,
    profile_version: u32,
    apid: DeceString,
    other_boxes: Vec<OpaqueBox>,
    trailing: Vec<u8>,
}

impl AssetInformationBox {
    /// Build a version-0 box.
    #[must_use]
    pub fn new(hidden: bool, profile_version: u32, apid: &[u8]) -> Self {
        Self {
            version: 0,
            flags: if hidden { AINF_HIDDEN_FLAG } else { 0 },
            profile_version,
            apid: DeceString::new(apid),
            other_boxes: Vec::new(),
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

    /// The `hidden` flag.
    #[must_use]
    pub const fn hidden(&self) -> bool {
        self.flags & AINF_HIDDEN_FLAG != 0
    }

    /// `profile_version`, as read.
    #[must_use]
    pub const fn profile_version(&self) -> u32 {
        self.profile_version
    }

    /// The Media Profile: the top 8 bits of `profile_version`.
    #[must_use]
    pub const fn profile(&self) -> u8 {
        (self.profile_version >> PROFILE_SHIFT) as u8
    }

    /// The DMedia version: the low 24 bits of `profile_version`.
    #[must_use]
    pub const fn dmedia_version(&self) -> u32 {
        self.profile_version & DMEDIA_VERSION_MASK
    }

    /// `APID`.
    #[must_use]
    pub const fn apid(&self) -> &DeceString {
        &self.apid
    }

    /// `other_boxes`, in wire order.
    #[must_use]
    pub fn other_boxes(&self) -> &[OpaqueBox] {
        &self.other_boxes
    }

    /// Bytes after the boxes that are not a complete box.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for AssetInformationBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "ainf";
        let (version, flags, body) = full_box_body(bytes, &AINF, what)?;
        let profile_version = Reader::at(body, 0).u32(what)?;
        let mut cursor = U32_LEN;
        let apid = DeceString::read(body, &mut cursor, what)?;
        let (other_boxes, trailing) = capture_children(&body[cursor..]).into_parts();
        Ok(Self {
            version,
            flags,
            profile_version,
            apid,
            other_boxes,
            trailing,
        })
    }
}

impl Serialize for AssetInformationBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + FULLBOX_EXTRA_SIZE
                + U32_LEN
                + self.apid.len()
                + self
                    .other_boxes
                    .iter()
                    .map(Serialize::serialized_len)
                    .sum::<usize>()
                + self.trailing.len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "AssetInformationBox")?;
        let mut cursor = write_full_box_header(buf, &AINF, need, self.version, self.flags, false)?;
        put(buf, &mut cursor, &self.profile_version.to_be_bytes());
        self.apid.write(buf, &mut cursor);
        for child in &self.other_boxes {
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

    #[test]
    fn coin_round_trips_with_every_list() {
        let value = ContentInformationBox::new(b"video/vnd.dece.mp4", b"x", b"avc1", b"", b"en")
            .with_entries(
                alloc::vec![BrandEntry::new(*b"ccff", 22)],
                alloc::vec![AssetId::new(b"urn:dece", b"a")],
                alloc::vec![AssetId::new(b"urn:dece", b"b")],
            );
        let bytes = bytes_of(&value);
        assert_eq!(ContentInformationBox::parse(&bytes).unwrap(), value);
    }

    #[test]
    fn trik_packs_type_above_level() {
        let value = TrickPlayBox::new(alloc::vec![
            TrickPlayEntry::new(PicType::UnconstrainedI, 0x3F),
            TrickPlayEntry::new(PicType::RandomAccessI, 5),
        ]);
        let bytes = bytes_of(&value);
        assert_eq!(&bytes[12..], &[0xFF, 0x85]);
        assert_eq!(TrickPlayBox::parse(&bytes).unwrap(), value);
    }

    #[test]
    fn bloc_keeps_its_reserved_bytes() {
        let mut value = BaseLocationBox::new(b"http://b", b"");
        value.reserved[7] = 0xAA;
        let bytes = bytes_of(&value);
        let parsed = BaseLocationBox::parse(&bytes).unwrap();
        assert_eq!(parsed.base_location(), b"http://b");
        assert!(parsed.base_purl_location().is_empty());
        assert_eq!(parsed, value);
    }

    #[test]
    fn ainf_splits_profile_and_version() {
        let value = AssetInformationBox::new(true, 0x0232_3220, b"urn:dece:apid:x");
        let parsed = AssetInformationBox::parse(&bytes_of(&value)).unwrap();
        assert!(parsed.hidden());
        assert_eq!(parsed.profile(), 2);
        assert_eq!(parsed.dmedia_version(), 0x32_3220);
        assert_eq!(parsed, value);
    }
}
