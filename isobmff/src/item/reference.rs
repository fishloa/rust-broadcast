use super::*;


/// Primary Item Box (`pitm`) — ISO/IEC 14496-12:2026 §8.11.4.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct PrimaryItemBox {
    version: u8,
    flags: u32,
    item_id: ItemId,
}

impl PrimaryItemBox {
    /// A version-0 box naming `item_id`.
    #[must_use]
    pub fn new(item_id: ItemId) -> Self {
        Self {
            version: if item_id.needs_wide() { 1 } else { 0 },
            flags: 0,
            item_id,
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

    /// The primary `item_ID`.
    #[must_use]
    pub const fn item_id(&self) -> ItemId {
        self.item_id
    }
}

impl<'a> Parse<'a> for PrimaryItemBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        expect_type(bytes, &PITM, "expected pitm")?;
        let body = body_of(bytes, FULLBOX_EXTRA_SIZE + U16_LEN, "pitm")?;
        let version = body[0];
        let id_width = if version == 0 { U16_LEN } else { U32_LEN };
        need_in(body, FULLBOX_EXTRA_SIZE + id_width, "pitm item_ID")?;
        let flags = Reader::at(body, crate::box_types::FULLBOX_FLAGS_OFFSET).u24("flags")?
            & FULLBOX_FLAGS_MASK;
        let item_id = if version == 0 {
            ItemId::new(u32::from(
                Reader::at(body, FULLBOX_EXTRA_SIZE).u16("pitm item_ID")?,
            ))
        } else {
            ItemId::new(Reader::at(body, FULLBOX_EXTRA_SIZE).u32("pitm item_ID")?)
        };
        Ok(Self {
            version,
            flags,
            item_id,
        })
    }
}

impl Serialize for PrimaryItemBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let id_width = if self.version == 0 { U16_LEN } else { U32_LEN };
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + id_width)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "PrimaryItemBox")?;
        let mut cursor = write_full_box_header(buf, &PITM, need, self.version, self.flags, false)?;
        if self.version == 0 {
            let id = u16::try_from(self.item_id.get())
                .map_err(|_| Error::InvalidInput("pitm item_ID exceeds u16"))?;
            buf[cursor..cursor + U16_LEN].copy_from_slice(&id.to_be_bytes());
            cursor += U16_LEN;
        } else {
            buf[cursor..cursor + U32_LEN].copy_from_slice(&self.item_id.get().to_be_bytes());
            cursor += U32_LEN;
        }
        Ok(cursor)
    }
}

/// Item Reference Box (`iref`) — ISO/IEC 14496-12:2026 §8.11.12.
///
/// One child box per reference type and from-item; each child lists the items
/// it refers to, in wire order (position is significant, §8.11.12.1 NOTE 2).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ItemReferenceBox {
    version: u8,
    flags: u32,
    references: Vec<SingleItemTypeReferenceBox>,
    /// Children the typed parse refused, each with its position among all the
    /// box's children, so a rewrite keeps the wire order.
    opaque: Vec<(usize, OpaqueBox)>,
}

impl ItemReferenceBox {
    /// An empty version-0 box.
    #[must_use]
    pub fn new() -> Self {
        Self {
            version: 0,
            flags: 0,
            references: Vec::new(),
            opaque: Vec::new(),
        }
    }

    /// Append one typed reference.
    pub fn push(&mut self, reference: SingleItemTypeReferenceBox) {
        self.references.push(reference);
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

    /// Use the 32-bit item-ID form (version 1).
    pub fn set_wide_id(&mut self) -> Result<()> {
        self.version = IREF_VERSION_WIDE_ID;
        Ok(())
    }

    /// Every typed reference child, in wire order.
    #[must_use]
    pub fn references(&self) -> &[SingleItemTypeReferenceBox] {
        &self.references
    }

    fn id_width(&self) -> usize {
        if self.version >= IREF_VERSION_WIDE_ID {
            U32_LEN
        } else {
            U16_LEN
        }
    }
}

impl ItemReferenceBox {
    /// [`ItemReferenceBox`]'s parse, keeping a reference whose typed parse
    /// fails as an opaque child of its own kind and reporting it. `base` is the
    /// box's absolute file offset, for the report.
    pub fn parse_degrading(bytes: &[u8], base: u64) -> Result<(Self, Vec<DegradedChild>)> {
        Self::parse_inner(bytes, Some(base))
    }

    fn parse_inner(bytes: &[u8], base: Option<u64>) -> Result<(Self, Vec<DegradedChild>)> {
        expect_type(bytes, &IREF, "expected iref")?;
        let body = body_of(bytes, FULLBOX_EXTRA_SIZE, "iref")?;
        let version = body[0];
        let flags = Reader::at(body, crate::box_types::FULLBOX_FLAGS_OFFSET).u24("flags")?
            & FULLBOX_FLAGS_MASK;
        let mut this = Self {
            version,
            flags,
            references: Vec::new(),
            opaque: Vec::new(),
        };
        let mut degraded = Vec::new();
        if version > IREF_VERSION_WIDE_ID {
            return Err(Error::UnsupportedVersion(
                broadcast_core::error::UnsupportedVersion::new("iref", u32::from(version)),
            ));
        }
        let mut rest = &body[FULLBOX_EXTRA_SIZE..];
        let mut position = 0usize;
        while !rest.is_empty() {
            if rest.len() < BOX_HEADER_MIN_SIZE {
                return Err(Error::BufferTooShort(BufferTooShort::new(
                    BOX_HEADER_MIN_SIZE,
                    rest.len(),
                    "iref child header",
                )));
            }
            let (item, used) = crate::box_types::parse_box(rest)?;
            let usertype = item.header.usertype;
            match this.parse_reference(item.four_cc(), item.body) {
                Ok(mut reference) => {
                    reference.usertype = usertype;
                    this.references.push(reference);
                }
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

impl<'a> Parse<'a> for ItemReferenceBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Ok(Self::parse_inner(bytes, None)?.0)
    }
}

impl ItemReferenceBox {
    fn parse_reference(
        &self,
        reference_type: [u8; BOX_TYPE_SIZE],
        body: &[u8],
    ) -> Result<SingleItemTypeReferenceBox> {
        let width = self.id_width();
        need_in(body, width + U16_LEN, "iref child")?;
        let mut cursor = 0;
        let from = self.read_id(body, &mut cursor)?;
        let count = usize::from(Reader::at(body, cursor).u16("iref reference_count")?);
        cursor += U16_LEN;
        crate::box_support::check_entry_count(
            body.len() - cursor,
            width,
            count,
            "iref reference_count",
        )?;
        let mut to = Vec::with_capacity(crate::box_support::bounded_entry_count(
            body.len() - cursor,
            width,
            count,
        ));
        for _ in 0..count {
            to.push(self.read_id(body, &mut cursor)?);
        }
        Ok(SingleItemTypeReferenceBox {
            reference_type: ReferenceType::from_fourcc(reference_type),
            from,
            to,
            usertype: None,
        })
    }

    fn read_id(&self, body: &[u8], cursor: &mut usize) -> Result<ItemId> {
        if self.version >= IREF_VERSION_WIDE_ID {
            let value = Reader::at(body, *cursor).u32("iref item_ID")?;
            *cursor += U32_LEN;
            Ok(ItemId::new(value))
        } else {
            let value = Reader::at(body, *cursor).u16("iref item_ID")?;
            *cursor += U16_LEN;
            Ok(ItemId::new(u32::from(value)))
        }
    }

    fn write_id(&self, buf: &mut [u8], cursor: &mut usize, id: ItemId) -> Result<()> {
        if self.version >= IREF_VERSION_WIDE_ID {
            buf[*cursor..*cursor + U32_LEN].copy_from_slice(&id.get().to_be_bytes());
            *cursor += U32_LEN;
        } else {
            let value = u16::try_from(id.get())
                .map_err(|_| Error::InvalidInput("iref item_ID exceeds u16"))?;
            buf[*cursor..*cursor + U16_LEN].copy_from_slice(&value.to_be_bytes());
            *cursor += U16_LEN;
        }
        Ok(())
    }

    fn child_len(&self, reference: &SingleItemTypeReferenceBox) -> usize {
        BOX_HEADER_MIN_SIZE
            + if reference.usertype.is_some() {
                crate::box_types::UUID_TYPE_SIZE
            } else {
                0
            }
            + self.id_width()
            + U16_LEN
            + reference.to.len() * self.id_width()
    }
}

impl Serialize for ItemReferenceBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let mut len = BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE;
        for reference in &self.references {
            len += self.child_len(reference);
        }
        for (_, opaque) in &self.opaque {
            len += opaque.serialized_len();
        }
        box_len(len)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "ItemReferenceBox")?;
        let mut cursor = write_full_box_header(buf, &IREF, need, self.version, self.flags, false)?;
        let children = self.references.len() + self.opaque.len();
        let mut typed = self.references.iter();
        for position in 0..children {
            if let Some((_, opaque)) = self.opaque.iter().find(|(at, _)| *at == position) {
                let is_last = position + 1 == children;
                cursor += opaque.serialize_child_into(&mut buf[cursor..], is_last)?;
                continue;
            }
            let reference = typed
                .next()
                .ok_or(Error::InvalidInput("iref child positions disagree"))?;
            let child_need = self.child_len(reference);
            let header = write_box_header(&mut buf[cursor..], &reference.box_type(), child_need)?;
            let mut at = cursor + header;
            if let Some(usertype) = &reference.usertype {
                buf[at..at + crate::box_types::UUID_TYPE_SIZE].copy_from_slice(usertype);
                at += crate::box_types::UUID_TYPE_SIZE;
            }
            self.write_id(buf, &mut at, reference.from)?;
            let count = u16::try_from(reference.to.len())
                .map_err(|_| Error::InvalidInput("iref reference_count exceeds u16"))?;
            buf[at..at + U16_LEN].copy_from_slice(&count.to_be_bytes());
            at += U16_LEN;
            for id in &reference.to {
                self.write_id(buf, &mut at, *id)?;
            }
            cursor += child_need;
        }
        Ok(cursor)
    }
}

/// One `SingleItemTypeReferenceBox` of an [`ItemReferenceBox`] (§8.11.12.2).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SingleItemTypeReferenceBox {
    reference_type: ReferenceType,
    from: ItemId,
    to: Vec<ItemId>,
    /// The `uuid` box's 16-byte extended type (§4.2), when the reference is a
    /// user extension rather than a registered reference type.
    usertype: Option<[u8; crate::box_types::UUID_TYPE_SIZE]>,
}

impl SingleItemTypeReferenceBox {
    /// A reference from `from` to every item in `to`.
    #[must_use]
    pub fn new(reference_type: ReferenceType, from: ItemId, to: Vec<ItemId>) -> Self {
        Self {
            reference_type,
            from,
            to,
            usertype: None,
        }
    }

    /// A `uuid` reference from `from` to every item in `to`, keyed by its
    /// 16-byte extended type (§4.2).
    #[must_use]
    pub fn uuid(
        usertype: [u8; crate::box_types::UUID_TYPE_SIZE],
        from: ItemId,
        to: Vec<ItemId>,
    ) -> Self {
        Self {
            reference_type: ReferenceType::Other(crate::box_types::UUID),
            from,
            to,
            usertype: Some(usertype),
        }
    }

    /// The box's `uuid` extended type, when it is a `uuid` box.
    #[must_use]
    pub const fn usertype(&self) -> Option<[u8; crate::box_types::UUID_TYPE_SIZE]> {
        self.usertype
    }

    /// The box type this reference writes: `uuid` for a user extension, else
    /// the reference type's own four-CC.
    fn box_type(&self) -> [u8; BOX_TYPE_SIZE] {
        if self.usertype.is_some() {
            crate::box_types::UUID
        } else {
            self.reference_type.fourcc()
        }
    }

    /// The reference type.
    #[must_use]
    pub const fn reference_type(&self) -> ReferenceType {
        self.reference_type
    }

    /// The referring item.
    #[must_use]
    pub const fn from(&self) -> ItemId {
        self.from
    }

    /// The referred items, in wire order.
    #[must_use]
    pub fn to(&self) -> &[ItemId] {
        &self.to
    }
}

/// Item Data Box (`idat`) — ISO/IEC 14496-12:2026 §8.11.11.
///
/// The bytes items address with `construction_method` 1. Kept verbatim: the
/// box has no structure beyond its payload.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ItemDataBox {
    data: Vec<u8>,
}

impl ItemDataBox {
    /// A box holding `data`.
    #[must_use]
    pub fn new(data: Vec<u8>) -> Self {
        Self { data }
    }

    /// The payload.
    #[must_use]
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// The payload, mutably (a writer may fill it in place).
    #[must_use]
    pub fn data_mut(&mut self) -> &mut Vec<u8> {
        &mut self.data
    }
}

impl<'a> Parse<'a> for ItemDataBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        expect_type(bytes, &IDAT, "expected idat")?;
        Ok(Self {
            data: body_of(bytes, 0, "idat")?.to_vec(),
        })
    }
}

impl Serialize for ItemDataBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.data.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "ItemDataBox")?;
        let mut cursor = write_box_header(buf, &IDAT, need)?;
        buf[cursor..cursor + self.data.len()].copy_from_slice(&self.data);
        cursor += self.data.len();
        Ok(cursor)
    }
}

/// Item Protection Box (`ipro`) — ISO/IEC 14496-12:2026 §8.11.5.
///
/// Each entry is a `ProtectionSchemeInfoBox` (a `sinf`) without an
/// `OriginalFormatBox`; the entries are kept as whole child boxes because
/// this crate's typed `sinf` requires the `frma` the clause forbids here.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ItemProtectionBox {
    version: u8,
    flags: u32,
    protections: Vec<OpaqueBox>,
}

impl ItemProtectionBox {
    /// An empty version-0 box.
    #[must_use]
    pub fn new() -> Self {
        Self {
            version: 0,
            flags: 0,
            protections: Vec::new(),
        }
    }

    /// Append one protection entry (a whole `sinf` child).
    pub fn push(&mut self, protection: OpaqueBox) {
        self.protections.push(protection);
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

    /// The protection entries, in wire order.
    #[must_use]
    pub fn protections(&self) -> &[OpaqueBox] {
        &self.protections
    }

    fn body_len(&self) -> usize {
        let mut len = FULLBOX_EXTRA_SIZE + U16_LEN;
        for protection in &self.protections {
            len += protection.serialized_len();
        }
        len
    }
}

impl<'a> Parse<'a> for ItemProtectionBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        expect_type(bytes, &IPRO, "expected ipro")?;
        let body = body_of(bytes, FULLBOX_EXTRA_SIZE + U16_LEN, "ipro")?;
        let version = body[0];
        let flags = Reader::at(body, crate::box_types::FULLBOX_FLAGS_OFFSET).u24("flags")?
            & FULLBOX_FLAGS_MASK;
        let count = usize::from(Reader::at(body, FULLBOX_EXTRA_SIZE).u16("ipro protection_count")?);
        let cursor = FULLBOX_EXTRA_SIZE + U16_LEN;
        crate::box_support::check_entry_count(
            body.len() - cursor,
            BOX_HEADER_MIN_SIZE,
            count,
            "ipro protection_count",
        )?;
        let mut protections = Vec::with_capacity(crate::box_support::bounded_entry_count(
            body.len() - cursor,
            BOX_HEADER_MIN_SIZE,
            count,
        ));
        let mut rest = &body[cursor..];
        for _ in 0..count {
            let (item, used) = crate::box_types::parse_box(rest)?;
            let mut opaque = OpaqueBox::new(item.four_cc(), item.payload().to_vec());
            opaque.to_end = item.to_end();
            opaque.largesize = item.has_largesize();
            protections.push(opaque);
            rest = &rest[used..];
        }
        Ok(Self {
            version,
            flags,
            protections,
        })
    }
}

impl Serialize for ItemProtectionBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.body_len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "ItemProtectionBox")?;
        let mut cursor = write_full_box_header(buf, &IPRO, need, self.version, self.flags, false)?;
        let count = u16::try_from(self.protections.len())
            .map_err(|_| Error::InvalidInput("ipro protection_count exceeds u16"))?;
        buf[cursor..cursor + U16_LEN].copy_from_slice(&count.to_be_bytes());
        cursor += U16_LEN;
        for protection in &self.protections {
            cursor += protection.serialize_into(&mut buf[cursor..])?;
        }
        Ok(cursor)
    }
}
