use super::*;


/// One item extent: a contiguous run of bytes of an item's data (§8.11.3.2.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ItemExtent {
    /// The 1-based `item_reference_index` of an `iloc` reference, when the
    /// version and `index_size` carry one.
    pub(crate) item_reference_index: Option<u32>,
    /// `extent_offset` (0 when the field is absent).
    pub(crate) offset: u64,
    /// `extent_length` (0 when the field is absent).
    pub(crate) length: u64,
}

impl ItemExtent {
    /// An extent at `offset` of `length` bytes.
    #[must_use]
    pub const fn new(offset: u64, length: u64) -> Self {
        Self {
            item_reference_index: None,
            offset,
            length,
        }
    }

    /// An extent carrying an `item_reference_index`.
    #[must_use]
    pub const fn with_item_reference(offset: u64, length: u64, index: u32) -> Self {
        Self {
            item_reference_index: Some(index),
            offset,
            length,
        }
    }

    /// The `item_reference_index`, when present.
    #[must_use]
    pub const fn item_reference_index(&self) -> Option<u32> {
        self.item_reference_index
    }

    /// `extent_offset`.
    #[must_use]
    pub const fn offset(&self) -> u64 {
        self.offset
    }

    /// `extent_length`.
    #[must_use]
    pub const fn length(&self) -> u64 {
        self.length
    }
}

/// One item's entry in the [`ItemLocationBox`] (§8.11.3.3).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ItemLocationEntry {
    /// `item_ID`.
    pub(crate) item_id: ItemId,
    /// `construction_method` (0 for versions 0).
    pub(crate) construction_method: ConstructionMethod,
    /// `data_reference_index` (0 addresses the same file).
    pub(crate) data_reference_index: u16,
    /// `base_offset`.
    pub(crate) base_offset: u64,
    /// The extents, in order.
    pub(crate) extents: Vec<ItemExtent>,
}

impl ItemLocationEntry {
    /// An entry with one extent under the given construction method.
    #[must_use]
    pub fn new(
        item_id: ItemId,
        construction_method: ConstructionMethod,
        extents: Vec<ItemExtent>,
    ) -> Self {
        Self {
            item_id,
            construction_method,
            data_reference_index: 0,
            base_offset: 0,
            extents,
        }
    }

    /// Set `data_reference_index`.
    #[must_use]
    pub fn with_data_reference_index(mut self, index: u16) -> Self {
        self.data_reference_index = index;
        self
    }

    /// Set `base_offset`.
    #[must_use]
    pub fn with_base_offset(mut self, base_offset: u64) -> Self {
        self.base_offset = base_offset;
        self
    }

    /// `item_ID`.
    #[must_use]
    pub const fn item_id(&self) -> ItemId {
        self.item_id
    }

    /// The construction method.
    #[must_use]
    pub const fn construction_method(&self) -> ConstructionMethod {
        self.construction_method
    }

    /// `data_reference_index`.
    #[must_use]
    pub const fn data_reference_index(&self) -> u16 {
        self.data_reference_index
    }

    /// `base_offset`.
    #[must_use]
    pub const fn base_offset(&self) -> u64 {
        self.base_offset
    }

    /// The extents, in order.
    #[must_use]
    pub fn extents(&self) -> &[ItemExtent] {
        &self.extents
    }

    /// Sum of the extent lengths.
    #[must_use]
    pub fn data_len(&self) -> u64 {
        self.extents
            .iter()
            .fold(0, |acc, e| acc.saturating_add(e.length))
    }
}

/// Item Location Box (`iloc`) — ISO/IEC 14496-12:2026 §8.11.3.
///
/// The directory of where each item's bytes live. The field sizes are kept as
/// parsed so the serializer re-emits exactly the same width choices, and a
/// zero-width field is written as absent (the spec's implied value).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ItemLocationBox {
    version: u8,
    flags: u32,
    offset_size: u8,
    length_size: u8,
    base_offset_size: u8,
    index_size: u8,
    items: Vec<ItemLocationEntry>,
}

impl ItemLocationBox {
    /// A version-0 box with 32-bit offsets and lengths, no base offset and no
    /// item-reference index — the layout `mif1` prefers (§8.11.3.2.5).
    #[must_use]
    pub fn new() -> Self {
        Self {
            version: 0,
            flags: 0,
            offset_size: 4,
            length_size: 4,
            base_offset_size: 0,
            index_size: 0,
            items: Vec::new(),
        }
    }

    /// A box of the given version with this crate's default field sizes.
    #[must_use]
    pub fn with_version(version: u8) -> Self {
        let mut this = Self::new();
        this.version = version;
        this
    }

    /// Replace the field widths (`{0, 4, 8}` each).
    pub fn set_field_sizes(
        &mut self,
        offset_size: u8,
        length_size: u8,
        base_offset_size: u8,
        index_size: u8,
    ) -> Result<()> {
        for (size, what) in [
            (offset_size, "iloc offset_size"),
            (length_size, "iloc length_size"),
            (base_offset_size, "iloc base_offset_size"),
            (index_size, "iloc index_size"),
        ] {
            field_width(size, what)?;
        }
        self.offset_size = offset_size;
        self.length_size = length_size;
        self.base_offset_size = base_offset_size;
        self.index_size = index_size;
        Ok(())
    }

    /// Append an item entry.
    pub fn push(&mut self, entry: ItemLocationEntry) {
        self.items.push(entry);
    }

    /// The FullBox `version`.
    #[must_use]
    pub const fn version(&self) -> u8 {
        self.version
    }

    /// The FullBox `flags`.
    #[must_use]
    pub const fn flags(&self) -> u32 {
        self.flags
    }

    /// The `offset_size` field width.
    #[must_use]
    pub const fn offset_size(&self) -> u8 {
        self.offset_size
    }

    /// The `length_size` field width.
    #[must_use]
    pub const fn length_size(&self) -> u8 {
        self.length_size
    }

    /// The `base_offset_size` field width.
    #[must_use]
    pub const fn base_offset_size(&self) -> u8 {
        self.base_offset_size
    }

    /// The `index_size` field width.
    #[must_use]
    pub const fn index_size(&self) -> u8 {
        self.index_size
    }

    /// The item entries, in wire order.
    #[must_use]
    pub fn items(&self) -> &[ItemLocationEntry] {
        &self.items
    }

    /// One item's entry.
    #[must_use]
    pub fn item(&self, id: ItemId) -> Option<&ItemLocationEntry> {
        self.items.iter().find(|entry| entry.item_id == id)
    }

    fn super_type(&self) -> u8 {
        if self.version >= ILOC_VERSION_WIDE_ID {
            ILOC_VERSION_WIDE_ID
        } else {
            0
        }
    }

    fn id_width(&self) -> usize {
        match self.super_type() {
            ILOC_VERSION_WIDE_ID => U32_LEN,
            _ => U16_LEN,
        }
    }

    fn has_construction(&self) -> bool {
        self.version >= ILOC_VERSION_CONSTRUCTION
    }

    fn entry_min_len(&self) -> usize {
        self.id_width()
            + if self.has_construction() { U16_LEN } else { 0 }
            + U16_LEN
            + usize::from(self.base_offset_size)
            + U16_LEN
    }

    fn extent_len(&self) -> usize {
        usize::from(self.offset_size)
            + usize::from(self.length_size)
            + if self.has_construction() {
                usize::from(self.index_size)
            } else {
                0
            }
    }

    /// Parse the payload after the 8-byte box header.
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        need_in(
            body,
            FULLBOX_EXTRA_SIZE + FIELD_SIZE_NIBBLES_LEN,
            "iloc body",
        )?;
        let version = body[0];
        let flags = Reader::at(body, crate::box_types::FULLBOX_FLAGS_OFFSET).u24("flags")?
            & FULLBOX_FLAGS_MASK;
        let mut cursor = FULLBOX_EXTRA_SIZE;
        let offset_size = body[cursor] >> NIBBLE_BITS;
        let length_size = body[cursor] & NIBBLE_MASK;
        cursor += 1;
        let base_offset_size = body[cursor] >> NIBBLE_BITS;
        let fourth = body[cursor] & NIBBLE_MASK;
        cursor += 1;
        let index_size = if version >= ILOC_VERSION_CONSTRUCTION {
            fourth
        } else {
            0
        };
        for (size, what) in [
            (offset_size, "iloc offset_size"),
            (length_size, "iloc length_size"),
            (base_offset_size, "iloc base_offset_size"),
            (index_size, "iloc index_size"),
        ] {
            field_width(size, what)?;
        }
        let count_width = if version >= ILOC_VERSION_WIDE_ID {
            U32_LEN
        } else {
            U16_LEN
        };
        need_in(body, cursor + count_width, "iloc item_count")?;
        let item_count = if version >= ILOC_VERSION_WIDE_ID {
            let value = Reader::at(body, cursor).u32("iloc item_count")? as usize;
            cursor += U32_LEN;
            value
        } else {
            let value = usize::from(Reader::at(body, cursor).u16("iloc item_count")?);
            cursor += U16_LEN;
            value
        };
        let mut this = Self {
            version,
            flags,
            offset_size,
            length_size,
            base_offset_size,
            index_size,
            items: Vec::new(),
        };
        let remaining = body.len().saturating_sub(cursor);
        crate::box_support::check_entry_count(
            remaining,
            this.entry_min_len(),
            item_count,
            "iloc item_count",
        )?;
        this.items.reserve(crate::box_support::bounded_entry_count(
            remaining,
            this.entry_min_len(),
            item_count,
        ));
        for _ in 0..item_count {
            let item_id = this.read_id(body, &mut cursor)?;
            let construction_method = if this.has_construction() {
                let packed = Reader::at(body, cursor).u16("iloc construction_method")?;
                cursor += U16_LEN;
                let reserved = packed >> CONSTRUCTION_METHOD_BITS;
                if reserved != 0 {
                    return Err(Error::InvalidValue(InvalidValue::new(
                        "iloc reserved",
                        u64::from(reserved),
                        "reserved bits shall be zero",
                    )));
                }
                let value = u8::try_from(packed & u16::from(NIBBLE_MASK))
                    .map_err(|_| Error::InvalidInput("iloc construction_method"))?;
                ConstructionMethod::from_value(value)
                    .ok_or(Error::InvalidInput("iloc construction_method"))?
            } else {
                ConstructionMethod::File
            };
            let data_reference_index = Reader::at(body, cursor).u16("iloc data_reference_index")?;
            cursor += U16_LEN;
            let base_offset = read_sized(
                body,
                &mut cursor,
                usize::from(base_offset_size),
                "iloc base_offset",
            )?;
            let extent_count = usize::from(Reader::at(body, cursor).u16("iloc extent_count")?);
            cursor += U16_LEN;
            if extent_count == 0 {
                return Err(Error::InvalidValue(InvalidValue::new(
                    "iloc extent_count",
                    0,
                    "an item shall have at least one extent",
                )));
            }
            if this.extent_len() == 0 && extent_count > 1 {
                return Err(Error::InvalidValue(InvalidValue::new(
                    "iloc extent_count",
                    extent_count as u64,
                    "extents that occupy no bytes cannot be told apart or bounded",
                )));
            }
            crate::box_support::check_entry_count(
                body.len().saturating_sub(cursor),
                this.extent_len(),
                extent_count,
                "iloc extent_count",
            )?;
            let mut extents = Vec::with_capacity(crate::box_support::bounded_entry_count(
                body.len().saturating_sub(cursor),
                this.extent_len(),
                extent_count,
            ));
            for _ in 0..extent_count {
                let item_reference_index = if this.has_construction() && index_size > 0 {
                    let index = read_sized(
                        body,
                        &mut cursor,
                        usize::from(index_size),
                        "iloc item_reference_index",
                    )?;
                    Some(u32::try_from(index).map_err(|_| {
                        Error::InvalidInput("iloc item_reference_index exceeds u32")
                    })?)
                } else {
                    None
                };
                let offset = read_sized(
                    body,
                    &mut cursor,
                    usize::from(offset_size),
                    "iloc extent_offset",
                )?;
                let length = read_sized(
                    body,
                    &mut cursor,
                    usize::from(length_size),
                    "iloc extent_length",
                )?;
                extents.push(ItemExtent {
                    item_reference_index,
                    offset,
                    length,
                });
            }
            this.items.push(ItemLocationEntry {
                item_id,
                construction_method,
                data_reference_index,
                base_offset,
                extents,
            });
        }
        Ok(this)
    }

    fn read_id(&self, body: &[u8], cursor: &mut usize) -> Result<ItemId> {
        if self.super_type() == ILOC_VERSION_WIDE_ID {
            let value = Reader::at(body, *cursor).u32("iloc item_ID")?;
            *cursor += U32_LEN;
            Ok(ItemId::new(value))
        } else {
            let value = Reader::at(body, *cursor).u16("iloc item_ID")?;
            *cursor += U16_LEN;
            Ok(ItemId::new(u32::from(value)))
        }
    }

    fn body_len(&self) -> usize {
        let mut len = FULLBOX_EXTRA_SIZE + FIELD_SIZE_NIBBLES_LEN + self.id_width();
        len += self.items.len() * self.entry_min_len();
        for entry in &self.items {
            len += entry.extents.len() * self.extent_len();
        }
        len
    }
}

impl<'a> Parse<'a> for ItemLocationBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        expect_type(bytes, &ILOC, "expected iloc")?;
        Self::parse_body(body_of(bytes, FULLBOX_EXTRA_SIZE, "iloc")?)
    }
}

impl Serialize for ItemLocationBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.body_len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "ItemLocationBox")?;
        let mut cursor = write_full_box_header(buf, &ILOC, need, self.version, self.flags, false)?;
        buf[cursor] = (fit_mask(self.offset_size, NIBBLE_MASK, "offset_size")? << NIBBLE_BITS)
            | fit_mask(self.length_size, NIBBLE_MASK, "length_size")?;
        cursor += 1;
        let fourth = if self.has_construction() {
            self.index_size
        } else {
            0
        };
        buf[cursor] = (fit_mask(self.base_offset_size, NIBBLE_MASK, "base_offset_size")?
            << NIBBLE_BITS)
            | fit_mask(fourth, NIBBLE_MASK, "index_size")?;
        cursor += 1;
        if self.super_type() == ILOC_VERSION_WIDE_ID {
            buf[cursor..cursor + U32_LEN]
                .copy_from_slice(&fit_u32(self.items.len(), "iloc item_count")?.to_be_bytes());
            cursor += U32_LEN;
        } else {
            let count = u16::try_from(self.items.len())
                .map_err(|_| Error::InvalidInput("iloc item_count exceeds u16"))?;
            buf[cursor..cursor + U16_LEN].copy_from_slice(&count.to_be_bytes());
            cursor += U16_LEN;
        }
        for entry in &self.items {
            if self.super_type() == ILOC_VERSION_WIDE_ID {
                buf[cursor..cursor + U32_LEN].copy_from_slice(&entry.item_id.get().to_be_bytes());
                cursor += U32_LEN;
            } else {
                let id = u16::try_from(entry.item_id.get())
                    .map_err(|_| Error::InvalidInput("iloc item_ID exceeds u16"))?;
                buf[cursor..cursor + U16_LEN].copy_from_slice(&id.to_be_bytes());
                cursor += U16_LEN;
            }
            if self.has_construction() {
                let packed = u16::from(entry.construction_method.value());
                buf[cursor..cursor + U16_LEN].copy_from_slice(&packed.to_be_bytes());
                cursor += U16_LEN;
            }
            buf[cursor..cursor + U16_LEN]
                .copy_from_slice(&entry.data_reference_index.to_be_bytes());
            cursor += U16_LEN;
            write_sized(
                buf,
                &mut cursor,
                usize::from(self.base_offset_size),
                entry.base_offset,
                "iloc base_offset",
            )?;
            let extents = u16::try_from(entry.extents.len())
                .map_err(|_| Error::InvalidInput("iloc extent_count exceeds u16"))?;
            buf[cursor..cursor + U16_LEN].copy_from_slice(&extents.to_be_bytes());
            cursor += U16_LEN;
            for extent in &entry.extents {
                if self.has_construction() && self.index_size > 0 {
                    write_sized(
                        buf,
                        &mut cursor,
                        usize::from(self.index_size),
                        u64::from(extent.item_reference_index.unwrap_or(0)),
                        "iloc item_reference_index",
                    )?;
                }
                write_sized(
                    buf,
                    &mut cursor,
                    usize::from(self.offset_size),
                    extent.offset,
                    "iloc extent_offset",
                )?;
                write_sized(
                    buf,
                    &mut cursor,
                    usize::from(self.length_size),
                    extent.length,
                    "iloc extent_length",
                )?;
            }
        }
        Ok(cursor)
    }
}
