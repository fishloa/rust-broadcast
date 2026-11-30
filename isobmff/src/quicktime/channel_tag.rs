//! `AudioChannelLayoutTag`: a standard channel layout (`mChannelLayoutTag`).
//!
//! Every constant Table H5 of
//! `private/specs-verified/apple/isobmff/chan-audio-channel-layout.md` lists
//! has a named variant (a constant that repeats another's value is an associated
//! constant of the first); a value that table does not list is `Reserved`. The
//! low 16 bits state the channel count and the high 16 bits identify the layout.

/// Shift of the layout family in a tag.
const FAMILY_SHIFT: u32 = u16::BITS;
/// The channel count in a tag's low half.
const COUNT_MASK: u32 = 0xFFFF;
/// The family word of `HoaAcnSn3d`.
const HOA_ACN_SN3D_FAMILY: u32 = 0x00BE;
/// The family word of `HoaAcnN3d`.
const HOA_ACN_N3D_FAMILY: u32 = 0x00BF;
/// The family word of `DiscreteInOrder`.
const DISCRETE_IN_ORDER_FAMILY: u32 = 0x0093;
/// The family word of `Unknown`.
const UNKNOWN_FAMILY: u32 = 0xFFFF;

/// A channel layout tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum ChannelLayoutTag {
    /// `0x00000000` (`UseChannelDescriptions`).
    UseChannelDescriptions,
    /// `0x00010000` (`UseChannelBitmap`).
    UseChannelBitmap,
    /// `0x00640001` (`Mono`).
    Mono,
    /// `0x00650002` (`Stereo`).
    Stereo,
    /// `0x00660002` (`StereoHeadphones`).
    StereoHeadphones,
    /// `0x00670002` (`MatrixStereo`).
    MatrixStereo,
    /// `0x00680002` (`MidSide`).
    MidSide,
    /// `0x00690002` (`XY`).
    Xy,
    /// `0x006A0002` (`Binaural`).
    Binaural,
    /// `0x006B0004` (`Ambisonic_B_Format`).
    AmbisonicBFormat,
    /// `0x006C0004` (`Quadraphonic`).
    Quadraphonic,
    /// `0x006D0005` (`Pentagonal`).
    Pentagonal,
    /// `0x006E0006` (`Hexagonal`).
    Hexagonal,
    /// `0x006F0008` (`Octagonal`).
    Octagonal,
    /// `0x00700008` (`Cube`).
    Cube,
    /// `0x00710003` (`MPEG_3_0_A`).
    Mpeg3_0A,
    /// `0x00720003` (`MPEG_3_0_B`).
    Mpeg3_0B,
    /// `0x00730004` (`MPEG_4_0_A`).
    Mpeg4_0A,
    /// `0x00740004` (`MPEG_4_0_B`).
    Mpeg4_0B,
    /// `0x00750005` (`MPEG_5_0_A`).
    Mpeg5_0A,
    /// `0x00760005` (`MPEG_5_0_B`).
    Mpeg5_0B,
    /// `0x00770005` (`MPEG_5_0_C`).
    Mpeg5_0C,
    /// `0x00780005` (`MPEG_5_0_D`).
    Mpeg5_0D,
    /// `0x00790006` (`MPEG_5_1_A`).
    Mpeg5_1A,
    /// `0x007A0006` (`MPEG_5_1_B`).
    Mpeg5_1B,
    /// `0x007B0006` (`MPEG_5_1_C`).
    Mpeg5_1C,
    /// `0x007C0006` (`MPEG_5_1_D`).
    Mpeg5_1D,
    /// `0x007D0007` (`MPEG_6_1_A`).
    Mpeg6_1A,
    /// `0x007E0008` (`MPEG_7_1_A`).
    Mpeg7_1A,
    /// `0x007F0008` (`MPEG_7_1_B`).
    Mpeg7_1B,
    /// `0x00800008` (`MPEG_7_1_C`).
    Mpeg7_1C,
    /// `0x00810008` (`Emagic_Default_7_1`).
    EmagicDefault7_1,
    /// `0x00820008` (`SMPTE_DTV`).
    SmpteDtv,
    /// `0x00830003` (`ITU_2_1`).
    Itu2_1,
    /// `0x00840004` (`ITU_2_2`).
    Itu2_2,
    /// `0x00850003` (`DVD_4`).
    Dvd4,
    /// `0x00860004` (`DVD_5`).
    Dvd5,
    /// `0x00870005` (`DVD_6`).
    Dvd6,
    /// `0x00880004` (`DVD_10`).
    Dvd10,
    /// `0x00890005` (`DVD_11`).
    Dvd11,
    /// `0x008A0005` (`DVD_18`).
    Dvd18,
    /// `0x008B0006` (`AudioUnit_6_0`).
    AudioUnit6_0,
    /// `0x008C0007` (`AudioUnit_7_0`).
    AudioUnit7_0,
    /// `0x00940007` (`AudioUnit_7_0_Front`).
    AudioUnit7_0Front,
    /// `0x008D0006` (`AAC_6_0`).
    Aac6_0,
    /// `0x008E0007` (`AAC_6_1`).
    Aac6_1,
    /// `0x008F0007` (`AAC_7_0`).
    Aac7_0,
    /// `0x00B70008` (`AAC_7_1_B`).
    Aac7_1B,
    /// `0x00B80008` (`AAC_7_1_C`).
    Aac7_1C,
    /// `0x00900008` (`AAC_Octagonal`).
    AacOctagonal,
    /// `0x00910010` (`TMH_10_2_std`).
    Tmh10_2Std,
    /// `0x00920015` (`TMH_10_2_full`).
    Tmh10_2Full,
    /// `0x00950002` (`AC3_1_0_1`).
    Ac3_1_0_1,
    /// `0x00960003` (`AC3_3_0`).
    Ac3_3_0,
    /// `0x00970004` (`AC3_3_1`).
    Ac3_3_1,
    /// `0x00980004` (`AC3_3_0_1`).
    Ac3_3_0_1,
    /// `0x00990004` (`AC3_2_1_1`).
    Ac3_2_1_1,
    /// `0x009A0005` (`AC3_3_1_1`).
    Ac3_3_1_1,
    /// `0x009B0006` (`EAC_6_0_A`).
    Eac6_0A,
    /// `0x009C0007` (`EAC_7_0_A`).
    Eac7_0A,
    /// `0x009D0007` (`EAC3_6_1_A`).
    Eac3_6_1A,
    /// `0x009E0007` (`EAC3_6_1_B`).
    Eac3_6_1B,
    /// `0x009F0007` (`EAC3_6_1_C`).
    Eac3_6_1C,
    /// `0x00A00008` (`EAC3_7_1_A`).
    Eac3_7_1A,
    /// `0x00A10008` (`EAC3_7_1_B`).
    Eac3_7_1B,
    /// `0x00A20008` (`EAC3_7_1_C`).
    Eac3_7_1C,
    /// `0x00A30008` (`EAC3_7_1_D`).
    Eac3_7_1D,
    /// `0x00A40008` (`EAC3_7_1_E`).
    Eac3_7_1E,
    /// `0x00A50008` (`EAC3_7_1_F`).
    Eac3_7_1F,
    /// `0x00A60008` (`EAC3_7_1_G`).
    Eac3_7_1G,
    /// `0x00A70008` (`EAC3_7_1_H`).
    Eac3_7_1H,
    /// `0x00A80004` (`DTS_3_1`).
    Dts3_1,
    /// `0x00A90005` (`DTS_4_1`).
    Dts4_1,
    /// `0x00AA0006` (`DTS_6_0_A`).
    Dts6_0A,
    /// `0x00AB0006` (`DTS_6_0_B`).
    Dts6_0B,
    /// `0x00AC0006` (`DTS_6_0_C`).
    Dts6_0C,
    /// `0x00AD0007` (`DTS_6_1_A`).
    Dts6_1A,
    /// `0x00AE0007` (`DTS_6_1_B`).
    Dts6_1B,
    /// `0x00AF0007` (`DTS_6_1_C`).
    Dts6_1C,
    /// `0x00B00007` (`DTS_7_0`).
    Dts7_0,
    /// `0x00B10008` (`DTS_7_1`).
    Dts7_1,
    /// `0x00B20008` (`DTS_8_0_A`).
    Dts8_0A,
    /// `0x00B30008` (`DTS_8_0_B`).
    Dts8_0B,
    /// `0x00B40009` (`DTS_8_1_A`).
    Dts8_1A,
    /// `0x00B50009` (`DTS_8_1_B`).
    Dts8_1B,
    /// `0x00B60007` (`DTS_6_1_D`).
    Dts6_1D,
    /// `0x00B90004` (`WAVE_4_0_B`).
    Wave4_0B,
    /// `0x00BA0005` (`WAVE_5_0_B`).
    Wave5_0B,
    /// `0x00BB0006` (`WAVE_5_1_B`).
    Wave5_1B,
    /// `0x00BC0007` (`WAVE_6_1`).
    Wave6_1,
    /// `0x00BD0008` (`WAVE_7_1`).
    Wave7_1,
    /// `HOA_ACN_SN3D`: the family `0x00BE`, completed by a channel count in the low 16 bits.
    HoaAcnSn3d(u16),
    /// `HOA_ACN_N3D`: the family `0x00BF`, completed by a channel count in the low 16 bits.
    HoaAcnN3d(u16),
    /// `0x00C20008` (`Atmos_5_1_2`).
    Atmos5_1_2,
    /// `0x00C3000A` (`Atmos_5_1_4`).
    Atmos5_1_4,
    /// `0x00C4000A` (`Atmos_7_1_2`).
    Atmos7_1_2,
    /// `0x00C0000C` (`Atmos_7_1_4`).
    Atmos7_1_4,
    /// `0x00C10010` (`Atmos_9_1_6`).
    Atmos9_1_6,
    /// `0x00C50004` (`Logic_4_0_C`).
    Logic4_0C,
    /// `0x00C60006` (`Logic_6_0_B`).
    Logic6_0B,
    /// `0x00C70007` (`Logic_6_1_B`).
    Logic6_1B,
    /// `0x00C80007` (`Logic_6_1_D`).
    Logic6_1D,
    /// `0x00C90008` (`Logic_7_1_B`).
    Logic7_1B,
    /// `0x00CA000C` (`Logic_Atmos_7_1_4_B`).
    LogicAtmos7_1_4B,
    /// `0x00CB000E` (`Logic_Atmos_7_1_6`).
    LogicAtmos7_1_6,
    /// `DiscreteInOrder`: the family `0x0093`, completed by a channel count in the low 16 bits.
    DiscreteInOrder(u16),
    /// `0x00CC0018` (`CICP_13`).
    Cicp13,
    /// `0x00CD0008` (`CICP_14`).
    Cicp14,
    /// `0x00CE000C` (`CICP_15`).
    Cicp15,
    /// `0x00CF000A` (`CICP_16`).
    Cicp16,
    /// `0x00D0000C` (`CICP_17`).
    Cicp17,
    /// `0x00D1000E` (`CICP_18`).
    Cicp18,
    /// `0x00D2000C` (`CICP_19`).
    Cicp19,
    /// `0x00D3000E` (`CICP_20`).
    Cicp20,
    /// `0x00D40005` (`Ogg_5_0`).
    Ogg5_0,
    /// `0x00D50006` (`Ogg_5_1`).
    Ogg5_1,
    /// `0x00D60007` (`Ogg_6_1`).
    Ogg6_1,
    /// `0x00D70008` (`Ogg_7_1`).
    Ogg7_1,
    /// `0x00D80005` (`MPEG_5_0_E`).
    Mpeg5_0E,
    /// `0x00D90006` (`MPEG_5_1_E`).
    Mpeg5_1E,
    /// `0x00DA0007` (`MPEG_6_1_B`).
    Mpeg6_1B,
    /// `0x00DB0008` (`MPEG_7_1_D`).
    Mpeg7_1D,
    /// `0xF0000000` (`BeginReserved`).
    BeginReserved,
    /// `0xFFFEFFFF` (`EndReserved`).
    EndReserved,
    /// `Unknown`: the family `0xFFFF`, completed by a channel count in the low 16 bits.
    Unknown(u16),
    /// A value Table H5 does not list.
    Reserved(u32),
}

impl ChannelLayoutTag {
    /// `MPEG_1_0`: another name for [`Self::Mono`].
    pub const MPEG_1_0: Self = Self::Mono;
    /// `MPEG_2_0`: another name for [`Self::Stereo`].
    pub const MPEG_2_0: Self = Self::Stereo;
    /// `ITU_1_0`: another name for [`Self::Mono`].
    pub const ITU_1_0: Self = Self::Mono;
    /// `ITU_2_0`: another name for [`Self::Stereo`].
    pub const ITU_2_0: Self = Self::Stereo;
    /// `ITU_3_0`: another name for [`Self::Mpeg3_0A`].
    pub const ITU_3_0: Self = Self::Mpeg3_0A;
    /// `ITU_3_1`: another name for [`Self::Mpeg4_0A`].
    pub const ITU_3_1: Self = Self::Mpeg4_0A;
    /// `ITU_3_2`: another name for [`Self::Mpeg5_0A`].
    pub const ITU_3_2: Self = Self::Mpeg5_0A;
    /// `ITU_3_2_1`: another name for [`Self::Mpeg5_1A`].
    pub const ITU_3_2_1: Self = Self::Mpeg5_1A;
    /// `ITU_3_4_1`: another name for [`Self::Mpeg7_1C`].
    pub const ITU_3_4_1: Self = Self::Mpeg7_1C;
    /// `DVD_0`: another name for [`Self::Mono`].
    pub const DVD_0: Self = Self::Mono;
    /// `DVD_1`: another name for [`Self::Stereo`].
    pub const DVD_1: Self = Self::Stereo;
    /// `DVD_2`: another name for [`Self::Itu2_1`].
    pub const DVD_2: Self = Self::Itu2_1;
    /// `DVD_3`: another name for [`Self::Itu2_2`].
    pub const DVD_3: Self = Self::Itu2_2;
    /// `DVD_7`: another name for [`Self::Mpeg3_0A`].
    pub const DVD_7: Self = Self::Mpeg3_0A;
    /// `DVD_8`: another name for [`Self::Mpeg4_0A`].
    pub const DVD_8: Self = Self::Mpeg4_0A;
    /// `DVD_9`: another name for [`Self::Mpeg5_0A`].
    pub const DVD_9: Self = Self::Mpeg5_0A;
    /// `DVD_12`: another name for [`Self::Mpeg5_1A`].
    pub const DVD_12: Self = Self::Mpeg5_1A;
    /// `DVD_13`: another name for [`Self::Mpeg4_0A`].
    pub const DVD_13: Self = Self::Mpeg4_0A;
    /// `DVD_14`: another name for [`Self::Mpeg5_0A`].
    pub const DVD_14: Self = Self::Mpeg5_0A;
    /// `DVD_15`: another name for [`Self::Dvd10`].
    pub const DVD_15: Self = Self::Dvd10;
    /// `DVD_16`: another name for [`Self::Dvd11`].
    pub const DVD_16: Self = Self::Dvd11;
    /// `DVD_17`: another name for [`Self::Mpeg5_1A`].
    pub const DVD_17: Self = Self::Mpeg5_1A;
    /// `DVD_19`: another name for [`Self::Mpeg5_0B`].
    pub const DVD_19: Self = Self::Mpeg5_0B;
    /// `DVD_20`: another name for [`Self::Mpeg5_1B`].
    pub const DVD_20: Self = Self::Mpeg5_1B;
    /// `AudioUnit_4`: another name for [`Self::Quadraphonic`].
    pub const AUDIO_UNIT_4: Self = Self::Quadraphonic;
    /// `AudioUnit_5`: another name for [`Self::Pentagonal`].
    pub const AUDIO_UNIT_5: Self = Self::Pentagonal;
    /// `AudioUnit_6`: another name for [`Self::Hexagonal`].
    pub const AUDIO_UNIT_6: Self = Self::Hexagonal;
    /// `AudioUnit_8`: another name for [`Self::Octagonal`].
    pub const AUDIO_UNIT_8: Self = Self::Octagonal;
    /// `AudioUnit_5_0`: another name for [`Self::Mpeg5_0B`].
    pub const AUDIO_UNIT_5_0: Self = Self::Mpeg5_0B;
    /// `AudioUnit_5_1`: another name for [`Self::Mpeg5_1A`].
    pub const AUDIO_UNIT_5_1: Self = Self::Mpeg5_1A;
    /// `AudioUnit_6_1`: another name for [`Self::Mpeg6_1A`].
    pub const AUDIO_UNIT_6_1: Self = Self::Mpeg6_1A;
    /// `AudioUnit_7_1`: another name for [`Self::Mpeg7_1C`].
    pub const AUDIO_UNIT_7_1: Self = Self::Mpeg7_1C;
    /// `AudioUnit_7_1_Front`: another name for [`Self::Mpeg7_1A`].
    pub const AUDIO_UNIT_7_1_FRONT: Self = Self::Mpeg7_1A;
    /// `AAC_3_0`: another name for [`Self::Mpeg3_0B`].
    pub const AAC_3_0: Self = Self::Mpeg3_0B;
    /// `AAC_Quadraphonic`: another name for [`Self::Quadraphonic`].
    pub const AAC_QUADRAPHONIC: Self = Self::Quadraphonic;
    /// `AAC_4_0`: another name for [`Self::Mpeg4_0B`].
    pub const AAC_4_0: Self = Self::Mpeg4_0B;
    /// `AAC_5_0`: another name for [`Self::Mpeg5_0D`].
    pub const AAC_5_0: Self = Self::Mpeg5_0D;
    /// `AAC_5_1`: another name for [`Self::Mpeg5_1D`].
    pub const AAC_5_1: Self = Self::Mpeg5_1D;
    /// `AAC_7_1`: another name for [`Self::Mpeg7_1B`].
    pub const AAC_7_1: Self = Self::Mpeg7_1B;
    /// `WAVE_2_1`: another name for [`Self::Dvd4`].
    pub const WAVE_2_1: Self = Self::Dvd4;
    /// `WAVE_3_0`: another name for [`Self::Mpeg3_0A`].
    pub const WAVE_3_0: Self = Self::Mpeg3_0A;
    /// `WAVE_4_0_A`: another name for [`Self::Itu2_2`].
    pub const WAVE_4_0_A: Self = Self::Itu2_2;
    /// `WAVE_5_0_A`: another name for [`Self::Mpeg5_0A`].
    pub const WAVE_5_0_A: Self = Self::Mpeg5_0A;
    /// `WAVE_5_1_A`: another name for [`Self::Mpeg5_1A`].
    pub const WAVE_5_1_A: Self = Self::Mpeg5_1A;
    /// `Logic_Mono`: another name for [`Self::Mono`].
    pub const LOGIC_MONO: Self = Self::Mono;
    /// `Logic_Stereo`: another name for [`Self::Stereo`].
    pub const LOGIC_STEREO: Self = Self::Stereo;
    /// `Logic_Quadraphonic`: another name for [`Self::Quadraphonic`].
    pub const LOGIC_QUADRAPHONIC: Self = Self::Quadraphonic;
    /// `Logic_4_0_A`: another name for [`Self::Mpeg4_0A`].
    pub const LOGIC_4_0_A: Self = Self::Mpeg4_0A;
    /// `Logic_4_0_B`: another name for [`Self::Mpeg4_0B`].
    pub const LOGIC_4_0_B: Self = Self::Mpeg4_0B;
    /// `Logic_5_0_A`: another name for [`Self::Mpeg5_0A`].
    pub const LOGIC_5_0_A: Self = Self::Mpeg5_0A;
    /// `Logic_5_0_B`: another name for [`Self::Mpeg5_0B`].
    pub const LOGIC_5_0_B: Self = Self::Mpeg5_0B;
    /// `Logic_5_0_C`: another name for [`Self::Mpeg5_0C`].
    pub const LOGIC_5_0_C: Self = Self::Mpeg5_0C;
    /// `Logic_5_0_D`: another name for [`Self::Mpeg5_0D`].
    pub const LOGIC_5_0_D: Self = Self::Mpeg5_0D;
    /// `Logic_5_1_A`: another name for [`Self::Mpeg5_1A`].
    pub const LOGIC_5_1_A: Self = Self::Mpeg5_1A;
    /// `Logic_5_1_B`: another name for [`Self::Mpeg5_1B`].
    pub const LOGIC_5_1_B: Self = Self::Mpeg5_1B;
    /// `Logic_5_1_C`: another name for [`Self::Mpeg5_1C`].
    pub const LOGIC_5_1_C: Self = Self::Mpeg5_1C;
    /// `Logic_5_1_D`: another name for [`Self::Mpeg5_1D`].
    pub const LOGIC_5_1_D: Self = Self::Mpeg5_1D;
    /// `Logic_6_0_A`: another name for [`Self::Aac6_0`].
    pub const LOGIC_6_0_A: Self = Self::Aac6_0;
    /// `Logic_6_0_C`: another name for [`Self::AudioUnit6_0`].
    pub const LOGIC_6_0_C: Self = Self::AudioUnit6_0;
    /// `Logic_6_1_A`: another name for [`Self::Aac6_1`].
    pub const LOGIC_6_1_A: Self = Self::Aac6_1;
    /// `Logic_6_1_C`: another name for [`Self::Mpeg6_1A`].
    pub const LOGIC_6_1_C: Self = Self::Mpeg6_1A;
    /// `Logic_7_1_A`: another name for [`Self::Mpeg7_1C`].
    pub const LOGIC_7_1_A: Self = Self::Mpeg7_1C;
    /// `Logic_7_1_C`: another name for [`Self::Mpeg7_1C`].
    pub const LOGIC_7_1_C: Self = Self::Mpeg7_1C;
    /// `Logic_7_1_SDDS_A`: another name for [`Self::Mpeg7_1A`].
    pub const LOGIC_7_1_SDDS_A: Self = Self::Mpeg7_1A;
    /// `Logic_7_1_SDDS_B`: another name for [`Self::Mpeg7_1B`].
    pub const LOGIC_7_1_SDDS_B: Self = Self::Mpeg7_1B;
    /// `Logic_7_1_SDDS_C`: another name for [`Self::EmagicDefault7_1`].
    pub const LOGIC_7_1_SDDS_C: Self = Self::EmagicDefault7_1;
    /// `Logic_Atmos_5_1_2`: another name for [`Self::Atmos5_1_2`].
    pub const LOGIC_ATMOS_5_1_2: Self = Self::Atmos5_1_2;
    /// `Logic_Atmos_5_1_4`: another name for [`Self::Atmos5_1_4`].
    pub const LOGIC_ATMOS_5_1_4: Self = Self::Atmos5_1_4;
    /// `Logic_Atmos_7_1_2`: another name for [`Self::Atmos7_1_2`].
    pub const LOGIC_ATMOS_7_1_2: Self = Self::Atmos7_1_2;
    /// `Logic_Atmos_7_1_4_A`: another name for [`Self::Atmos7_1_4`].
    pub const LOGIC_ATMOS_7_1_4_A: Self = Self::Atmos7_1_4;
    /// `CICP_1`: another name for [`Self::Mono`].
    pub const CICP_1: Self = Self::Mono;
    /// `CICP_2`: another name for [`Self::Stereo`].
    pub const CICP_2: Self = Self::Stereo;
    /// `CICP_3`: another name for [`Self::Mpeg3_0A`].
    pub const CICP_3: Self = Self::Mpeg3_0A;
    /// `CICP_4`: another name for [`Self::Mpeg4_0A`].
    pub const CICP_4: Self = Self::Mpeg4_0A;
    /// `CICP_5`: another name for [`Self::Mpeg5_0A`].
    pub const CICP_5: Self = Self::Mpeg5_0A;
    /// `CICP_6`: another name for [`Self::Mpeg5_1A`].
    pub const CICP_6: Self = Self::Mpeg5_1A;
    /// `CICP_7`: another name for [`Self::Mpeg7_1B`].
    pub const CICP_7: Self = Self::Mpeg7_1B;
    /// `CICP_9`: another name for [`Self::Itu2_1`].
    pub const CICP_9: Self = Self::Itu2_1;
    /// `CICP_10`: another name for [`Self::Itu2_2`].
    pub const CICP_10: Self = Self::Itu2_2;
    /// `CICP_11`: another name for [`Self::Mpeg6_1A`].
    pub const CICP_11: Self = Self::Mpeg6_1A;
    /// `CICP_12`: another name for [`Self::Mpeg7_1C`].
    pub const CICP_12: Self = Self::Mpeg7_1C;
    /// `Ogg_3_0`: another name for [`Self::Ac3_3_0`].
    pub const OGG_3_0: Self = Self::Ac3_3_0;
    /// `Ogg_4_0`: another name for [`Self::Wave4_0B`].
    pub const OGG_4_0: Self = Self::Wave4_0B;

    /// The tag a wire value names.
    #[must_use]
    pub const fn from_value(value: u32) -> Self {
        match value {
            _ if value >> FAMILY_SHIFT == HOA_ACN_SN3D_FAMILY => {
                Self::HoaAcnSn3d((value & COUNT_MASK) as u16)
            }
            _ if value >> FAMILY_SHIFT == HOA_ACN_N3D_FAMILY => {
                Self::HoaAcnN3d((value & COUNT_MASK) as u16)
            }
            _ if value >> FAMILY_SHIFT == DISCRETE_IN_ORDER_FAMILY => {
                Self::DiscreteInOrder((value & COUNT_MASK) as u16)
            }
            _ if value >> FAMILY_SHIFT == UNKNOWN_FAMILY => {
                Self::Unknown((value & COUNT_MASK) as u16)
            }
            0x00000000 => Self::UseChannelDescriptions,
            0x00010000 => Self::UseChannelBitmap,
            0x00640001 => Self::Mono,
            0x00650002 => Self::Stereo,
            0x00660002 => Self::StereoHeadphones,
            0x00670002 => Self::MatrixStereo,
            0x00680002 => Self::MidSide,
            0x00690002 => Self::Xy,
            0x006A0002 => Self::Binaural,
            0x006B0004 => Self::AmbisonicBFormat,
            0x006C0004 => Self::Quadraphonic,
            0x006D0005 => Self::Pentagonal,
            0x006E0006 => Self::Hexagonal,
            0x006F0008 => Self::Octagonal,
            0x00700008 => Self::Cube,
            0x00710003 => Self::Mpeg3_0A,
            0x00720003 => Self::Mpeg3_0B,
            0x00730004 => Self::Mpeg4_0A,
            0x00740004 => Self::Mpeg4_0B,
            0x00750005 => Self::Mpeg5_0A,
            0x00760005 => Self::Mpeg5_0B,
            0x00770005 => Self::Mpeg5_0C,
            0x00780005 => Self::Mpeg5_0D,
            0x00790006 => Self::Mpeg5_1A,
            0x007A0006 => Self::Mpeg5_1B,
            0x007B0006 => Self::Mpeg5_1C,
            0x007C0006 => Self::Mpeg5_1D,
            0x007D0007 => Self::Mpeg6_1A,
            0x007E0008 => Self::Mpeg7_1A,
            0x007F0008 => Self::Mpeg7_1B,
            0x00800008 => Self::Mpeg7_1C,
            0x00810008 => Self::EmagicDefault7_1,
            0x00820008 => Self::SmpteDtv,
            0x00830003 => Self::Itu2_1,
            0x00840004 => Self::Itu2_2,
            0x00850003 => Self::Dvd4,
            0x00860004 => Self::Dvd5,
            0x00870005 => Self::Dvd6,
            0x00880004 => Self::Dvd10,
            0x00890005 => Self::Dvd11,
            0x008A0005 => Self::Dvd18,
            0x008B0006 => Self::AudioUnit6_0,
            0x008C0007 => Self::AudioUnit7_0,
            0x00940007 => Self::AudioUnit7_0Front,
            0x008D0006 => Self::Aac6_0,
            0x008E0007 => Self::Aac6_1,
            0x008F0007 => Self::Aac7_0,
            0x00B70008 => Self::Aac7_1B,
            0x00B80008 => Self::Aac7_1C,
            0x00900008 => Self::AacOctagonal,
            0x00910010 => Self::Tmh10_2Std,
            0x00920015 => Self::Tmh10_2Full,
            0x00950002 => Self::Ac3_1_0_1,
            0x00960003 => Self::Ac3_3_0,
            0x00970004 => Self::Ac3_3_1,
            0x00980004 => Self::Ac3_3_0_1,
            0x00990004 => Self::Ac3_2_1_1,
            0x009A0005 => Self::Ac3_3_1_1,
            0x009B0006 => Self::Eac6_0A,
            0x009C0007 => Self::Eac7_0A,
            0x009D0007 => Self::Eac3_6_1A,
            0x009E0007 => Self::Eac3_6_1B,
            0x009F0007 => Self::Eac3_6_1C,
            0x00A00008 => Self::Eac3_7_1A,
            0x00A10008 => Self::Eac3_7_1B,
            0x00A20008 => Self::Eac3_7_1C,
            0x00A30008 => Self::Eac3_7_1D,
            0x00A40008 => Self::Eac3_7_1E,
            0x00A50008 => Self::Eac3_7_1F,
            0x00A60008 => Self::Eac3_7_1G,
            0x00A70008 => Self::Eac3_7_1H,
            0x00A80004 => Self::Dts3_1,
            0x00A90005 => Self::Dts4_1,
            0x00AA0006 => Self::Dts6_0A,
            0x00AB0006 => Self::Dts6_0B,
            0x00AC0006 => Self::Dts6_0C,
            0x00AD0007 => Self::Dts6_1A,
            0x00AE0007 => Self::Dts6_1B,
            0x00AF0007 => Self::Dts6_1C,
            0x00B00007 => Self::Dts7_0,
            0x00B10008 => Self::Dts7_1,
            0x00B20008 => Self::Dts8_0A,
            0x00B30008 => Self::Dts8_0B,
            0x00B40009 => Self::Dts8_1A,
            0x00B50009 => Self::Dts8_1B,
            0x00B60007 => Self::Dts6_1D,
            0x00B90004 => Self::Wave4_0B,
            0x00BA0005 => Self::Wave5_0B,
            0x00BB0006 => Self::Wave5_1B,
            0x00BC0007 => Self::Wave6_1,
            0x00BD0008 => Self::Wave7_1,
            0x00C20008 => Self::Atmos5_1_2,
            0x00C3000A => Self::Atmos5_1_4,
            0x00C4000A => Self::Atmos7_1_2,
            0x00C0000C => Self::Atmos7_1_4,
            0x00C10010 => Self::Atmos9_1_6,
            0x00C50004 => Self::Logic4_0C,
            0x00C60006 => Self::Logic6_0B,
            0x00C70007 => Self::Logic6_1B,
            0x00C80007 => Self::Logic6_1D,
            0x00C90008 => Self::Logic7_1B,
            0x00CA000C => Self::LogicAtmos7_1_4B,
            0x00CB000E => Self::LogicAtmos7_1_6,
            0x00CC0018 => Self::Cicp13,
            0x00CD0008 => Self::Cicp14,
            0x00CE000C => Self::Cicp15,
            0x00CF000A => Self::Cicp16,
            0x00D0000C => Self::Cicp17,
            0x00D1000E => Self::Cicp18,
            0x00D2000C => Self::Cicp19,
            0x00D3000E => Self::Cicp20,
            0x00D40005 => Self::Ogg5_0,
            0x00D50006 => Self::Ogg5_1,
            0x00D60007 => Self::Ogg6_1,
            0x00D70008 => Self::Ogg7_1,
            0x00D80005 => Self::Mpeg5_0E,
            0x00D90006 => Self::Mpeg5_1E,
            0x00DA0007 => Self::Mpeg6_1B,
            0x00DB0008 => Self::Mpeg7_1D,
            0xF0000000 => Self::BeginReserved,
            0xFFFEFFFF => Self::EndReserved,
            other => Self::Reserved(other),
        }
    }

    /// The wire value.
    #[must_use]
    pub const fn value(self) -> u32 {
        match self {
            Self::UseChannelDescriptions => 0x00000000,
            Self::UseChannelBitmap => 0x00010000,
            Self::Mono => 0x00640001,
            Self::Stereo => 0x00650002,
            Self::StereoHeadphones => 0x00660002,
            Self::MatrixStereo => 0x00670002,
            Self::MidSide => 0x00680002,
            Self::Xy => 0x00690002,
            Self::Binaural => 0x006A0002,
            Self::AmbisonicBFormat => 0x006B0004,
            Self::Quadraphonic => 0x006C0004,
            Self::Pentagonal => 0x006D0005,
            Self::Hexagonal => 0x006E0006,
            Self::Octagonal => 0x006F0008,
            Self::Cube => 0x00700008,
            Self::Mpeg3_0A => 0x00710003,
            Self::Mpeg3_0B => 0x00720003,
            Self::Mpeg4_0A => 0x00730004,
            Self::Mpeg4_0B => 0x00740004,
            Self::Mpeg5_0A => 0x00750005,
            Self::Mpeg5_0B => 0x00760005,
            Self::Mpeg5_0C => 0x00770005,
            Self::Mpeg5_0D => 0x00780005,
            Self::Mpeg5_1A => 0x00790006,
            Self::Mpeg5_1B => 0x007A0006,
            Self::Mpeg5_1C => 0x007B0006,
            Self::Mpeg5_1D => 0x007C0006,
            Self::Mpeg6_1A => 0x007D0007,
            Self::Mpeg7_1A => 0x007E0008,
            Self::Mpeg7_1B => 0x007F0008,
            Self::Mpeg7_1C => 0x00800008,
            Self::EmagicDefault7_1 => 0x00810008,
            Self::SmpteDtv => 0x00820008,
            Self::Itu2_1 => 0x00830003,
            Self::Itu2_2 => 0x00840004,
            Self::Dvd4 => 0x00850003,
            Self::Dvd5 => 0x00860004,
            Self::Dvd6 => 0x00870005,
            Self::Dvd10 => 0x00880004,
            Self::Dvd11 => 0x00890005,
            Self::Dvd18 => 0x008A0005,
            Self::AudioUnit6_0 => 0x008B0006,
            Self::AudioUnit7_0 => 0x008C0007,
            Self::AudioUnit7_0Front => 0x00940007,
            Self::Aac6_0 => 0x008D0006,
            Self::Aac6_1 => 0x008E0007,
            Self::Aac7_0 => 0x008F0007,
            Self::Aac7_1B => 0x00B70008,
            Self::Aac7_1C => 0x00B80008,
            Self::AacOctagonal => 0x00900008,
            Self::Tmh10_2Std => 0x00910010,
            Self::Tmh10_2Full => 0x00920015,
            Self::Ac3_1_0_1 => 0x00950002,
            Self::Ac3_3_0 => 0x00960003,
            Self::Ac3_3_1 => 0x00970004,
            Self::Ac3_3_0_1 => 0x00980004,
            Self::Ac3_2_1_1 => 0x00990004,
            Self::Ac3_3_1_1 => 0x009A0005,
            Self::Eac6_0A => 0x009B0006,
            Self::Eac7_0A => 0x009C0007,
            Self::Eac3_6_1A => 0x009D0007,
            Self::Eac3_6_1B => 0x009E0007,
            Self::Eac3_6_1C => 0x009F0007,
            Self::Eac3_7_1A => 0x00A00008,
            Self::Eac3_7_1B => 0x00A10008,
            Self::Eac3_7_1C => 0x00A20008,
            Self::Eac3_7_1D => 0x00A30008,
            Self::Eac3_7_1E => 0x00A40008,
            Self::Eac3_7_1F => 0x00A50008,
            Self::Eac3_7_1G => 0x00A60008,
            Self::Eac3_7_1H => 0x00A70008,
            Self::Dts3_1 => 0x00A80004,
            Self::Dts4_1 => 0x00A90005,
            Self::Dts6_0A => 0x00AA0006,
            Self::Dts6_0B => 0x00AB0006,
            Self::Dts6_0C => 0x00AC0006,
            Self::Dts6_1A => 0x00AD0007,
            Self::Dts6_1B => 0x00AE0007,
            Self::Dts6_1C => 0x00AF0007,
            Self::Dts7_0 => 0x00B00007,
            Self::Dts7_1 => 0x00B10008,
            Self::Dts8_0A => 0x00B20008,
            Self::Dts8_0B => 0x00B30008,
            Self::Dts8_1A => 0x00B40009,
            Self::Dts8_1B => 0x00B50009,
            Self::Dts6_1D => 0x00B60007,
            Self::Wave4_0B => 0x00B90004,
            Self::Wave5_0B => 0x00BA0005,
            Self::Wave5_1B => 0x00BB0006,
            Self::Wave6_1 => 0x00BC0007,
            Self::Wave7_1 => 0x00BD0008,
            Self::HoaAcnSn3d(count) => (HOA_ACN_SN3D_FAMILY << FAMILY_SHIFT) | count as u32,
            Self::HoaAcnN3d(count) => (HOA_ACN_N3D_FAMILY << FAMILY_SHIFT) | count as u32,
            Self::Atmos5_1_2 => 0x00C20008,
            Self::Atmos5_1_4 => 0x00C3000A,
            Self::Atmos7_1_2 => 0x00C4000A,
            Self::Atmos7_1_4 => 0x00C0000C,
            Self::Atmos9_1_6 => 0x00C10010,
            Self::Logic4_0C => 0x00C50004,
            Self::Logic6_0B => 0x00C60006,
            Self::Logic6_1B => 0x00C70007,
            Self::Logic6_1D => 0x00C80007,
            Self::Logic7_1B => 0x00C90008,
            Self::LogicAtmos7_1_4B => 0x00CA000C,
            Self::LogicAtmos7_1_6 => 0x00CB000E,
            Self::DiscreteInOrder(count) => {
                (DISCRETE_IN_ORDER_FAMILY << FAMILY_SHIFT) | count as u32
            }
            Self::Cicp13 => 0x00CC0018,
            Self::Cicp14 => 0x00CD0008,
            Self::Cicp15 => 0x00CE000C,
            Self::Cicp16 => 0x00CF000A,
            Self::Cicp17 => 0x00D0000C,
            Self::Cicp18 => 0x00D1000E,
            Self::Cicp19 => 0x00D2000C,
            Self::Cicp20 => 0x00D3000E,
            Self::Ogg5_0 => 0x00D40005,
            Self::Ogg5_1 => 0x00D50006,
            Self::Ogg6_1 => 0x00D60007,
            Self::Ogg7_1 => 0x00D70008,
            Self::Mpeg5_0E => 0x00D80005,
            Self::Mpeg5_1E => 0x00D90006,
            Self::Mpeg6_1B => 0x00DA0007,
            Self::Mpeg7_1D => 0x00DB0008,
            Self::BeginReserved => 0xF0000000,
            Self::EndReserved => 0xFFFEFFFF,
            Self::Unknown(count) => (UNKNOWN_FAMILY << FAMILY_SHIFT) | count as u32,
            Self::Reserved(value) => value,
        }
    }

    /// The constant's name in the header.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::UseChannelDescriptions => "UseChannelDescriptions",
            Self::UseChannelBitmap => "UseChannelBitmap",
            Self::Mono => "Mono",
            Self::Stereo => "Stereo",
            Self::StereoHeadphones => "StereoHeadphones",
            Self::MatrixStereo => "MatrixStereo",
            Self::MidSide => "MidSide",
            Self::Xy => "XY",
            Self::Binaural => "Binaural",
            Self::AmbisonicBFormat => "Ambisonic_B_Format",
            Self::Quadraphonic => "Quadraphonic",
            Self::Pentagonal => "Pentagonal",
            Self::Hexagonal => "Hexagonal",
            Self::Octagonal => "Octagonal",
            Self::Cube => "Cube",
            Self::Mpeg3_0A => "MPEG_3_0_A",
            Self::Mpeg3_0B => "MPEG_3_0_B",
            Self::Mpeg4_0A => "MPEG_4_0_A",
            Self::Mpeg4_0B => "MPEG_4_0_B",
            Self::Mpeg5_0A => "MPEG_5_0_A",
            Self::Mpeg5_0B => "MPEG_5_0_B",
            Self::Mpeg5_0C => "MPEG_5_0_C",
            Self::Mpeg5_0D => "MPEG_5_0_D",
            Self::Mpeg5_1A => "MPEG_5_1_A",
            Self::Mpeg5_1B => "MPEG_5_1_B",
            Self::Mpeg5_1C => "MPEG_5_1_C",
            Self::Mpeg5_1D => "MPEG_5_1_D",
            Self::Mpeg6_1A => "MPEG_6_1_A",
            Self::Mpeg7_1A => "MPEG_7_1_A",
            Self::Mpeg7_1B => "MPEG_7_1_B",
            Self::Mpeg7_1C => "MPEG_7_1_C",
            Self::EmagicDefault7_1 => "Emagic_Default_7_1",
            Self::SmpteDtv => "SMPTE_DTV",
            Self::Itu2_1 => "ITU_2_1",
            Self::Itu2_2 => "ITU_2_2",
            Self::Dvd4 => "DVD_4",
            Self::Dvd5 => "DVD_5",
            Self::Dvd6 => "DVD_6",
            Self::Dvd10 => "DVD_10",
            Self::Dvd11 => "DVD_11",
            Self::Dvd18 => "DVD_18",
            Self::AudioUnit6_0 => "AudioUnit_6_0",
            Self::AudioUnit7_0 => "AudioUnit_7_0",
            Self::AudioUnit7_0Front => "AudioUnit_7_0_Front",
            Self::Aac6_0 => "AAC_6_0",
            Self::Aac6_1 => "AAC_6_1",
            Self::Aac7_0 => "AAC_7_0",
            Self::Aac7_1B => "AAC_7_1_B",
            Self::Aac7_1C => "AAC_7_1_C",
            Self::AacOctagonal => "AAC_Octagonal",
            Self::Tmh10_2Std => "TMH_10_2_std",
            Self::Tmh10_2Full => "TMH_10_2_full",
            Self::Ac3_1_0_1 => "AC3_1_0_1",
            Self::Ac3_3_0 => "AC3_3_0",
            Self::Ac3_3_1 => "AC3_3_1",
            Self::Ac3_3_0_1 => "AC3_3_0_1",
            Self::Ac3_2_1_1 => "AC3_2_1_1",
            Self::Ac3_3_1_1 => "AC3_3_1_1",
            Self::Eac6_0A => "EAC_6_0_A",
            Self::Eac7_0A => "EAC_7_0_A",
            Self::Eac3_6_1A => "EAC3_6_1_A",
            Self::Eac3_6_1B => "EAC3_6_1_B",
            Self::Eac3_6_1C => "EAC3_6_1_C",
            Self::Eac3_7_1A => "EAC3_7_1_A",
            Self::Eac3_7_1B => "EAC3_7_1_B",
            Self::Eac3_7_1C => "EAC3_7_1_C",
            Self::Eac3_7_1D => "EAC3_7_1_D",
            Self::Eac3_7_1E => "EAC3_7_1_E",
            Self::Eac3_7_1F => "EAC3_7_1_F",
            Self::Eac3_7_1G => "EAC3_7_1_G",
            Self::Eac3_7_1H => "EAC3_7_1_H",
            Self::Dts3_1 => "DTS_3_1",
            Self::Dts4_1 => "DTS_4_1",
            Self::Dts6_0A => "DTS_6_0_A",
            Self::Dts6_0B => "DTS_6_0_B",
            Self::Dts6_0C => "DTS_6_0_C",
            Self::Dts6_1A => "DTS_6_1_A",
            Self::Dts6_1B => "DTS_6_1_B",
            Self::Dts6_1C => "DTS_6_1_C",
            Self::Dts7_0 => "DTS_7_0",
            Self::Dts7_1 => "DTS_7_1",
            Self::Dts8_0A => "DTS_8_0_A",
            Self::Dts8_0B => "DTS_8_0_B",
            Self::Dts8_1A => "DTS_8_1_A",
            Self::Dts8_1B => "DTS_8_1_B",
            Self::Dts6_1D => "DTS_6_1_D",
            Self::Wave4_0B => "WAVE_4_0_B",
            Self::Wave5_0B => "WAVE_5_0_B",
            Self::Wave5_1B => "WAVE_5_1_B",
            Self::Wave6_1 => "WAVE_6_1",
            Self::Wave7_1 => "WAVE_7_1",
            Self::HoaAcnSn3d(_) => "HOA_ACN_SN3D",
            Self::HoaAcnN3d(_) => "HOA_ACN_N3D",
            Self::Atmos5_1_2 => "Atmos_5_1_2",
            Self::Atmos5_1_4 => "Atmos_5_1_4",
            Self::Atmos7_1_2 => "Atmos_7_1_2",
            Self::Atmos7_1_4 => "Atmos_7_1_4",
            Self::Atmos9_1_6 => "Atmos_9_1_6",
            Self::Logic4_0C => "Logic_4_0_C",
            Self::Logic6_0B => "Logic_6_0_B",
            Self::Logic6_1B => "Logic_6_1_B",
            Self::Logic6_1D => "Logic_6_1_D",
            Self::Logic7_1B => "Logic_7_1_B",
            Self::LogicAtmos7_1_4B => "Logic_Atmos_7_1_4_B",
            Self::LogicAtmos7_1_6 => "Logic_Atmos_7_1_6",
            Self::DiscreteInOrder(_) => "DiscreteInOrder",
            Self::Cicp13 => "CICP_13",
            Self::Cicp14 => "CICP_14",
            Self::Cicp15 => "CICP_15",
            Self::Cicp16 => "CICP_16",
            Self::Cicp17 => "CICP_17",
            Self::Cicp18 => "CICP_18",
            Self::Cicp19 => "CICP_19",
            Self::Cicp20 => "CICP_20",
            Self::Ogg5_0 => "Ogg_5_0",
            Self::Ogg5_1 => "Ogg_5_1",
            Self::Ogg6_1 => "Ogg_6_1",
            Self::Ogg7_1 => "Ogg_7_1",
            Self::Mpeg5_0E => "MPEG_5_0_E",
            Self::Mpeg5_1E => "MPEG_5_1_E",
            Self::Mpeg6_1B => "MPEG_6_1_B",
            Self::Mpeg7_1D => "MPEG_7_1_D",
            Self::BeginReserved => "BeginReserved",
            Self::EndReserved => "EndReserved",
            Self::Unknown(_) => "Unknown",
            Self::Reserved(_) => "reserved",
        }
    }

    /// The channel count: the tag's low 16 bits.
    #[must_use]
    pub const fn channel_count(self) -> u16 {
        (self.value() & COUNT_MASK) as u16
    }

    /// The channel order the header states for the layout, when it states one.
    #[must_use]
    pub const fn channel_order(&self) -> Option<&'static str> {
        match self {
            Self::Mono => Some("C"),
            Self::Stereo => Some("L R"),
            Self::Quadraphonic => Some("L R Ls Rs"),
            Self::Pentagonal => Some("L R Ls Rs C"),
            Self::Hexagonal => Some("L R Ls Rs C Cs"),
            Self::Octagonal => Some("L R Ls Rs C Cs Lw Rw"),
            Self::Mpeg3_0A => Some("L R C"),
            Self::Mpeg3_0B => Some("C L R"),
            Self::Mpeg4_0A => Some("L R C Cs"),
            Self::Mpeg4_0B => Some("C L R Cs"),
            Self::Mpeg5_0A => Some("L R C Ls Rs"),
            Self::Mpeg5_0B => Some("L R Ls Rs C"),
            Self::Mpeg5_0C => Some("L C R Ls Rs"),
            Self::Mpeg5_0D => Some("C L R Ls Rs"),
            Self::Mpeg5_1A => Some("L R C LFE Ls Rs"),
            Self::Mpeg5_1B => Some("L R Ls Rs C LFE"),
            Self::Mpeg5_1C => Some("L C R Ls Rs LFE"),
            Self::Mpeg5_1D => Some("C L R Ls Rs LFE"),
            Self::Mpeg6_1A => Some("L R C LFE Ls Rs Cs"),
            Self::Mpeg7_1A => Some("L R C LFE Ls Rs Lc Rc"),
            Self::Mpeg7_1B => Some("C Lc Rc L R Ls Rs LFE"),
            Self::Mpeg7_1C => Some("L R C LFE Ls Rs Rls Rrs"),
            Self::EmagicDefault7_1 => Some("L R Ls Rs C LFE Lc Rc"),
            Self::SmpteDtv => Some("L R C LFE Ls Rs Lt Rt"),
            Self::Itu2_1 => Some("L R Cs"),
            Self::Itu2_2 => Some("L R Ls Rs"),
            Self::Dvd4 => Some("L R LFE"),
            Self::Dvd5 => Some("L R LFE Cs"),
            Self::Dvd6 => Some("L R LFE Ls Rs"),
            Self::Dvd10 => Some("L R C LFE"),
            Self::Dvd11 => Some("L R C LFE Cs"),
            Self::Dvd18 => Some("L R Ls Rs LFE"),
            Self::AudioUnit6_0 => Some("L R Ls Rs C Cs"),
            Self::AudioUnit7_0 => Some("L R Ls Rs C Rls Rrs"),
            Self::AudioUnit7_0Front => Some("L R Ls Rs C Lc Rc"),
            Self::Aac6_0 => Some("C L R Ls Rs Cs"),
            Self::Aac6_1 => Some("C L R Ls Rs Cs Lfe"),
            Self::Aac7_0 => Some("C L R Ls Rs Rls Rrs"),
            Self::Aac7_1B => Some("C L R Ls Rs Rls Rrs LFE"),
            Self::Aac7_1C => Some("C L R Ls Rs LFE Vhl Vhr"),
            Self::AacOctagonal => Some("C L R Ls Rs Rls Rrs Cs"),
            Self::Tmh10_2Std => Some("L R C Vhc Lsd Rsd Ls Rs Vhl Vhr Lw Rw Csd Cs LFE1 LFE2"),
            Self::Ac3_1_0_1 => Some("C LFE"),
            Self::Ac3_3_0 => Some("L C R"),
            Self::Ac3_3_1 => Some("L C R Cs"),
            Self::Ac3_3_0_1 => Some("L C R LFE"),
            Self::Ac3_2_1_1 => Some("L R Cs LFE"),
            Self::Ac3_3_1_1 => Some("L C R Cs LFE"),
            Self::Eac6_0A => Some("L C R Ls Rs Cs"),
            Self::Eac7_0A => Some("L C R Ls Rs Rls Rrs"),
            Self::Eac3_6_1A => Some("L C R Ls Rs LFE Cs"),
            Self::Eac3_6_1B => Some("L C R Ls Rs LFE Ts"),
            Self::Eac3_6_1C => Some("L C R Ls Rs LFE Vhc"),
            Self::Eac3_7_1A => Some("L C R Ls Rs LFE Rls Rrs"),
            Self::Eac3_7_1B => Some("L C R Ls Rs LFE Lc Rc"),
            Self::Eac3_7_1C => Some("L C R Ls Rs LFE Lsd Rsd"),
            Self::Eac3_7_1D => Some("L C R Ls Rs LFE Lw Rw"),
            Self::Eac3_7_1E => Some("L C R Ls Rs LFE Vhl Vhr"),
            Self::Eac3_7_1F => Some("L C R Ls Rs LFE Cs Ts"),
            Self::Eac3_7_1G => Some("L C R Ls Rs LFE Cs Vhc"),
            Self::Eac3_7_1H => Some("L C R Ls Rs LFE Ts Vhc"),
            Self::Dts3_1 => Some("C L R LFE"),
            Self::Dts4_1 => Some("C L R Cs LFE"),
            Self::Dts6_0A => Some("Lc Rc L R Ls Rs"),
            Self::Dts6_0B => Some("C L R Rls Rrs Ts"),
            Self::Dts6_0C => Some("C Cs L R Rls Rrs"),
            Self::Dts6_1A => Some("Lc Rc L R Ls Rs LFE"),
            Self::Dts6_1B => Some("C L R Rls Rrs Ts LFE"),
            Self::Dts6_1C => Some("C Cs L R Rls Rrs LFE"),
            Self::Dts7_0 => Some("Lc C Rc L R Ls Rs"),
            Self::Dts7_1 => Some("Lc C Rc L R Ls Rs LFE"),
            Self::Dts8_0A => Some("Lc Rc L R Ls Rs Rls Rrs"),
            Self::Dts8_0B => Some("Lc C Rc L R Ls Cs Rs"),
            Self::Dts8_1A => Some("Lc Rc L R Ls Rs Rls Rrs LFE"),
            Self::Dts8_1B => Some("Lc C Rc L R Ls Cs Rs LFE"),
            Self::Dts6_1D => Some("C L R Ls Rs LFE Cs"),
            Self::Wave4_0B => Some("L R Rls Rrs"),
            Self::Wave5_0B => Some("L R C Rls Rrs"),
            Self::Wave5_1B => Some("L R C LFE Rls Rrs"),
            Self::Wave6_1 => Some("L R C LFE Cs Ls Rs"),
            Self::Wave7_1 => Some("L R C LFE Rls Rrs Ls Rs"),
            Self::Atmos5_1_2 => Some("L R C LFE Ls Rs Ltm Rtm"),
            Self::Atmos5_1_4 => Some("L R C LFE Ls Rs Vhl Vhr Ltr Rtr"),
            Self::Atmos7_1_2 => Some("L R C LFE Ls Rs Rls Rrs Ltm Rtm"),
            Self::Atmos7_1_4 => Some("L R C LFE Ls Rs Rls Rrs Vhl Vhr Ltr Rtr"),
            Self::Atmos9_1_6 => Some("L R C LFE Ls Rs Rls Rrs Lw Rw Vhl Vhr Ltm Rtm Ltr Rtr"),
            Self::Logic4_0C => Some("L R Cs C"),
            Self::Logic6_0B => Some("L R Ls Rs Cs C"),
            Self::Logic6_1B => Some("L R Ls Rs Cs C LFE"),
            Self::Logic6_1D => Some("L C R Ls Cs Rs LFE"),
            Self::Logic7_1B => Some("L R Ls Rs Rls Rrs C LFE"),
            Self::LogicAtmos7_1_4B => Some("L R Rls Rrs Ls Rs C LFE Vhl Vhr Ltr Rtr"),
            Self::LogicAtmos7_1_6 => Some("L R Rls Rrs Ls Rs C LFE Vhl Vhr Ltm Rtm Ltr Rtr"),
            Self::Cicp13 => Some(
                "Lc Rc C LFE2 Rls Rrs L R Cs LFE3 Lss Rss Vhl Vhr Vhc Ts Ltr Rtr Ltm Rtm Ctr Cb Lb Rb",
            ),
            Self::Cicp14 => Some("L R C LFE Ls Rs Vhl Vhr"),
            Self::Cicp15 => Some("L R C LFE2 Rls Rrs LFE3 Lss Rss Vhl Vhr Ctr"),
            Self::Cicp16 => Some("L R C LFE Ls Rs Vhl Vhr Lts Rts"),
            Self::Cicp17 => Some("L R C LFE Ls Rs Vhl Vhr Vhc Lts Rts Ts"),
            Self::Cicp18 => Some("L R C LFE Ls Rs Lbs Rbs Vhl Vhr Vhc Lts Rts Ts"),
            Self::Cicp19 => Some("L R C LFE Rls Rrs Lss Rss Vhl Vhr Ltr Rtr"),
            Self::Cicp20 => Some("L R C LFE Rls Rrs Lss Rss Vhl Vhr Ltr Rtr Leos Reos"),
            Self::Ogg5_0 => Some("L C R Rls Rrs"),
            Self::Ogg5_1 => Some("L C R Rls Rrs LFE"),
            Self::Ogg6_1 => Some("L C R Ls Rs Cs LFE"),
            Self::Ogg7_1 => Some("L C R Ls Rs Rls Rrs LFE"),
            Self::Mpeg5_0E => Some("L R Rls Rrs C"),
            Self::Mpeg5_1E => Some("L R Rls Rrs C LFE"),
            Self::Mpeg6_1B => Some("L R Ls Rs C Cs LFE"),
            Self::Mpeg7_1D => Some("L R Rls Rrs Ls Rs C LFE"),
            _ => None,
        }
    }

    /// Every constant of Table H5 with the name it is listed under, aliases included.
    pub const TABLE: &'static [(&'static str, Self)] = &[
        ("UseChannelDescriptions", Self::from_value(0x00000000)),
        ("UseChannelBitmap", Self::from_value(0x00010000)),
        ("Mono", Self::from_value(0x00640001)),
        ("Stereo", Self::from_value(0x00650002)),
        ("StereoHeadphones", Self::from_value(0x00660002)),
        ("MatrixStereo", Self::from_value(0x00670002)),
        ("MidSide", Self::from_value(0x00680002)),
        ("XY", Self::from_value(0x00690002)),
        ("Binaural", Self::from_value(0x006A0002)),
        ("Ambisonic_B_Format", Self::from_value(0x006B0004)),
        ("Quadraphonic", Self::from_value(0x006C0004)),
        ("Pentagonal", Self::from_value(0x006D0005)),
        ("Hexagonal", Self::from_value(0x006E0006)),
        ("Octagonal", Self::from_value(0x006F0008)),
        ("Cube", Self::from_value(0x00700008)),
        ("MPEG_1_0", Self::from_value(0x00640001)),
        ("MPEG_2_0", Self::from_value(0x00650002)),
        ("MPEG_3_0_A", Self::from_value(0x00710003)),
        ("MPEG_3_0_B", Self::from_value(0x00720003)),
        ("MPEG_4_0_A", Self::from_value(0x00730004)),
        ("MPEG_4_0_B", Self::from_value(0x00740004)),
        ("MPEG_5_0_A", Self::from_value(0x00750005)),
        ("MPEG_5_0_B", Self::from_value(0x00760005)),
        ("MPEG_5_0_C", Self::from_value(0x00770005)),
        ("MPEG_5_0_D", Self::from_value(0x00780005)),
        ("MPEG_5_1_A", Self::from_value(0x00790006)),
        ("MPEG_5_1_B", Self::from_value(0x007A0006)),
        ("MPEG_5_1_C", Self::from_value(0x007B0006)),
        ("MPEG_5_1_D", Self::from_value(0x007C0006)),
        ("MPEG_6_1_A", Self::from_value(0x007D0007)),
        ("MPEG_7_1_A", Self::from_value(0x007E0008)),
        ("MPEG_7_1_B", Self::from_value(0x007F0008)),
        ("MPEG_7_1_C", Self::from_value(0x00800008)),
        ("Emagic_Default_7_1", Self::from_value(0x00810008)),
        ("SMPTE_DTV", Self::from_value(0x00820008)),
        ("ITU_1_0", Self::from_value(0x00640001)),
        ("ITU_2_0", Self::from_value(0x00650002)),
        ("ITU_2_1", Self::from_value(0x00830003)),
        ("ITU_2_2", Self::from_value(0x00840004)),
        ("ITU_3_0", Self::from_value(0x00710003)),
        ("ITU_3_1", Self::from_value(0x00730004)),
        ("ITU_3_2", Self::from_value(0x00750005)),
        ("ITU_3_2_1", Self::from_value(0x00790006)),
        ("ITU_3_4_1", Self::from_value(0x00800008)),
        ("DVD_0", Self::from_value(0x00640001)),
        ("DVD_1", Self::from_value(0x00650002)),
        ("DVD_2", Self::from_value(0x00830003)),
        ("DVD_3", Self::from_value(0x00840004)),
        ("DVD_4", Self::from_value(0x00850003)),
        ("DVD_5", Self::from_value(0x00860004)),
        ("DVD_6", Self::from_value(0x00870005)),
        ("DVD_7", Self::from_value(0x00710003)),
        ("DVD_8", Self::from_value(0x00730004)),
        ("DVD_9", Self::from_value(0x00750005)),
        ("DVD_10", Self::from_value(0x00880004)),
        ("DVD_11", Self::from_value(0x00890005)),
        ("DVD_12", Self::from_value(0x00790006)),
        ("DVD_13", Self::from_value(0x00730004)),
        ("DVD_14", Self::from_value(0x00750005)),
        ("DVD_15", Self::from_value(0x00880004)),
        ("DVD_16", Self::from_value(0x00890005)),
        ("DVD_17", Self::from_value(0x00790006)),
        ("DVD_18", Self::from_value(0x008A0005)),
        ("DVD_19", Self::from_value(0x00760005)),
        ("DVD_20", Self::from_value(0x007A0006)),
        ("AudioUnit_4", Self::from_value(0x006C0004)),
        ("AudioUnit_5", Self::from_value(0x006D0005)),
        ("AudioUnit_6", Self::from_value(0x006E0006)),
        ("AudioUnit_8", Self::from_value(0x006F0008)),
        ("AudioUnit_5_0", Self::from_value(0x00760005)),
        ("AudioUnit_6_0", Self::from_value(0x008B0006)),
        ("AudioUnit_7_0", Self::from_value(0x008C0007)),
        ("AudioUnit_7_0_Front", Self::from_value(0x00940007)),
        ("AudioUnit_5_1", Self::from_value(0x00790006)),
        ("AudioUnit_6_1", Self::from_value(0x007D0007)),
        ("AudioUnit_7_1", Self::from_value(0x00800008)),
        ("AudioUnit_7_1_Front", Self::from_value(0x007E0008)),
        ("AAC_3_0", Self::from_value(0x00720003)),
        ("AAC_Quadraphonic", Self::from_value(0x006C0004)),
        ("AAC_4_0", Self::from_value(0x00740004)),
        ("AAC_5_0", Self::from_value(0x00780005)),
        ("AAC_5_1", Self::from_value(0x007C0006)),
        ("AAC_6_0", Self::from_value(0x008D0006)),
        ("AAC_6_1", Self::from_value(0x008E0007)),
        ("AAC_7_0", Self::from_value(0x008F0007)),
        ("AAC_7_1", Self::from_value(0x007F0008)),
        ("AAC_7_1_B", Self::from_value(0x00B70008)),
        ("AAC_7_1_C", Self::from_value(0x00B80008)),
        ("AAC_Octagonal", Self::from_value(0x00900008)),
        ("TMH_10_2_std", Self::from_value(0x00910010)),
        ("TMH_10_2_full", Self::from_value(0x00920015)),
        ("AC3_1_0_1", Self::from_value(0x00950002)),
        ("AC3_3_0", Self::from_value(0x00960003)),
        ("AC3_3_1", Self::from_value(0x00970004)),
        ("AC3_3_0_1", Self::from_value(0x00980004)),
        ("AC3_2_1_1", Self::from_value(0x00990004)),
        ("AC3_3_1_1", Self::from_value(0x009A0005)),
        ("EAC_6_0_A", Self::from_value(0x009B0006)),
        ("EAC_7_0_A", Self::from_value(0x009C0007)),
        ("EAC3_6_1_A", Self::from_value(0x009D0007)),
        ("EAC3_6_1_B", Self::from_value(0x009E0007)),
        ("EAC3_6_1_C", Self::from_value(0x009F0007)),
        ("EAC3_7_1_A", Self::from_value(0x00A00008)),
        ("EAC3_7_1_B", Self::from_value(0x00A10008)),
        ("EAC3_7_1_C", Self::from_value(0x00A20008)),
        ("EAC3_7_1_D", Self::from_value(0x00A30008)),
        ("EAC3_7_1_E", Self::from_value(0x00A40008)),
        ("EAC3_7_1_F", Self::from_value(0x00A50008)),
        ("EAC3_7_1_G", Self::from_value(0x00A60008)),
        ("EAC3_7_1_H", Self::from_value(0x00A70008)),
        ("DTS_3_1", Self::from_value(0x00A80004)),
        ("DTS_4_1", Self::from_value(0x00A90005)),
        ("DTS_6_0_A", Self::from_value(0x00AA0006)),
        ("DTS_6_0_B", Self::from_value(0x00AB0006)),
        ("DTS_6_0_C", Self::from_value(0x00AC0006)),
        ("DTS_6_1_A", Self::from_value(0x00AD0007)),
        ("DTS_6_1_B", Self::from_value(0x00AE0007)),
        ("DTS_6_1_C", Self::from_value(0x00AF0007)),
        ("DTS_7_0", Self::from_value(0x00B00007)),
        ("DTS_7_1", Self::from_value(0x00B10008)),
        ("DTS_8_0_A", Self::from_value(0x00B20008)),
        ("DTS_8_0_B", Self::from_value(0x00B30008)),
        ("DTS_8_1_A", Self::from_value(0x00B40009)),
        ("DTS_8_1_B", Self::from_value(0x00B50009)),
        ("DTS_6_1_D", Self::from_value(0x00B60007)),
        ("WAVE_2_1", Self::from_value(0x00850003)),
        ("WAVE_3_0", Self::from_value(0x00710003)),
        ("WAVE_4_0_A", Self::from_value(0x00840004)),
        ("WAVE_4_0_B", Self::from_value(0x00B90004)),
        ("WAVE_5_0_A", Self::from_value(0x00750005)),
        ("WAVE_5_0_B", Self::from_value(0x00BA0005)),
        ("WAVE_5_1_A", Self::from_value(0x00790006)),
        ("WAVE_5_1_B", Self::from_value(0x00BB0006)),
        ("WAVE_6_1", Self::from_value(0x00BC0007)),
        ("WAVE_7_1", Self::from_value(0x00BD0008)),
        ("HOA_ACN_SN3D", Self::from_value(0x00BE0000)),
        ("HOA_ACN_N3D", Self::from_value(0x00BF0000)),
        ("Atmos_5_1_2", Self::from_value(0x00C20008)),
        ("Atmos_5_1_4", Self::from_value(0x00C3000A)),
        ("Atmos_7_1_2", Self::from_value(0x00C4000A)),
        ("Atmos_7_1_4", Self::from_value(0x00C0000C)),
        ("Atmos_9_1_6", Self::from_value(0x00C10010)),
        ("Logic_Mono", Self::from_value(0x00640001)),
        ("Logic_Stereo", Self::from_value(0x00650002)),
        ("Logic_Quadraphonic", Self::from_value(0x006C0004)),
        ("Logic_4_0_A", Self::from_value(0x00730004)),
        ("Logic_4_0_B", Self::from_value(0x00740004)),
        ("Logic_4_0_C", Self::from_value(0x00C50004)),
        ("Logic_5_0_A", Self::from_value(0x00750005)),
        ("Logic_5_0_B", Self::from_value(0x00760005)),
        ("Logic_5_0_C", Self::from_value(0x00770005)),
        ("Logic_5_0_D", Self::from_value(0x00780005)),
        ("Logic_5_1_A", Self::from_value(0x00790006)),
        ("Logic_5_1_B", Self::from_value(0x007A0006)),
        ("Logic_5_1_C", Self::from_value(0x007B0006)),
        ("Logic_5_1_D", Self::from_value(0x007C0006)),
        ("Logic_6_0_A", Self::from_value(0x008D0006)),
        ("Logic_6_0_B", Self::from_value(0x00C60006)),
        ("Logic_6_0_C", Self::from_value(0x008B0006)),
        ("Logic_6_1_A", Self::from_value(0x008E0007)),
        ("Logic_6_1_B", Self::from_value(0x00C70007)),
        ("Logic_6_1_C", Self::from_value(0x007D0007)),
        ("Logic_6_1_D", Self::from_value(0x00C80007)),
        ("Logic_7_1_A", Self::from_value(0x00800008)),
        ("Logic_7_1_B", Self::from_value(0x00C90008)),
        ("Logic_7_1_C", Self::from_value(0x00800008)),
        ("Logic_7_1_SDDS_A", Self::from_value(0x007E0008)),
        ("Logic_7_1_SDDS_B", Self::from_value(0x007F0008)),
        ("Logic_7_1_SDDS_C", Self::from_value(0x00810008)),
        ("Logic_Atmos_5_1_2", Self::from_value(0x00C20008)),
        ("Logic_Atmos_5_1_4", Self::from_value(0x00C3000A)),
        ("Logic_Atmos_7_1_2", Self::from_value(0x00C4000A)),
        ("Logic_Atmos_7_1_4_A", Self::from_value(0x00C0000C)),
        ("Logic_Atmos_7_1_4_B", Self::from_value(0x00CA000C)),
        ("Logic_Atmos_7_1_6", Self::from_value(0x00CB000E)),
        ("DiscreteInOrder", Self::from_value(0x00930000)),
        ("CICP_1", Self::from_value(0x00640001)),
        ("CICP_2", Self::from_value(0x00650002)),
        ("CICP_3", Self::from_value(0x00710003)),
        ("CICP_4", Self::from_value(0x00730004)),
        ("CICP_5", Self::from_value(0x00750005)),
        ("CICP_6", Self::from_value(0x00790006)),
        ("CICP_7", Self::from_value(0x007F0008)),
        ("CICP_9", Self::from_value(0x00830003)),
        ("CICP_10", Self::from_value(0x00840004)),
        ("CICP_11", Self::from_value(0x007D0007)),
        ("CICP_12", Self::from_value(0x00800008)),
        ("CICP_13", Self::from_value(0x00CC0018)),
        ("CICP_14", Self::from_value(0x00CD0008)),
        ("CICP_15", Self::from_value(0x00CE000C)),
        ("CICP_16", Self::from_value(0x00CF000A)),
        ("CICP_17", Self::from_value(0x00D0000C)),
        ("CICP_18", Self::from_value(0x00D1000E)),
        ("CICP_19", Self::from_value(0x00D2000C)),
        ("CICP_20", Self::from_value(0x00D3000E)),
        ("Ogg_3_0", Self::from_value(0x00960003)),
        ("Ogg_4_0", Self::from_value(0x00B90004)),
        ("Ogg_5_0", Self::from_value(0x00D40005)),
        ("Ogg_5_1", Self::from_value(0x00D50006)),
        ("Ogg_6_1", Self::from_value(0x00D60007)),
        ("Ogg_7_1", Self::from_value(0x00D70008)),
        ("MPEG_5_0_E", Self::from_value(0x00D80005)),
        ("MPEG_5_1_E", Self::from_value(0x00D90006)),
        ("MPEG_6_1_B", Self::from_value(0x00DA0007)),
        ("MPEG_7_1_D", Self::from_value(0x00DB0008)),
        ("BeginReserved", Self::from_value(0xF0000000)),
        ("EndReserved", Self::from_value(0xFFFEFFFF)),
        ("Unknown", Self::from_value(0xFFFF0000)),
    ];
}

#[rustfmt::skip]
broadcast_core::impl_spec_display!(ChannelLayoutTag, Reserved, HoaAcnSn3d, HoaAcnN3d, DiscreteInOrder, Unknown);
