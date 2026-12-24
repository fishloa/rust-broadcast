use super::*;

/// The `item_type` four-CC of an [`ItemInfoEntry`] (§8.11.6.3).
///
/// The coded-image, derived-image and metadata types are the ones ISO/IEC
/// 23008-12:2025, Amendment 1 and the AVIF specification define; any other type is kept as
/// [`ItemType::Other`] so it round-trips.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum ItemType {
    /// `hvc1`: a HEVC coded image item (ISO/IEC 23008-12:2025 B.2).
    Hvc1,
    /// `avc1`: an AVC coded image item (ISO/IEC 23008-12:2025 E.2).
    Avc1,
    /// `av01`: an AV1 coded image item (AVIF §2.1).
    Av01,
    /// `vvc1`: a VVC coded image item (ISO/IEC 23008-12:2025).
    Vvc1,
    /// `evc1`: an EVC coded image item (ISO/IEC 23008-12:2025).
    Evc1,
    /// `hvt1`: a HEVC tile image item (ISO/IEC 23008-12:2025).
    Hvt1,
    /// `lhv1`: a layered HEVC image item (ISO/IEC 23008-12:2025).
    Lhv1,
    /// `jpeg`: a JPEG coded image item (ISO/IEC 23008-12:2025).
    Jpeg,
    /// `auvd`: an auxiliary video descriptor metadata item (§8.11.6.3).
    Auvd,
    /// `grid`: an image grid derived image item (ISO/IEC 23008-12:2025 6.6.2.3).
    Grid,
    /// `iovl`: an image overlay derived image item (6.6.2.2).
    Iovl,
    /// `iden`: an identity derived image item (6.6.2.1).
    Iden,
    /// `tmap`: a tone-map derived image item (Amd 1 6.6.2.4).
    Tmap,
    /// `cfen`: a colour format enhancement derived image item (Amd 1 6.6.2.5).
    Cfen,
    /// `sato`: a sample-transform derived image item (AVIF v1.2.0).
    Sato,
    /// `Exif`: an Exif metadata item (ISO/IEC 23008-12:2025 A.2).
    Exif,
    /// `mime`: an item whose type is its MIME type.
    Mime,
    /// `uri `: an item whose type is a URI.
    Uri,
    /// `fdel`: FD item information.
    Fdel,
    /// `it35`: an ITU-T T.35 message item (§8.11.17).
    It35,
    /// `mint`: a data-integrity metadata item (ISO/IEC 23008-12:2025 9.8).
    Mint,
    /// `mski`: a mask item (23008-12 11.2.2).
    Mski,
    /// `rgan`: a region item (11.3.2).
    Rgan,
    /// `unci`: an uncompressed image item (ISO/IEC 23001-17 4.3,
    /// layout evidence-grounded on GPAC 26.07; see `uncv` and `de-facto/isobmff/uncv.md`).
    Unci,
    /// A JPEG 2000 coded image item (ITU-T T.815 6.2).
    J2k1,
    /// Any other registered or private type.
    Other([u8; BOX_TYPE_SIZE]),
}

impl Default for ItemType {
    fn default() -> Self {
        Self::Other([0; BOX_TYPE_SIZE])
    }
}

impl ItemType {
    /// The four-CC.
    #[must_use]
    pub const fn fourcc(self) -> [u8; BOX_TYPE_SIZE] {
        match self {
            Self::Hvc1 => *b"hvc1",
            Self::Avc1 => *b"avc1",
            Self::Av01 => *b"av01",
            Self::Vvc1 => *b"vvc1",
            Self::Evc1 => *b"evc1",
            Self::Hvt1 => *b"hvt1",
            Self::Lhv1 => *b"lhv1",
            Self::Jpeg => *b"jpeg",
            Self::Auvd => *b"auvd",
            Self::Grid => *b"grid",
            Self::Iovl => *b"iovl",
            Self::Iden => *b"iden",
            Self::Tmap => *b"tmap",
            Self::Cfen => *b"cfen",
            Self::Sato => *b"sato",
            Self::Exif => *b"Exif",
            Self::Mime => ITEM_TYPE_MIME,
            Self::Uri => ITEM_TYPE_URI,
            Self::Fdel => *b"fdel",
            Self::It35 => *b"it35",
            Self::Mint => *b"mint",
            Self::Mski => *b"mski",
            Self::Unci => *b"unci",
            Self::Rgan => *b"rgan",
            Self::J2k1 => crate::j2k::J2K1,
            Self::Other(fourcc) => fourcc,
        }
    }

    /// The type named by a four-CC.
    #[must_use]
    pub const fn from_fourcc(fourcc: [u8; BOX_TYPE_SIZE]) -> Self {
        match &fourcc {
            b"hvc1" => Self::Hvc1,
            b"avc1" => Self::Avc1,
            b"av01" => Self::Av01,
            b"vvc1" => Self::Vvc1,
            b"evc1" => Self::Evc1,
            b"hvt1" => Self::Hvt1,
            b"lhv1" => Self::Lhv1,
            b"jpeg" => Self::Jpeg,
            b"auvd" => Self::Auvd,
            b"grid" => Self::Grid,
            b"iovl" => Self::Iovl,
            b"iden" => Self::Iden,
            b"tmap" => Self::Tmap,
            b"cfen" => Self::Cfen,
            b"sato" => Self::Sato,
            b"Exif" => Self::Exif,
            b"mime" => Self::Mime,
            b"uri " => Self::Uri,
            b"fdel" => Self::Fdel,
            b"it35" => Self::It35,
            b"mint" => Self::Mint,
            b"mski" => Self::Mski,
            b"unci" => Self::Unci,
            b"rgan" => Self::Rgan,
            b"j2k1" => Self::J2k1,
            _ => Self::Other(fourcc),
        }
    }

    /// Whether this is a coded image item.
    #[must_use]
    pub const fn is_coded_image(self) -> bool {
        matches!(self, Self::Hvc1 | Self::Avc1 | Self::Av01)
    }

    /// Whether this is a derived image item.
    #[must_use]
    pub const fn is_derived_image(self) -> bool {
        matches!(
            self,
            Self::Grid | Self::Iovl | Self::Iden | Self::Tmap | Self::Cfen
        )
    }

    /// Label for the type, per the #204 convention.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Hvc1 => "hvc1",
            Self::Avc1 => "avc1",
            Self::Av01 => "av01",
            Self::Vvc1 => "vvc1",
            Self::Evc1 => "evc1",
            Self::Hvt1 => "hvt1",
            Self::Lhv1 => "lhv1",
            Self::Jpeg => "jpeg",
            Self::Auvd => "auvd",
            Self::Grid => "grid",
            Self::Iovl => "iovl",
            Self::Iden => "iden",
            Self::Tmap => "tmap",
            Self::Cfen => "cfen",
            Self::Sato => "sato",
            Self::Exif => "Exif",
            Self::Mime => "mime",
            Self::Uri => "uri",
            Self::Fdel => "fdel",
            Self::It35 => "it35",
            Self::Mint => "mint",
            Self::Mski => "mski",
            Self::Unci => "unci",
            Self::Rgan => "rgan",
            Self::J2k1 => "j2k1",
            Self::Other(_) => "other",
        }
    }
}

broadcast_core::impl_spec_display!(ItemType);

/// The `reference_type` of a [`SingleItemTypeReferenceBox`] (§8.11.12.3).
///
/// The image reference types come from ISO/IEC 23008-12:2025 6.4/6.6; `iloc`
/// is §8.11.3.2.3. Any other type is kept verbatim.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum ReferenceType {
    /// `thmb`: the from item is a thumbnail of the to item (23008-12 6.4.4).
    Thmb,
    /// `auxl`: the from item is an auxiliary image of the to item (6.4.5).
    Auxl,
    /// `dimg`: the to item is an input of the derived from item (6.6.1).
    Dimg,
    /// `cdsc`: the from item describes the to item (6.7).
    Cdsc,
    /// `base`: the from item was derived from the to item (6.4.7).
    Base,
    /// `tbas`: the from item's pixels are positioned relative to the to item
    /// (6.5.7: the `rloc` property).
    Tbas,
    /// `exbl`: the to item is a decoded reference for the from item (6.4.8).
    Exbl,
    /// `iloc`: an item-reference index used by `construction_method` 2
    /// (§8.11.3.2.3).
    Iloc,
    /// `font`: the from item uses fonts carried by the to item (§8.11.12.1).
    Font,
    /// `fdel`: FD item information (§8.11.6.1).
    Fdel,
    /// `mint`: the from item is a data-integrity item for the to item
    /// (ISO/IEC 23008-12:2025 9.8).
    Mint,
    /// `pred`: the to item is a predictive reference for the from item
    /// (23008-12 10.2.4).
    Pred,
    /// `prem`: the from item is a premultiplied-alpha variant of the to item
    /// (10.2.3).
    Prem,
    /// `dpnd`: the from deductive item depends on the to deductive items
    /// (8.2.2.2).
    Dpnd,
    /// `mask`: the to item is the mask a region item references (11.2.1.1).
    Mask,
    /// `eroi`: the from region item's annotation is the to item (11.3.1).
    Eroi,
    /// `drgn`: the to item is an input of the derived region from item
    /// (11.3.3).
    Drgn,
    /// `rpds`: the from image item associates a region partition group
    /// (Amd 1 6.8.13.1).
    Rpds,
    /// `anot`: the to item or track carries a region annotation (11.4.1).
    Anot,
    /// `evir`: an EVC slice item references its EVC base item
    /// (ISO/IEC 23008-12:2025 M.2.4.1).
    Evir,
    /// Any other registered or private type.
    Other([u8; BOX_TYPE_SIZE]),
}

impl Default for ReferenceType {
    fn default() -> Self {
        Self::Other([0; BOX_TYPE_SIZE])
    }
}

impl ReferenceType {
    /// The four-CC.
    #[must_use]
    pub const fn fourcc(self) -> [u8; BOX_TYPE_SIZE] {
        match self {
            Self::Thmb => *b"thmb",
            Self::Auxl => *b"auxl",
            Self::Dimg => *b"dimg",
            Self::Cdsc => *b"cdsc",
            Self::Base => *b"base",
            Self::Tbas => *b"tbas",
            Self::Exbl => *b"exbl",
            Self::Iloc => *b"iloc",
            Self::Font => *b"font",
            Self::Pred => *b"pred",
            Self::Prem => *b"prem",
            Self::Dpnd => *b"dpnd",
            Self::Mask => *b"mask",
            Self::Eroi => *b"eroi",
            Self::Drgn => *b"drgn",
            Self::Rpds => *b"rpds",
            Self::Anot => *b"anot",
            Self::Evir => *b"evir",
            Self::Fdel => *b"fdel",
            Self::Mint => *b"mint",
            Self::Other(fourcc) => fourcc,
        }
    }

    /// The reference type named by a four-CC.
    #[must_use]
    pub const fn from_fourcc(fourcc: [u8; BOX_TYPE_SIZE]) -> Self {
        match &fourcc {
            b"thmb" => Self::Thmb,
            b"auxl" => Self::Auxl,
            b"dimg" => Self::Dimg,
            b"cdsc" => Self::Cdsc,
            b"base" => Self::Base,
            b"tbas" => Self::Tbas,
            b"exbl" => Self::Exbl,
            b"iloc" => Self::Iloc,
            b"font" => Self::Font,
            b"pred" => Self::Pred,
            b"prem" => Self::Prem,
            b"dpnd" => Self::Dpnd,
            b"mask" => Self::Mask,
            b"eroi" => Self::Eroi,
            b"drgn" => Self::Drgn,
            b"rpds" => Self::Rpds,
            b"anot" => Self::Anot,
            b"evir" => Self::Evir,
            b"fdel" => Self::Fdel,
            b"mint" => Self::Mint,
            _ => Self::Other(fourcc),
        }
    }

    /// Label for the reference type, per the #204 convention.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Thmb => "thmb",
            Self::Auxl => "auxl",
            Self::Dimg => "dimg",
            Self::Cdsc => "cdsc",
            Self::Base => "base",
            Self::Tbas => "tbas",
            Self::Exbl => "exbl",
            Self::Iloc => "iloc",
            Self::Font => "font",
            Self::Pred => "pred",
            Self::Prem => "prem",
            Self::Dpnd => "dpnd",
            Self::Mask => "mask",
            Self::Eroi => "eroi",
            Self::Drgn => "drgn",
            Self::Rpds => "rpds",
            Self::Anot => "anot",
            Self::Evir => "evir",
            Self::Fdel => "fdel",
            Self::Mint => "mint",
            Self::Other(_) => "other",
        }
    }
}

broadcast_core::impl_spec_display!(ReferenceType);

/// One of an `infe` entry's trailing strings, in the order the payload writes
/// them: only the last can lack its NUL terminator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum InfeString {
    /// `item_name`.
    Name,
    /// `content_type`.
    ContentType,
    /// `content_encoding`.
    ContentEncoding,
    /// `item_URI_type`.
    UriType,
}

/// One entry of the [`ItemInfoBox`] (`infe`) — ISO/IEC 14496-12:2026 §8.11.6.
///
/// Versions 0 and 1 carry symbolic names and MIME types; versions 2 and 3
/// carry a typed `item_type` and a 16- or 32-bit identifier. The version and
/// the shape it implies are both kept so the entry re-serializes byte-exactly,
/// including any trailing extension bytes the parser did not interpret.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ItemInfoEntry {
    version: u8,
    flags: u32,
    item_id: ItemId,
    item_protection_index: u16,
    item_type: ItemType,
    item_name: Vec<u8>,
    content_type: Option<Vec<u8>>,
    content_encoding: Option<Vec<u8>>,
    item_uri_type: Option<Vec<u8>>,
    extension_type: Option<[u8; BOX_TYPE_SIZE]>,
    trailing: Vec<u8>,
    last_string_unterminated: bool,
}

impl ItemInfoEntry {
    /// A version-2 entry with no protection and an empty name.
    #[must_use]
    pub fn new(item_id: ItemId, item_type: ItemType, item_name: &[u8]) -> Self {
        Self {
            version: INFE_VERSION_TYPED,
            flags: 0,
            item_id,
            item_protection_index: 0,
            item_type,
            item_name: item_name.to_vec(),
            content_type: None,
            content_encoding: None,
            item_uri_type: None,
            extension_type: None,
            trailing: Vec::new(),
            last_string_unterminated: false,
        }
    }

    /// Set the FullBox version (0, 1, 2 or 3).
    #[must_use]
    pub fn with_version(mut self, version: u8) -> Self {
        self.version = version;
        self
    }

    /// Choose the typed-entry version this item's identifier needs: 2 when it
    /// fits 16 bits, 3 when it does not (§8.11.6.2).
    #[must_use]
    pub fn with_selected_version(mut self) -> Self {
        self.version = if self.item_id.needs_wide() {
            INFE_VERSION_WIDE_ID
        } else {
            INFE_VERSION_TYPED
        };
        self
    }

    /// Set the hidden flag (§8.11.6.1) for a typed entry.
    #[must_use]
    pub fn with_hidden(mut self, hidden: bool) -> Self {
        if hidden {
            self.flags |= ITEM_FLAG_HIDDEN;
        } else {
            self.flags &= !ITEM_FLAG_HIDDEN;
        }
        self
    }

    /// Set `item_protection_index`.
    #[must_use]
    pub fn with_protection_index(mut self, index: u16) -> Self {
        self.item_protection_index = index;
        self
    }

    /// Set the MIME `content_type`.
    #[must_use]
    pub fn with_content_type(mut self, content_type: &[u8]) -> Self {
        self.content_type = Some(content_type.to_vec());
        self
    }

    /// Set the `content_encoding`.
    #[must_use]
    pub fn with_content_encoding(mut self, content_encoding: &[u8]) -> Self {
        self.content_encoding = Some(content_encoding.to_vec());
        self
    }

    /// Set the `item_uri_type`.
    #[must_use]
    pub fn with_item_uri_type(mut self, uri: &[u8]) -> Self {
        self.item_uri_type = Some(uri.to_vec());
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

    /// `item_ID`.
    #[must_use]
    pub const fn item_id(&self) -> ItemId {
        self.item_id
    }

    /// `item_protection_index`.
    #[must_use]
    pub const fn item_protection_index(&self) -> u16 {
        self.item_protection_index
    }

    /// `item_type`.
    #[must_use]
    pub const fn item_type(&self) -> ItemType {
        self.item_type
    }

    /// `item_name` (an empty slice when the entry carries none).
    #[must_use]
    pub fn item_name(&self) -> &[u8] {
        &self.item_name
    }

    /// `item_name` as UTF-8, when it is.
    #[must_use]
    pub fn item_name_str(&self) -> Option<&str> {
        core::str::from_utf8(&self.item_name).ok()
    }

    /// `content_type`, when the entry carries one.
    #[must_use]
    pub fn content_type(&self) -> Option<&[u8]> {
        self.content_type.as_deref()
    }

    /// `content_encoding`, when the entry carries one.
    #[must_use]
    pub fn content_encoding(&self) -> Option<&[u8]> {
        self.content_encoding.as_deref()
    }

    /// `item_uri_type`, when the entry carries one.
    #[must_use]
    pub fn item_uri_type(&self) -> Option<&[u8]> {
        self.item_uri_type.as_deref()
    }

    /// Whether `(flags & 1)` marks the item hidden (versions 2 and above).
    #[must_use]
    pub const fn is_hidden(&self) -> bool {
        self.flags & ITEM_FLAG_HIDDEN != 0
    }

    fn is_typed(&self) -> bool {
        self.version >= INFE_VERSION_TYPED
    }

    fn id_width(&self) -> usize {
        if self.version == INFE_VERSION_WIDE_ID {
            U32_LEN
        } else {
            U16_LEN
        }
    }

    fn parse_payload(body: &[u8]) -> Result<Self> {
        need_in(body, FULLBOX_EXTRA_SIZE, "infe body")?;
        let version = body[0];
        let id_width = if version == INFE_VERSION_WIDE_ID {
            U32_LEN
        } else {
            U16_LEN
        };
        let fixed = FULLBOX_EXTRA_SIZE
            + id_width
            + U16_LEN
            + if version >= INFE_VERSION_TYPED {
                BOX_TYPE_SIZE
            } else {
                0
            };
        need_in(body, fixed, "infe entry header")?;
        let flags = Reader::at(body, crate::box_types::FULLBOX_FLAGS_OFFSET).u24("flags")?
            & FULLBOX_FLAGS_MASK;
        let mut cursor = Reader::at(body, FULLBOX_EXTRA_SIZE);
        let item_id = if version == INFE_VERSION_WIDE_ID {
            ItemId::new(cursor.u32("infe item_ID")?)
        } else {
            ItemId::new(u32::from(cursor.u16("infe item_ID")?))
        };
        let item_protection_index = cursor.u16("infe item_protection_index")?;
        if version < INFE_VERSION_TYPED {
            let (item_name, _) =
                crate::box_support::take_c_string_terminated(&mut cursor, "infe item_name")?;
            let (content_type, mut terminated) =
                crate::box_support::take_c_string_terminated(&mut cursor, "infe content_type")?;
            let content_encoding = if cursor.remaining() > 0 {
                let (encoding, encoding_terminated) = crate::box_support::take_c_string_terminated(
                    &mut cursor,
                    "infe content_encoding",
                )?;
                terminated = encoding_terminated;
                Some(encoding)
            } else {
                None
            };
            let (extension_type, trailing) = if version == 1 && cursor.remaining() >= U32_LEN {
                let fourcc = cursor.fourcc("infe extension_type")?;
                (Some(fourcc), cursor.rest().to_vec())
            } else {
                (None, cursor.rest().to_vec())
            };
            return Ok(Self {
                version,
                flags,
                item_id,
                item_protection_index,
                item_type: ItemType::Other([0; BOX_TYPE_SIZE]),
                item_name,
                content_type: Some(content_type),
                content_encoding,
                item_uri_type: None,
                extension_type,
                trailing,
                last_string_unterminated: !terminated && cursor.remaining() == 0,
            });
        }
        let item_type = ItemType::from_fourcc(cursor.fourcc("infe item_type")?);
        let (item_name, mut terminated) =
            crate::box_support::take_c_string_terminated(&mut cursor, "infe item_name")?;
        let mut content_type = None;
        let mut content_encoding = None;
        let mut item_uri_type = None;
        if item_type.fourcc() == ITEM_TYPE_MIME {
            let (value, value_terminated) =
                crate::box_support::take_c_string_terminated(&mut cursor, "infe content_type")?;
            terminated = value_terminated;
            content_type = Some(value);
            if cursor.remaining() > 0 {
                let (encoding, encoding_terminated) = crate::box_support::take_c_string_terminated(
                    &mut cursor,
                    "infe content_encoding",
                )?;
                terminated = encoding_terminated;
                content_encoding = Some(encoding);
            }
        } else if item_type.fourcc() == ITEM_TYPE_URI {
            let (value, value_terminated) =
                crate::box_support::take_c_string_terminated(&mut cursor, "infe item_uri_type")?;
            terminated = value_terminated;
            item_uri_type = Some(value);
        }
        let last_string_unterminated = !terminated && cursor.remaining() == 0;
        Ok(Self {
            version,
            flags,
            item_id,
            item_protection_index,
            item_type,
            item_name,
            content_type,
            content_encoding,
            item_uri_type,
            extension_type: None,
            trailing: cursor.rest().to_vec(),
            last_string_unterminated,
        })
    }

    /// Which string this entry writes last: the only one whose NUL terminator
    /// a source may have omitted.
    fn last_string(&self) -> InfeString {
        if self.is_typed() {
            match self.item_type.fourcc() {
                ITEM_TYPE_MIME if self.content_encoding.is_some() => InfeString::ContentEncoding,
                ITEM_TYPE_MIME => InfeString::ContentType,
                ITEM_TYPE_URI => InfeString::UriType,
                _ => InfeString::Name,
            }
        } else if self.content_encoding.is_some() {
            InfeString::ContentEncoding
        } else {
            InfeString::ContentType
        }
    }

    /// Whether the NUL after `which` is written.
    fn string_terminated(&self, which: InfeString) -> bool {
        !(self.last_string_unterminated && self.last_string() == which)
    }

    /// The bytes one string field occupies, terminator included when written.
    fn string_len(&self, value: Option<&Vec<u8>>, which: InfeString) -> usize {
        value.map_or(0, Vec::len) + usize::from(self.string_terminated(which))
    }

    /// The file-delivery extension (`fdel`, §8.11.6.1) this version-1 entry
    /// carries, when its `extension_type` names one.
    pub fn fd_extension(&self) -> Result<Option<FdItemInfoExtension>> {
        match self.extension_type {
            Some(fourcc) if &fourcc == b"fdel" => {
                Ok(Some(FdItemInfoExtension::parse(&self.trailing)?))
            }
            _ => Ok(None),
        }
    }

    fn payload_len(&self) -> usize {
        let mut len = FULLBOX_EXTRA_SIZE + self.id_width() + U16_LEN;
        if self.is_typed() {
            len += BOX_TYPE_SIZE;
        }
        len += self.string_len(Some(&self.item_name), InfeString::Name);
        if self.is_typed() {
            if self.item_type.fourcc() == ITEM_TYPE_MIME {
                len += self.string_len(self.content_type.as_ref(), InfeString::ContentType);
                if self.content_encoding.is_some() {
                    len += self
                        .string_len(self.content_encoding.as_ref(), InfeString::ContentEncoding);
                }
            } else if self.item_type.fourcc() == ITEM_TYPE_URI {
                len += self.string_len(self.item_uri_type.as_ref(), InfeString::UriType);
            }
        } else {
            len += self.string_len(self.content_type.as_ref(), InfeString::ContentType);
            if self.content_encoding.is_some() {
                len += self.string_len(self.content_encoding.as_ref(), InfeString::ContentEncoding);
            }
            if self.extension_type.is_some() {
                len += U32_LEN;
            }
        }
        len + self.trailing.len()
    }

    fn write_payload(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.payload_len();
        need_out(buf, need, "ItemInfoEntry")?;
        buf[0] = self.version;
        let flags = self.flags.to_be_bytes();
        buf[1..FULLBOX_EXTRA_SIZE].copy_from_slice(&flags[1..]);
        let mut cursor = FULLBOX_EXTRA_SIZE;
        if self.version == INFE_VERSION_WIDE_ID {
            Writer::at(buf, cursor).u32(self.item_id.get(), "infe item_ID")?;
            cursor += U32_LEN;
        } else {
            let id = u16::try_from(self.item_id.get())
                .map_err(|_| Error::InvalidInput("infe item_ID exceeds u16"))?;
            Writer::at(buf, cursor).u16(id, "infe item_ID")?;
            cursor += U16_LEN;
        }
        Writer::at(buf, cursor).u16(self.item_protection_index, "infe item_protection_index")?;
        cursor += U16_LEN;
        if self.is_typed() {
            buf[cursor..cursor + BOX_TYPE_SIZE].copy_from_slice(&self.item_type.fourcc());
            cursor += BOX_TYPE_SIZE;
        }
        cursor += crate::box_support::write_c_string_terminated(
            buf,
            cursor,
            &self.item_name,
            self.string_terminated(InfeString::Name),
        )?;
        if self.is_typed() {
            if self.item_type.fourcc() == ITEM_TYPE_MIME {
                let content_type = self.content_type.as_deref().unwrap_or(&[]);
                cursor += crate::box_support::write_c_string_terminated(
                    buf,
                    cursor,
                    content_type,
                    self.string_terminated(InfeString::ContentType),
                )?;
                if let Some(encoding) = &self.content_encoding {
                    cursor += crate::box_support::write_c_string_terminated(
                        buf,
                        cursor,
                        encoding,
                        self.string_terminated(InfeString::ContentEncoding),
                    )?;
                }
            } else if self.item_type.fourcc() == ITEM_TYPE_URI {
                let uri = self.item_uri_type.as_deref().unwrap_or(&[]);
                cursor += crate::box_support::write_c_string_terminated(
                    buf,
                    cursor,
                    uri,
                    self.string_terminated(InfeString::UriType),
                )?;
            }
        } else {
            let content_type = self.content_type.as_deref().unwrap_or(&[]);
            cursor += crate::box_support::write_c_string_terminated(
                buf,
                cursor,
                content_type,
                self.string_terminated(InfeString::ContentType),
            )?;
            if let Some(encoding) = &self.content_encoding {
                cursor += crate::box_support::write_c_string_terminated(
                    buf,
                    cursor,
                    encoding,
                    self.string_terminated(InfeString::ContentEncoding),
                )?;
            }
            if let Some(extension) = self.extension_type {
                buf[cursor..cursor + BOX_TYPE_SIZE].copy_from_slice(&extension);
                cursor += U32_LEN;
            }
        }
        buf[cursor..cursor + self.trailing.len()].copy_from_slice(&self.trailing);
        Ok(cursor + self.trailing.len())
    }
}

impl<'a> Parse<'a> for ItemInfoEntry {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        expect_type(bytes, &INFE, "expected infe")?;
        Self::parse_payload(body_of(bytes, FULLBOX_EXTRA_SIZE, "infe")?)
    }
}

impl Serialize for ItemInfoEntry {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.payload_len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "ItemInfoEntry")?;
        let mut cursor = write_box_header(buf, &INFE, need)?;
        cursor += self.write_payload(&mut buf[cursor..])?;
        Ok(cursor)
    }
}

/// Item Information Box (`iinf`) — ISO/IEC 14496-12:2026 §8.11.6.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ItemInfoBox {
    version: u8,
    flags: u32,
    entries: Vec<ItemInfoEntry>,
}

impl ItemInfoBox {
    /// An empty version-0 box.
    #[must_use]
    pub fn new() -> Self {
        Self {
            version: 0,
            flags: 0,
            entries: Vec::new(),
        }
    }

    /// Append an entry.
    pub fn push(&mut self, entry: ItemInfoEntry) {
        self.entries.push(entry);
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

    /// The entries, in wire order.
    #[must_use]
    pub fn entries(&self) -> &[ItemInfoEntry] {
        &self.entries
    }

    /// One item's entry.
    #[must_use]
    pub fn entry(&self, id: ItemId) -> Option<&ItemInfoEntry> {
        self.entries.iter().find(|entry| entry.item_id == id)
    }

    fn count_width(&self) -> usize {
        if self.version == 0 { U16_LEN } else { U32_LEN }
    }

    fn body_len(&self) -> usize {
        let mut len = FULLBOX_EXTRA_SIZE + self.count_width();
        for entry in &self.entries {
            len += entry.serialized_len();
        }
        len
    }
}

impl<'a> Parse<'a> for ItemInfoBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        expect_type(bytes, &IINF, "expected iinf")?;
        let body = body_of(bytes, FULLBOX_EXTRA_SIZE + U16_LEN, "iinf")?;
        let version = body[0];
        let flags = Reader::at(body, crate::box_types::FULLBOX_FLAGS_OFFSET).u24("flags")?
            & FULLBOX_FLAGS_MASK;
        let mut cursor = FULLBOX_EXTRA_SIZE;
        let count_width = if version == 0 { U16_LEN } else { U32_LEN };
        need_in(body, cursor + count_width, "iinf entry_count")?;
        let count = if version == 0 {
            let value = usize::from(Reader::at(body, cursor).u16("iinf entry_count")?);
            cursor += U16_LEN;
            value
        } else {
            let value = Reader::at(body, cursor).u32("iinf entry_count")? as usize;
            cursor += U32_LEN;
            value
        };
        crate::box_support::check_entry_count(
            body.len() - cursor,
            BOX_HEADER_MIN_SIZE,
            count,
            "iinf entry_count",
        )?;
        let mut entries = Vec::with_capacity(crate::box_support::bounded_entry_count(
            body.len() - cursor,
            BOX_HEADER_MIN_SIZE,
            count,
        ));
        let mut rest = &body[cursor..];
        for _ in 0..count {
            let (item, used) = crate::box_types::parse_box(rest)?;
            entries.push(ItemInfoEntry::parse(item.bytes)?);
            rest = &rest[used..];
        }
        Ok(Self {
            version,
            flags,
            entries,
        })
    }
}

impl Serialize for ItemInfoBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.body_len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "ItemInfoBox")?;
        let mut cursor = write_full_box_header(buf, &IINF, need, self.version, self.flags, false)?;
        if self.version == 0 {
            let count = u16::try_from(self.entries.len())
                .map_err(|_| Error::InvalidInput("iinf entry_count exceeds u16"))?;
            Writer::at(buf, cursor).u16(count, "iinf entry_count")?;
            cursor += U16_LEN;
        } else {
            Writer::at(buf, cursor).u32(
                fit_u32(self.entries.len(), "iinf entry_count")?,
                "iinf entry_count",
            )?;
            cursor += U32_LEN;
        }
        for entry in &self.entries {
            cursor += entry.serialize_into(&mut buf[cursor..])?;
        }
        Ok(cursor)
    }
}
