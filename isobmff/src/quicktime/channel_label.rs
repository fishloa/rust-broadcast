//! `AudioChannelLabel`: the role of one channel (`mChannelLabel`).
//!
//! Every constant Table H1 of
//! `private/specs-verified/apple/isobmff/chan-audio-channel-layout.md` lists
//! has a named variant; a value that table does not list is `Reserved`.

broadcast_core::spec_enum! {
    /// A channel label.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    #[cfg_attr(feature = "serde", derive(serde::Serialize))]
    #[non_exhaustive]
    pub enum ChannelLabel: u32 = pub from_value / pub value {
        /// `0xFFFFFFFF` (`Unknown`).
        0xFFFFFFFF => Unknown "Unknown",
        /// `0x0` (`Unused`).
        0x00000000 => Unused "Unused",
        /// `0x64` (`UseCoordinates`).
        0x00000064 => UseCoordinates "UseCoordinates",
        /// `0x1` (`Left`).
        0x00000001 => Left "Left",
        /// `0x2` (`Right`).
        0x00000002 => Right "Right",
        /// `0x3` (`Center`).
        0x00000003 => Center "Center",
        /// `0x4` (`LFEScreen`).
        0x00000004 => LFEScreen "LFEScreen",
        /// `0x5` (`LeftSurround`).
        0x00000005 => LeftSurround "LeftSurround",
        /// `0x6` (`RightSurround`).
        0x00000006 => RightSurround "RightSurround",
        /// `0x7` (`LeftCenter`).
        0x00000007 => LeftCenter "LeftCenter",
        /// `0x8` (`RightCenter`).
        0x00000008 => RightCenter "RightCenter",
        /// `0x9` (`CenterSurround`).
        0x00000009 => CenterSurround "CenterSurround",
        /// `0xA` (`LeftSurroundDirect`).
        0x0000000A => LeftSurroundDirect "LeftSurroundDirect",
        /// `0xB` (`RightSurroundDirect`).
        0x0000000B => RightSurroundDirect "RightSurroundDirect",
        /// `0xC` (`TopCenterSurround`).
        0x0000000C => TopCenterSurround "TopCenterSurround",
        /// `0xD` (`VerticalHeightLeft`).
        0x0000000D => VerticalHeightLeft "VerticalHeightLeft",
        /// `0xE` (`VerticalHeightCenter`).
        0x0000000E => VerticalHeightCenter "VerticalHeightCenter",
        /// `0xF` (`VerticalHeightRight`).
        0x0000000F => VerticalHeightRight "VerticalHeightRight",
        /// `0x10` (`TopBackLeft`).
        0x00000010 => TopBackLeft "TopBackLeft",
        /// `0x11` (`TopBackCenter`).
        0x00000011 => TopBackCenter "TopBackCenter",
        /// `0x12` (`TopBackRight`).
        0x00000012 => TopBackRight "TopBackRight",
        /// `0x21` (`RearSurroundLeft`).
        0x00000021 => RearSurroundLeft "RearSurroundLeft",
        /// `0x22` (`RearSurroundRight`).
        0x00000022 => RearSurroundRight "RearSurroundRight",
        /// `0x23` (`LeftWide`).
        0x00000023 => LeftWide "LeftWide",
        /// `0x24` (`RightWide`).
        0x00000024 => RightWide "RightWide",
        /// `0x25` (`LFE2`).
        0x00000025 => Lfe2 "LFE2",
        /// `0x26` (`LeftTotal`).
        0x00000026 => LeftTotal "LeftTotal",
        /// `0x27` (`RightTotal`).
        0x00000027 => RightTotal "RightTotal",
        /// `0x28` (`HearingImpaired`).
        0x00000028 => HearingImpaired "HearingImpaired",
        /// `0x29` (`Narration`).
        0x00000029 => Narration "Narration",
        /// `0x2A` (`Mono`).
        0x0000002A => Mono "Mono",
        /// `0x2B` (`DialogCentricMix`).
        0x0000002B => DialogCentricMix "DialogCentricMix",
        /// `0x2C` (`CenterSurroundDirect`).
        0x0000002C => CenterSurroundDirect "CenterSurroundDirect",
        /// `0x2D` (`Haptic`).
        0x0000002D => Haptic "Haptic",
        /// `0x31` (`LeftTopMiddle`).
        0x00000031 => LeftTopMiddle "LeftTopMiddle",
        /// `0x33` (`RightTopMiddle`).
        0x00000033 => RightTopMiddle "RightTopMiddle",
        /// `0x34` (`LeftTopRear`).
        0x00000034 => LeftTopRear "LeftTopRear",
        /// `0x35` (`CenterTopRear`).
        0x00000035 => CenterTopRear "CenterTopRear",
        /// `0x36` (`RightTopRear`).
        0x00000036 => RightTopRear "RightTopRear",
        /// `0x37` (`LeftSideSurround`).
        0x00000037 => LeftSideSurround "LeftSideSurround",
        /// `0x38` (`RightSideSurround`).
        0x00000038 => RightSideSurround "RightSideSurround",
        /// `0x39` (`LeftBottom`).
        0x00000039 => LeftBottom "LeftBottom",
        /// `0x3A` (`RightBottom`).
        0x0000003A => RightBottom "RightBottom",
        /// `0x3B` (`CenterBottom`).
        0x0000003B => CenterBottom "CenterBottom",
        /// `0x3C` (`LeftTopSurround`).
        0x0000003C => LeftTopSurround "LeftTopSurround",
        /// `0x3D` (`RightTopSurround`).
        0x0000003D => RightTopSurround "RightTopSurround",
        /// `0x3E` (`LFE3`).
        0x0000003E => Lfe3 "LFE3",
        /// `0x3F` (`LeftBackSurround`).
        0x0000003F => LeftBackSurround "LeftBackSurround",
        /// `0x40` (`RightBackSurround`).
        0x00000040 => RightBackSurround "RightBackSurround",
        /// `0x41` (`LeftEdgeOfScreen`).
        0x00000041 => LeftEdgeOfScreen "LeftEdgeOfScreen",
        /// `0x42` (`RightEdgeOfScreen`).
        0x00000042 => RightEdgeOfScreen "RightEdgeOfScreen",
        /// `0xC8` (`Ambisonic_W`).
        0x000000C8 => AmbisonicW "Ambisonic_W",
        /// `0xC9` (`Ambisonic_X`).
        0x000000C9 => AmbisonicX "Ambisonic_X",
        /// `0xCA` (`Ambisonic_Y`).
        0x000000CA => AmbisonicY "Ambisonic_Y",
        /// `0xCB` (`Ambisonic_Z`).
        0x000000CB => AmbisonicZ "Ambisonic_Z",
        /// `0xCC` (`MS_Mid`).
        0x000000CC => MsMid "MS_Mid",
        /// `0xCD` (`MS_Side`).
        0x000000CD => MsSide "MS_Side",
        /// `0xCE` (`XY_X`).
        0x000000CE => XyX "XY_X",
        /// `0xCF` (`XY_Y`).
        0x000000CF => XyY "XY_Y",
        /// `0xD0` (`BinauralLeft`).
        0x000000D0 => BinauralLeft "BinauralLeft",
        /// `0xD1` (`BinauralRight`).
        0x000000D1 => BinauralRight "BinauralRight",
        /// `0x12D` (`HeadphonesLeft`).
        0x0000012D => HeadphonesLeft "HeadphonesLeft",
        /// `0x12E` (`HeadphonesRight`).
        0x0000012E => HeadphonesRight "HeadphonesRight",
        /// `0x130` (`ClickTrack`).
        0x00000130 => ClickTrack "ClickTrack",
        /// `0x131` (`ForeignLanguage`).
        0x00000131 => ForeignLanguage "ForeignLanguage",
        /// `0x190` (`Discrete`).
        0x00000190 => Discrete "Discrete",
        /// `0x10000` (`Discrete_0`).
        0x00010000 => Discrete0 "Discrete_0",
        /// `0x10001` (`Discrete_1`).
        0x00010001 => Discrete1 "Discrete_1",
        /// `0x10002` (`Discrete_2`).
        0x00010002 => Discrete2 "Discrete_2",
        /// `0x10003` (`Discrete_3`).
        0x00010003 => Discrete3 "Discrete_3",
        /// `0x10004` (`Discrete_4`).
        0x00010004 => Discrete4 "Discrete_4",
        /// `0x10005` (`Discrete_5`).
        0x00010005 => Discrete5 "Discrete_5",
        /// `0x10006` (`Discrete_6`).
        0x00010006 => Discrete6 "Discrete_6",
        /// `0x10007` (`Discrete_7`).
        0x00010007 => Discrete7 "Discrete_7",
        /// `0x10008` (`Discrete_8`).
        0x00010008 => Discrete8 "Discrete_8",
        /// `0x10009` (`Discrete_9`).
        0x00010009 => Discrete9 "Discrete_9",
        /// `0x1000A` (`Discrete_10`).
        0x0001000A => Discrete10 "Discrete_10",
        /// `0x1000B` (`Discrete_11`).
        0x0001000B => Discrete11 "Discrete_11",
        /// `0x1000C` (`Discrete_12`).
        0x0001000C => Discrete12 "Discrete_12",
        /// `0x1000D` (`Discrete_13`).
        0x0001000D => Discrete13 "Discrete_13",
        /// `0x1000E` (`Discrete_14`).
        0x0001000E => Discrete14 "Discrete_14",
        /// `0x1000F` (`Discrete_15`).
        0x0001000F => Discrete15 "Discrete_15",
        /// `0x1FFFF` (`Discrete_65535`).
        0x0001FFFF => Discrete65535 "Discrete_65535",
        /// `0x1F4` (`HOA_ACN`).
        0x000001F4 => HoaAcn "HOA_ACN",
        /// `0x20000` (`HOA_ACN_0`).
        0x00020000 => HoaAcn0 "HOA_ACN_0",
        /// `0x20001` (`HOA_ACN_1`).
        0x00020001 => HoaAcn1 "HOA_ACN_1",
        /// `0x20002` (`HOA_ACN_2`).
        0x00020002 => HoaAcn2 "HOA_ACN_2",
        /// `0x20003` (`HOA_ACN_3`).
        0x00020003 => HoaAcn3 "HOA_ACN_3",
        /// `0x20004` (`HOA_ACN_4`).
        0x00020004 => HoaAcn4 "HOA_ACN_4",
        /// `0x20005` (`HOA_ACN_5`).
        0x00020005 => HoaAcn5 "HOA_ACN_5",
        /// `0x20006` (`HOA_ACN_6`).
        0x00020006 => HoaAcn6 "HOA_ACN_6",
        /// `0x20007` (`HOA_ACN_7`).
        0x00020007 => HoaAcn7 "HOA_ACN_7",
        /// `0x20008` (`HOA_ACN_8`).
        0x00020008 => HoaAcn8 "HOA_ACN_8",
        /// `0x20009` (`HOA_ACN_9`).
        0x00020009 => HoaAcn9 "HOA_ACN_9",
        /// `0x2000A` (`HOA_ACN_10`).
        0x0002000A => HoaAcn10 "HOA_ACN_10",
        /// `0x2000B` (`HOA_ACN_11`).
        0x0002000B => HoaAcn11 "HOA_ACN_11",
        /// `0x2000C` (`HOA_ACN_12`).
        0x0002000C => HoaAcn12 "HOA_ACN_12",
        /// `0x2000D` (`HOA_ACN_13`).
        0x0002000D => HoaAcn13 "HOA_ACN_13",
        /// `0x2000E` (`HOA_ACN_14`).
        0x0002000E => HoaAcn14 "HOA_ACN_14",
        /// `0x2000F` (`HOA_ACN_15`).
        0x0002000F => HoaAcn15 "HOA_ACN_15",
        /// `0x2FE00` (`HOA_ACN_65024`).
        0x0002FE00 => HoaAcn65024 "HOA_ACN_65024",
        /// `0x30000` (`HOA_N3D`).
        0x00030000 => HoaN3d "HOA_N3D",
        /// `0x40000` (`Object`).
        0x00040000 => Object "Object",
        /// `0xF0000000` (`BeginReserved`).
        0xF0000000 => BeginReserved "BeginReserved",
        /// `0xFFFFFFFE` (`EndReserved`).
        0xFFFFFFFE => EndReserved "EndReserved",
        _ => Reserved,
    }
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

