//! `AudioChannelLabel`: the role of one channel (`mChannelLabel`).
//!
//! Every constant Table H1 of
//! `private/specs-verified/apple/isobmff/chan-audio-channel-layout.md` lists
//! has a named variant; a value that table does not list is `Reserved`.

/// A channel label.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum ChannelLabel {
    /// `0xFFFFFFFF` (`Unknown`).
    Unknown,
    /// `0x0` (`Unused`).
    Unused,
    /// `0x64` (`UseCoordinates`).
    UseCoordinates,
    /// `0x1` (`Left`).
    Left,
    /// `0x2` (`Right`).
    Right,
    /// `0x3` (`Center`).
    Center,
    /// `0x4` (`LFEScreen`).
    LFEScreen,
    /// `0x5` (`LeftSurround`).
    LeftSurround,
    /// `0x6` (`RightSurround`).
    RightSurround,
    /// `0x7` (`LeftCenter`).
    LeftCenter,
    /// `0x8` (`RightCenter`).
    RightCenter,
    /// `0x9` (`CenterSurround`).
    CenterSurround,
    /// `0xA` (`LeftSurroundDirect`).
    LeftSurroundDirect,
    /// `0xB` (`RightSurroundDirect`).
    RightSurroundDirect,
    /// `0xC` (`TopCenterSurround`).
    TopCenterSurround,
    /// `0xD` (`VerticalHeightLeft`).
    VerticalHeightLeft,
    /// `0xE` (`VerticalHeightCenter`).
    VerticalHeightCenter,
    /// `0xF` (`VerticalHeightRight`).
    VerticalHeightRight,
    /// `0x10` (`TopBackLeft`).
    TopBackLeft,
    /// `0x11` (`TopBackCenter`).
    TopBackCenter,
    /// `0x12` (`TopBackRight`).
    TopBackRight,
    /// `0x21` (`RearSurroundLeft`).
    RearSurroundLeft,
    /// `0x22` (`RearSurroundRight`).
    RearSurroundRight,
    /// `0x23` (`LeftWide`).
    LeftWide,
    /// `0x24` (`RightWide`).
    RightWide,
    /// `0x25` (`LFE2`).
    Lfe2,
    /// `0x26` (`LeftTotal`).
    LeftTotal,
    /// `0x27` (`RightTotal`).
    RightTotal,
    /// `0x28` (`HearingImpaired`).
    HearingImpaired,
    /// `0x29` (`Narration`).
    Narration,
    /// `0x2A` (`Mono`).
    Mono,
    /// `0x2B` (`DialogCentricMix`).
    DialogCentricMix,
    /// `0x2C` (`CenterSurroundDirect`).
    CenterSurroundDirect,
    /// `0x2D` (`Haptic`).
    Haptic,
    /// `0x31` (`LeftTopMiddle`).
    LeftTopMiddle,
    /// `0x33` (`RightTopMiddle`).
    RightTopMiddle,
    /// `0x34` (`LeftTopRear`).
    LeftTopRear,
    /// `0x35` (`CenterTopRear`).
    CenterTopRear,
    /// `0x36` (`RightTopRear`).
    RightTopRear,
    /// `0x37` (`LeftSideSurround`).
    LeftSideSurround,
    /// `0x38` (`RightSideSurround`).
    RightSideSurround,
    /// `0x39` (`LeftBottom`).
    LeftBottom,
    /// `0x3A` (`RightBottom`).
    RightBottom,
    /// `0x3B` (`CenterBottom`).
    CenterBottom,
    /// `0x3C` (`LeftTopSurround`).
    LeftTopSurround,
    /// `0x3D` (`RightTopSurround`).
    RightTopSurround,
    /// `0x3E` (`LFE3`).
    Lfe3,
    /// `0x3F` (`LeftBackSurround`).
    LeftBackSurround,
    /// `0x40` (`RightBackSurround`).
    RightBackSurround,
    /// `0x41` (`LeftEdgeOfScreen`).
    LeftEdgeOfScreen,
    /// `0x42` (`RightEdgeOfScreen`).
    RightEdgeOfScreen,
    /// `0xC8` (`Ambisonic_W`).
    AmbisonicW,
    /// `0xC9` (`Ambisonic_X`).
    AmbisonicX,
    /// `0xCA` (`Ambisonic_Y`).
    AmbisonicY,
    /// `0xCB` (`Ambisonic_Z`).
    AmbisonicZ,
    /// `0xCC` (`MS_Mid`).
    MsMid,
    /// `0xCD` (`MS_Side`).
    MsSide,
    /// `0xCE` (`XY_X`).
    XyX,
    /// `0xCF` (`XY_Y`).
    XyY,
    /// `0xD0` (`BinauralLeft`).
    BinauralLeft,
    /// `0xD1` (`BinauralRight`).
    BinauralRight,
    /// `0x12D` (`HeadphonesLeft`).
    HeadphonesLeft,
    /// `0x12E` (`HeadphonesRight`).
    HeadphonesRight,
    /// `0x130` (`ClickTrack`).
    ClickTrack,
    /// `0x131` (`ForeignLanguage`).
    ForeignLanguage,
    /// `0x190` (`Discrete`).
    Discrete,
    /// `0x10000` (`Discrete_0`).
    Discrete0,
    /// `0x10001` (`Discrete_1`).
    Discrete1,
    /// `0x10002` (`Discrete_2`).
    Discrete2,
    /// `0x10003` (`Discrete_3`).
    Discrete3,
    /// `0x10004` (`Discrete_4`).
    Discrete4,
    /// `0x10005` (`Discrete_5`).
    Discrete5,
    /// `0x10006` (`Discrete_6`).
    Discrete6,
    /// `0x10007` (`Discrete_7`).
    Discrete7,
    /// `0x10008` (`Discrete_8`).
    Discrete8,
    /// `0x10009` (`Discrete_9`).
    Discrete9,
    /// `0x1000A` (`Discrete_10`).
    Discrete10,
    /// `0x1000B` (`Discrete_11`).
    Discrete11,
    /// `0x1000C` (`Discrete_12`).
    Discrete12,
    /// `0x1000D` (`Discrete_13`).
    Discrete13,
    /// `0x1000E` (`Discrete_14`).
    Discrete14,
    /// `0x1000F` (`Discrete_15`).
    Discrete15,
    /// `0x1FFFF` (`Discrete_65535`).
    Discrete65535,
    /// `0x1F4` (`HOA_ACN`).
    HoaAcn,
    /// `0x20000` (`HOA_ACN_0`).
    HoaAcn0,
    /// `0x20001` (`HOA_ACN_1`).
    HoaAcn1,
    /// `0x20002` (`HOA_ACN_2`).
    HoaAcn2,
    /// `0x20003` (`HOA_ACN_3`).
    HoaAcn3,
    /// `0x20004` (`HOA_ACN_4`).
    HoaAcn4,
    /// `0x20005` (`HOA_ACN_5`).
    HoaAcn5,
    /// `0x20006` (`HOA_ACN_6`).
    HoaAcn6,
    /// `0x20007` (`HOA_ACN_7`).
    HoaAcn7,
    /// `0x20008` (`HOA_ACN_8`).
    HoaAcn8,
    /// `0x20009` (`HOA_ACN_9`).
    HoaAcn9,
    /// `0x2000A` (`HOA_ACN_10`).
    HoaAcn10,
    /// `0x2000B` (`HOA_ACN_11`).
    HoaAcn11,
    /// `0x2000C` (`HOA_ACN_12`).
    HoaAcn12,
    /// `0x2000D` (`HOA_ACN_13`).
    HoaAcn13,
    /// `0x2000E` (`HOA_ACN_14`).
    HoaAcn14,
    /// `0x2000F` (`HOA_ACN_15`).
    HoaAcn15,
    /// `0x2FE00` (`HOA_ACN_65024`).
    HoaAcn65024,
    /// `0x30000` (`HOA_N3D`).
    HoaN3d,
    /// `0x40000` (`Object`).
    Object,
    /// `0xF0000000` (`BeginReserved`).
    BeginReserved,
    /// `0xFFFFFFFE` (`EndReserved`).
    EndReserved,
    /// A value Table H1 does not list.
    Reserved(u32),
}

impl ChannelLabel {
    /// `LeftTopFront`: another name for [`Self::VerticalHeightLeft`].
    pub const LEFT_TOP_FRONT: Self = Self::VerticalHeightLeft;
    /// `CenterTopFront`: another name for [`Self::VerticalHeightCenter`].
    pub const CENTER_TOP_FRONT: Self = Self::VerticalHeightCenter;
    /// `RightTopFront`: another name for [`Self::VerticalHeightRight`].
    pub const RIGHT_TOP_FRONT: Self = Self::VerticalHeightRight;
    /// `CenterTopMiddle`: another name for [`Self::TopCenterSurround`].
    pub const CENTER_TOP_MIDDLE: Self = Self::TopCenterSurround;
    /// `HOA_SN3D`: another name for [`Self::HoaAcn0`].
    pub const HOA_SN3D: Self = Self::HoaAcn0;

    /// The label a wire value names.
    #[must_use]
    pub const fn from_value(value: u32) -> Self {
        match value {
            0xFFFFFFFF => Self::Unknown,
            0x0 => Self::Unused,
            0x64 => Self::UseCoordinates,
            0x1 => Self::Left,
            0x2 => Self::Right,
            0x3 => Self::Center,
            0x4 => Self::LFEScreen,
            0x5 => Self::LeftSurround,
            0x6 => Self::RightSurround,
            0x7 => Self::LeftCenter,
            0x8 => Self::RightCenter,
            0x9 => Self::CenterSurround,
            0xA => Self::LeftSurroundDirect,
            0xB => Self::RightSurroundDirect,
            0xC => Self::TopCenterSurround,
            0xD => Self::VerticalHeightLeft,
            0xE => Self::VerticalHeightCenter,
            0xF => Self::VerticalHeightRight,
            0x10 => Self::TopBackLeft,
            0x11 => Self::TopBackCenter,
            0x12 => Self::TopBackRight,
            0x21 => Self::RearSurroundLeft,
            0x22 => Self::RearSurroundRight,
            0x23 => Self::LeftWide,
            0x24 => Self::RightWide,
            0x25 => Self::Lfe2,
            0x26 => Self::LeftTotal,
            0x27 => Self::RightTotal,
            0x28 => Self::HearingImpaired,
            0x29 => Self::Narration,
            0x2A => Self::Mono,
            0x2B => Self::DialogCentricMix,
            0x2C => Self::CenterSurroundDirect,
            0x2D => Self::Haptic,
            0x31 => Self::LeftTopMiddle,
            0x33 => Self::RightTopMiddle,
            0x34 => Self::LeftTopRear,
            0x35 => Self::CenterTopRear,
            0x36 => Self::RightTopRear,
            0x37 => Self::LeftSideSurround,
            0x38 => Self::RightSideSurround,
            0x39 => Self::LeftBottom,
            0x3A => Self::RightBottom,
            0x3B => Self::CenterBottom,
            0x3C => Self::LeftTopSurround,
            0x3D => Self::RightTopSurround,
            0x3E => Self::Lfe3,
            0x3F => Self::LeftBackSurround,
            0x40 => Self::RightBackSurround,
            0x41 => Self::LeftEdgeOfScreen,
            0x42 => Self::RightEdgeOfScreen,
            0xC8 => Self::AmbisonicW,
            0xC9 => Self::AmbisonicX,
            0xCA => Self::AmbisonicY,
            0xCB => Self::AmbisonicZ,
            0xCC => Self::MsMid,
            0xCD => Self::MsSide,
            0xCE => Self::XyX,
            0xCF => Self::XyY,
            0xD0 => Self::BinauralLeft,
            0xD1 => Self::BinauralRight,
            0x12D => Self::HeadphonesLeft,
            0x12E => Self::HeadphonesRight,
            0x130 => Self::ClickTrack,
            0x131 => Self::ForeignLanguage,
            0x190 => Self::Discrete,
            0x10000 => Self::Discrete0,
            0x10001 => Self::Discrete1,
            0x10002 => Self::Discrete2,
            0x10003 => Self::Discrete3,
            0x10004 => Self::Discrete4,
            0x10005 => Self::Discrete5,
            0x10006 => Self::Discrete6,
            0x10007 => Self::Discrete7,
            0x10008 => Self::Discrete8,
            0x10009 => Self::Discrete9,
            0x1000A => Self::Discrete10,
            0x1000B => Self::Discrete11,
            0x1000C => Self::Discrete12,
            0x1000D => Self::Discrete13,
            0x1000E => Self::Discrete14,
            0x1000F => Self::Discrete15,
            0x1FFFF => Self::Discrete65535,
            0x1F4 => Self::HoaAcn,
            0x20000 => Self::HoaAcn0,
            0x20001 => Self::HoaAcn1,
            0x20002 => Self::HoaAcn2,
            0x20003 => Self::HoaAcn3,
            0x20004 => Self::HoaAcn4,
            0x20005 => Self::HoaAcn5,
            0x20006 => Self::HoaAcn6,
            0x20007 => Self::HoaAcn7,
            0x20008 => Self::HoaAcn8,
            0x20009 => Self::HoaAcn9,
            0x2000A => Self::HoaAcn10,
            0x2000B => Self::HoaAcn11,
            0x2000C => Self::HoaAcn12,
            0x2000D => Self::HoaAcn13,
            0x2000E => Self::HoaAcn14,
            0x2000F => Self::HoaAcn15,
            0x2FE00 => Self::HoaAcn65024,
            0x30000 => Self::HoaN3d,
            0x40000 => Self::Object,
            0xF0000000 => Self::BeginReserved,
            0xFFFFFFFE => Self::EndReserved,
            other => Self::Reserved(other),
        }
    }

    /// The wire value.
    #[must_use]
    pub const fn value(self) -> u32 {
        match self {
            Self::Unknown => 0xFFFFFFFF,
            Self::Unused => 0x0,
            Self::UseCoordinates => 0x64,
            Self::Left => 0x1,
            Self::Right => 0x2,
            Self::Center => 0x3,
            Self::LFEScreen => 0x4,
            Self::LeftSurround => 0x5,
            Self::RightSurround => 0x6,
            Self::LeftCenter => 0x7,
            Self::RightCenter => 0x8,
            Self::CenterSurround => 0x9,
            Self::LeftSurroundDirect => 0xA,
            Self::RightSurroundDirect => 0xB,
            Self::TopCenterSurround => 0xC,
            Self::VerticalHeightLeft => 0xD,
            Self::VerticalHeightCenter => 0xE,
            Self::VerticalHeightRight => 0xF,
            Self::TopBackLeft => 0x10,
            Self::TopBackCenter => 0x11,
            Self::TopBackRight => 0x12,
            Self::RearSurroundLeft => 0x21,
            Self::RearSurroundRight => 0x22,
            Self::LeftWide => 0x23,
            Self::RightWide => 0x24,
            Self::Lfe2 => 0x25,
            Self::LeftTotal => 0x26,
            Self::RightTotal => 0x27,
            Self::HearingImpaired => 0x28,
            Self::Narration => 0x29,
            Self::Mono => 0x2A,
            Self::DialogCentricMix => 0x2B,
            Self::CenterSurroundDirect => 0x2C,
            Self::Haptic => 0x2D,
            Self::LeftTopMiddle => 0x31,
            Self::RightTopMiddle => 0x33,
            Self::LeftTopRear => 0x34,
            Self::CenterTopRear => 0x35,
            Self::RightTopRear => 0x36,
            Self::LeftSideSurround => 0x37,
            Self::RightSideSurround => 0x38,
            Self::LeftBottom => 0x39,
            Self::RightBottom => 0x3A,
            Self::CenterBottom => 0x3B,
            Self::LeftTopSurround => 0x3C,
            Self::RightTopSurround => 0x3D,
            Self::Lfe3 => 0x3E,
            Self::LeftBackSurround => 0x3F,
            Self::RightBackSurround => 0x40,
            Self::LeftEdgeOfScreen => 0x41,
            Self::RightEdgeOfScreen => 0x42,
            Self::AmbisonicW => 0xC8,
            Self::AmbisonicX => 0xC9,
            Self::AmbisonicY => 0xCA,
            Self::AmbisonicZ => 0xCB,
            Self::MsMid => 0xCC,
            Self::MsSide => 0xCD,
            Self::XyX => 0xCE,
            Self::XyY => 0xCF,
            Self::BinauralLeft => 0xD0,
            Self::BinauralRight => 0xD1,
            Self::HeadphonesLeft => 0x12D,
            Self::HeadphonesRight => 0x12E,
            Self::ClickTrack => 0x130,
            Self::ForeignLanguage => 0x131,
            Self::Discrete => 0x190,
            Self::Discrete0 => 0x10000,
            Self::Discrete1 => 0x10001,
            Self::Discrete2 => 0x10002,
            Self::Discrete3 => 0x10003,
            Self::Discrete4 => 0x10004,
            Self::Discrete5 => 0x10005,
            Self::Discrete6 => 0x10006,
            Self::Discrete7 => 0x10007,
            Self::Discrete8 => 0x10008,
            Self::Discrete9 => 0x10009,
            Self::Discrete10 => 0x1000A,
            Self::Discrete11 => 0x1000B,
            Self::Discrete12 => 0x1000C,
            Self::Discrete13 => 0x1000D,
            Self::Discrete14 => 0x1000E,
            Self::Discrete15 => 0x1000F,
            Self::Discrete65535 => 0x1FFFF,
            Self::HoaAcn => 0x1F4,
            Self::HoaAcn0 => 0x20000,
            Self::HoaAcn1 => 0x20001,
            Self::HoaAcn2 => 0x20002,
            Self::HoaAcn3 => 0x20003,
            Self::HoaAcn4 => 0x20004,
            Self::HoaAcn5 => 0x20005,
            Self::HoaAcn6 => 0x20006,
            Self::HoaAcn7 => 0x20007,
            Self::HoaAcn8 => 0x20008,
            Self::HoaAcn9 => 0x20009,
            Self::HoaAcn10 => 0x2000A,
            Self::HoaAcn11 => 0x2000B,
            Self::HoaAcn12 => 0x2000C,
            Self::HoaAcn13 => 0x2000D,
            Self::HoaAcn14 => 0x2000E,
            Self::HoaAcn15 => 0x2000F,
            Self::HoaAcn65024 => 0x2FE00,
            Self::HoaN3d => 0x30000,
            Self::Object => 0x40000,
            Self::BeginReserved => 0xF0000000,
            Self::EndReserved => 0xFFFFFFFE,
            Self::Reserved(value) => value,
        }
    }

    /// The constant's name in the header.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Unknown => "Unknown",
            Self::Unused => "Unused",
            Self::UseCoordinates => "UseCoordinates",
            Self::Left => "Left",
            Self::Right => "Right",
            Self::Center => "Center",
            Self::LFEScreen => "LFEScreen",
            Self::LeftSurround => "LeftSurround",
            Self::RightSurround => "RightSurround",
            Self::LeftCenter => "LeftCenter",
            Self::RightCenter => "RightCenter",
            Self::CenterSurround => "CenterSurround",
            Self::LeftSurroundDirect => "LeftSurroundDirect",
            Self::RightSurroundDirect => "RightSurroundDirect",
            Self::TopCenterSurround => "TopCenterSurround",
            Self::VerticalHeightLeft => "VerticalHeightLeft",
            Self::VerticalHeightCenter => "VerticalHeightCenter",
            Self::VerticalHeightRight => "VerticalHeightRight",
            Self::TopBackLeft => "TopBackLeft",
            Self::TopBackCenter => "TopBackCenter",
            Self::TopBackRight => "TopBackRight",
            Self::RearSurroundLeft => "RearSurroundLeft",
            Self::RearSurroundRight => "RearSurroundRight",
            Self::LeftWide => "LeftWide",
            Self::RightWide => "RightWide",
            Self::Lfe2 => "LFE2",
            Self::LeftTotal => "LeftTotal",
            Self::RightTotal => "RightTotal",
            Self::HearingImpaired => "HearingImpaired",
            Self::Narration => "Narration",
            Self::Mono => "Mono",
            Self::DialogCentricMix => "DialogCentricMix",
            Self::CenterSurroundDirect => "CenterSurroundDirect",
            Self::Haptic => "Haptic",
            Self::LeftTopMiddle => "LeftTopMiddle",
            Self::RightTopMiddle => "RightTopMiddle",
            Self::LeftTopRear => "LeftTopRear",
            Self::CenterTopRear => "CenterTopRear",
            Self::RightTopRear => "RightTopRear",
            Self::LeftSideSurround => "LeftSideSurround",
            Self::RightSideSurround => "RightSideSurround",
            Self::LeftBottom => "LeftBottom",
            Self::RightBottom => "RightBottom",
            Self::CenterBottom => "CenterBottom",
            Self::LeftTopSurround => "LeftTopSurround",
            Self::RightTopSurround => "RightTopSurround",
            Self::Lfe3 => "LFE3",
            Self::LeftBackSurround => "LeftBackSurround",
            Self::RightBackSurround => "RightBackSurround",
            Self::LeftEdgeOfScreen => "LeftEdgeOfScreen",
            Self::RightEdgeOfScreen => "RightEdgeOfScreen",
            Self::AmbisonicW => "Ambisonic_W",
            Self::AmbisonicX => "Ambisonic_X",
            Self::AmbisonicY => "Ambisonic_Y",
            Self::AmbisonicZ => "Ambisonic_Z",
            Self::MsMid => "MS_Mid",
            Self::MsSide => "MS_Side",
            Self::XyX => "XY_X",
            Self::XyY => "XY_Y",
            Self::BinauralLeft => "BinauralLeft",
            Self::BinauralRight => "BinauralRight",
            Self::HeadphonesLeft => "HeadphonesLeft",
            Self::HeadphonesRight => "HeadphonesRight",
            Self::ClickTrack => "ClickTrack",
            Self::ForeignLanguage => "ForeignLanguage",
            Self::Discrete => "Discrete",
            Self::Discrete0 => "Discrete_0",
            Self::Discrete1 => "Discrete_1",
            Self::Discrete2 => "Discrete_2",
            Self::Discrete3 => "Discrete_3",
            Self::Discrete4 => "Discrete_4",
            Self::Discrete5 => "Discrete_5",
            Self::Discrete6 => "Discrete_6",
            Self::Discrete7 => "Discrete_7",
            Self::Discrete8 => "Discrete_8",
            Self::Discrete9 => "Discrete_9",
            Self::Discrete10 => "Discrete_10",
            Self::Discrete11 => "Discrete_11",
            Self::Discrete12 => "Discrete_12",
            Self::Discrete13 => "Discrete_13",
            Self::Discrete14 => "Discrete_14",
            Self::Discrete15 => "Discrete_15",
            Self::Discrete65535 => "Discrete_65535",
            Self::HoaAcn => "HOA_ACN",
            Self::HoaAcn0 => "HOA_ACN_0",
            Self::HoaAcn1 => "HOA_ACN_1",
            Self::HoaAcn2 => "HOA_ACN_2",
            Self::HoaAcn3 => "HOA_ACN_3",
            Self::HoaAcn4 => "HOA_ACN_4",
            Self::HoaAcn5 => "HOA_ACN_5",
            Self::HoaAcn6 => "HOA_ACN_6",
            Self::HoaAcn7 => "HOA_ACN_7",
            Self::HoaAcn8 => "HOA_ACN_8",
            Self::HoaAcn9 => "HOA_ACN_9",
            Self::HoaAcn10 => "HOA_ACN_10",
            Self::HoaAcn11 => "HOA_ACN_11",
            Self::HoaAcn12 => "HOA_ACN_12",
            Self::HoaAcn13 => "HOA_ACN_13",
            Self::HoaAcn14 => "HOA_ACN_14",
            Self::HoaAcn15 => "HOA_ACN_15",
            Self::HoaAcn65024 => "HOA_ACN_65024",
            Self::HoaN3d => "HOA_N3D",
            Self::Object => "Object",
            Self::BeginReserved => "BeginReserved",
            Self::EndReserved => "EndReserved",
            Self::Reserved(_) => "reserved",
        }
    }

    /// Every constant of Table H1 with the name it is listed under, aliases included.
    pub const TABLE: &'static [(&'static str, Self)] = &[
        ("Unknown", Self::from_value(0xFFFFFFFF)),
        ("Unused", Self::from_value(0x0)),
        ("UseCoordinates", Self::from_value(0x64)),
        ("Left", Self::from_value(0x1)),
        ("Right", Self::from_value(0x2)),
        ("Center", Self::from_value(0x3)),
        ("LFEScreen", Self::from_value(0x4)),
        ("LeftSurround", Self::from_value(0x5)),
        ("RightSurround", Self::from_value(0x6)),
        ("LeftCenter", Self::from_value(0x7)),
        ("RightCenter", Self::from_value(0x8)),
        ("CenterSurround", Self::from_value(0x9)),
        ("LeftSurroundDirect", Self::from_value(0xA)),
        ("RightSurroundDirect", Self::from_value(0xB)),
        ("TopCenterSurround", Self::from_value(0xC)),
        ("VerticalHeightLeft", Self::from_value(0xD)),
        ("VerticalHeightCenter", Self::from_value(0xE)),
        ("VerticalHeightRight", Self::from_value(0xF)),
        ("TopBackLeft", Self::from_value(0x10)),
        ("TopBackCenter", Self::from_value(0x11)),
        ("TopBackRight", Self::from_value(0x12)),
        ("RearSurroundLeft", Self::from_value(0x21)),
        ("RearSurroundRight", Self::from_value(0x22)),
        ("LeftWide", Self::from_value(0x23)),
        ("RightWide", Self::from_value(0x24)),
        ("LFE2", Self::from_value(0x25)),
        ("LeftTotal", Self::from_value(0x26)),
        ("RightTotal", Self::from_value(0x27)),
        ("HearingImpaired", Self::from_value(0x28)),
        ("Narration", Self::from_value(0x29)),
        ("Mono", Self::from_value(0x2A)),
        ("DialogCentricMix", Self::from_value(0x2B)),
        ("CenterSurroundDirect", Self::from_value(0x2C)),
        ("Haptic", Self::from_value(0x2D)),
        ("LeftTopFront", Self::from_value(0xD)),
        ("CenterTopFront", Self::from_value(0xE)),
        ("RightTopFront", Self::from_value(0xF)),
        ("LeftTopMiddle", Self::from_value(0x31)),
        ("CenterTopMiddle", Self::from_value(0xC)),
        ("RightTopMiddle", Self::from_value(0x33)),
        ("LeftTopRear", Self::from_value(0x34)),
        ("CenterTopRear", Self::from_value(0x35)),
        ("RightTopRear", Self::from_value(0x36)),
        ("LeftSideSurround", Self::from_value(0x37)),
        ("RightSideSurround", Self::from_value(0x38)),
        ("LeftBottom", Self::from_value(0x39)),
        ("RightBottom", Self::from_value(0x3A)),
        ("CenterBottom", Self::from_value(0x3B)),
        ("LeftTopSurround", Self::from_value(0x3C)),
        ("RightTopSurround", Self::from_value(0x3D)),
        ("LFE3", Self::from_value(0x3E)),
        ("LeftBackSurround", Self::from_value(0x3F)),
        ("RightBackSurround", Self::from_value(0x40)),
        ("LeftEdgeOfScreen", Self::from_value(0x41)),
        ("RightEdgeOfScreen", Self::from_value(0x42)),
        ("Ambisonic_W", Self::from_value(0xC8)),
        ("Ambisonic_X", Self::from_value(0xC9)),
        ("Ambisonic_Y", Self::from_value(0xCA)),
        ("Ambisonic_Z", Self::from_value(0xCB)),
        ("MS_Mid", Self::from_value(0xCC)),
        ("MS_Side", Self::from_value(0xCD)),
        ("XY_X", Self::from_value(0xCE)),
        ("XY_Y", Self::from_value(0xCF)),
        ("BinauralLeft", Self::from_value(0xD0)),
        ("BinauralRight", Self::from_value(0xD1)),
        ("HeadphonesLeft", Self::from_value(0x12D)),
        ("HeadphonesRight", Self::from_value(0x12E)),
        ("ClickTrack", Self::from_value(0x130)),
        ("ForeignLanguage", Self::from_value(0x131)),
        ("Discrete", Self::from_value(0x190)),
        ("Discrete_0", Self::from_value(0x10000)),
        ("Discrete_1", Self::from_value(0x10001)),
        ("Discrete_2", Self::from_value(0x10002)),
        ("Discrete_3", Self::from_value(0x10003)),
        ("Discrete_4", Self::from_value(0x10004)),
        ("Discrete_5", Self::from_value(0x10005)),
        ("Discrete_6", Self::from_value(0x10006)),
        ("Discrete_7", Self::from_value(0x10007)),
        ("Discrete_8", Self::from_value(0x10008)),
        ("Discrete_9", Self::from_value(0x10009)),
        ("Discrete_10", Self::from_value(0x1000A)),
        ("Discrete_11", Self::from_value(0x1000B)),
        ("Discrete_12", Self::from_value(0x1000C)),
        ("Discrete_13", Self::from_value(0x1000D)),
        ("Discrete_14", Self::from_value(0x1000E)),
        ("Discrete_15", Self::from_value(0x1000F)),
        ("Discrete_65535", Self::from_value(0x1FFFF)),
        ("HOA_ACN", Self::from_value(0x1F4)),
        ("HOA_ACN_0", Self::from_value(0x20000)),
        ("HOA_ACN_1", Self::from_value(0x20001)),
        ("HOA_ACN_2", Self::from_value(0x20002)),
        ("HOA_ACN_3", Self::from_value(0x20003)),
        ("HOA_ACN_4", Self::from_value(0x20004)),
        ("HOA_ACN_5", Self::from_value(0x20005)),
        ("HOA_ACN_6", Self::from_value(0x20006)),
        ("HOA_ACN_7", Self::from_value(0x20007)),
        ("HOA_ACN_8", Self::from_value(0x20008)),
        ("HOA_ACN_9", Self::from_value(0x20009)),
        ("HOA_ACN_10", Self::from_value(0x2000A)),
        ("HOA_ACN_11", Self::from_value(0x2000B)),
        ("HOA_ACN_12", Self::from_value(0x2000C)),
        ("HOA_ACN_13", Self::from_value(0x2000D)),
        ("HOA_ACN_14", Self::from_value(0x2000E)),
        ("HOA_ACN_15", Self::from_value(0x2000F)),
        ("HOA_ACN_65024", Self::from_value(0x2FE00)),
        ("HOA_SN3D", Self::from_value(0x20000)),
        ("HOA_N3D", Self::from_value(0x30000)),
        ("Object", Self::from_value(0x40000)),
        ("BeginReserved", Self::from_value(0xF0000000)),
        ("EndReserved", Self::from_value(0xFFFFFFFE)),
    ];
}

broadcast_core::impl_spec_display!(ChannelLabel, Reserved);
