//! GoPro GPMF: the key-length-value stream a GoPro camera stores as a `gpmd`
//! metadata sample and in the `GPMF` atom of `udta`.
//!
//! GoPro publishes the format (GPMF Introduction and "GPMF Deeper Dive", the
//! `gpmd` track layout and the global-settings key table); that description is
//! the source. The note recording it and the agreement of the committed GoPro
//! captures is `private/specs-verified/gopro/isobmff/gpmf-defacto.md`.
//!
//! One entry is an 8-byte header and a payload. The header is the four
//! character key, a one-byte type, a one-byte structure size and a 16-bit
//! repeat count; the payload is `size * repeat` bytes of big-endian data
//! padded with filler to a 32-bit boundary. A type of `0` marks a nested
//! entry list, `?` a complex structure whose field types a preceding `TYPE`
//! entry of the same list declares, every other type character one scalar.
//!
//! [`Gpmf`] is the stream, [`GpmfEntry`] one entry with its header fields kept
//! as read (a writer is free to factor the payload length into size and repeat
//! as it likes), [`GpmfBody`] the decoded payload and [`GpmfKey`] the key with
//! the vendor's published keys named. Everything is preserved: the filler
//! bytes, a payload this module cannot decode ([`GpmfBody::Opaque`]), and the
//! bytes after the last well-formed entry ([`Gpmf::trailing`]), which in the
//! `udta` atom of a real capture is zeroed spare room.
//!
//! [`Gpmf::parse_report`] is best effort: a stream that stops being readable
//! yields everything before the fault plus a [`Damage`] report, never an
//! error.

use alloc::string::String;
use alloc::vec::Vec;

use broadcast_core::damage::{Damage, DamageKind, Severity};

use broadcast_core::range::ByteRange;
use broadcast_core::wire::Reader;
use broadcast_core::{ParseWith, Serialize};

use crate::error::{Error, Result};

/// Width of an entry key.
const KEY_LEN: usize = 4;
/// Width of an entry header: key, type, structure size, repeat.
const HEADER_LEN: usize = 8;
/// Payloads are padded to this boundary.
const ALIGNMENT: usize = 4;
/// Width of a GUID value.
const GUID_LEN: usize = 16;
/// Width of a UTC date value.
const UTC_DATE_LEN: usize = 16;
/// The type byte of a nested entry list.
const NESTED_TYPE: u8 = 0;
/// First byte a key character may take.
const KEY_FIRST: u8 = b' ';
/// Last byte a key character may take.
const KEY_LAST: u8 = b'~';
/// The key of the entry declaring a complex structure's field types.
const TYPE_KEY: GpmfKey = GpmfKey::Type;
/// One in a Q15.16 value's raw scale.
const Q16_16_UNIT: f64 = 65_536.0;
/// One in a Q31.32 value's raw scale.
const Q32_32_UNIT: f64 = 4_294_967_296.0;
/// The byte that opens a field's array count in a `TYPE` string.
const ARRAY_OPEN: u8 = b'[';
/// The byte that closes a field's array count in a `TYPE` string.
const ARRAY_CLOSE: u8 = b']';
/// The base of the decimal digits in an array count.
const DECIMAL_BASE: u32 = 10;
/// The code a `TYPE` string ends at.
const TYPE_STRING_END: u8 = 0;

/// Whether `byte` may appear in an entry key.
const fn key_byte(byte: u8) -> bool {
    byte >= KEY_FIRST && byte <= KEY_LAST
}

impl GpmfKey {
    /// The key's text for a named key, `"other"` for the rest.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self.named_text() {
            Some(text) => text,
            None => "other",
        }
    }
}

/// The four bytes of a key written as text.
const fn fourcc_of(text: &str) -> [u8; KEY_LEN] {
    let bytes = text.as_bytes();
    let mut out = [0u8; KEY_LEN];
    let mut index = 0;
    while index < KEY_LEN && index < bytes.len() {
        out[index] = bytes[index];
        index += 1;
    }
    out
}

/// `len` rounded up to the payload alignment.
const fn padded(len: usize) -> usize {
    len.div_ceil(ALIGNMENT) * ALIGNMENT
}

macro_rules! gpmf_keys {
    ($($variant:ident = $text:literal;)*) => {
        /// An entry key: one of the keys the vendor publishes, or any other
        /// four characters, kept as they are.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        #[cfg_attr(feature = "serde", derive(serde::Serialize))]
        #[non_exhaustive]
        pub enum GpmfKey {
            $(
                #[doc = concat!("The `", $text, "` key.")]
                $variant,
            )*
            /// A key this module does not name.
            Other([u8; KEY_LEN]),
        }

        impl GpmfKey {
            /// The key for four wire bytes.
            #[must_use]
            pub fn from_fourcc(fourcc: [u8; KEY_LEN]) -> Self {
                $(
                    if fourcc == fourcc_of($text) {
                        return Self::$variant;
                    }
                )*
                Self::Other(fourcc)
            }

            /// The four wire bytes.
            #[must_use]
            pub const fn fourcc(self) -> [u8; KEY_LEN] {
                match self {
                    $(Self::$variant => fourcc_of($text),)*
                    Self::Other(fourcc) => fourcc,
                }
            }

            const fn named_text(&self) -> Option<&'static str> {
                match self {
                    $(Self::$variant => Some($text),)*
                    Self::Other(_) => None,
                }
            }

            /// Every named key, in the vendor's table order.
            pub const NAMED: &'static [GpmfKey] = &[$(Self::$variant,)*];
        }
    };
}

gpmf_keys! {
    Devc = "DEVC";
    Dvid = "DVID";
    Dvnm = "DVNM";
    Strm = "STRM";
    Stnm = "STNM";
    Rmrk = "RMRK";
    Scal = "SCAL";
    Siun = "SIUN";
    Unit = "UNIT";
    Type = "TYPE";
    Tsmp = "TSMP";
    Timo = "TIMO";
    Empt = "EMPT";
    Accl = "ACCL";
    Gyro = "GYRO";
    Isog = "ISOG";
    Shut = "SHUT";
    Gps5 = "GPS5";
    Gpsu = "GPSU";
    Gpsf = "GPSF";
    Gpsp = "GPSP";
    Stmp = "STMP";
    Magn = "MAGN";
    Face = "FACE";
    Fcnm = "FCNM";
    Isoe = "ISOE";
    Alld = "ALLD";
    Wbal = "WBAL";
    Wrgb = "WRGB";
    Yavg = "YAVG";
    Hues = "HUES";
    Unif = "UNIF";
    Scen = "SCEN";
    Srot = "SROT";
    Cori = "CORI";
    Iori = "IORI";
    Grav = "GRAV";
    Wndm = "WNDM";
    Mwet = "MWET";
    Aalp = "AALP";
    Disp = "DISP";
    Mskp = "MSKP";
    Lskp = "LSKP";
    Gps9 = "GPS9";
    Logs = "LOGS";
    Mnor = "MNOR";
    Ocnf = "OCNF";
    Csct = "CSCT";
    Cscb = "CSCB";
    Evtg = "EVTG";
    Gpdp = "GPDP";
    Gpdh = "GPDH";
    Apto = "APTO";
    Aubt = "AUBT";
    Audo = "AUDO";
    Audt = "AUDT";
    Aupt = "AUPT";
    Bitr = "BITR";
    Casn = "CASN";
    Cdat = "CDAT";
    Cdtm = "CDTM";
    Cinf = "CINF";
    Cldp = "CLDP";
    Cmod = "CMOD";
    Cpid = "CPID";
    Cpin = "CPIN";
    Ctrl = "CTRL";
    Dnsc = "DNSC";
    Dust = "DUST";
    Dzmx = "DZMX";
    Dzom = "DZOM";
    Dzst = "DZST";
    Eisa = "EISA";
    Eise = "EISE";
    Exmd = "EXMD";
    Exmn = "EXMN";
    Exmx = "EXMX";
    Expt = "EXPT";
    Focl = "FOCL";
    Gfre = "GFRE";
    Fmwr = "FMWR";
    Hctl = "HCTL";
    Hdrv = "HDRV";
    Hsgt = "HSGT";
    Linf = "LINF";
    Lpid = "LPID";
    Imgt = "IMGT";
    Mblr = "MBLR";
    Minf = "MINF";
    Mmod = "MMOD";
    Mtyp = "MTYP";
    Muid = "MUID";
    Ordp = "ORDP";
    Oren = "OREN";
    Pimd = "PIMD";
    Pimn = "PIMN";
    Pimx = "PIMX";
    Prjt = "PRJT";
    Prna = "PRNA";
    Prnu = "PRNU";
    Prtn = "PRTN";
    Ptcl = "PTCL";
    Ptev = "PTEV";
    Ptsh = "PTSH";
    Ptwb = "PTWB";
    Pwpr = "PWPR";
    Ramp = "RAMP";
    Rate = "RATE";
    Scap = "SCAP";
    Sctm = "SCTM";
    Smtr = "SMTR";
    Tzon = "TZON";
    Vers = "VERS";
    Vfps = "VFPS";
    Vres = "VRES";
    Zoom = "ZOOM";
    Absc = "ABSC";
    Zfov = "ZFOV";
    Vfov = "VFOV";
    Pycf = "PYCF";
    Poly = "POLY";
    Zmpl = "ZMPL";
    Aruw = "ARUW";
    Arwa = "ARWA";
    Mxcf = "MXCF";
    Mapx = "MAPX";
    Mycf = "MYCF";
    Mapy = "MAPY";
    Tick = "TICK";
    Tock = "TOCK";
    Tmpc = "TMPC";
}

impl core::fmt::Display for GpmfKey {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Other(fourcc) => {
                for byte in fourcc {
                    if key_byte(*byte) {
                        core::fmt::Write::write_char(f, char::from(*byte))?;
                    } else {
                        write!(f, "\\x{byte:02X}")?;
                    }
                }
                Ok(())
            }
            named => f.write_str(named.name()),
        }
    }
}

/// The type character of an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum GpmfType {
    /// Type byte `0`: the payload is a nested entry list.
    Nested,
    /// `b`: signed 8-bit integer.
    Signed8,
    /// `B`: unsigned 8-bit integer.
    Unsigned8,
    /// `c`: one byte of a character string.
    Character,
    /// `d`: IEEE 754 double.
    Double,
    /// `f`: IEEE 754 single.
    Float,
    /// `F`: a four-character key.
    FourCc,
    /// `G`: a 128-bit identifier.
    Guid,
    /// `j`: signed 64-bit integer.
    Signed64,
    /// `J`: unsigned 64-bit integer.
    Unsigned64,
    /// `l`: signed 32-bit integer.
    Signed32,
    /// `L`: unsigned 32-bit integer.
    Unsigned32,
    /// `q`: Q15.16 fixed point.
    Q16_16,
    /// `Q`: Q31.32 fixed point.
    Q32_32,
    /// `s`: signed 16-bit integer.
    Signed16,
    /// `S`: unsigned 16-bit integer.
    Unsigned16,
    /// `U`: a 16-character UTC date and time, `yymmddhhmmss.sss`.
    UtcDate,
    /// `?`: a complex structure declared by a `TYPE` entry.
    Complex,
    /// A type byte the vendor does not publish.
    Unknown(u8),
}

impl GpmfType {
    /// The type for a wire byte.
    #[must_use]
    pub const fn from_byte(byte: u8) -> Self {
        match byte {
            NESTED_TYPE => Self::Nested,
            b'b' => Self::Signed8,
            b'B' => Self::Unsigned8,
            b'c' => Self::Character,
            b'd' => Self::Double,
            b'f' => Self::Float,
            b'F' => Self::FourCc,
            b'G' => Self::Guid,
            b'j' => Self::Signed64,
            b'J' => Self::Unsigned64,
            b'l' => Self::Signed32,
            b'L' => Self::Unsigned32,
            b'q' => Self::Q16_16,
            b'Q' => Self::Q32_32,
            b's' => Self::Signed16,
            b'S' => Self::Unsigned16,
            b'U' => Self::UtcDate,
            b'?' => Self::Complex,
            other => Self::Unknown(other),
        }
    }

    /// The wire byte.
    #[must_use]
    pub const fn to_byte(self) -> u8 {
        match self {
            Self::Nested => NESTED_TYPE,
            Self::Signed8 => b'b',
            Self::Unsigned8 => b'B',
            Self::Character => b'c',
            Self::Double => b'd',
            Self::Float => b'f',
            Self::FourCc => b'F',
            Self::Guid => b'G',
            Self::Signed64 => b'j',
            Self::Unsigned64 => b'J',
            Self::Signed32 => b'l',
            Self::Unsigned32 => b'L',
            Self::Q16_16 => b'q',
            Self::Q32_32 => b'Q',
            Self::Signed16 => b's',
            Self::Unsigned16 => b'S',
            Self::UtcDate => b'U',
            Self::Complex => b'?',
            Self::Unknown(byte) => byte,
        }
    }

    /// The width of one value, for a scalar type.
    #[must_use]
    pub const fn element_size(self) -> Option<usize> {
        match self {
            Self::Signed8 | Self::Unsigned8 | Self::Character => Some(size_of::<u8>()),
            Self::Signed16 | Self::Unsigned16 => Some(size_of::<u16>()),
            Self::Signed32 | Self::Unsigned32 | Self::Float | Self::Q16_16 => {
                Some(size_of::<u32>())
            }
            Self::Signed64 | Self::Unsigned64 | Self::Double | Self::Q32_32 => {
                Some(size_of::<u64>())
            }
            Self::FourCc => Some(KEY_LEN),
            Self::Guid => Some(GUID_LEN),
            Self::UtcDate => Some(UTC_DATE_LEN),
            Self::Nested | Self::Complex | Self::Unknown(_) => None,
        }
    }

    /// A label for the type.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Nested => "nested",
            Self::Signed8 => "signed 8-bit",
            Self::Unsigned8 => "unsigned 8-bit",
            Self::Character => "character",
            Self::Double => "double",
            Self::Float => "float",
            Self::FourCc => "four-character key",
            Self::Guid => "128-bit identifier",
            Self::Signed64 => "signed 64-bit",
            Self::Unsigned64 => "unsigned 64-bit",
            Self::Signed32 => "signed 32-bit",
            Self::Unsigned32 => "unsigned 32-bit",
            Self::Q16_16 => "Q15.16",
            Self::Q32_32 => "Q31.32",
            Self::Signed16 => "signed 16-bit",
            Self::Unsigned16 => "unsigned 16-bit",
            Self::UtcDate => "UTC date",
            Self::Complex => "complex",
            Self::Unknown(_) => "unknown",
        }
    }
}

broadcast_core::impl_spec_display!(GpmfType, Unknown);

/// One value of a scalar entry or of a complex structure's row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum GpmfScalar {
    /// `b`.
    Signed8(i8),
    /// `B`.
    Unsigned8(u8),
    /// `c`: one character byte, as carried.
    Character(u8),
    /// `d`: the IEEE 754 bit pattern.
    Double(u64),
    /// `f`: the IEEE 754 bit pattern.
    Float(u32),
    /// `F`.
    FourCc([u8; KEY_LEN]),
    /// `G`.
    Guid([u8; GUID_LEN]),
    /// `j`.
    Signed64(i64),
    /// `J`.
    Unsigned64(u64),
    /// `l`.
    Signed32(i32),
    /// `L`.
    Unsigned32(u32),
    /// `q`: the raw Q15.16 value.
    Q16_16(i32),
    /// `Q`: the raw Q31.32 value.
    Q32_32(i64),
    /// `s`.
    Signed16(i16),
    /// `S`.
    Unsigned16(u16),
    /// `U`: the sixteen date characters.
    UtcDate([u8; UTC_DATE_LEN]),
}

impl GpmfScalar {
    /// A single-precision value.
    #[must_use]
    pub fn from_f32(value: f32) -> Self {
        Self::Float(value.to_bits())
    }

    /// A double-precision value.
    #[must_use]
    pub fn from_f64(value: f64) -> Self {
        Self::Double(value.to_bits())
    }

    /// A label for the value's type.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        self.gpmf_type().name()
    }

    /// The type character this value is written as.
    #[must_use]
    pub const fn gpmf_type(&self) -> GpmfType {
        match self {
            Self::Signed8(_) => GpmfType::Signed8,
            Self::Unsigned8(_) => GpmfType::Unsigned8,
            Self::Character(_) => GpmfType::Character,
            Self::Double(_) => GpmfType::Double,
            Self::Float(_) => GpmfType::Float,
            Self::FourCc(_) => GpmfType::FourCc,
            Self::Guid(_) => GpmfType::Guid,
            Self::Signed64(_) => GpmfType::Signed64,
            Self::Unsigned64(_) => GpmfType::Unsigned64,
            Self::Signed32(_) => GpmfType::Signed32,
            Self::Unsigned32(_) => GpmfType::Unsigned32,
            Self::Q16_16(_) => GpmfType::Q16_16,
            Self::Q32_32(_) => GpmfType::Q32_32,
            Self::Signed16(_) => GpmfType::Signed16,
            Self::Unsigned16(_) => GpmfType::Unsigned16,
            Self::UtcDate(_) => GpmfType::UtcDate,
        }
    }

    /// The value as a number, for the numeric types; fixed point is scaled,
    /// 64-bit integers may lose precision.
    #[must_use]
    pub fn as_f64(&self) -> Option<f64> {
        Some(match *self {
            Self::Signed8(value) => f64::from(value),
            Self::Unsigned8(value) => f64::from(value),
            Self::Signed16(value) => f64::from(value),
            Self::Unsigned16(value) => f64::from(value),
            Self::Signed32(value) => f64::from(value),
            Self::Unsigned32(value) => f64::from(value),
            Self::Signed64(value) => value as f64,
            Self::Unsigned64(value) => value as f64,
            Self::Float(bits) => f64::from(f32::from_bits(bits)),
            Self::Double(bits) => f64::from_bits(bits),
            Self::Q16_16(raw) => f64::from(raw) / Q16_16_UNIT,
            Self::Q32_32(raw) => raw as f64 / Q32_32_UNIT,
            Self::Character(_) | Self::FourCc(_) | Self::Guid(_) | Self::UtcDate(_) => {
                return None;
            }
        })
    }

    fn wire_len(&self) -> usize {
        self.gpmf_type().element_size().unwrap_or_default()
    }

    fn read(kind: GpmfType, reader: &mut Reader<'_>) -> Result<Option<Self>> {
        const WHAT: &str = "GPMF value";
        Ok(Some(match kind {
            GpmfType::Signed8 => Self::Signed8(reader.i8(WHAT)?),
            GpmfType::Unsigned8 => Self::Unsigned8(reader.u8(WHAT)?),
            GpmfType::Character => Self::Character(reader.u8(WHAT)?),
            GpmfType::Double => Self::Double(reader.u64(WHAT)?),
            GpmfType::Float => Self::Float(reader.u32(WHAT)?),
            GpmfType::FourCc => Self::FourCc(reader.fourcc(WHAT)?),
            GpmfType::Guid => Self::Guid(*reader.array::<GUID_LEN>(WHAT)?),
            GpmfType::Signed64 => Self::Signed64(reader.i64(WHAT)?),
            GpmfType::Unsigned64 => Self::Unsigned64(reader.u64(WHAT)?),
            GpmfType::Signed32 => Self::Signed32(reader.i32(WHAT)?),
            GpmfType::Unsigned32 => Self::Unsigned32(reader.u32(WHAT)?),
            GpmfType::Q16_16 => Self::Q16_16(reader.i32(WHAT)?),
            GpmfType::Q32_32 => Self::Q32_32(reader.i64(WHAT)?),
            GpmfType::Signed16 => Self::Signed16(reader.i16(WHAT)?),
            GpmfType::Unsigned16 => Self::Unsigned16(reader.u16(WHAT)?),
            GpmfType::UtcDate => Self::UtcDate(*reader.array::<UTC_DATE_LEN>(WHAT)?),
            GpmfType::Nested | GpmfType::Complex | GpmfType::Unknown(_) => return Ok(None),
        }))
    }

    fn write(&self, out: &mut Vec<u8>) {
        match self {
            Self::Signed8(value) => out.extend_from_slice(&value.to_be_bytes()),
            Self::Unsigned8(value) | Self::Character(value) => out.push(*value),
            Self::Double(bits) | Self::Unsigned64(bits) => {
                out.extend_from_slice(&bits.to_be_bytes());
            }
            Self::Float(bits) | Self::Unsigned32(bits) => {
                out.extend_from_slice(&bits.to_be_bytes());
            }
            Self::FourCc(value) => out.extend_from_slice(value),
            Self::Guid(value) => out.extend_from_slice(value),
            Self::Signed64(value) | Self::Q32_32(value) => {
                out.extend_from_slice(&value.to_be_bytes());
            }
            Self::Signed32(value) | Self::Q16_16(value) => {
                out.extend_from_slice(&value.to_be_bytes());
            }
            Self::Signed16(value) => out.extend_from_slice(&value.to_be_bytes()),
            Self::Unsigned16(value) => out.extend_from_slice(&value.to_be_bytes()),
            Self::UtcDate(value) => out.extend_from_slice(value),
        }
    }
}

impl core::fmt::Display for GpmfScalar {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Signed8(value) => write!(f, "{value}"),
            Self::Unsigned8(value) => write!(f, "{value}"),
            Self::Signed16(value) => write!(f, "{value}"),
            Self::Unsigned16(value) => write!(f, "{value}"),
            Self::Signed32(value) => write!(f, "{value}"),
            Self::Unsigned32(value) => write!(f, "{value}"),
            Self::Signed64(value) => write!(f, "{value}"),
            Self::Unsigned64(value) => write!(f, "{value}"),
            Self::Float(bits) => write!(f, "{}", f32::from_bits(*bits)),
            Self::Double(bits) => write!(f, "{}", f64::from_bits(*bits)),
            Self::Q16_16(raw) => write!(f, "{}", f64::from(*raw) / Q16_16_UNIT),
            Self::Q32_32(raw) => write!(f, "{}", *raw as f64 / Q32_32_UNIT),
            Self::Character(byte) => core::fmt::Write::write_char(f, char::from(*byte)),
            Self::FourCc(fourcc) => write!(f, "{}", GpmfKey::Other(*fourcc)),
            Self::UtcDate(text) => {
                for byte in text {
                    core::fmt::Write::write_char(f, char::from(*byte))?;
                }
                Ok(())
            }
            Self::Guid(guid) => {
                for byte in guid {
                    write!(f, "{byte:02x}")?;
                }
                Ok(())
            }
        }
    }
}

/// One field of a complex structure: a scalar type, repeated `count` times.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct GpmfStructureField {
    /// The scalar type of the field.
    pub element: GpmfType,
    /// How many consecutive values the field holds (`f[8]` is eight).
    pub count: u32,
}

/// The field layout a `TYPE` entry declares for the complex entries after it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct GpmfStructure {
    /// The fields, in wire order.
    pub fields: Vec<GpmfStructureField>,
}

impl GpmfStructure {
    /// Read a `TYPE` string: type characters, each optionally followed by a
    /// `[count]`, ending at the first NUL or the end. `None` when a field is
    /// not a fixed-width scalar or a count is not a positive number.
    #[must_use]
    pub fn parse(text: &[u8]) -> Option<Self> {
        let end = text
            .iter()
            .position(|byte| *byte == TYPE_STRING_END)
            .unwrap_or(text.len());
        let mut rest = text.get(..end)?;
        let mut fields = Vec::new();
        while let Some((&byte, tail)) = rest.split_first() {
            let element = GpmfType::from_byte(byte);
            element.element_size()?;
            rest = tail;
            let mut count = 1u32;
            if let Some((&ARRAY_OPEN, tail)) = rest.split_first() {
                let close = tail.iter().position(|byte| *byte == ARRAY_CLOSE)?;
                let digits = tail.get(..close)?;
                if digits.is_empty() {
                    return None;
                }
                count = 0;
                for digit in digits {
                    let value = char::from(*digit).to_digit(DECIMAL_BASE)?;
                    count = count.checked_mul(DECIMAL_BASE)?.checked_add(value)?;
                }
                if count == 0 {
                    return None;
                }
                rest = tail.get(close + 1..)?;
            }
            fields.push(GpmfStructureField { element, count });
        }
        if fields.is_empty() {
            return None;
        }
        Some(Self { fields })
    }

    /// The bytes one row occupies.
    #[must_use]
    pub fn row_len(&self) -> Option<usize> {
        self.fields.iter().try_fold(0usize, |total, field| {
            let width = field.element.element_size()?;
            total.checked_add(width.checked_mul(usize::try_from(field.count).ok()?)?)
        })
    }

    /// The values one row holds.
    #[must_use]
    pub fn row_values(&self) -> Option<usize> {
        self.fields.iter().try_fold(0usize, |total, field| {
            total.checked_add(usize::try_from(field.count).ok()?)
        })
    }

    fn accepts(&self, row: &[GpmfScalar]) -> bool {
        let mut values = row.iter();
        for field in &self.fields {
            for _ in 0..field.count {
                match values.next() {
                    Some(value) if value.gpmf_type() == field.element => {}
                    _ => return false,
                }
            }
        }
        values.next().is_none()
    }
}

/// The decoded payload of an entry.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum GpmfBody {
    /// A nested entry list and the bytes after its last well-formed entry.
    Nested {
        /// The entries, in wire order.
        entries: Vec<GpmfEntry>,
        /// Bytes of the payload after the entries, kept as read.
        trailing: Vec<u8>,
    },
    /// Scalar values of the entry's type, flat: `structure_size` bytes make
    /// one sample of several values for a multi-axis sensor.
    Values(Vec<GpmfScalar>),
    /// A complex structure resolved through the `TYPE` entry before it.
    Structured {
        /// The declared layout.
        structure: GpmfStructure,
        /// One row per repeat, each holding the layout's values in order.
        rows: Vec<Vec<GpmfScalar>>,
    },
    /// A payload this module does not decode: an unpublished type, a complex
    /// structure without a usable `TYPE`, a size that does not divide into
    /// whole values, or one past a limit. The bytes are the payload as read,
    /// without its filler.
    Opaque(Vec<u8>),
}

impl GpmfBody {
    /// A label for the kind of payload.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Nested { .. } => "nested",
            Self::Values(_) => "values",
            Self::Structured { .. } => "structured",
            Self::Opaque(_) => "opaque",
        }
    }
}

broadcast_core::impl_spec_display!(GpmfBody);

/// One entry: the header fields as read, the decoded payload and its filler.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct GpmfEntry {
    /// The key.
    pub key: GpmfKey,
    /// The type character.
    pub value_type: GpmfType,
    /// The structure size byte: bytes of one sample.
    pub structure_size: u8,
    /// The repeat count: how many samples.
    pub repeat: u16,
    /// The decoded payload.
    pub body: GpmfBody,
    /// The filler bytes after the payload, up to the 32-bit boundary. Any
    /// value is allowed on the wire; the zero ones a writer normally emits
    /// and the ones a camera was seen to leave are both kept.
    pub padding: Vec<u8>,
}

impl GpmfEntry {
    /// A nested entry list.
    pub fn nested(key: GpmfKey, entries: Vec<GpmfEntry>) -> Result<Self> {
        let payload: usize = entries.iter().map(Serialize::serialized_len).sum();
        let repeat = broadcast_core::len::fit_u16(payload, "GPMF nested length")?;
        Ok(Self {
            key,
            value_type: GpmfType::Nested,
            structure_size: 1,
            repeat,
            body: GpmfBody::Nested {
                entries,
                trailing: Vec::new(),
            },
            padding: alloc::vec![0; padded(payload) - payload],
        })
    }

    /// An entry of `values_per_sample` values of `value_type` per sample.
    pub fn samples(
        key: GpmfKey,
        value_type: GpmfType,
        values_per_sample: usize,
        values: Vec<GpmfScalar>,
    ) -> Result<Self> {
        let width = value_type.element_size().ok_or(Error::InvalidInput(
            "a GPMF scalar entry needs a scalar type",
        ))?;
        if values_per_sample == 0 || !values.len().is_multiple_of(values_per_sample) {
            return Err(Error::InvalidInput(
                "the GPMF values do not divide into whole samples",
            ));
        }
        if values.iter().any(|value| value.gpmf_type() != value_type) {
            return Err(Error::InvalidInput("a GPMF value does not match the type"));
        }
        let structure_size = broadcast_core::len::fit_u8(width * values_per_sample, "GPMF size")?;
        let repeat = broadcast_core::len::fit_u16(values.len() / values_per_sample, "GPMF repeat")?;
        let payload = values.len() * width;
        Ok(Self {
            key,
            value_type,
            structure_size,
            repeat,
            body: GpmfBody::Values(values),
            padding: alloc::vec![0; padded(payload) - payload],
        })
    }

    /// A character-string entry.
    pub fn text(key: GpmfKey, text: &str) -> Result<Self> {
        let values = text
            .chars()
            .map(|character| {
                u8::try_from(u32::from(character))
                    .map(GpmfScalar::Character)
                    .map_err(|_| Error::InvalidInput("GPMF text is one byte per character"))
            })
            .collect::<Result<Vec<_>>>()?;
        Self::samples(key, GpmfType::Character, 1, values)
    }

    /// The string a character entry holds, one character per byte, up to the
    /// first NUL.
    #[must_use]
    pub fn as_text(&self) -> Option<String> {
        let GpmfBody::Values(values) = &self.body else {
            return None;
        };
        let mut text = String::new();
        for value in values {
            let GpmfScalar::Character(byte) = value else {
                return None;
            };
            if *byte == TYPE_STRING_END {
                break;
            }
            text.push(char::from(*byte));
        }
        Some(text)
    }

    /// The nested entries, for a nested entry.
    #[must_use]
    pub fn children(&self) -> &[GpmfEntry] {
        match &self.body {
            GpmfBody::Nested { entries, .. } => entries,
            _ => &[],
        }
    }

    fn payload_len(&self) -> usize {
        match &self.body {
            GpmfBody::Nested { entries, trailing } => {
                entries.iter().map(Serialize::serialized_len).sum::<usize>() + trailing.len()
            }
            GpmfBody::Values(values) => values.iter().map(GpmfScalar::wire_len).sum(),
            GpmfBody::Structured { rows, .. } => rows
                .iter()
                .map(|row| row.iter().map(GpmfScalar::wire_len).sum::<usize>())
                .sum(),
            GpmfBody::Opaque(bytes) => bytes.len(),
        }
    }

    fn check(&self) -> Result<()> {
        if self.padding.len() >= ALIGNMENT {
            return Err(Error::InvalidInput("GPMF padding is under four bytes"));
        }
        let declared = usize::from(self.structure_size) * usize::from(self.repeat);
        if declared != self.payload_len() {
            return Err(Error::InvalidInput(
                "the GPMF size and repeat do not match the payload",
            ));
        }
        match &self.body {
            GpmfBody::Nested { .. } => {
                if self.value_type != GpmfType::Nested {
                    return Err(Error::InvalidInput("a nested body needs the nested type"));
                }
            }
            GpmfBody::Values(values) => {
                if values
                    .iter()
                    .any(|value| value.gpmf_type() != self.value_type)
                {
                    return Err(Error::InvalidInput("a GPMF value does not match the type"));
                }
            }
            GpmfBody::Structured { structure, rows } => {
                if self.value_type != GpmfType::Complex
                    || rows.iter().any(|row| !structure.accepts(row))
                {
                    return Err(Error::InvalidInput(
                        "a GPMF row does not match its declared structure",
                    ));
                }
            }
            GpmfBody::Opaque(_) => {}
        }
        Ok(())
    }
}

impl Serialize for GpmfEntry {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        HEADER_LEN + self.payload_len() + self.padding.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        self.check()?;
        let need = self.serialized_len();
        broadcast_core::len::need_out(buf, need, "GPMF entry")?;
        let mut out = Vec::with_capacity(need);
        self.write(&mut out)?;
        buf[..out.len()].copy_from_slice(&out);
        Ok(out.len())
    }
}

impl GpmfEntry {
    fn write(&self, out: &mut Vec<u8>) -> Result<()> {
        self.check()?;
        out.extend_from_slice(&self.key.fourcc());
        out.push(self.value_type.to_byte());
        out.push(self.structure_size);
        out.extend_from_slice(&self.repeat.to_be_bytes());
        match &self.body {
            GpmfBody::Nested { entries, trailing } => {
                for entry in entries {
                    entry.write(out)?;
                }
                out.extend_from_slice(trailing);
            }
            GpmfBody::Values(values) => values.iter().for_each(|value| value.write(out)),
            GpmfBody::Structured { rows, .. } => {
                rows.iter().flatten().for_each(|value| value.write(out))
            }
            GpmfBody::Opaque(bytes) => out.extend_from_slice(bytes),
        }
        out.extend_from_slice(&self.padding);
        Ok(())
    }
}

/// The hostile-input caps of a GPMF parse. The caller names every number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct GpmfLimits {
    /// Deepest nesting of entry lists.
    pub max_depth: u32,
    /// Most entries, over the whole stream.
    pub max_entries: usize,
    /// Most scalar values and structure rows' values, over the whole stream.
    pub max_values: usize,
}

impl GpmfLimits {
    pub(crate) fn from_limits(limits: &crate::limits::Limits, input_len: usize) -> Self {
        Self {
            max_depth: limits.max_depth,
            max_entries: input_len,
            max_values: input_len,
        }
    }
}

/// A GPMF stream: entries and the bytes after the last well-formed one.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Gpmf {
    /// The top-level entries, in wire order.
    pub entries: Vec<GpmfEntry>,
    /// Bytes after the last well-formed entry, kept as read.
    pub trailing: Vec<u8>,
}

#[derive(Clone, Copy)]
struct Head<'a> {
    key: GpmfKey,
    value_type: GpmfType,
    size: usize,
    payload: &'a [u8],
    at: usize,
}

struct Walk<'l> {
    limits: &'l GpmfLimits,
    entries: usize,
    values: usize,
    damage: Vec<Damage>,
}

impl Walk<'_> {
    fn report(
        &mut self,
        kind: DamageKind,
        severity: Severity,
        key: Option<GpmfKey>,
        at: usize,
        len: usize,
    ) {
        let mut damage = Damage::new(kind, severity, "GPMF entry")
            .with_byte_range(ByteRange::new(
                u64::try_from(at).unwrap_or(u64::MAX),
                u64::try_from(len).unwrap_or(u64::MAX),
            ))
            .with_recoverable_bytes(true);
        if let Some(key) = key {
            damage = damage.with_fourcc(key.fourcc());
        }
        self.damage.push(damage);
    }

    fn list(&mut self, bytes: &[u8], base: usize, depth: u32) -> (Vec<GpmfEntry>, usize) {
        let mut entries = Vec::new();
        let mut consumed = 0usize;
        let mut declared: Option<GpmfStructure> = None;
        let damage_before = self.damage.len();
        while let Some(rest) = bytes.get(consumed..) {
            if rest.len() < HEADER_LEN {
                break;
            }
            let Some(header) = rest.get(..HEADER_LEN) else {
                break;
            };
            let mut reader = Reader::new(header);
            let (Ok(fourcc), Ok(type_byte), Ok(size), Ok(repeat)) = (
                reader.fourcc("GPMF key"),
                reader.u8("GPMF type"),
                reader.u8("GPMF size"),
                reader.u16("GPMF repeat"),
            ) else {
                break;
            };
            if !fourcc.iter().copied().all(key_byte) {
                break;
            }
            let key = GpmfKey::from_fourcc(fourcc);
            if self.entries >= self.limits.max_entries {
                self.report(
                    DamageKind::LimitReached,
                    Severity::Degraded,
                    Some(key),
                    base + consumed,
                    rest.len(),
                );
                break;
            }
            let payload_len = usize::from(size) * usize::from(repeat);
            let Some(payload) = rest.get(HEADER_LEN..HEADER_LEN + payload_len) else {
                self.report(
                    DamageKind::InputTruncated,
                    Severity::Degraded,
                    Some(key),
                    base + consumed,
                    rest.len(),
                );
                break;
            };
            self.entries += 1;
            let padding_len =
                (padded(payload_len) - payload_len).min(rest.len() - HEADER_LEN - payload_len);
            let padding_start = HEADER_LEN + payload_len;
            let padding = rest
                .get(padding_start..padding_start + padding_len)
                .unwrap_or_default()
                .to_vec();
            let value_type = GpmfType::from_byte(type_byte);
            let payload_at = base + consumed + HEADER_LEN;
            let head = Head {
                key,
                value_type,
                size: usize::from(size),
                payload,
                at: payload_at,
            };
            let body = self.body(&head, depth, declared.as_ref());
            if key == TYPE_KEY {
                declared = match &body {
                    GpmfBody::Values(values) => {
                        let text: Vec<u8> = values
                            .iter()
                            .filter_map(|value| match value {
                                GpmfScalar::Character(byte) => Some(*byte),
                                _ => None,
                            })
                            .collect();
                        GpmfStructure::parse(&text)
                    }
                    _ => None,
                };
            }
            entries.push(GpmfEntry {
                key,
                value_type,
                structure_size: size,
                repeat,
                body,
                padding,
            });
            consumed += HEADER_LEN + payload_len + padding_len;
        }
        let tail = bytes.get(consumed..).unwrap_or_default();
        if self.damage.len() == damage_before && tail.iter().any(|byte| *byte != 0) {
            self.report(
                DamageKind::MetadataUninterpreted,
                Severity::Degraded,
                None,
                base + consumed,
                tail.len(),
            );
        }
        (entries, consumed)
    }

    fn body(&mut self, head: &Head<'_>, depth: u32, declared: Option<&GpmfStructure>) -> GpmfBody {
        let Head {
            key,
            value_type,
            size,
            payload,
            at,
        } = *head;
        let opaque = |walk: &mut Self, kind: DamageKind, severity: Severity| {
            walk.report(kind, severity, Some(key), at, payload.len());
            GpmfBody::Opaque(payload.to_vec())
        };
        match value_type {
            GpmfType::Nested => {
                if depth >= self.limits.max_depth {
                    return opaque(self, DamageKind::LimitReached, Severity::Degraded);
                }
                let (entries, consumed) = self.list(payload, at, depth + 1);
                let trailing = payload.get(consumed..).unwrap_or_default();
                GpmfBody::Nested {
                    entries,
                    trailing: trailing.to_vec(),
                }
            }
            GpmfType::Complex => {
                let Some(structure) = declared else {
                    return opaque(
                        self,
                        DamageKind::MetadataUninterpreted,
                        Severity::Informational,
                    );
                };
                let row_len = structure.row_len();
                let row_values = structure.row_values();
                let (Some(row_len), Some(row_values)) = (row_len, row_values) else {
                    return opaque(
                        self,
                        DamageKind::MetadataUninterpreted,
                        Severity::Informational,
                    );
                };
                if row_len != size || row_len == 0 {
                    return opaque(
                        self,
                        DamageKind::MetadataUninterpreted,
                        Severity::Informational,
                    );
                }
                let rows = payload.len() / row_len;
                if self.values.saturating_add(rows.saturating_mul(row_values))
                    > self.limits.max_values
                {
                    return opaque(self, DamageKind::LimitReached, Severity::Degraded);
                }
                let mut reader = Reader::new(payload);
                let mut decoded = Vec::with_capacity(rows);
                for _ in 0..rows {
                    let mut row = Vec::with_capacity(row_values);
                    for field in &structure.fields {
                        for _ in 0..field.count {
                            match GpmfScalar::read(field.element, &mut reader) {
                                Ok(Some(value)) => row.push(value),
                                _ => {
                                    return opaque(
                                        self,
                                        DamageKind::MetadataUninterpreted,
                                        Severity::Informational,
                                    );
                                }
                            }
                        }
                    }
                    decoded.push(row);
                }
                self.values += rows * row_values;
                GpmfBody::Structured {
                    structure: structure.clone(),
                    rows: decoded,
                }
            }
            scalar => {
                let Some(width) = scalar.element_size() else {
                    return opaque(
                        self,
                        DamageKind::MetadataUninterpreted,
                        Severity::Informational,
                    );
                };
                if !size.is_multiple_of(width) {
                    return opaque(
                        self,
                        DamageKind::MetadataUninterpreted,
                        Severity::Informational,
                    );
                }
                let count = payload.len() / width;
                if self.values.saturating_add(count) > self.limits.max_values {
                    return opaque(self, DamageKind::LimitReached, Severity::Degraded);
                }
                let mut reader = Reader::new(payload);
                let mut values = Vec::with_capacity(count);
                for _ in 0..count {
                    match GpmfScalar::read(scalar, &mut reader) {
                        Ok(Some(value)) => values.push(value),
                        _ => {
                            return opaque(
                                self,
                                DamageKind::MetadataUninterpreted,
                                Severity::Informational,
                            );
                        }
                    }
                }
                self.values += count;
                GpmfBody::Values(values)
            }
        }
    }
}

impl Gpmf {
    /// A stream of `entries` with no trailing bytes.
    #[must_use]
    pub fn new(entries: Vec<GpmfEntry>) -> Self {
        Self {
            entries,
            trailing: Vec::new(),
        }
    }

    /// Read a stream, best effort: a stream that stops being readable gives
    /// the entries before the fault, the unread bytes in [`Gpmf::trailing`]
    /// and a report for each fault. Spare room of zero bytes after the last
    /// entry is not a fault.
    #[must_use]
    pub fn parse_report(bytes: &[u8], limits: &GpmfLimits) -> (Self, Vec<Damage>) {
        let mut walk = Walk {
            limits,
            entries: 0,
            values: 0,
            damage: Vec::new(),
        };
        let (entries, consumed) = walk.list(bytes, 0, 0);
        let trailing = bytes.get(consumed..).unwrap_or_default();
        (
            Self {
                entries,
                trailing: trailing.to_vec(),
            },
            walk.damage,
        )
    }

    /// The top-level entries with `key`.
    pub fn entries_with_key(&self, key: GpmfKey) -> impl Iterator<Item = &GpmfEntry> {
        self.entries.iter().filter(move |entry| entry.key == key)
    }

    /// The first entry with `key`, at any depth, in wire order.
    #[must_use]
    pub fn find(&self, key: GpmfKey) -> Option<&GpmfEntry> {
        find_in(&self.entries, key)
    }
}

fn find_in(entries: &[GpmfEntry], key: GpmfKey) -> Option<&GpmfEntry> {
    for entry in entries {
        if entry.key == key {
            return Some(entry);
        }
        if let Some(found) = find_in(entry.children(), key) {
            return Some(found);
        }
    }
    None
}

impl<'a> ParseWith<'a> for Gpmf {
    type Limits = GpmfLimits;
    type Error = Error;

    fn parse_with(bytes: &'a [u8], limits: &GpmfLimits) -> Result<Self> {
        Ok(Self::parse_report(bytes, limits).0)
    }
}

impl Gpmf {
    pub(crate) fn parse_body_limited(bytes: &[u8], limits: &GpmfLimits) -> Self {
        Self::parse_report(bytes, limits).0
    }
}

impl Serialize for Gpmf {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        self.entries
            .iter()
            .map(Serialize::serialized_len)
            .sum::<usize>()
            + self.trailing.len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        broadcast_core::len::need_out(buf, need, "GPMF stream")?;
        let mut out = Vec::with_capacity(need);
        for entry in &self.entries {
            entry.write(&mut out)?;
        }
        out.extend_from_slice(&self.trailing);
        buf[..out.len()].copy_from_slice(&out);
        Ok(out.len())
    }
}

impl GpmfStructureField {
    /// A field of `count` consecutive values of `element`.
    #[must_use]
    pub const fn new(element: GpmfType, count: u32) -> Self {
        Self { element, count }
    }
}

impl GpmfStructure {
    /// A layout of `fields`, in wire order.
    #[must_use]
    pub fn new(fields: Vec<GpmfStructureField>) -> Self {
        Self { fields }
    }
}

impl GpmfEntry {
    /// An entry with no filler after its payload.
    #[must_use]
    pub fn new(
        key: GpmfKey,
        value_type: GpmfType,
        structure_size: u8,
        repeat: u16,
        body: GpmfBody,
    ) -> Self {
        Self {
            key,
            value_type,
            structure_size,
            repeat,
            body,
            padding: Vec::new(),
        }
    }
}

/// Embedded: 8 levels, deeper than a GoPro telemetry stream nests. Provisional until measured (#4834): a GPMF metadata read would exercise it.
const GPMF_MAX_DEPTH_EMBEDDED: u32 = 8;
/// Device: 16 levels.
const GPMF_MAX_DEPTH_DEVICE: u32 = 16;
/// Server: 16 levels.
const GPMF_MAX_DEPTH_SERVER: u32 = 16;
/// Headend: 16 levels.
const GPMF_MAX_DEPTH_HEADEND: u32 = 16;
/// Embedded: 4096 entries over one stream. Provisional until measured (#4834): a GPMF metadata read would exercise it.
const GPMF_MAX_ENTRIES_EMBEDDED: usize = 4096;
/// Device: 65 536 entries over one stream.
const GPMF_MAX_ENTRIES_DEVICE: usize = 65_536;
/// Server: 1 048 576 entries over one stream.
const GPMF_MAX_ENTRIES_SERVER: usize = 1 << 20;
/// Headend: 1 048 576 entries over one stream.
const GPMF_MAX_ENTRIES_HEADEND: usize = 1 << 20;
/// Embedded: 65 536 values over one stream. Provisional until measured (#4834): a GPMF metadata read would exercise it.
const GPMF_MAX_VALUES_EMBEDDED: usize = 65_536;
/// Device: 1 048 576 values over one stream.
const GPMF_MAX_VALUES_DEVICE: usize = 1 << 20;
/// Server: 4 194 304 values, an hour of high-rate sensor samples.
const GPMF_MAX_VALUES_SERVER: usize = 1 << 22;
/// Headend: 4 194 304 values over one stream.
const GPMF_MAX_VALUES_HEADEND: usize = 1 << 22;

impl GpmfLimits {
    /// The [`broadcast_core::Profile`] preset: every field is a documented constant of
    /// this module, replaceable through its `with_*` setter.
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            max_depth: profile.select(
                GPMF_MAX_DEPTH_EMBEDDED,
                GPMF_MAX_DEPTH_DEVICE,
                GPMF_MAX_DEPTH_SERVER,
                GPMF_MAX_DEPTH_HEADEND,
            ),
            max_entries: profile.select(
                GPMF_MAX_ENTRIES_EMBEDDED,
                GPMF_MAX_ENTRIES_DEVICE,
                GPMF_MAX_ENTRIES_SERVER,
                GPMF_MAX_ENTRIES_HEADEND,
            ),
            max_values: profile.select(
                GPMF_MAX_VALUES_EMBEDDED,
                GPMF_MAX_VALUES_DEVICE,
                GPMF_MAX_VALUES_SERVER,
                GPMF_MAX_VALUES_HEADEND,
            ),
        }
    }

    /// Replace [`Self::max_depth`].
    #[must_use]
    pub const fn with_max_depth(mut self, max_depth: u32) -> Self {
        self.max_depth = max_depth;
        self
    }

    /// Replace [`Self::max_entries`].
    #[must_use]
    pub const fn with_max_entries(mut self, max_entries: usize) -> Self {
        self.max_entries = max_entries;
        self
    }

    /// Replace [`Self::max_values`].
    #[must_use]
    pub const fn with_max_values(mut self, max_values: usize) -> Self {
        self.max_values = max_values;
        self
    }
}

#[cfg(test)]
mod gpmf_limits_presets {
    use super::*;
    use broadcast_core::Profile;

    #[test]
    fn every_field_is_its_named_constant() {
        {
            let limits = GpmfLimits::for_profile(Profile::Embedded);
            assert_eq!(limits.max_depth, GPMF_MAX_DEPTH_EMBEDDED, "max_depth");
            assert_eq!(limits.max_entries, GPMF_MAX_ENTRIES_EMBEDDED, "max_entries");
            assert_eq!(limits.max_values, GPMF_MAX_VALUES_EMBEDDED, "max_values");
        }
        {
            let limits = GpmfLimits::for_profile(Profile::Device);
            assert_eq!(limits.max_depth, GPMF_MAX_DEPTH_DEVICE, "max_depth");
            assert_eq!(limits.max_entries, GPMF_MAX_ENTRIES_DEVICE, "max_entries");
            assert_eq!(limits.max_values, GPMF_MAX_VALUES_DEVICE, "max_values");
        }
        {
            let limits = GpmfLimits::for_profile(Profile::Server);
            assert_eq!(limits.max_depth, GPMF_MAX_DEPTH_SERVER, "max_depth");
            assert_eq!(limits.max_entries, GPMF_MAX_ENTRIES_SERVER, "max_entries");
            assert_eq!(limits.max_values, GPMF_MAX_VALUES_SERVER, "max_values");
        }
        {
            let limits = GpmfLimits::for_profile(Profile::Headend);
            assert_eq!(limits.max_depth, GPMF_MAX_DEPTH_HEADEND, "max_depth");
            assert_eq!(limits.max_entries, GPMF_MAX_ENTRIES_HEADEND, "max_entries");
            assert_eq!(limits.max_values, GPMF_MAX_VALUES_HEADEND, "max_values");
        }
    }

    #[test]
    fn capacities_grow_with_the_profile() {
        let v = Profile::ALL.map(|p| GpmfLimits::for_profile(p).max_depth);
        assert!(v.windows(2).all(|w| w[0] <= w[1]), "max_depth: {v:?}");
        let v = Profile::ALL.map(|p| GpmfLimits::for_profile(p).max_entries);
        assert!(v.windows(2).all(|w| w[0] <= w[1]), "max_entries: {v:?}");
        let v = Profile::ALL.map(|p| GpmfLimits::for_profile(p).max_values);
        assert!(v.windows(2).all(|w| w[0] <= w[1]), "max_values: {v:?}");
    }

    #[test]
    fn each_setter_changes_only_its_field() {
        {
            let base = GpmfLimits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_depth(value);
            assert_eq!(changed.max_depth, value);
            assert_eq!(changed.max_entries, base.max_entries, "max_entries");
            assert_eq!(changed.max_values, base.max_values, "max_values");
        }
        {
            let base = GpmfLimits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_entries(value);
            assert_eq!(changed.max_entries, value);
            assert_eq!(changed.max_depth, base.max_depth, "max_depth");
            assert_eq!(changed.max_values, base.max_values, "max_values");
        }
        {
            let base = GpmfLimits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_values(value);
            assert_eq!(changed.max_values, value);
            assert_eq!(changed.max_depth, base.max_depth, "max_depth");
            assert_eq!(changed.max_entries, base.max_entries, "max_entries");
        }
    }
}
