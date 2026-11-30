//! `AudioChannelBitmap` and `AudioChannelFlags`: bit sets.
//!
//! Tables H2 and H3 of
//! `private/specs-verified/apple/isobmff/chan-audio-channel-layout.md`. A bit the
//! tables do not define is kept in the word and reported by `undefined_bits`.

/// The channel bitmap (`mChannelBitmap`): which channels a layout holds, lowest bit first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ChannelBitmap(u32);

impl ChannelBitmap {
    /// `Left` (`0x1`).
    pub const LEFT: Self = Self(0x1);
    /// `Right` (`0x2`).
    pub const RIGHT: Self = Self(0x2);
    /// `Center` (`0x4`).
    pub const CENTER: Self = Self(0x4);
    /// `LFEScreen` (`0x8`).
    pub const LFE_SCREEN: Self = Self(0x8);
    /// `LeftSurround` (`0x10`).
    pub const LEFT_SURROUND: Self = Self(0x10);
    /// `RightSurround` (`0x20`).
    pub const RIGHT_SURROUND: Self = Self(0x20);
    /// `LeftCenter` (`0x40`).
    pub const LEFT_CENTER: Self = Self(0x40);
    /// `RightCenter` (`0x80`).
    pub const RIGHT_CENTER: Self = Self(0x80);
    /// `CenterSurround` (`0x100`).
    pub const CENTER_SURROUND: Self = Self(0x100);
    /// `LeftSurroundDirect` (`0x200`).
    pub const LEFT_SURROUND_DIRECT: Self = Self(0x200);
    /// `RightSurroundDirect` (`0x400`).
    pub const RIGHT_SURROUND_DIRECT: Self = Self(0x400);
    /// `TopCenterSurround` (`0x800`).
    pub const TOP_CENTER_SURROUND: Self = Self(0x800);
    /// `VerticalHeightLeft` (`0x1000`).
    pub const VERTICAL_HEIGHT_LEFT: Self = Self(0x1000);
    /// `VerticalHeightCenter` (`0x2000`).
    pub const VERTICAL_HEIGHT_CENTER: Self = Self(0x2000);
    /// `VerticalHeightRight` (`0x4000`).
    pub const VERTICAL_HEIGHT_RIGHT: Self = Self(0x4000);
    /// `TopBackLeft` (`0x8000`).
    pub const TOP_BACK_LEFT: Self = Self(0x8000);
    /// `TopBackCenter` (`0x10000`).
    pub const TOP_BACK_CENTER: Self = Self(0x10000);
    /// `TopBackRight` (`0x20000`).
    pub const TOP_BACK_RIGHT: Self = Self(0x20000);
    /// `LeftTopFront` (`0x1000`).
    pub const LEFT_TOP_FRONT: Self = Self(0x1000);
    /// `CenterTopFront` (`0x2000`).
    pub const CENTER_TOP_FRONT: Self = Self(0x2000);
    /// `RightTopFront` (`0x4000`).
    pub const RIGHT_TOP_FRONT: Self = Self(0x4000);
    /// `LeftTopMiddle` (`0x200000`).
    pub const LEFT_TOP_MIDDLE: Self = Self(0x200000);
    /// `CenterTopMiddle` (`0x800`).
    pub const CENTER_TOP_MIDDLE: Self = Self(0x800);
    /// `RightTopMiddle` (`0x800000`).
    pub const RIGHT_TOP_MIDDLE: Self = Self(0x800000);
    /// `LeftTopRear` (`0x1000000`).
    pub const LEFT_TOP_REAR: Self = Self(0x1000000);
    /// `CenterTopRear` (`0x2000000`).
    pub const CENTER_TOP_REAR: Self = Self(0x2000000);
    /// `RightTopRear` (`0x4000000`).
    pub const RIGHT_TOP_REAR: Self = Self(0x4000000);

    /// The set a wire word states, every bit kept.
    #[must_use]
    pub const fn from_bits(bits: u32) -> Self {
        Self(bits)
    }

    /// The wire word.
    #[must_use]
    pub const fn bits(self) -> u32 {
        self.0
    }

    /// Whether every bit of `other` is set.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// The union of two sets.
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// The bits set that no table constant defines.
    #[must_use]
    pub const fn undefined_bits(self) -> u32 {
        self.0 & !Self::DEFINED
    }

    /// The union of every defined bit.
    pub const DEFINED: u32 = 0x1
        | 0x2
        | 0x4
        | 0x8
        | 0x10
        | 0x20
        | 0x40
        | 0x80
        | 0x100
        | 0x200
        | 0x400
        | 0x800
        | 0x1000
        | 0x2000
        | 0x4000
        | 0x8000
        | 0x10000
        | 0x20000
        | 0x200000
        | 0x800000
        | 0x1000000
        | 0x2000000
        | 0x4000000;

    /// Every constant with the name it is listed under, aliases included.
    pub const TABLE: &'static [(&'static str, Self)] = &[
        ("Left", Self::LEFT),
        ("Right", Self::RIGHT),
        ("Center", Self::CENTER),
        ("LFEScreen", Self::LFE_SCREEN),
        ("LeftSurround", Self::LEFT_SURROUND),
        ("RightSurround", Self::RIGHT_SURROUND),
        ("LeftCenter", Self::LEFT_CENTER),
        ("RightCenter", Self::RIGHT_CENTER),
        ("CenterSurround", Self::CENTER_SURROUND),
        ("LeftSurroundDirect", Self::LEFT_SURROUND_DIRECT),
        ("RightSurroundDirect", Self::RIGHT_SURROUND_DIRECT),
        ("TopCenterSurround", Self::TOP_CENTER_SURROUND),
        ("VerticalHeightLeft", Self::VERTICAL_HEIGHT_LEFT),
        ("VerticalHeightCenter", Self::VERTICAL_HEIGHT_CENTER),
        ("VerticalHeightRight", Self::VERTICAL_HEIGHT_RIGHT),
        ("TopBackLeft", Self::TOP_BACK_LEFT),
        ("TopBackCenter", Self::TOP_BACK_CENTER),
        ("TopBackRight", Self::TOP_BACK_RIGHT),
        ("LeftTopFront", Self::LEFT_TOP_FRONT),
        ("CenterTopFront", Self::CENTER_TOP_FRONT),
        ("RightTopFront", Self::RIGHT_TOP_FRONT),
        ("LeftTopMiddle", Self::LEFT_TOP_MIDDLE),
        ("CenterTopMiddle", Self::CENTER_TOP_MIDDLE),
        ("RightTopMiddle", Self::RIGHT_TOP_MIDDLE),
        ("LeftTopRear", Self::LEFT_TOP_REAR),
        ("CenterTopRear", Self::CENTER_TOP_REAR),
        ("RightTopRear", Self::RIGHT_TOP_REAR),
    ];
}

/// The channel flags (`mChannelFlags`): how a description's coordinates read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ChannelFlags(u32);

impl ChannelFlags {
    /// `AllOff` (`0x0`).
    pub const ALL_OFF: Self = Self(0x0);
    /// `RectangularCoordinates` (`0x1`).
    pub const RECTANGULAR_COORDINATES: Self = Self(0x1);
    /// `SphericalCoordinates` (`0x2`).
    pub const SPHERICAL_COORDINATES: Self = Self(0x2);
    /// `Meters` (`0x4`).
    pub const METERS: Self = Self(0x4);

    /// The set a wire word states, every bit kept.
    #[must_use]
    pub const fn from_bits(bits: u32) -> Self {
        Self(bits)
    }

    /// The wire word.
    #[must_use]
    pub const fn bits(self) -> u32 {
        self.0
    }

    /// Whether every bit of `other` is set.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// The union of two sets.
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// The bits set that no table constant defines.
    #[must_use]
    pub const fn undefined_bits(self) -> u32 {
        self.0 & !Self::DEFINED
    }

    /// The union of every defined bit.
    pub const DEFINED: u32 = 0x1 | 0x2 | 0x4;

    /// Every constant with the name it is listed under, aliases included.
    pub const TABLE: &'static [(&'static str, Self)] = &[
        ("AllOff", Self::ALL_OFF),
        ("RectangularCoordinates", Self::RECTANGULAR_COORDINATES),
        ("SphericalCoordinates", Self::SPHERICAL_COORDINATES),
        ("Meters", Self::METERS),
    ];
}
