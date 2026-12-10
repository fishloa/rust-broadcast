//! The `a=fmtp` media type parameters of ST 2110-20 (§7.2 to §7.6): parsed
//! from and written as the `;`-separated list that follows the payload type,
//! entries `<name>=<value>` or a bare `<name>` (§7.1).

use super::{Depth, MAX_DIMENSION, Sampling, Scan, VideoFormat, invalid};
use crate::error::Result;
use crate::payload::{FmtpParam, fmtp_entries};
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt::{self, Write};

const SAMPLING: &str = "sampling";
const DEPTH: &str = "depth";
const WIDTH: &str = "width";
const HEIGHT: &str = "height";
const EXACT_FRAME_RATE: &str = "exactframerate";
const COLORIMETRY: &str = "colorimetry";
const PM: &str = "PM";
const SSN: &str = "SSN";
const INTERLACE: &str = "interlace";
const SEGMENTED: &str = "segmented";
const TCS: &str = "TCS";
const RANGE: &str = "RANGE";
const MAXUDP: &str = "MAXUDP";
const PAR: &str = "PAR";
const KNOWN: [&str; 14] = [
    SAMPLING,
    DEPTH,
    WIDTH,
    HEIGHT,
    EXACT_FRAME_RATE,
    COLORIMETRY,
    PM,
    SSN,
    INTERLACE,
    SEGMENTED,
    TCS,
    RANGE,
    MAXUDP,
    PAR,
];
const SEPARATOR: &str = "; ";
const RATIO_SEPARATOR: char = '/';
const ASPECT_SEPARATOR: char = ':';

fn lookup<T: Copy>(all: &[T], name: impl Fn(&T) -> &'static str, token: &str) -> Option<T> {
    all.iter().copied().find(|v| name(v) == token)
}

/// `colorimetry` (§7.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Colorimetry {
    /// `BT601`.
    Bt601,
    /// `BT709`.
    Bt709,
    /// `BT2020`.
    Bt2020,
    /// `BT2100`.
    Bt2100,
    /// `ST2065-1` (ACES).
    St2065_1,
    /// `ST2065-3` (ADX).
    St2065_3,
    /// `UNSPECIFIED`.
    Unspecified,
    /// `XYZ`.
    Xyz,
    /// `ALPHA`: a key signal.
    Alpha,
}

impl Colorimetry {
    /// Every value, in §7.5 order.
    pub const ALL: [Self; 9] = [
        Self::Bt601,
        Self::Bt709,
        Self::Bt2020,
        Self::Bt2100,
        Self::St2065_1,
        Self::St2065_3,
        Self::Unspecified,
        Self::Xyz,
        Self::Alpha,
    ];

    /// The SDP token.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Bt601 => "BT601",
            Self::Bt709 => "BT709",
            Self::Bt2020 => "BT2020",
            Self::Bt2100 => "BT2100",
            Self::St2065_1 => "ST2065-1",
            Self::St2065_3 => "ST2065-3",
            Self::Unspecified => "UNSPECIFIED",
            Self::Xyz => "XYZ",
            Self::Alpha => "ALPHA",
        }
    }
}

broadcast_core::impl_spec_display!(Colorimetry);

/// `TCS`, the transfer characteristic system (§7.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Tcs {
    /// `SDR`.
    Sdr,
    /// `PQ`.
    Pq,
    /// `HLG`.
    Hlg,
    /// `LINEAR`.
    Linear,
    /// `BT2100LINPQ`.
    Bt2100LinPq,
    /// `BT2100LINHLG`.
    Bt2100LinHlg,
    /// `ST2065-1`.
    St2065_1,
    /// `ST428-1`.
    St428_1,
    /// `DENSITY`.
    Density,
    /// `ST2115LOGS3`.
    St2115LogS3,
    /// `UNSPECIFIED`.
    Unspecified,
}

impl Tcs {
    /// Every value, in §7.6 order.
    pub const ALL: [Self; 11] = [
        Self::Sdr,
        Self::Pq,
        Self::Hlg,
        Self::Linear,
        Self::Bt2100LinPq,
        Self::Bt2100LinHlg,
        Self::St2065_1,
        Self::St428_1,
        Self::Density,
        Self::St2115LogS3,
        Self::Unspecified,
    ];

    /// The SDP token.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Sdr => "SDR",
            Self::Pq => "PQ",
            Self::Hlg => "HLG",
            Self::Linear => "LINEAR",
            Self::Bt2100LinPq => "BT2100LINPQ",
            Self::Bt2100LinHlg => "BT2100LINHLG",
            Self::St2065_1 => "ST2065-1",
            Self::St428_1 => "ST428-1",
            Self::Density => "DENSITY",
            Self::St2115LogS3 => "ST2115LOGS3",
            Self::Unspecified => "UNSPECIFIED",
        }
    }
}

broadcast_core::impl_spec_display!(Tcs);

/// `RANGE`, the encoding range of the sample values (§7.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum SignalRange {
    /// `NARROW`, the value assumed when absent.
    Narrow,
    /// `FULLPROTECT` (not with BT.2100 colorimetry).
    FullProtect,
    /// `FULL`.
    Full,
}

impl SignalRange {
    /// Every value, in §7.3 order.
    pub const ALL: [Self; 3] = [Self::Narrow, Self::FullProtect, Self::Full];

    /// The SDP token.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Narrow => "NARROW",
            Self::FullProtect => "FULLPROTECT",
            Self::Full => "FULL",
        }
    }
}

broadcast_core::impl_spec_display!(SignalRange);

/// `PM`, the packing mode (§6.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum PackingMode {
    /// `2110GPM`, General Packing Mode.
    General,
    /// `2110BPM`, Block Packing Mode.
    Block,
}

impl PackingMode {
    /// Every value.
    pub const ALL: [Self; 2] = [Self::General, Self::Block];

    /// The SDP token.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::General => "2110GPM",
            Self::Block => "2110BPM",
        }
    }
}

broadcast_core::impl_spec_display!(PackingMode);

/// `SSN`, the SMPTE Standard Number a sender signals (§7.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Ssn {
    /// `ST2110-20:2017`.
    St2110_20_2017,
    /// `ST2110-20:2022`: signalled with `colorimetry=ALPHA` or
    /// `TCS=ST2115LOGS3`.
    St2110_20_2022,
}

impl Ssn {
    /// Every value.
    pub const ALL: [Self; 2] = [Self::St2110_20_2017, Self::St2110_20_2022];

    /// The SDP token.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::St2110_20_2017 => "ST2110-20:2017",
            Self::St2110_20_2022 => "ST2110-20:2022",
        }
    }
}

broadcast_core::impl_spec_display!(Ssn);

/// `exactframerate`: an integer, or a ratio of integers (§7.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct FrameRate {
    numerator: u32,
    denominator: u32,
}

impl FrameRate {
    /// A rate of `numerator / denominator` frames per second.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidValue`](crate::Error::InvalidValue) for a zero term.
    pub fn new(numerator: u32, denominator: u32) -> Result<Self> {
        if numerator == 0 || denominator == 0 {
            return Err(invalid("exactframerate", 0, "a zero term"));
        }
        Ok(Self {
            numerator,
            denominator,
        })
    }

    /// The numerator.
    #[must_use]
    pub const fn numerator(&self) -> u32 {
        self.numerator
    }

    /// The denominator, 1 for an integer rate.
    #[must_use]
    pub const fn denominator(&self) -> u32 {
        self.denominator
    }

    fn parse(value: &str) -> Result<Self> {
        match value.split_once(RATIO_SEPARATOR) {
            Some((n, d)) => Self::new(decimal(n, EXACT_FRAME_RATE)?, decimal(d, EXACT_FRAME_RATE)?),
            None => Self::new(decimal(value, EXACT_FRAME_RATE)?, 1),
        }
    }
}

impl fmt::Display for FrameRate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.denominator == 1 {
            write!(f, "{}", self.numerator)
        } else {
            write!(f, "{}{RATIO_SEPARATOR}{}", self.numerator, self.denominator)
        }
    }
}

/// `PAR`, the pixel aspect ratio `<width>:<height>` (§7.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct PixelAspectRatio {
    width: u32,
    height: u32,
}

impl PixelAspectRatio {
    /// A ratio.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidValue`](crate::Error::InvalidValue) for a zero term.
    pub fn new(width: u32, height: u32) -> Result<Self> {
        if width == 0 || height == 0 {
            return Err(invalid("PAR", 0, "a zero term"));
        }
        Ok(Self { width, height })
    }

    /// The width of a luminance sample.
    #[must_use]
    pub const fn width(&self) -> u32 {
        self.width
    }

    /// The height of a luminance sample.
    #[must_use]
    pub const fn height(&self) -> u32 {
        self.height
    }
}

impl fmt::Display for PixelAspectRatio {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{ASPECT_SEPARATOR}{}", self.width, self.height)
    }
}

fn decimal<T: core::str::FromStr>(value: &str, field: &'static str) -> Result<T> {
    if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid(field, 0, "not an unsigned decimal integer"));
    }
    value
        .parse()
        .map_err(|_| invalid(field, 0, "decimal integer out of range"))
}

fn token<T: Copy>(
    all: &[T],
    name: impl Fn(&T) -> &'static str,
    value: &str,
    field: &'static str,
) -> Result<T> {
    lookup(all, name, value).ok_or_else(|| invalid(field, 0, "not a value the standard defines"))
}

/// `width` or `height`: 1 to 32767 (§7.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Dimension(u16);

impl Dimension {
    /// A dimension.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidValue`](crate::Error::InvalidValue) outside `1..=32767`.
    pub fn new(value: u16) -> Result<Self> {
        if value == 0 || value > MAX_DIMENSION {
            return Err(invalid(
                "st2110_20_dimension",
                u64::from(value),
                "outside 1..=32767",
            ));
        }
        Ok(Self(value))
    }

    /// The value.
    #[must_use]
    pub const fn get(self) -> u16 {
        self.0
    }

    fn parse(value: &str, field: &'static str) -> Result<Self> {
        let n: u32 = decimal(value, field)?;
        u16::try_from(n)
            .ok()
            .and_then(|n| Self::new(n).ok())
            .ok_or_else(|| invalid(field, u64::from(n), "outside 1..=32767"))
    }
}

/// The Standard UDP Size Limit, in octets (SMPTE ST 2110-10:2022 §6.3,
/// `private/specs-verified/smpte/st2110/st2110-10-system-timing.md`).
pub const STANDARD_UDP_SIZE_LIMIT: u16 = 1460;

/// A rule of §7 (or of §6.3.3 on packing) that a parameter list breaks while
/// still describing a stream that can be read. These are conformance
/// findings, not parse failures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum FmtpFinding {
    /// `exactframerate` is not in lowest terms (§7.2: the numerically
    /// smallest numerator, an integer rate as a single number).
    FrameRateNotReduced,
    /// `SSN` is not `ST2110-20:2022` with `colorimetry=ALPHA` or
    /// `TCS=ST2115LOGS3`, or not `ST2110-20:2017` otherwise (§7.2).
    SsnMismatch,
    /// `sampling=KEY` without `colorimetry=ALPHA` (§7.4.1).
    KeyWithoutAlpha,
    /// `sampling=KEY` with a `TCS` (§7.4.1).
    KeyWithTcs,
    /// `RANGE=FULLPROTECT` with `colorimetry=BT2100` (§7.3).
    FullProtectWithBt2100,
    /// `MAXUDP` above the Standard UDP Size Limit with `PM=2110BPM`
    /// (§6.3.3).
    ExtendedUdpWithBlockPacking,
}

impl FmtpFinding {
    /// A short label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::FrameRateNotReduced => "exactframerate not reduced",
            Self::SsnMismatch => "SSN does not match the parameters",
            Self::KeyWithoutAlpha => "KEY without colorimetry ALPHA",
            Self::KeyWithTcs => "KEY with a TCS",
            Self::FullProtectWithBt2100 => "RANGE FULLPROTECT with BT2100",
            Self::ExtendedUdpWithBlockPacking => "extended UDP size with 2110BPM",
        }
    }
}

broadcast_core::impl_spec_display!(FmtpFinding);

const fn gcd(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a
}

/// The `a=fmtp` parameters of an ST 2110-20 stream.
///
/// `sampling`, `depth`, `width` and `height` are needed to read the stream
/// and a parse without them fails; the other §7.2 parameters a conformant
/// sender also signals are optional here so that a stream described by an
/// RFC 4175 sender can still be read ([`VideoFmtp::missing_required`] names
/// what is absent, [`VideoFmtp::conformance_findings`] what breaks a rule).
/// Every entry this standard does not define (the ST 2110-21 `TP`, `TROFF`
/// and `CMAX`, for one) is kept in order and rendered back.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct VideoFmtp {
    /// `sampling`.
    pub sampling: Sampling,
    /// `depth`.
    pub depth: Depth,
    /// `width`.
    pub width: Dimension,
    /// `height`.
    pub height: Dimension,
    /// `exactframerate`.
    pub exact_frame_rate: Option<FrameRate>,
    /// `colorimetry`.
    pub colorimetry: Option<Colorimetry>,
    /// `PM`.
    pub packing_mode: Option<PackingMode>,
    /// `SSN`.
    pub ssn: Option<Ssn>,
    /// `interlace` and `segmented` (§7.3): progressive when neither is
    /// present.
    pub scan: Scan,
    /// `TCS`; absent means `SDR` except for `KEY`.
    pub tcs: Option<Tcs>,
    /// `RANGE`; absent means `NARROW`.
    pub range: Option<SignalRange>,
    /// `MAXUDP` (§7.3), the largest UDP size the sender uses; absent means
    /// the Standard UDP Size Limit of ST 2110-10.
    pub signalled_udp_size: Option<u16>,
    /// `PAR`; absent means `1:1`.
    pub pixel_aspect_ratio: Option<PixelAspectRatio>,
    /// Every other entry, in the order read.
    pub other_parameters: Vec<FmtpParam>,
}

impl VideoFmtp {
    /// Parameters with the four geometry values, progressive, and nothing
    /// else.
    #[must_use]
    pub const fn new(
        sampling: Sampling,
        depth: Depth,
        width: Dimension,
        height: Dimension,
    ) -> Self {
        Self {
            sampling,
            depth,
            width,
            height,
            exact_frame_rate: None,
            colorimetry: None,
            packing_mode: None,
            ssn: None,
            scan: Scan::Progressive,
            tcs: None,
            range: None,
            signalled_udp_size: None,
            pixel_aspect_ratio: None,
            other_parameters: Vec::new(),
        }
    }

    /// The geometry the parameters describe.
    ///
    /// # Errors
    ///
    /// What [`VideoFormat::new`] refuses.
    pub fn format(&self) -> Result<VideoFormat> {
        VideoFormat::new(
            self.sampling,
            self.depth,
            self.width.get(),
            self.height.get(),
            self.scan,
        )
    }

    /// The §7.2 parameters a sender must signal that are absent.
    #[must_use]
    pub fn missing_required(&self) -> Vec<&'static str> {
        [
            (EXACT_FRAME_RATE, self.exact_frame_rate.is_none()),
            (COLORIMETRY, self.colorimetry.is_none()),
            (PM, self.packing_mode.is_none()),
            (SSN, self.ssn.is_none()),
        ]
        .into_iter()
        .filter_map(|(name, missing)| missing.then_some(name))
        .collect()
    }

    /// The rules of §7 (and §6.3.3) the parameters break, in
    /// [`FmtpFinding`] order.
    #[must_use]
    pub fn conformance_findings(&self) -> Vec<FmtpFinding> {
        let key = self.sampling == Sampling::Key;
        let alpha = self.colorimetry == Some(Colorimetry::Alpha);
        let needs_2022 = alpha || self.tcs == Some(Tcs::St2115LogS3);
        let expected_ssn = if needs_2022 {
            Ssn::St2110_20_2022
        } else {
            Ssn::St2110_20_2017
        };
        [
            (
                FmtpFinding::FrameRateNotReduced,
                self.exact_frame_rate
                    .is_some_and(|r| gcd(r.numerator, r.denominator) != 1),
            ),
            (
                FmtpFinding::SsnMismatch,
                self.ssn.is_some_and(|ssn| ssn != expected_ssn),
            ),
            (FmtpFinding::KeyWithoutAlpha, key && !alpha),
            (FmtpFinding::KeyWithTcs, key && self.tcs.is_some()),
            (
                FmtpFinding::FullProtectWithBt2100,
                self.range == Some(SignalRange::FullProtect)
                    && self.colorimetry == Some(Colorimetry::Bt2100),
            ),
            (
                FmtpFinding::ExtendedUdpWithBlockPacking,
                self.packing_mode == Some(PackingMode::Block)
                    && self
                        .signalled_udp_size
                        .is_some_and(|size| size > STANDARD_UDP_SIZE_LIMIT),
            ),
        ]
        .into_iter()
        .filter_map(|(finding, broken)| broken.then_some(finding))
        .collect()
    }

    /// Parse the parameter list of an `a=fmtp` line (the part after the
    /// payload type). Parameter names are matched as §7 spells them; any
    /// other entry is kept in [`other_parameters`](Self::other_parameters).
    ///
    /// # Errors
    ///
    /// [`Error::InvalidValue`](crate::Error::InvalidValue) for a missing
    /// `sampling`, `depth`, `width` or `height`, a value the standard does
    /// not define (a `width` or `height` outside 1 to 32767 among them), a
    /// parameter given twice, a value on `interlace` or `segmented`, or
    /// `segmented` without `interlace`.
    pub fn parse(params: &str) -> Result<Self> {
        let mut seen = [false; KNOWN.len()];
        let mut sampling = None;
        let mut depth = None;
        let mut width = None;
        let mut height = None;
        let (mut interlace, mut segmented) = (false, false);
        let mut out = Self::new(Sampling::Rgb, Depth::Bits8, Dimension(1), Dimension(1));
        for entry in fmtp_entries(params) {
            let param = FmtpParam::from_entry(entry);
            let Some(slot) = KNOWN.iter().position(|k| *k == param.name) else {
                out.other_parameters.push(param);
                continue;
            };
            if core::mem::replace(&mut seen[slot], true) {
                return Err(invalid(KNOWN[slot], 0, "parameter given more than once"));
            }
            let flag = matches!(KNOWN[slot], INTERLACE | SEGMENTED);
            let value = match (flag, param.value.as_deref()) {
                (true, None) => "",
                (true, Some(_)) => {
                    return Err(invalid(KNOWN[slot], 0, "a standalone name takes no value"));
                }
                (false, value) => value.unwrap_or_default(),
            };
            match KNOWN[slot] {
                SAMPLING => {
                    sampling = Some(
                        Sampling::from_name(value)
                            .ok_or_else(|| invalid(SAMPLING, 0, "not a §7.4.1 value"))?,
                    );
                }
                DEPTH => {
                    depth = Some(
                        Depth::from_name(value)
                            .ok_or_else(|| invalid(DEPTH, 0, "not a §7.4.2 value"))?,
                    );
                }
                WIDTH => width = Some(Dimension::parse(value, WIDTH)?),
                HEIGHT => height = Some(Dimension::parse(value, HEIGHT)?),
                EXACT_FRAME_RATE => out.exact_frame_rate = Some(FrameRate::parse(value)?),
                COLORIMETRY => {
                    out.colorimetry = Some(token(
                        &Colorimetry::ALL,
                        Colorimetry::name,
                        value,
                        COLORIMETRY,
                    )?);
                }
                PM => {
                    out.packing_mode = Some(token(&PackingMode::ALL, PackingMode::name, value, PM)?)
                }
                SSN => out.ssn = Some(token(&Ssn::ALL, Ssn::name, value, SSN)?),
                INTERLACE => interlace = true,
                SEGMENTED => segmented = true,
                TCS => out.tcs = Some(token(&Tcs::ALL, Tcs::name, value, TCS)?),
                RANGE => {
                    out.range = Some(token(&SignalRange::ALL, SignalRange::name, value, RANGE)?)
                }
                MAXUDP => out.signalled_udp_size = Some(decimal(value, MAXUDP)?),
                _ => {
                    let (w, h) = value
                        .split_once(ASPECT_SEPARATOR)
                        .ok_or_else(|| invalid(PAR, 0, "not <width>:<height>"))?;
                    out.pixel_aspect_ratio =
                        Some(PixelAspectRatio::new(decimal(w, PAR)?, decimal(h, PAR)?)?);
                }
            }
        }
        out.scan = match (interlace, segmented) {
            (false, false) => Scan::Progressive,
            (true, false) => Scan::Interlaced,
            (true, true) => Scan::Segmented,
            (false, true) => {
                return Err(invalid(
                    SEGMENTED,
                    0,
                    "segmented without interlace is forbidden",
                ));
            }
        };
        let missing = |name| invalid(name, 0, "required parameter absent");
        out.sampling = sampling.ok_or_else(|| missing(SAMPLING))?;
        out.depth = depth.ok_or_else(|| missing(DEPTH))?;
        out.width = width.ok_or_else(|| missing(WIDTH))?;
        out.height = height.ok_or_else(|| missing(HEIGHT))?;
        Ok(out)
    }

    /// The parameter list, entries joined by `"; "` (§7.1), in the order of
    /// the §7.7 example: `sampling`, `width`, `height`, `exactframerate`,
    /// `depth`, `interlace`, `segmented`, `TCS`, `colorimetry`, `PM`, `SSN`,
    /// then `RANGE`, `MAXUDP`, `PAR` and the other entries in order.
    #[must_use]
    pub fn to_param_string(&self) -> String {
        let mut entries: Vec<String> = Vec::new();
        let mut put = |name: &str, value: Option<&dyn fmt::Display>| {
            let mut entry = String::from(name);
            if let Some(value) = value {
                let _ = write!(entry, "={value}");
            }
            entries.push(entry);
        };
        put(SAMPLING, Some(&self.sampling));
        put(WIDTH, Some(&self.width.get()));
        put(HEIGHT, Some(&self.height.get()));
        if let Some(rate) = &self.exact_frame_rate {
            put(EXACT_FRAME_RATE, Some(rate));
        }
        put(DEPTH, Some(&self.depth));
        if self.scan != Scan::Progressive {
            put(INTERLACE, None);
        }
        if self.scan == Scan::Segmented {
            put(SEGMENTED, None);
        }
        if let Some(tcs) = &self.tcs {
            put(TCS, Some(tcs));
        }
        if let Some(c) = &self.colorimetry {
            put(COLORIMETRY, Some(c));
        }
        if let Some(pm) = &self.packing_mode {
            put(PM, Some(pm));
        }
        if let Some(ssn) = &self.ssn {
            put(SSN, Some(ssn));
        }
        if let Some(range) = &self.range {
            put(RANGE, Some(range));
        }
        if let Some(size) = &self.signalled_udp_size {
            put(MAXUDP, Some(size));
        }
        if let Some(par) = &self.pixel_aspect_ratio {
            put(PAR, Some(par));
        }
        for other in &self.other_parameters {
            entries.push(other.to_string());
        }
        entries.join(SEPARATOR)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;
    use alloc::vec;

    /// §7.7, the informative example, joined onto one line.
    const EXAMPLE: &str = "sampling=YCbCr-4:2:2; width=1280; height=720; exactframerate=60000/1001; depth=10; TCS=SDR; colorimetry=BT709; PM=2110GPM; SSN=ST2110-20:2017";

    #[test]
    fn the_7_7_example_parses_and_renders_back() {
        let f = VideoFmtp::parse(EXAMPLE).unwrap();
        assert_eq!(f.sampling, Sampling::YCbCr422);
        assert_eq!(f.depth, Depth::Bits10);
        assert_eq!((f.width.get(), f.height.get()), (1280, 720));
        let rate = f.exact_frame_rate.unwrap();
        assert_eq!((rate.numerator(), rate.denominator()), (60000, 1001));
        assert_eq!(f.tcs, Some(Tcs::Sdr));
        assert_eq!(f.colorimetry, Some(Colorimetry::Bt709));
        assert_eq!(f.packing_mode, Some(PackingMode::General));
        assert_eq!(f.ssn, Some(Ssn::St2110_20_2017));
        assert_eq!(f.scan, Scan::Progressive);
        assert!(f.conformance_findings().is_empty());
        assert!(f.missing_required().is_empty());
        assert_eq!(f.to_param_string(), EXAMPLE);
        assert_eq!(f.format().unwrap().row_octets(), 3200);
    }

    #[test]
    fn every_optional_parameter_round_trips() {
        let mut f = VideoFmtp::new(
            Sampling::Key,
            Depth::Float16,
            Dimension::new(1920).unwrap(),
            Dimension::new(1081).unwrap(),
        );
        f.exact_frame_rate = Some(FrameRate::new(25, 1).unwrap());
        f.scan = Scan::Segmented;
        f.other_parameters = vec![
            FmtpParam::new("TP", Some("2110TPN")),
            FmtpParam::new("x-flag", None),
        ];
        f.tcs = Some(Tcs::St2115LogS3);
        f.colorimetry = Some(Colorimetry::Alpha);
        f.packing_mode = Some(PackingMode::Block);
        f.ssn = Some(Ssn::St2110_20_2022);
        f.range = Some(SignalRange::FullProtect);
        f.signalled_udp_size = Some(8960);
        f.pixel_aspect_ratio = Some(PixelAspectRatio::new(12, 11).unwrap());
        let text = f.to_param_string();
        assert_eq!(
            text,
            "sampling=KEY; width=1920; height=1081; exactframerate=25; depth=16f; interlace; segmented; TCS=ST2115LOGS3; colorimetry=ALPHA; PM=2110BPM; SSN=ST2110-20:2022; RANGE=FULLPROTECT; MAXUDP=8960; PAR=12:11; TP=2110TPN; x-flag"
        );
        assert_eq!(VideoFmtp::parse(&text).unwrap(), f);
        assert_eq!(
            f.conformance_findings(),
            vec![
                FmtpFinding::KeyWithTcs,
                FmtpFinding::ExtendedUdpWithBlockPacking
            ]
        );
        for scan in [Scan::Progressive, Scan::Interlaced, Scan::Segmented] {
            f.scan = scan;
            assert_eq!(VideoFmtp::parse(&f.to_param_string()).unwrap().scan, scan);
        }
        let par = f.pixel_aspect_ratio.unwrap();
        assert_eq!((par.width(), par.height()), (12, 11));
    }

    #[test]
    fn every_token_parses_to_its_own_value() {
        for v in Colorimetry::ALL {
            assert_eq!(
                lookup(&Colorimetry::ALL, Colorimetry::name, &v.to_string()),
                Some(v)
            );
        }
        for v in Tcs::ALL {
            assert_eq!(lookup(&Tcs::ALL, Tcs::name, &v.to_string()), Some(v));
        }
        for v in SignalRange::ALL {
            assert_eq!(
                lookup(&SignalRange::ALL, SignalRange::name, &v.to_string()),
                Some(v)
            );
        }
        assert_eq!(PackingMode::Block.to_string(), "2110BPM");
        assert_eq!(Ssn::St2110_20_2022.to_string(), "ST2110-20:2022");
    }

    /// `ffmpeg`'s RFC 4175 sender writes only the four geometry values.
    #[test]
    fn an_rfc_4175_sdp_reads_and_names_what_it_lacks() {
        let f = VideoFmtp::parse("sampling=YCbCr-4:2:2; width=64; height=8; depth=8; interlace")
            .unwrap();
        assert_eq!(f.scan, Scan::Interlaced);
        assert_eq!(
            f.missing_required(),
            vec!["exactframerate", "colorimetry", "PM", "SSN"]
        );
    }

    #[test]
    fn malformed_parameters_are_refused() {
        for bad in [
            "width=1; height=1; depth=8",
            "sampling=RGB; height=1; depth=8",
            "sampling=RGB; width=1; depth=8",
            "sampling=RGB; width=1; height=1",
            "sampling=BGR; width=1; height=1; depth=8",
            "sampling=RGB; width=1; height=1; depth=9",
            "sampling=RGB; width=+1; height=1; depth=8",
            "sampling=RGB; width=70000; height=1; depth=8",
            "sampling=RGB; width=1; width=1; height=1; depth=8",
            "sampling=RGB; width=1; height=1; depth=8; segmented",
            "sampling=RGB; width=1; height=1; depth=8; exactframerate=0",
            "sampling=RGB; width=1; height=1; depth=8; exactframerate=30000/0",
            "sampling=RGB; width=1; height=1; depth=8; colorimetry=BT2021",
            "sampling=RGB; width=1; height=1; depth=8; PM=GPM",
            "sampling=RGB; width=1; height=1; depth=8; SSN=ST2110-20:2023",
            "sampling=RGB; width=1; height=1; depth=8; TCS=sdr",
            "sampling=RGB; width=1; height=1; depth=8; RANGE=WIDE",
            "sampling=RGB; width=1; height=1; depth=8; MAXUDP=x",
            "sampling=RGB; width=1; height=1; depth=8; PAR=12/11",
            "sampling=RGB; width=1; height=1; depth=8; PAR=0:1",
        ] {
            assert!(VideoFmtp::parse(bad).is_err(), "{bad}");
        }
        for bad in ["0", "32768", "65535"] {
            let text = alloc::format!("sampling=RGB; width={bad}; height=1; depth=8");
            assert!(VideoFmtp::parse(&text).is_err(), "width {bad}");
            let text = alloc::format!("sampling=RGB; width=1; height={bad}; depth=8");
            assert!(VideoFmtp::parse(&text).is_err(), "height {bad}");
        }
        let edge = VideoFmtp::parse("sampling=RGB; width=32767; height=32767; depth=8").unwrap();
        assert_eq!((edge.width.get(), edge.height.get()), (32767, 32767));
        assert!(Dimension::new(0).is_err() && Dimension::new(32_768).is_err());
        assert!(VideoFmtp::parse("sampling=RGB; width=1; height=1; depth=8; interlace=7").is_err());
        let skipped = VideoFmtp::parse("sampling=RGB;width=2;height=3;depth=8;foo=bar;").unwrap();
        assert_eq!((skipped.width.get(), skipped.height.get()), (2, 3));
        assert_eq!(
            skipped.other_parameters,
            vec![FmtpParam::new("foo", Some("bar"))]
        );
        assert!(PixelAspectRatio::new(1, 0).is_err());
        assert!(FrameRate::new(0, 1).is_err());
        assert_eq!(skipped.format().unwrap().width(), 2);
    }

    /// Review P8: a real 2110 SDP carries the ST 2110-21 parameters; they
    /// survive a round trip in place.
    #[test]
    fn st2110_21_parameters_survive_a_round_trip() {
        let text = "sampling=YCbCr-4:2:2; width=1920; height=1080; exactframerate=25; depth=10; colorimetry=BT709; PM=2110GPM; SSN=ST2110-20:2017; TP=2110TPN; TROFF=37";
        let f = VideoFmtp::parse(text).unwrap();
        assert_eq!(f.to_param_string(), text);
    }

    /// Review P11 and nit 11: §7 cross-parameter rules are reported.
    #[test]
    fn cross_parameter_rules_are_findings() {
        let base = "sampling=RGB; width=1; height=1; depth=8";
        let findings = |extra: &str| {
            VideoFmtp::parse(&alloc::format!("{base}; {extra}"))
                .unwrap()
                .conformance_findings()
        };
        assert_eq!(
            findings("exactframerate=50/2"),
            vec![FmtpFinding::FrameRateNotReduced]
        );
        assert!(findings("exactframerate=30000/1001").is_empty());
        assert_eq!(
            findings("colorimetry=ALPHA; SSN=ST2110-20:2017"),
            vec![FmtpFinding::SsnMismatch]
        );
        assert_eq!(
            findings("TCS=ST2115LOGS3; SSN=ST2110-20:2017"),
            vec![FmtpFinding::SsnMismatch]
        );
        assert_eq!(
            findings("SSN=ST2110-20:2022"),
            vec![FmtpFinding::SsnMismatch]
        );
        assert_eq!(
            findings("colorimetry=BT2100; RANGE=FULLPROTECT"),
            vec![FmtpFinding::FullProtectWithBt2100]
        );
        assert!(findings("PM=2110BPM; MAXUDP=1460").is_empty());
        assert_eq!(
            findings("PM=2110BPM; MAXUDP=1461"),
            vec![FmtpFinding::ExtendedUdpWithBlockPacking]
        );
        let key = VideoFmtp::parse("sampling=KEY; width=1; height=1; depth=8; colorimetry=BT709")
            .unwrap()
            .conformance_findings();
        assert_eq!(key, vec![FmtpFinding::KeyWithoutAlpha]);
        assert_eq!(FmtpFinding::KeyWithTcs.to_string(), "KEY with a TCS");
    }
}
