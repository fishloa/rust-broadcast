//! Level and downmix fields of the AC-3 and E-AC-3 `bsi()` — ETSI TS 102 366
//! V1.4.1: §4.4.2.4 `cmixlev` (Table 4.4), §4.4.2.5 `surmixlev` (Table 4.5),
//! §4.4.2.6 `dsurmod` (Table 4.6), §4.4.2.8 `dialnorm`, §4.4.2.10 `compr`, and
//! Annex D.1.3.2 to D.1.3.6 `dmixmod`, `ltrtcmixlev`, `ltrtsurmixlev`,
//! `lorocmixlev`, `lorosurmixlev` (Tables D.1.1 to D.1.5); see
//! `private/specs/etsi_ts_102_366_v01.04.01_ac3_eac3_audio.pdf`.

const CMIXLEV_MINUS_3_DB: u8 = 0;
const CMIXLEV_MINUS_4_5_DB: u8 = 1;
const CMIXLEV_MINUS_6_DB: u8 = 2;
const SURMIXLEV_MINUS_3_DB: u8 = 0;
const SURMIXLEV_MINUS_6_DB: u8 = 1;
const SURMIXLEV_OFF: u8 = 2;
const DSURMOD_NOT_INDICATED: u8 = 0;
const DSURMOD_NOT_ENCODED: u8 = 1;
const DSURMOD_ENCODED: u8 = 2;
const DMIXMOD_NOT_INDICATED: u8 = 0;
const DMIXMOD_LT_RT: u8 = 1;
const DMIXMOD_LO_RO: u8 = 2;
const MIX_LEVEL_PLUS_3_DB: u8 = 0;
const MIX_LEVEL_PLUS_1_5_DB: u8 = 1;
const MIX_LEVEL_NO_CHANGE: u8 = 2;
const MIX_LEVEL_MINUS_1_5_DB: u8 = 3;
const MIX_LEVEL_MINUS_3_DB: u8 = 4;
const MIX_LEVEL_MINUS_4_5_DB: u8 = 5;
const MIX_LEVEL_MINUS_6_DB: u8 = 6;
const MIX_LEVEL_OFF: u8 = 7;
const SURROUND_FIRST_DEFINED_CODE: u8 = MIX_LEVEL_MINUS_1_5_DB;
/// A `dialnorm` of 0 is reserved and the decoder uses -31 dB (§4.4.2.8).
const DIALNORM_RESERVED_DB: i8 = -31;

/// `cmixlev` (Table 4.4): the centre channel against left and right.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CentreMixLevel {
    /// 0: 0.707 (-3.0 dB).
    Minus3Db,
    /// 1: 0.595 (-4.5 dB).
    Minus4_5Db,
    /// 2: 0.500 (-6.0 dB).
    Minus6Db,
    /// 3: reserved.
    Reserved,
}

impl CentreMixLevel {
    /// Decode the 2-bit code.
    pub fn from_wire(code: u8) -> Self {
        match code {
            CMIXLEV_MINUS_3_DB => Self::Minus3Db,
            CMIXLEV_MINUS_4_5_DB => Self::Minus4_5Db,
            CMIXLEV_MINUS_6_DB => Self::Minus6Db,
            _ => Self::Reserved,
        }
    }

    /// The Table 4.4 meaning.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Minus3Db => "-3.0 dB",
            Self::Minus4_5Db => "-4.5 dB",
            Self::Minus6Db => "-6.0 dB",
            Self::Reserved => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(CentreMixLevel);

/// `surmixlev` (Table 4.5): the surround channels against left and right.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurroundMixLevel {
    /// 0: 0.707 (-3 dB).
    Minus3Db,
    /// 1: 0.500 (-6 dB).
    Minus6Db,
    /// 2: 0 (surround not mixed in).
    Off,
    /// 3: reserved.
    Reserved,
}

impl SurroundMixLevel {
    /// Decode the 2-bit code.
    pub fn from_wire(code: u8) -> Self {
        match code {
            SURMIXLEV_MINUS_3_DB => Self::Minus3Db,
            SURMIXLEV_MINUS_6_DB => Self::Minus6Db,
            SURMIXLEV_OFF => Self::Off,
            _ => Self::Reserved,
        }
    }

    /// The Table 4.5 meaning.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Minus3Db => "-3 dB",
            Self::Minus6Db => "-6 dB",
            Self::Off => "off",
            Self::Reserved => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(SurroundMixLevel);

/// `dsurmod` (Table 4.6): whether a two-channel programme is Dolby Surround encoded.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DolbySurroundMode {
    /// 0: not indicated.
    NotIndicated,
    /// 1: not Dolby Surround encoded.
    NotEncoded,
    /// 2: Dolby Surround encoded.
    Encoded,
    /// 3: reserved.
    Reserved,
}

impl DolbySurroundMode {
    /// Decode the 2-bit code.
    pub fn from_wire(code: u8) -> Self {
        match code {
            DSURMOD_NOT_INDICATED => Self::NotIndicated,
            DSURMOD_NOT_ENCODED => Self::NotEncoded,
            DSURMOD_ENCODED => Self::Encoded,
            _ => Self::Reserved,
        }
    }

    /// The Table 4.6 meaning.
    pub fn name(&self) -> &'static str {
        match self {
            Self::NotIndicated => "not indicated",
            Self::NotEncoded => "not Dolby Surround encoded",
            Self::Encoded => "Dolby Surround encoded",
            Self::Reserved => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(DolbySurroundMode);

/// `dmixmod` (Table D.1.1): the stereo downmix the mastering engineer prefers.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DownmixMode {
    /// 0: not indicated.
    NotIndicated,
    /// 1: Lt/Rt downmix preferred.
    LtRt,
    /// 2: Lo/Ro downmix preferred.
    LoRo,
    /// 3: reserved.
    Reserved,
}

impl DownmixMode {
    /// Decode the 2-bit code.
    pub fn from_wire(code: u8) -> Self {
        match code {
            DMIXMOD_NOT_INDICATED => Self::NotIndicated,
            DMIXMOD_LT_RT => Self::LtRt,
            DMIXMOD_LO_RO => Self::LoRo,
            _ => Self::Reserved,
        }
    }

    /// The Table D.1.1 meaning.
    pub fn name(&self) -> &'static str {
        match self {
            Self::NotIndicated => "not indicated",
            Self::LtRt => "Lt/Rt preferred",
            Self::LoRo => "Lo/Ro preferred",
            Self::Reserved => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(DownmixMode);

/// A 3-bit downmix level of Annex D: `ltrtcmixlev` and `lorocmixlev` (Tables
/// D.1.2 and D.1.4) for the centre, `ltrtsurmixlev` and `lorosurmixlev`
/// (Tables D.1.3 and D.1.5) for the surround channels.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DownmixLevel {
    /// +3.0 dB (centre only).
    Plus3Db,
    /// +1.5 dB (centre only).
    Plus1_5Db,
    /// 0.0 dB (centre only).
    ZeroDb,
    /// -1.5 dB.
    Minus1_5Db,
    /// -3.0 dB.
    Minus3Db,
    /// -4.5 dB.
    Minus4_5Db,
    /// -6.0 dB.
    Minus6Db,
    /// Minus infinity: the channel is not mixed in.
    Off,
    /// A code the table reserves, kept whole.
    Reserved(u8),
}

impl DownmixLevel {
    /// Decode a centre level code (Tables D.1.2, D.1.4).
    pub fn centre_from_wire(code: u8) -> Self {
        match code {
            MIX_LEVEL_PLUS_3_DB => Self::Plus3Db,
            MIX_LEVEL_PLUS_1_5_DB => Self::Plus1_5Db,
            MIX_LEVEL_NO_CHANGE => Self::ZeroDb,
            other => Self::from_common(other),
        }
    }

    /// Decode a surround level code (Tables D.1.3, D.1.5): codes below the
    /// first defined row are reserved.
    pub fn surround_from_wire(code: u8) -> Self {
        if code < SURROUND_FIRST_DEFINED_CODE {
            Self::Reserved(code)
        } else {
            Self::from_common(code)
        }
    }

    fn from_common(code: u8) -> Self {
        match code {
            MIX_LEVEL_MINUS_1_5_DB => Self::Minus1_5Db,
            MIX_LEVEL_MINUS_3_DB => Self::Minus3Db,
            MIX_LEVEL_MINUS_4_5_DB => Self::Minus4_5Db,
            MIX_LEVEL_MINUS_6_DB => Self::Minus6Db,
            MIX_LEVEL_OFF => Self::Off,
            other => Self::Reserved(other),
        }
    }

    /// The table meaning.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Plus3Db => "+3.0 dB",
            Self::Plus1_5Db => "+1.5 dB",
            Self::ZeroDb => "0.0 dB",
            Self::Minus1_5Db => "-1.5 dB",
            Self::Minus3Db => "-3.0 dB",
            Self::Minus4_5Db => "-4.5 dB",
            Self::Minus6Db => "-6.0 dB",
            Self::Off => "-inf dB",
            Self::Reserved(_) => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(DownmixLevel, Reserved);

/// The stereo downmix metadata of an E-AC-3 `mixmdate` block (§E.1.2.2): each
/// field is present only when the audio coding mode and `mixmdate` allow it.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Downmix {
    pub(crate) mode: Option<DownmixMode>,
    pub(crate) lt_rt_centre: Option<DownmixLevel>,
    pub(crate) lo_ro_centre: Option<DownmixLevel>,
    pub(crate) lt_rt_surround: Option<DownmixLevel>,
    pub(crate) lo_ro_surround: Option<DownmixLevel>,
}

impl Downmix {
    /// `dmixmod`.
    pub fn mode(&self) -> Option<DownmixMode> {
        self.mode
    }

    /// `ltrtcmixlev`.
    pub fn lt_rt_centre(&self) -> Option<DownmixLevel> {
        self.lt_rt_centre
    }

    /// `lorocmixlev`.
    pub fn lo_ro_centre(&self) -> Option<DownmixLevel> {
        self.lo_ro_centre
    }

    /// `ltrtsurmixlev`.
    pub fn lt_rt_surround(&self) -> Option<DownmixLevel> {
        self.lt_rt_surround
    }

    /// `lorosurmixlev`.
    pub fn lo_ro_surround(&self) -> Option<DownmixLevel> {
        self.lo_ro_surround
    }
}

/// `dialnorm` in dB below digital full scale as a decoder applies it: 1 to 31
/// state -1 to -31 dB, and the reserved 0 is read as -31 dB (§4.4.2.8).
pub fn dialnorm_db(dialnorm: u8) -> i8 {
    match i8::try_from(dialnorm) {
        Ok(0) | Err(_) => DIALNORM_RESERVED_DB,
        Ok(value) => -value,
    }
}
