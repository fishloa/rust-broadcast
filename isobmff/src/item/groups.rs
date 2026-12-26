use super::*;

/// A grouping type of an [`EntityToGroupBox`] (§8.15.3.1, ISO/IEC 23008-12:2025
/// 9.4.3.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum EntityGroupType {
    /// `altr`: the members are alternatives of each other.
    Altr,
    /// `prsl`: a preselection group (§8.15.4.1).
    Prsl,
    /// `ster`: a stereo pair (ISO/IEC 23008-12:2025 9.4.3.1).
    Ster,
    /// `eqiv`: equivalent items and samples (ISO/IEC 23008-12:2025 6.8.1).
    Eqiv,
    /// `brst`: burst images (23008-12 6.8.2).
    Brst,
    /// `tsyn`: time-synchronized capture (6.8.3).
    Tsyn,
    /// `iaug`: audio-to-image association (6.8.4).
    Iaug,
    /// `stem`: stereo pair with a monoscopic fallback (Amd 1 6.8.11).
    Stem,
    /// `aebr`: auto exposure bracketing (6.8.6.2).
    Aebr,
    /// `wbbr`: white balance bracketing (6.8.6.3).
    Wbbr,
    /// `fobr`: focus bracketing (6.8.6.4).
    Fobr,
    /// `afbr`: flash exposure bracketing (6.8.6.5).
    Afbr,
    /// `dobr`: depth of field bracketing (6.8.6.6).
    Dobr,
    /// `albc`: album collection (6.8.7.1).
    Albc,
    /// `favc`: favorites collection (6.8.7.2).
    Favc,
    /// `pano`: panorama (6.8.8).
    Pano,
    /// `slid`: slideshow (6.8.9).
    Slid,
    /// `prgr`: progressive rendering (6.8.10).
    Prgr,
    /// `opeg`: an operating-point entity group (ISO/IEC 14496-15:2017).
    Opeg,
    /// `pymd`: image pyramid (Amd 1 6.8.12).
    Pymd,
    /// `rgpa`: region partition group (Amd 1 6.8.13).
    Rgpa,
    /// `acgl`: a group of VVC subpicture tracks with common properties (named by the MPEG FileFormatConformance suite; body not typed).
    Acgl,
    /// `amgl`: a group of VVC subpicture tracks with different properties (named by the MPEG FileFormatConformance suite; body not typed).
    Amgl,
    /// `swtk`: VVC switchable tracks (named by the MPEG FileFormatConformance suite; body not typed).
    Swtk,
    /// `vvcb`: the tracks of one VVC bitstream (named by the MPEG FileFormatConformance suite; body not typed).
    Vvcb,
    /// `eply`: items played out together (MP4RA, V3C-SYS; `de-facto/isobmff/miaf-v3c-identifiers.md`).
    Eply,
    /// `swpc`: user-switchable alternative V3C objects (MP4RA, V3C-SYS; `de-facto/isobmff/miaf-v3c-identifiers.md`).
    Swpc,
    /// Any other grouping type.
    Other([u8; BOX_TYPE_SIZE]),
}

impl Default for EntityGroupType {
    fn default() -> Self {
        Self::Other([0; BOX_TYPE_SIZE])
    }
}

impl EntityGroupType {
    /// The four-CC.
    #[must_use]
    pub const fn fourcc(self) -> [u8; BOX_TYPE_SIZE] {
        match self {
            Self::Altr => *b"altr",
            Self::Prsl => *b"prsl",
            Self::Ster => *b"ster",
            Self::Eqiv => *b"eqiv",
            Self::Brst => *b"brst",
            Self::Tsyn => *b"tsyn",
            Self::Iaug => *b"iaug",
            Self::Stem => *b"stem",
            Self::Aebr => *b"aebr",
            Self::Wbbr => *b"wbbr",
            Self::Fobr => *b"fobr",
            Self::Afbr => *b"afbr",
            Self::Dobr => *b"dobr",
            Self::Albc => *b"albc",
            Self::Favc => *b"favc",
            Self::Pano => *b"pano",
            Self::Slid => *b"slid",
            Self::Prgr => *b"prgr",
            Self::Opeg => *b"opeg",
            Self::Pymd => *b"pymd",
            Self::Rgpa => *b"rgpa",
            Self::Acgl => *b"acgl",
            Self::Amgl => *b"amgl",
            Self::Swtk => *b"swtk",
            Self::Vvcb => *b"vvcb",
            Self::Eply => *b"eply",
            Self::Swpc => *b"swpc",
            Self::Other(fourcc) => fourcc,
        }
    }

    /// The grouping type named by a four-CC.
    #[must_use]
    pub const fn from_fourcc(fourcc: [u8; BOX_TYPE_SIZE]) -> Self {
        match &fourcc {
            b"altr" => Self::Altr,
            b"prsl" => Self::Prsl,
            b"ster" => Self::Ster,
            b"eqiv" => Self::Eqiv,
            b"brst" => Self::Brst,
            b"tsyn" => Self::Tsyn,
            b"iaug" => Self::Iaug,
            b"stem" => Self::Stem,
            b"aebr" => Self::Aebr,
            b"wbbr" => Self::Wbbr,
            b"fobr" => Self::Fobr,
            b"afbr" => Self::Afbr,
            b"dobr" => Self::Dobr,
            b"albc" => Self::Albc,
            b"favc" => Self::Favc,
            b"pano" => Self::Pano,
            b"slid" => Self::Slid,
            b"prgr" => Self::Prgr,
            b"opeg" => Self::Opeg,
            b"pymd" => Self::Pymd,
            b"rgpa" => Self::Rgpa,
            b"acgl" => Self::Acgl,
            b"amgl" => Self::Amgl,
            b"swtk" => Self::Swtk,
            b"vvcb" => Self::Vvcb,
            b"eply" => Self::Eply,
            b"swpc" => Self::Swpc,
            _ => Self::Other(fourcc),
        }
    }

    /// Label for the grouping type, per the #204 convention.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Altr => "altr",
            Self::Prsl => "prsl",
            Self::Ster => "ster",
            Self::Eqiv => "eqiv",
            Self::Brst => "brst",
            Self::Tsyn => "tsyn",
            Self::Iaug => "iaug",
            Self::Stem => "stem",
            Self::Aebr => "aebr",
            Self::Wbbr => "wbbr",
            Self::Fobr => "fobr",
            Self::Afbr => "afbr",
            Self::Dobr => "dobr",
            Self::Albc => "albc",
            Self::Favc => "favc",
            Self::Pano => "pano",
            Self::Slid => "slid",
            Self::Prgr => "prgr",
            Self::Opeg => "opeg",
            Self::Pymd => "pymd",
            Self::Rgpa => "rgpa",
            Self::Acgl => "acgl",
            Self::Amgl => "amgl",
            Self::Swtk => "swtk",
            Self::Vvcb => "vvcb",
            Self::Eply => "eply",
            Self::Swpc => "swpc",
            Self::Other(_) => "other",
        }
    }
}

broadcast_core::impl_spec_display!(EntityGroupType);

/// Entity to Group Box (`grpl` child) — ISO/IEC 14496-12:2026 §8.15.3.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct EntityToGroupBox {
    grouping_type: EntityGroupType,
    usertype: Option<[u8; crate::box_types::UUID_TYPE_SIZE]>,
    version: u8,
    flags: u32,
    group_id: GroupId,
    entity_ids: Vec<u32>,
    trailing: Vec<u8>,
}

impl EntityToGroupBox {
    /// A version-0 group of `entity_ids`.
    #[must_use]
    pub fn new(grouping_type: EntityGroupType, group_id: GroupId, entity_ids: Vec<u32>) -> Self {
        Self {
            grouping_type,
            usertype: None,
            version: 0,
            flags: 0,
            group_id,
            entity_ids,
            trailing: Vec::new(),
        }
    }

    /// A `uuid` entity group, keyed by its 16-byte extended type (§4.2).
    #[must_use]
    pub fn uuid(
        usertype: [u8; crate::box_types::UUID_TYPE_SIZE],
        group_id: GroupId,
        entity_ids: Vec<u32>,
    ) -> Self {
        Self {
            grouping_type: EntityGroupType::Other(crate::box_types::UUID),
            usertype: Some(usertype),
            version: 0,
            flags: 0,
            group_id,
            entity_ids,
            trailing: Vec::new(),
        }
    }

    /// The box's `uuid` extended type, when it is a `uuid` box.
    #[must_use]
    pub const fn usertype(&self) -> Option<[u8; crate::box_types::UUID_TYPE_SIZE]> {
        self.usertype
    }

    /// Keep grouping-type-specific bytes after the entity list.
    #[must_use]
    pub fn with_trailing(mut self, trailing: Vec<u8>) -> Self {
        self.trailing = trailing;
        self
    }

    /// Set the FullBox version and flags (a typed body reads its flags).
    #[must_use]
    pub const fn with_version_flags(mut self, version: u8, flags: u32) -> Self {
        self.version = version;
        self.flags = flags;
        self
    }

    /// Keep a typed body after the entity list; the PreselectionGroup body
    /// sets the box flags its fields name (ISO/IEC 14496-12:2026 §8.15.4.1.3).
    pub fn with_body(mut self, body: &crate::image_groups::ImageGroupBody) -> Result<Self> {
        if let crate::image_groups::ImageGroupBody::Preselection(group) = body {
            self.flags = group.flags();
        }
        let mut trailing = alloc::vec![0u8; body.serialized_len()];
        body.serialize_into(&mut trailing)?;
        self.trailing = trailing;
        Ok(self)
    }

    /// The grouping type.
    #[must_use]
    pub const fn grouping_type(&self) -> EntityGroupType {
        self.grouping_type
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

    /// `group_id`.
    #[must_use]
    pub const fn group_id(&self) -> GroupId {
        self.group_id
    }

    /// The `entity_id` values, in wire order.
    #[must_use]
    pub fn entity_ids(&self) -> &[u32] {
        &self.entity_ids
    }

    /// Grouping-type-specific bytes after the entity list.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    /// The typed trailing body, for a grouping type this crate models.
    pub fn image_body(&self) -> Result<crate::image_groups::ImageGroupBody> {
        crate::image_groups::ImageGroupBody::parse(
            self.grouping_type,
            self.flags,
            &self.trailing,
            self.entity_ids.len(),
        )
    }

    fn payload_len(&self) -> usize {
        FULLBOX_EXTRA_SIZE
            + ENTITY_GROUP_FIXED_LEN
            + self.entity_ids.len() * U32_LEN
            + self.trailing.len()
            + if self.usertype.is_some() {
                crate::box_types::UUID_TYPE_SIZE
            } else {
                0
            }
    }
}

impl<'a> Parse<'a> for EntityToGroupBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(bytes, BOX_HEADER_MIN_SIZE, "entity group")?;
        let item = crate::box_types::parse_box(bytes)?.0;
        let body = item.body;
        need_in(
            body,
            FULLBOX_EXTRA_SIZE + ENTITY_GROUP_FIXED_LEN,
            "entity group",
        )?;
        let version = body[0];
        let flags = Reader::at(body, crate::box_types::FULLBOX_FLAGS_OFFSET).u24("flags")?
            & FULLBOX_FLAGS_MASK;
        let group_id = GroupId::new(Reader::at(body, FULLBOX_EXTRA_SIZE).u32("group_id")?);
        let count =
            Reader::at(body, FULLBOX_EXTRA_SIZE + U32_LEN).u32("num_entities_in_group")? as usize;
        let mut cursor = FULLBOX_EXTRA_SIZE + ENTITY_GROUP_FIXED_LEN;
        crate::box_support::check_entry_count(
            body.len() - cursor,
            U32_LEN,
            count,
            "num_entities_in_group",
        )?;
        let mut entity_ids = Vec::with_capacity(crate::box_support::bounded_entry_count(
            body.len() - cursor,
            U32_LEN,
            count,
        ));
        for _ in 0..count {
            entity_ids.push(Reader::at(body, cursor).u32("entity_id")?);
            cursor += U32_LEN;
        }
        Ok(Self {
            grouping_type: EntityGroupType::from_fourcc(item.four_cc()),
            usertype: item.header.usertype,
            version,
            flags,
            group_id,
            entity_ids,
            trailing: body[cursor..].to_vec(),
        })
    }
}

impl Serialize for EntityToGroupBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.payload_len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "EntityToGroupBox")?;
        let mut cursor = match &self.usertype {
            Some(usertype) => {
                // §4.2 puts the `uuid` extended type immediately after the
                // box header, ahead of the FullBox fields.
                let mut at = write_box_header(buf, &crate::box_types::UUID, need)?;
                buf[at..at + crate::box_types::UUID_TYPE_SIZE].copy_from_slice(usertype);
                at += crate::box_types::UUID_TYPE_SIZE;
                buf[at] = self.version;
                let flags = self.flags.to_be_bytes();
                let flags_len = FULLBOX_EXTRA_SIZE - 1;
                buf[at + 1..at + 1 + flags_len].copy_from_slice(&flags[1..]);
                at + FULLBOX_EXTRA_SIZE
            }
            None => write_full_box_header(
                buf,
                &self.grouping_type.fourcc(),
                need,
                self.version,
                self.flags,
                false,
            )?,
        };
        Writer::at(buf, cursor).u32(self.group_id.get(), "grpl group_ID")?;
        cursor += U32_LEN;
        buf[cursor..cursor + U32_LEN].copy_from_slice(
            &fit_u32(self.entity_ids.len(), "num_entities_in_group")?.to_be_bytes(),
        );
        cursor += U32_LEN;
        for entity in &self.entity_ids {
            Writer::at(buf, cursor).u32(*entity, "grpl entity_ID")?;
            cursor += U32_LEN;
        }
        buf[cursor..cursor + self.trailing.len()].copy_from_slice(&self.trailing);
        cursor += self.trailing.len();
        Ok(cursor)
    }
}

/// Groups List Box (`grpl`) — ISO/IEC 14496-12:2026 §8.15.2.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct GroupsListBox {
    groups: Vec<EntityToGroupBox>,
    /// Children the typed parse refused, each with its position among all the
    /// box's children, so a rewrite keeps the wire order.
    opaque: Vec<(usize, OpaqueBox)>,
}

impl GroupsListBox {
    /// An empty box.
    #[must_use]
    pub fn new() -> Self {
        Self {
            groups: Vec::new(),
            opaque: Vec::new(),
        }
    }

    /// Append one entity group.
    pub fn push(&mut self, group: EntityToGroupBox) {
        self.groups.push(group);
    }

    /// The entity groups, in wire order.
    #[must_use]
    pub fn groups(&self) -> &[EntityToGroupBox] {
        &self.groups
    }

    /// The group an item belongs to, when any.
    #[must_use]
    pub fn group_of(&self, entity: u32) -> Option<&EntityToGroupBox> {
        self.groups
            .iter()
            .find(|group| group.entity_ids.contains(&entity))
    }
}

impl GroupsListBox {
    /// [`GroupsListBox`]'s parse, keeping a group whose typed parse fails as
    /// an opaque child of its own kind and reporting it. `base` is the box's
    /// absolute file offset, for the report.
    pub fn parse_degrading(bytes: &[u8], base: u64) -> Result<(Self, Vec<DegradedChild>)> {
        Self::parse_inner(bytes, Some(base))
    }

    fn parse_inner(bytes: &[u8], base: Option<u64>) -> Result<(Self, Vec<DegradedChild>)> {
        expect_type(bytes, &GRPL, "expected grpl")?;
        let body = body_of(bytes, 0, "grpl")?;
        let mut this = Self {
            groups: Vec::new(),
            opaque: Vec::new(),
        };
        let mut degraded = Vec::new();
        let mut rest = body;
        let mut position = 0usize;
        while !rest.is_empty() {
            if rest.len() < BOX_HEADER_MIN_SIZE {
                return Err(Error::BufferTooShort(BufferTooShort::new(
                    BOX_HEADER_MIN_SIZE,
                    rest.len(),
                    "grpl child header",
                )));
            }
            let (item, used) = crate::box_types::parse_box(rest)?;
            match EntityToGroupBox::parse(item.bytes) {
                Ok(group) => this.groups.push(group),
                Err(err) => {
                    let mut opaque = OpaqueBox::new(item.four_cc(), item.payload().to_vec());
                    opaque.to_end = item.to_end();
                    opaque.largesize = item.has_largesize();
                    this.opaque.push((position, opaque));
                    if let Some(base) = base {
                        degraded.push(child_report(bytes, item.bytes, base, &err)?);
                    }
                }
            }
            position += 1;
            rest = &rest[used..];
        }
        Ok((this, degraded))
    }
}

impl<'a> Parse<'a> for GroupsListBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Ok(Self::parse_inner(bytes, None)?.0)
    }
}

impl Serialize for GroupsListBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let mut len = BOX_HEADER_MIN_SIZE;
        for group in &self.groups {
            len += group.serialized_len();
        }
        for (_, opaque) in &self.opaque {
            len += opaque.serialized_len();
        }
        box_len(len)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "GroupsListBox")?;
        let mut cursor = write_box_header(buf, &GRPL, need)?;
        let children = self.groups.len() + self.opaque.len();
        let mut typed = self.groups.iter();
        for position in 0..children {
            if let Some((_, opaque)) = self.opaque.iter().find(|(at, _)| *at == position) {
                let is_last = position + 1 == children;
                cursor += opaque.serialize_child_into(&mut buf[cursor..], is_last)?;
                continue;
            }
            let group = typed
                .next()
                .ok_or(Error::InvalidInput("grpl child positions disagree"))?;
            cursor += group.serialize_into(&mut buf[cursor..])?;
        }
        Ok(cursor)
    }
}
