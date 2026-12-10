use super::*;


/// The identifier of an item inside one `MetaBox` scope (§8.11.1.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ItemId(u32);

impl ItemId {
    /// An item identifier.
    #[must_use]
    pub const fn new(value: u32) -> Self {
        Self(value)
    }

    /// The identifier.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    /// Whether this identifier needs the 32-bit wire form (it does not fit 16
    /// bits).
    #[must_use]
    pub const fn needs_wide(self) -> bool {
        self.0 > u16::MAX as u32
    }
}

/// A 1-based index into the `ItemPropertyContainerBox` (§8.11.14.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct PropertyIndex(u16);

impl PropertyIndex {
    /// Index `value` (1-based; 0 means "no property").
    #[must_use]
    pub const fn new(value: u16) -> Self {
        Self(value)
    }

    /// The index.
    #[must_use]
    pub const fn get(self) -> u16 {
        self.0
    }

    /// Whether the index fits the narrow (7-bit) `ipma` form.
    #[must_use]
    pub const fn fits_narrow(self) -> bool {
        (self.0 as u32) < (1u32 << IPMA_NARROW_INDEX_BITS)
    }
}

/// The identifier of an entity group (§8.15.3.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct GroupId(u32);

impl GroupId {
    /// A group identifier.
    #[must_use]
    pub const fn new(value: u32) -> Self {
        Self(value)
    }

    /// The identifier.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }
}

/// How an item's extents address its data — §8.11.3.2.2.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum ConstructionMethod {
    /// `0`: absolute byte offsets into the file (or the referenced file).
    #[default]
    File,
    /// `1`: offsets into the `ItemDataBox` in the same `MetaBox`.
    Idat,
    /// `2`: offsets into the concatenated data of another item.
    Item,
}

impl ConstructionMethod {
    /// The `construction_method` value.
    #[must_use]
    pub const fn value(self) -> u8 {
        match self {
            Self::File => CONSTRUCTION_FILE,
            Self::Idat => CONSTRUCTION_IDAT,
            Self::Item => CONSTRUCTION_ITEM,
        }
    }

    /// The value named by `value`, or `None` when it is reserved.
    #[must_use]
    pub const fn from_value(value: u8) -> Option<Self> {
        match value {
            CONSTRUCTION_FILE => Some(Self::File),
            CONSTRUCTION_IDAT => Some(Self::Idat),
            CONSTRUCTION_ITEM => Some(Self::Item),
            _ => None,
        }
    }

    /// Label for the method, per the #204 convention.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Idat => "idat",
            Self::Item => "item",
        }
    }
}

broadcast_core::impl_spec_display!(ConstructionMethod);
