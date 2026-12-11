use super::*;

/// Brand Property (`brnd`) — ISO/IEC 14496-12:2026 §8.11.15.
///
/// A descriptive item property whose payload is a `GeneralTypeBox`, the same
/// structure as `ftyp`; the value is the crate's [`FileTypeBox`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct BrandProperty {
    brands: FileTypeBox,
}

impl BrandProperty {
    /// A brand property carrying `brands`.
    #[must_use]
    pub fn new(brands: FileTypeBox) -> Self {
        Self { brands }
    }

    /// The brand list.
    #[must_use]
    pub fn brands(&self) -> &FileTypeBox {
        &self.brands
    }
}

impl<'a> Parse<'a> for BrandProperty {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        expect_type(bytes, &BRND, "expected brnd")?;
        Ok(Self {
            brands: FileTypeBox::parse_payload(body_of(bytes, 0, "brnd")?)?,
        })
    }
}

impl Serialize for BrandProperty {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.brands.payload_len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "BrandProperty")?;
        let mut cursor = write_box_header(buf, &BRND, need)?;
        cursor += self.brands.serialize_payload_into(&mut buf[cursor..])?;
        Ok(cursor)
    }
}

/// Handler Property (`hdlp`) — ISO/IEC 14496-12:2026 §8.11.16.
///
/// A descriptive item property mapping an item to a media handler type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct HandlerProperty {
    version: u8,
    flags: u32,
    handler_type: [u8; BOX_TYPE_SIZE],
}

impl HandlerProperty {
    /// A version-0 property with the given handler type.
    #[must_use]
    pub fn new(handler_type: [u8; BOX_TYPE_SIZE]) -> Self {
        Self {
            version: 0,
            flags: 0,
            handler_type,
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

    /// The `handler_type` four-CC.
    #[must_use]
    pub const fn handler_type(&self) -> [u8; BOX_TYPE_SIZE] {
        self.handler_type
    }
}

impl<'a> Parse<'a> for HandlerProperty {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        expect_type(bytes, &HDLP, "expected hdlp")?;
        let body = body_of(bytes, FULLBOX_EXTRA_SIZE + BOX_TYPE_SIZE, "hdlp")?;
        let mut handler_type = [0u8; BOX_TYPE_SIZE];
        handler_type.copy_from_slice(&body[FULLBOX_EXTRA_SIZE..FULLBOX_EXTRA_SIZE + BOX_TYPE_SIZE]);
        Ok(Self {
            version: body[0],
            flags: Reader::at(body, crate::box_types::FULLBOX_FLAGS_OFFSET).u24("flags")?
                & FULLBOX_FLAGS_MASK,
            handler_type,
        })
    }
}

impl Serialize for HandlerProperty {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + BOX_TYPE_SIZE)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "HandlerProperty")?;
        let mut cursor = write_full_box_header(buf, &HDLP, need, self.version, self.flags, false)?;
        buf[cursor..cursor + BOX_TYPE_SIZE].copy_from_slice(&self.handler_type);
        cursor += BOX_TYPE_SIZE;
        Ok(cursor)
    }
}

/// One property association of an [`ItemPropertyAssociationBox`] (§8.11.14.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct PropertyAssociation {
    essential: bool,
    property_index: PropertyIndex,
}

impl PropertyAssociation {
    /// An association of `property_index`, essential or not.
    #[must_use]
    pub const fn new(property_index: PropertyIndex, essential: bool) -> Self {
        Self {
            essential,
            property_index,
        }
    }

    /// The `essential` flag.
    #[must_use]
    pub const fn essential(&self) -> bool {
        self.essential
    }

    /// The 1-based property index (0 means "no property").
    #[must_use]
    pub const fn property_index(&self) -> PropertyIndex {
        self.property_index
    }
}

/// The associations of one item in an [`ItemPropertyAssociationBox`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ItemPropertyEntry {
    item_id: ItemId,
    associations: Vec<PropertyAssociation>,
}

impl ItemPropertyEntry {
    /// An entry with these associations.
    #[must_use]
    pub fn new(item_id: ItemId, associations: Vec<PropertyAssociation>) -> Self {
        Self {
            item_id,
            associations,
        }
    }

    /// The item.
    #[must_use]
    pub const fn item_id(&self) -> ItemId {
        self.item_id
    }

    /// The associations, in property-application order.
    #[must_use]
    pub fn associations(&self) -> &[PropertyAssociation] {
        &self.associations
    }
}

/// Item Property Association Box (`ipma`) — ISO/IEC 14496-12:2026 §8.11.14.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ItemPropertyAssociationBox {
    version: u8,
    flags: u32,
    entries: Vec<ItemPropertyEntry>,
    /// Bytes after the last association record the entry count declares
    /// (§8.11.14.2), carried verbatim so a rewrite is exact. Not a field of
    /// the box.
    trailing: Vec<u8>,
}

impl ItemPropertyAssociationBox {
    /// An empty version-0 box with narrow (7-bit) property indices.
    #[must_use]
    pub fn new() -> Self {
        Self {
            version: 0,
            flags: 0,
            entries: Vec::new(),
            trailing: Vec::new(),
        }
    }

    /// The bytes after the last declared association record, in wire order.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    /// Keep bytes the declared table does not account for.
    #[must_use]
    pub fn with_trailing(mut self, trailing: Vec<u8>) -> Self {
        self.trailing = trailing;
        self
    }

    /// Append one item's associations.
    pub fn push(&mut self, entry: ItemPropertyEntry) {
        self.entries.push(entry);
    }

    /// The FullBox version.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// The FullBox flags (`(flags & 1)` widens the property index to 15 bits).
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// Use the 15-bit property-index form.
    pub fn set_wide_index(&mut self) -> Result<()> {
        self.flags |= IPMA_WIDE_INDEX;
        Ok(())
    }

    /// Use the 32-bit item-ID form (version 1).
    pub fn set_wide_id(&mut self) -> Result<()> {
        self.version = IPMA_VERSION_WIDE_ID;
        Ok(())
    }

    /// Whether property indices use the 15-bit form.
    #[must_use]
    pub const fn wide_index(&self) -> bool {
        self.flags & IPMA_WIDE_INDEX != 0
    }

    /// The per-item associations, in wire order.
    #[must_use]
    pub fn entries(&self) -> &[ItemPropertyEntry] {
        &self.entries
    }

    /// One item's associations.
    #[must_use]
    pub fn entry(&self, id: ItemId) -> Option<&ItemPropertyEntry> {
        self.entries.iter().find(|entry| entry.item_id == id)
    }

    /// Resolve every association against a property container, failing when an
    /// index is past it (including index 0 with nothing to point at).
    pub fn validate(&self, properties: usize) -> Result<()> {
        for entry in &self.entries {
            for association in &entry.associations {
                let index = usize::from(association.property_index.get());
                if index > properties {
                    return Err(Error::PropertyIndexOutOfRange {
                        index: association.property_index.get(),
                        available: properties,
                    });
                }
            }
        }
        Ok(())
    }

    fn id_width(&self) -> usize {
        if self.version >= IPMA_VERSION_WIDE_ID {
            U32_LEN
        } else {
            U16_LEN
        }
    }

    fn index_width(&self) -> usize {
        if self.wide_index() { U16_LEN } else { 1 }
    }

    fn entry_min_len(&self) -> usize {
        self.id_width() + 1
    }

    fn body_len(&self) -> usize {
        let mut len = FULLBOX_EXTRA_SIZE + U32_LEN + self.trailing.len();
        for entry in &self.entries {
            len += self.id_width() + 1 + entry.associations.len() * self.index_width();
        }
        len
    }
}

impl<'a> Parse<'a> for ItemPropertyAssociationBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        expect_type(bytes, &IPMA, "expected ipma")?;
        let body = body_of(bytes, FULLBOX_EXTRA_SIZE + U32_LEN, "ipma")?;
        let version = body[0];
        let flags = Reader::at(body, crate::box_types::FULLBOX_FLAGS_OFFSET).u24("flags")?
            & FULLBOX_FLAGS_MASK;
        let mut cursor = FULLBOX_EXTRA_SIZE;
        let count = Reader::at(body, cursor).u32("ipma entry_count")? as usize;
        cursor += U32_LEN;
        let mut this = Self {
            version,
            flags,
            entries: Vec::new(),
            trailing: Vec::new(),
        };
        crate::box_support::check_entry_count(
            body.len() - cursor,
            this.entry_min_len(),
            count,
            "ipma entry_count",
        )?;
        this.entries
            .reserve(crate::box_support::bounded_entry_count(
                body.len() - cursor,
                this.entry_min_len(),
                count,
            ));
        for _ in 0..count {
            let item_id = if this.id_width() == U32_LEN {
                let value = Reader::at(body, cursor).u32("ipma item_ID")?;
                cursor += U32_LEN;
                ItemId::new(value)
            } else {
                let value = Reader::at(body, cursor).u16("ipma item_ID")?;
                cursor += U16_LEN;
                ItemId::new(u32::from(value))
            };
            let association_count =
                usize::from(Reader::at(body, cursor).u8("ipma association_count")?);
            cursor += 1;
            let width = this.index_width();
            crate::box_support::check_entry_count(
                body.len() - cursor,
                width,
                association_count,
                "ipma association_count",
            )?;
            let mut associations = Vec::with_capacity(crate::box_support::bounded_entry_count(
                body.len() - cursor,
                width,
                association_count,
            ));
            for _ in 0..association_count {
                let (essential, index) = if this.wide_index() {
                    let packed = Reader::at(body, cursor).u16("ipma association")?;
                    cursor += U16_LEN;
                    (
                        packed >> IPMA_WIDE_INDEX_BITS != 0,
                        packed & ((1 << IPMA_WIDE_INDEX_BITS) - 1),
                    )
                } else {
                    let packed = u16::from(body[cursor]);
                    cursor += 1;
                    (
                        packed >> IPMA_NARROW_INDEX_BITS != 0,
                        packed & ((1 << IPMA_NARROW_INDEX_BITS) - 1),
                    )
                };
                associations.push(PropertyAssociation::new(
                    PropertyIndex::new(index),
                    essential,
                ));
            }
            this.entries.push(ItemPropertyEntry {
                item_id,
                associations,
            });
        }
        this.trailing = body[cursor..].to_vec();
        Ok(this)
    }
}

impl Serialize for ItemPropertyAssociationBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.body_len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "ItemPropertyAssociationBox")?;
        let mut cursor = write_full_box_header(buf, &IPMA, need, self.version, self.flags, false)?;
        buf[cursor..cursor + U32_LEN]
            .copy_from_slice(&fit_u32(self.entries.len(), "ipma entry_count")?.to_be_bytes());
        cursor += U32_LEN;
        for entry in &self.entries {
            if self.id_width() == U32_LEN {
                buf[cursor..cursor + U32_LEN].copy_from_slice(&entry.item_id.get().to_be_bytes());
                cursor += U32_LEN;
            } else {
                let id = u16::try_from(entry.item_id.get())
                    .map_err(|_| Error::InvalidInput("ipma item_ID exceeds u16"))?;
                buf[cursor..cursor + U16_LEN].copy_from_slice(&id.to_be_bytes());
                cursor += U16_LEN;
            }
            let count = u8::try_from(entry.associations.len())
                .map_err(|_| Error::InvalidInput("ipma association_count exceeds u8"))?;
            buf[cursor] = count;
            cursor += 1;
            for association in &entry.associations {
                let index = association.property_index.get();
                if self.wide_index() {
                    let bits = (u16::from(association.essential) << IPMA_WIDE_INDEX_BITS) | index;
                    broadcast_core::len::fit_bits(
                        u64::from(bits),
                        IPMA_WIDE_INDEX_BITS + IPMA_ESSENTIAL_BITS,
                        "ipma association",
                    )?;
                    buf[cursor..cursor + U16_LEN].copy_from_slice(&bits.to_be_bytes());
                    cursor += U16_LEN;
                } else {
                    if index >= (1u16 << IPMA_NARROW_INDEX_BITS) {
                        return Err(Error::PropertyIndexOutOfRange {
                            index,
                            available: usize::from((1u16 << IPMA_NARROW_INDEX_BITS) - 1),
                        });
                    }
                    let bits = (u8::from(association.essential) << IPMA_NARROW_INDEX_BITS)
                        | u8::try_from(index)
                            .map_err(|_| Error::InvalidInput("ipma property_index"))?;
                    buf[cursor] = bits;
                    cursor += 1;
                }
            }
        }
        buf[cursor..cursor + self.trailing.len()].copy_from_slice(&self.trailing);
        Ok(cursor + self.trailing.len())
    }
}

/// One container child kept opaque because the crate's typed parse of it
/// failed: the reader reports it rather than failing the whole file.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct DegradedChild {
    box_type: [u8; BOX_TYPE_SIZE],
    offset: u64,
    reason: crate::error::OpaqueReason,
}

impl DegradedChild {
    /// The child's four-CC.
    #[must_use]
    pub const fn box_type(&self) -> [u8; BOX_TYPE_SIZE] {
        self.box_type
    }

    /// The child's absolute byte offset in the file.
    #[must_use]
    pub const fn offset(&self) -> u64 {
        self.offset
    }

    /// Why the typed parse did not represent it.
    #[must_use]
    pub const fn reason(&self) -> crate::error::OpaqueReason {
        self.reason
    }
}

/// The report for one child the typed parse refused, at its absolute offset:
/// `bytes` is the container the child was sliced from and `base` that
/// container's own absolute offset.
pub(super) fn child_report(
    container: &[u8],
    child: &[u8],
    base: u64,
    error: &Error,
) -> Result<DegradedChild> {
    let delta = (child.as_ptr() as usize).saturating_sub(container.as_ptr() as usize);
    Ok(DegradedChild {
        box_type: Reader::at(child, BOX_TYPE_OFFSET).fourcc("child box type")?,
        offset: base.saturating_add(u64::try_from(delta).unwrap_or(u64::MAX)),
        reason: crate::error::OpaqueReason::of(error),
    })
}

/// Item Property Container Box (`ipco`) — ISO/IEC 14496-12:2026 §8.11.14.
///
/// The implicitly indexed list of properties. A property this crate does not
/// type is kept as [`crate::image::ItemProperty::Opaque`] so the index order —
/// which every `ipma` entry depends on — is preserved exactly.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ItemPropertyContainerBox {
    properties: Vec<crate::image::ItemProperty>,
}

impl ItemPropertyContainerBox {
    /// An empty container.
    #[must_use]
    pub fn new() -> Self {
        Self {
            properties: Vec::new(),
        }
    }

    /// Append one property (its position is its 1-based index).
    pub fn push(&mut self, property: crate::image::ItemProperty) {
        self.properties.push(property);
    }

    /// The properties, in index order.
    #[must_use]
    pub fn properties(&self) -> &[crate::image::ItemProperty] {
        &self.properties
    }

    /// The property at a 1-based index.
    #[must_use]
    pub fn property(&self, index: PropertyIndex) -> Option<&crate::image::ItemProperty> {
        index
            .get()
            .checked_sub(1)
            .and_then(|zero_based| self.properties.get(usize::from(zero_based)))
    }

    /// Parse the container's children from a whole `ipco` box.
    pub fn parse_box(bytes: &[u8]) -> Result<Self> {
        expect_type(bytes, &IPCO, "expected ipco")?;
        Self::parse_body(body_of(bytes, 0, "ipco")?)
    }

    /// Parse the container's children from the payload after its header.
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        Ok(Self::walk(body, 0, false)?.0)
    }

    /// [`ItemPropertyContainerBox::parse_body`], keeping a property whose typed
    /// parse fails as an opaque one of its own kind and reporting it, so a file
    /// with one property in a form the crate cannot reproduce still reads.
    /// `base` is the body's absolute file offset, for the report.
    pub fn parse_body_degrading(body: &[u8], base: u64) -> Result<(Self, Vec<DegradedChild>)> {
        Self::walk(body, base, true)
    }

    fn walk(body: &[u8], base: u64, degrade: bool) -> Result<(Self, Vec<DegradedChild>)> {
        let mut properties = Vec::new();
        let mut degraded = Vec::new();
        let mut rest = body;
        let mut at = 0usize;
        while !rest.is_empty() {
            if rest.len() < BOX_HEADER_MIN_SIZE {
                return Err(Error::BufferTooShort(BufferTooShort::new(
                    BOX_HEADER_MIN_SIZE,
                    rest.len(),
                    "ipco child header",
                )));
            }
            let (item, used) = crate::box_types::parse_box(rest)?;
            match crate::image::ItemProperty::parse_box(item.bytes) {
                Ok(property) => properties.push(property),
                Err(err) if !degrade => return Err(err),
                Err(err) => {
                    let mut opaque =
                        crate::box_support::OpaqueBox::new(item.four_cc(), item.payload().to_vec());
                    opaque.to_end = item.to_end();
                    opaque.largesize = item.has_largesize();
                    properties.push(crate::image::ItemProperty::Opaque(opaque));
                    degraded.push(DegradedChild {
                        box_type: item.four_cc(),
                        offset: base.saturating_add(at as u64),
                        reason: crate::error::OpaqueReason::of(&err),
                    });
                }
            }
            rest = &rest[used..];
            at = at.saturating_add(used);
        }
        Ok((Self { properties }, degraded))
    }
}

impl Serialize for ItemPropertyContainerBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let mut len = BOX_HEADER_MIN_SIZE;
        for property in &self.properties {
            len += property.serialized_len();
        }
        box_len(len)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "ItemPropertyContainerBox")?;
        let mut cursor = write_box_header(buf, &IPCO, need)?;
        for property in &self.properties {
            cursor += property.serialize_into(&mut buf[cursor..])?;
        }
        Ok(cursor)
    }
}

/// Item Properties Box (`iprp`) — ISO/IEC 14496-12:2026 §8.11.14.
///
/// The container of properties plus one or more association boxes. Every
/// association is resolved against the container on parse, so an index past
/// it is a typed error rather than an out-of-bounds lookup later.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ItemPropertiesBox {
    container: ItemPropertyContainerBox,
    associations: Vec<ItemPropertyAssociationBox>,
}

impl ItemPropertiesBox {
    /// A box with an empty container and no associations.
    #[must_use]
    pub fn new() -> Self {
        Self {
            container: ItemPropertyContainerBox::new(),
            associations: Vec::new(),
        }
    }

    /// A box with `container` and no associations yet.
    #[must_use]
    pub fn with_container(container: ItemPropertyContainerBox) -> Self {
        Self {
            container,
            associations: Vec::new(),
        }
    }

    /// Append an association box.
    pub fn push_associations(&mut self, associations: ItemPropertyAssociationBox) {
        self.associations.push(associations);
    }

    /// The property container.
    #[must_use]
    pub fn container(&self) -> &ItemPropertyContainerBox {
        &self.container
    }

    /// The property container, mutably.
    #[must_use]
    pub fn container_mut(&mut self) -> &mut ItemPropertyContainerBox {
        &mut self.container
    }

    /// The association boxes, in wire order.
    #[must_use]
    pub fn associations(&self) -> &[ItemPropertyAssociationBox] {
        &self.associations
    }

    /// One item's associations across every association box.
    #[must_use]
    pub fn associations_for(&self, item: ItemId) -> Vec<PropertyAssociation> {
        let mut out = Vec::new();
        for associations in &self.associations {
            if let Some(entry) = associations.entry(item) {
                out.extend_from_slice(entry.associations());
            }
        }
        out
    }

    /// The properties associated with `item`, in association order.
    #[must_use]
    pub fn properties_for(&self, item: ItemId) -> Vec<(&crate::image::ItemProperty, bool)> {
        let mut out = Vec::new();
        for association in self.associations_for(item) {
            if let Some(property) = self.container.property(association.property_index()) {
                out.push((property, association.essential()));
            }
        }
        out
    }

    /// Check every association against the container.
    pub fn validate(&self) -> Result<()> {
        for associations in &self.associations {
            associations.validate(self.container.properties().len())?;
        }
        Ok(())
    }
}

impl ItemPropertiesBox {
    /// [`ItemPropertiesBox`]'s parse, keeping a property whose typed parse fails
    /// as an opaque one and reporting it. The association tables stay
    /// structural: an `ipma` this crate cannot walk is still an error.
    pub fn parse_degrading(bytes: &[u8], base: u64) -> Result<(Self, Vec<DegradedChild>)> {
        expect_type(bytes, &IPRP, "expected iprp")?;
        let body = body_of(bytes, BOX_HEADER_MIN_SIZE, "iprp")?;
        let (first, used) = crate::box_types::parse_box(body)?;
        let ipco_body = body_of(first.bytes, BOX_HEADER_MIN_SIZE, "ipco")?;
        let ipco_offset = base
            .saturating_add(BOX_HEADER_MIN_SIZE as u64)
            .saturating_add(first.header.header_size() as u64);
        let (container, degraded) =
            ItemPropertyContainerBox::parse_body_degrading(ipco_body, ipco_offset)?;
        let mut associations = Vec::new();
        let mut rest = &body[used..];
        while !rest.is_empty() {
            if rest.len() < BOX_HEADER_MIN_SIZE {
                return Err(Error::BufferTooShort(BufferTooShort::new(
                    BOX_HEADER_MIN_SIZE,
                    rest.len(),
                    "iprp child header",
                )));
            }
            let (item, used) = crate::box_types::parse_box(rest)?;
            associations.push(ItemPropertyAssociationBox::parse(item.bytes)?);
            rest = &rest[used..];
        }
        let this = Self {
            container,
            associations,
        };
        this.validate()?;
        Ok((this, degraded))
    }
}

impl<'a> Parse<'a> for ItemPropertiesBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        expect_type(bytes, &IPRP, "expected iprp")?;
        let body = body_of(bytes, BOX_HEADER_MIN_SIZE, "iprp")?;
        let (first, used) = crate::box_types::parse_box(body)?;
        let container = ItemPropertyContainerBox::parse_box(first.bytes)?;
        let mut associations = Vec::new();
        let mut rest = &body[used..];
        while !rest.is_empty() {
            if rest.len() < BOX_HEADER_MIN_SIZE {
                return Err(Error::BufferTooShort(BufferTooShort::new(
                    BOX_HEADER_MIN_SIZE,
                    rest.len(),
                    "iprp child header",
                )));
            }
            let (item, used) = crate::box_types::parse_box(rest)?;
            associations.push(ItemPropertyAssociationBox::parse(item.bytes)?);
            rest = &rest[used..];
        }
        let this = Self {
            container,
            associations,
        };
        this.validate()?;
        Ok(this)
    }
}

impl Serialize for ItemPropertiesBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let mut len = BOX_HEADER_MIN_SIZE + self.container.serialized_len();
        for associations in &self.associations {
            len += associations.serialized_len();
        }
        box_len(len)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "ItemPropertiesBox")?;
        let mut cursor = write_box_header(buf, &IPRP, need)?;
        cursor += self.container.serialize_into(&mut buf[cursor..])?;
        for associations in &self.associations {
            cursor += associations.serialize_into(&mut buf[cursor..])?;
        }
        Ok(cursor)
    }
}

pub(super) const FD_EXTENSION_LENGTH_FIELDS_LEN: usize = 2 * core::mem::size_of::<u64>();

/// The FD item information extension (`fdel`) of a version-1
/// [`ItemInfoEntry`] — ISO/IEC 14496-12:2026 §8.11.6.1.
///
/// It is not a box: it follows the entry's `extension_type` field, so its
/// bytes are carried by [`ItemInfoEntry`] and typed on demand through
/// [`ItemInfoEntry::fd_extension`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct FdItemInfoExtension {
    content_location: Vec<u8>,
    content_md5: Vec<u8>,
    content_length: u64,
    transfer_length: u64,
    group_ids: Vec<u32>,
}

impl FdItemInfoExtension {
    /// Build one from the file's identity and size.
    #[must_use]
    pub fn new(
        content_location: &[u8],
        content_md5: &[u8],
        content_length: u64,
        transfer_length: u64,
    ) -> Self {
        Self {
            content_location: content_location.to_vec(),
            content_md5: content_md5.to_vec(),
            content_length,
            transfer_length,
            group_ids: Vec::new(),
        }
    }

    /// `content_location`, the item's URI.
    #[must_use]
    pub fn content_location(&self) -> &[u8] {
        &self.content_location
    }

    /// `content_MD5`, the file's MD5 digest.
    #[must_use]
    pub fn content_md5(&self) -> &[u8] {
        &self.content_md5
    }

    /// `content_length`, the un-encoded file length.
    #[must_use]
    pub const fn content_length(&self) -> u64 {
        self.content_length
    }

    /// `transfer_length`, the encoded file length.
    #[must_use]
    pub const fn transfer_length(&self) -> u64 {
        self.transfer_length
    }

    /// The file group identifiers.
    #[must_use]
    pub fn group_ids(&self) -> &[u32] {
        &self.group_ids
    }

    /// Append one file group identifier.
    pub fn push_group_id(&mut self, group_id: u32) {
        self.group_ids.push(group_id);
    }

    /// Parse the extension bytes that follow the `extension_type` field.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let mut cursor = Reader::new(bytes);
        let content_location =
            crate::box_support::take_c_string(&mut cursor, "fdel content_location")?;
        let content_md5 = crate::box_support::take_c_string(&mut cursor, "fdel content_MD5")?;
        let content_length = cursor.u64("fdel content_length")?;
        let transfer_length = cursor.u64("fdel transfer_length")?;
        let entry_count = usize::from(cursor.u8("fdel entry_count")?);
        crate::box_support::check_entry_count(
            cursor.remaining(),
            core::mem::size_of::<u32>(),
            entry_count,
            "fdel group_ids",
        )?;
        let mut group_ids = Vec::with_capacity(crate::box_support::bounded_entry_count(
            cursor.remaining(),
            core::mem::size_of::<u32>(),
            entry_count,
        ));
        for _ in 0..entry_count {
            group_ids.push(cursor.u32("fdel group_id")?);
        }
        Ok(Self {
            content_location,
            content_md5,
            content_length,
            transfer_length,
            group_ids,
        })
    }
}

impl Serialize for FdItemInfoExtension {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        self.content_location.len()
            + 1
            + self.content_md5.len()
            + 1
            + FD_EXTENSION_LENGTH_FIELDS_LEN
            + 1
            + self.group_ids.len() * core::mem::size_of::<u32>()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "FdItemInfoExtension")?;
        let mut cursor = 0usize;
        cursor += crate::box_support::write_c_string(buf, cursor, &self.content_location)?;
        cursor += crate::box_support::write_c_string(buf, cursor, &self.content_md5)?;
        buf[cursor..cursor + core::mem::size_of::<u64>()]
            .copy_from_slice(&self.content_length.to_be_bytes());
        cursor += core::mem::size_of::<u64>();
        buf[cursor..cursor + core::mem::size_of::<u64>()]
            .copy_from_slice(&self.transfer_length.to_be_bytes());
        cursor += core::mem::size_of::<u64>();
        buf[cursor] = broadcast_core::len::fit_u8(self.group_ids.len(), "fdel entry_count")?;
        cursor += 1;
        for group_id in &self.group_ids {
            buf[cursor..cursor + core::mem::size_of::<u32>()]
                .copy_from_slice(&group_id.to_be_bytes());
            cursor += core::mem::size_of::<u32>();
        }
        Ok(cursor)
    }
}
