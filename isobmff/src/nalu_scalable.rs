//! The SVC, MVC and MVCD configuration, priority, view and sub-track boxes —
//! ISO/IEC 14496-15:2010 Annexes A, C and F, and the MPEG FileFormatConformance
//! machine-readable syntax for the boxes later editions added.
//!
//! - `svcC`, `mvcC`: the SVC and MVC decoder configuration records
//!   (2010 A.6.3.1.2, F.7.3.3). The two records are the AVC record with the
//!   reserved bits around `lengthSizeMinusOne` redefined; the first byte after
//!   the level carries `complete_representation` (and, for MVC,
//!   `explicit_au_track`). Published text
//!   (`private/specs-verified/mpeg/isobmff/iso-iec-14496-15-2010.md`) says the
//!   parameter-set count byte is one reserved bit and a seven-bit count; the
//!   SVC and MVC conformance files
//!   (`third_party/mpeg-ff-conformance`, `nalu/svc` and
//!   `nalu/mvc`) write three reserved bits and a five-bit count, as `avcC`
//!   does. We read the files' form and preserve the reserved bits.
//! - `svcP`, `mvcP`: the priority assignment URIs (A.6.3.1.2, F.7.3.3).
//! - `vwid`, `icam`, `ecam`: the view identifier and the intrinsic and
//!   extrinsic camera parameter boxes (F.7.3.1). The conformance syntax names
//!   the four texture/depth flags and `dependent_component_idc` that the 2010
//!   text calls reserved bits; the widths agree, so the named form is used.
//! - `seii`, `iroi`, `sdep`, `vipr`, `swtc` (2010 5.3.13.3, C.5, F.8): the SEI
//!   information, SVC region of interest, sample dependency, view priority and
//!   multiview group relation boxes.
//! - `sstl`, `mstv`, `stmg`, `stti`, `tstb`: the sub-track definition boxes,
//!   and `3dpr`, the MVD depth resolution box, from the conformance syntax in
//!   `third_party/mpeg-ff-conformance/data/standard_features/14496-15/boxes.json`
//!   (`MPEGGroup/FileFormatConformance`, Clear BSD).
//!
//! Sources: `private/specs-verified/mpeg/isobmff/iso-iec-14496-15-2010.md` and
//! the conformance syntax above. The `svcC` and `mvcC` layouts are checked
//! against the SVC and MVC conformance files
//! (`file_features/published/nalu/{svc,mvc}`). `mvdC` and `a3dC` stay untyped:
//! the `MVDDecoderConfigurationRecord` they hold is not defined in any held
//! document.
//!
//! Every reserved field is carried as read and any bytes after the syntax are
//! kept, so a rewritten box is byte-identical.

use alloc::string::String;
use alloc::vec::Vec;

use broadcast_core::bits::{BitReader, BitWriter};
use broadcast_core::len::{fit_u8, fit_u16, fit_u32, need_out};
use broadcast_core::wire::Reader;
use broadcast_core::{Parse, Serialize};

use crate::box_support::{check_entry_count, full_box_body, put};
use crate::box_types::{
    BOX_HEADER_MIN_SIZE, BOX_TYPE_SIZE, FULLBOX_EXTRA_SIZE, box_len, parse_box, write_box_header,
    write_full_box_header,
};
use crate::error::{Error, Result};
use crate::framed::{Framed, HeaderForm};
use crate::nalu_substream::MultiviewRelationAttributeBox;

/// `svcC`.
pub const SVCC: [u8; BOX_TYPE_SIZE] = *b"svcC";
/// `mvcC`.
pub const MVCC: [u8; BOX_TYPE_SIZE] = *b"mvcC";
/// `svcP`.
pub const SVCP: [u8; BOX_TYPE_SIZE] = *b"svcP";
/// `mvcP`.
pub const MVCP: [u8; BOX_TYPE_SIZE] = *b"mvcP";
/// `vwid`.
pub const VWID: [u8; BOX_TYPE_SIZE] = *b"vwid";
/// `icam`.
pub const ICAM: [u8; BOX_TYPE_SIZE] = *b"icam";
/// `ecam`.
pub const ECAM: [u8; BOX_TYPE_SIZE] = *b"ecam";
/// `seii`.
pub const SEII: [u8; BOX_TYPE_SIZE] = *b"seii";
/// `iroi`.
pub const IROI: [u8; BOX_TYPE_SIZE] = *b"iroi";
/// `sdep`.
pub const SDEP: [u8; BOX_TYPE_SIZE] = *b"sdep";
/// `vipr`.
pub const VIPR: [u8; BOX_TYPE_SIZE] = *b"vipr";
/// `swtc`.
pub const SWTC: [u8; BOX_TYPE_SIZE] = *b"swtc";
/// `sstl`.
pub const SSTL: [u8; BOX_TYPE_SIZE] = *b"sstl";
/// `mstv`.
pub const MSTV: [u8; BOX_TYPE_SIZE] = *b"mstv";
/// `stmg`.
pub const STMG: [u8; BOX_TYPE_SIZE] = *b"stmg";
/// `stti`.
pub const STTI: [u8; BOX_TYPE_SIZE] = *b"stti";
/// `tstb`.
pub const TSTB: [u8; BOX_TYPE_SIZE] = *b"tstb";
/// `3dpr`.
pub const DPR3: [u8; BOX_TYPE_SIZE] = *b"3dpr";

const U8_LEN: usize = 1;
const U16_LEN: usize = core::mem::size_of::<u16>();
const U32_LEN: usize = core::mem::size_of::<u32>();
const I64_LEN: usize = core::mem::size_of::<i64>();

/// The `complete_representation` flag: the top bit of the flag byte.
const COMPLETE_REPRESENTATION: u8 = 0x80;
/// MVC's `explicit_au_track` flag.
const EXPLICIT_AU_TRACK: u8 = 0x40;
const LENGTH_SIZE_MASK: u8 = 0x03;
const SVC_RESERVED_MASK: u8 = 0x7C;
const MVC_RESERVED_MASK: u8 = 0x3C;
const ALL_RESERVED: u8 = 0xFF;
const SPS_COUNT_MASK: u8 = 0x1F;
const SPS_RESERVED_MASK: u8 = 0xE0;
/// A configuration record's four fixed bytes plus its flag byte.
const RECORD_FIXED_LEN: usize = 4 + U8_LEN;

/// A 10-bit view identifier and its 6 reserved bits.
const VIEW_ID_BITS: u32 = 10;
const VIEW_RESERVED_BITS: u32 = 6;
const TEMPORAL_ID_BITS: u32 = 3;
const FLAG_BITS: u32 = 1;
const BASE_VIEW_TYPE_BITS: u32 = 2;
const DEPENDENT_COMPONENT_BITS: u32 = 2;
const REF_RESERVED_BITS: u32 = 4;
const MVC_TEMPORAL_BITS: u32 = 4;
const MVC_VIEW_RESERVED_BITS: u32 = 2;
const VWID_HEAD_RESERVED_BITS: u32 = 2;
const VWID_VIEW_LEN: usize = U16_LEN * 3;
const REF_VIEW_LEN: usize = U16_LEN;

const IROI_TYPE_BITS: u32 = 2;
const IROI_RESERVED_BITS: u32 = 6;
const IROI_GRID: u8 = 0;
const IROI_LIST: u8 = 1;
const IROI_NUM_BYTES: usize = 3;
const IROI_ENTRY_LEN: usize = U32_LEN + U8_LEN + U8_LEN;

const PRIORITY_ID_BITS: u32 = 6;
const DEPENDENCY_ID_BITS: u32 = 3;
const QUALITY_ID_BITS: u32 = 4;
const RANGE_BITS: u32 = 2;
const SSTL_ENTRY_LEN: usize = U16_LEN + U8_LEN;

const GRID_RESERVED_BITS: u32 = 6;
const DEPTH_SHIFT_BITS: u32 = 4;
const DPR3_FIXED_LEN: usize = U16_LEN * 2;
const DPR3_EXTENSION_FIXED_LEN: usize = U16_LEN * 2 + U8_LEN + U16_LEN;
const GRID_POSITION_LEN: usize = U16_LEN * 3;

/// The two-element groups of the camera and depth syntax.
const CAMERA_PAIR: usize = 2;
/// `icam`'s three precision fields.
const ICAM_PRECISIONS: usize = 3;
/// The four ids and four ranges of an `sstl` item.
const ID_QUAD: usize = 4;
/// `seii`'s two counts.
const SEII_COUNTS_LEN: usize = U16_LEN * 2;
/// An `iroi` grid's width and height.
const IROI_GRID_LEN: usize = U8_LEN * 2;
const CAMERA_PARAMETER_LEN: usize = U8_LEN + I64_LEN;
const ICAM_PRECISION_LEN: usize = U32_LEN * 3;
const ICAM_PARAMETERS: usize = 5;
const ICAM_BODY_LEN: usize = U16_LEN + ICAM_PRECISION_LEN + ICAM_PARAMETERS * CAMERA_PARAMETER_LEN;
const ECAM_MATRIX_SIDE: usize = 3;
const ECAM_HEAD_LEN: usize = U16_LEN + U8_LEN * 2;
const ECAM_BODY_LEN: usize =
    ECAM_HEAD_LEN + ECAM_MATRIX_SIDE * (ECAM_MATRIX_SIDE + 1) * CAMERA_PARAMETER_LEN;

fn invalid(what: &'static str) -> impl FnOnce(broadcast_core::bits::BitError) -> Error {
    move |_| Error::InvalidInput(what)
}

pub(crate) fn read_fields<const N: usize>(
    bytes: &[u8],
    widths: [u32; N],
    what: &'static str,
) -> Result<[u64; N]> {
    let mut reader = BitReader::new(bytes);
    let mut out = [0u64; N];
    for (slot, width) in out.iter_mut().zip(widths) {
        *slot = reader.read_bits(width, what).map_err(invalid(what))?;
    }
    Ok(out)
}

pub(crate) fn write_fields(
    buf: &mut [u8],
    fields: &[(u64, u32)],
    what: &'static str,
) -> Result<()> {
    let mut writer = BitWriter::new(buf);
    for (value, width) in fields {
        writer
            .write_bits(*value, *width, what)
            .map_err(invalid(what))?;
    }
    Ok(())
}

pub(crate) fn narrow8(value: u64) -> Result<u8> {
    u8::try_from(value).map_err(|_| Error::InvalidInput("bit field"))
}

pub(crate) fn narrow16(value: u64) -> Result<u16> {
    u16::try_from(value).map_err(|_| Error::InvalidInput("bit field"))
}

fn plain_body<'a>(
    bytes: &'a [u8],
    fourcc: &[u8; BOX_TYPE_SIZE],
    what: &'static str,
) -> Result<&'a [u8]> {
    let item = parse_box(bytes)?.0;
    if item.four_cc() != *fourcc || item.to_end() {
        return Err(Error::UnexpectedBox { expected: what });
    }
    Ok(item.body)
}

// ---------------------------------------------------------------------------
// svcC / mvcC
// ---------------------------------------------------------------------------

/// Which configuration record a [`ScalableConfigurationBox`] holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum ScalableConfigKind {
    /// `svcC`, the SVC decoder configuration record.
    Svc,
    /// `mvcC`, the MVC decoder configuration record.
    Mvc,
}

impl ScalableConfigKind {
    /// The box type.
    #[must_use]
    pub const fn fourcc(self) -> [u8; BOX_TYPE_SIZE] {
        match self {
            Self::Svc => SVCC,
            Self::Mvc => MVCC,
        }
    }

    /// The spec label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Svc => "svcC",
            Self::Mvc => "mvcC",
        }
    }
}

broadcast_core::impl_spec_display!(ScalableConfigKind);

/// The profile triple of a configuration record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ScalableProfile {
    /// `AVCProfileIndication`.
    pub profile_indication: u8,
    /// `profile_compatibility`.
    pub profile_compatibility: u8,
    /// `AVCLevelIndication`.
    pub level_indication: u8,
}

impl ScalableProfile {
    /// The three bytes.
    #[must_use]
    pub const fn new(
        profile_indication: u8,
        profile_compatibility: u8,
        level_indication: u8,
    ) -> Self {
        Self {
            profile_indication,
            profile_compatibility,
            level_indication,
        }
    }
}

/// `svcC` or `mvcC`: an SVC or MVC decoder configuration record (2010
/// A.6.3.1.2, F.7.3.3).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ScalableConfigurationBox {
    kind: ScalableConfigKind,
    configuration_version: u8,
    profile_indication: u8,
    profile_compatibility: u8,
    level_indication: u8,
    flags: u8,
    sps_reserved: u8,
    sequence_parameter_sets: Vec<Vec<u8>>,
    picture_parameter_sets: Vec<Vec<u8>>,
    trailing: Vec<u8>,
}

impl ScalableConfigurationBox {
    /// Build a version-1 record with all reserved bits set, as encoders write
    /// them.
    ///
    /// # Errors
    /// More than 31 sequence parameter sets, or 255 picture parameter sets.
    pub fn new(
        kind: ScalableConfigKind,
        profile: ScalableProfile,
        complete_representation: bool,
        length_size_minus_one: u8,
        sequence_parameter_sets: Vec<Vec<u8>>,
        picture_parameter_sets: Vec<Vec<u8>>,
    ) -> Result<Self> {
        if sequence_parameter_sets.len() > usize::from(SPS_COUNT_MASK) {
            return Err(Error::InvalidInput("record SPS count"));
        }
        fit_u8(picture_parameter_sets.len(), "numOfPictureParameterSets")?;
        let mut flags = ALL_RESERVED & !COMPLETE_REPRESENTATION & !LENGTH_SIZE_MASK;
        if complete_representation {
            flags |= COMPLETE_REPRESENTATION;
        }
        flags |= length_size_minus_one & LENGTH_SIZE_MASK;
        Ok(Self {
            kind,
            configuration_version: 1,
            profile_indication: profile.profile_indication,
            profile_compatibility: profile.profile_compatibility,
            level_indication: profile.level_indication,
            flags,
            sps_reserved: SPS_RESERVED_MASK,
            sequence_parameter_sets,
            picture_parameter_sets,
            trailing: Vec::new(),
        })
    }

    /// Whether this is the SVC or the MVC record.
    #[must_use]
    pub const fn kind(&self) -> ScalableConfigKind {
        self.kind
    }

    /// `configurationVersion`.
    #[must_use]
    pub const fn configuration_version(&self) -> u8 {
        self.configuration_version
    }

    /// `AVCProfileIndication`.
    #[must_use]
    pub const fn profile_indication(&self) -> u8 {
        self.profile_indication
    }

    /// `profile_compatibility`.
    #[must_use]
    pub const fn profile_compatibility(&self) -> u8 {
        self.profile_compatibility
    }

    /// `AVCLevelIndication`.
    #[must_use]
    pub const fn level_indication(&self) -> u8 {
        self.level_indication
    }

    /// `complete_representation`.
    #[must_use]
    pub const fn complete_representation(&self) -> bool {
        self.flags & COMPLETE_REPRESENTATION != 0
    }

    /// `explicit_au_track`; only an MVC record carries it.
    #[must_use]
    pub const fn explicit_au_track(&self) -> Option<bool> {
        match self.kind {
            ScalableConfigKind::Mvc => Some(self.flags & EXPLICIT_AU_TRACK != 0),
            ScalableConfigKind::Svc => None,
        }
    }

    /// `lengthSizeMinusOne`.
    #[must_use]
    pub const fn length_size_minus_one(&self) -> u8 {
        self.flags & LENGTH_SIZE_MASK
    }

    /// The reserved bits of the flag byte, as read.
    #[must_use]
    pub const fn flag_reserved(&self) -> u8 {
        match self.kind {
            ScalableConfigKind::Svc => self.flags & SVC_RESERVED_MASK,
            ScalableConfigKind::Mvc => self.flags & MVC_RESERVED_MASK,
        }
    }

    /// The three reserved bits above the sequence parameter set count, as read.
    #[must_use]
    pub const fn sps_reserved(&self) -> u8 {
        self.sps_reserved
    }

    /// The sequence parameter set NAL units, in order.
    #[must_use]
    pub fn sequence_parameter_sets(&self) -> &[Vec<u8>] {
        &self.sequence_parameter_sets
    }

    /// The picture parameter set NAL units, in order.
    #[must_use]
    pub fn picture_parameter_sets(&self) -> &[Vec<u8>] {
        &self.picture_parameter_sets
    }

    /// Bytes after the record, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    pub(crate) fn parse_typed(kind: ScalableConfigKind, body: &[u8]) -> Result<Self> {
        let what = kind.name();
        let mut c = Reader::new(body);
        let [
            configuration_version,
            profile_indication,
            profile_compatibility,
            level_indication,
            flags,
        ] = *c.array::<RECORD_FIXED_LEN>(what)?;
        let sps_byte = c.u8(what)?;
        let count = usize::from(sps_byte & SPS_COUNT_MASK);
        let sequence_parameter_sets = read_nal_units(&mut c, count, what)?;
        let pps_count = usize::from(c.u8(what)?);
        let picture_parameter_sets = read_nal_units(&mut c, pps_count, what)?;
        Ok(Self {
            kind,
            configuration_version,
            profile_indication,
            profile_compatibility,
            level_indication,
            flags,
            sps_reserved: sps_byte & SPS_RESERVED_MASK,
            sequence_parameter_sets,
            picture_parameter_sets,
            trailing: c.rest().to_vec(),
        })
    }

    fn body_len(&self) -> usize {
        RECORD_FIXED_LEN
            + U8_LEN
            + nal_units_len(&self.sequence_parameter_sets)
            + U8_LEN
            + nal_units_len(&self.picture_parameter_sets)
            + self.trailing.len()
    }
}

fn read_nal_units(c: &mut Reader<'_>, count: usize, what: &'static str) -> Result<Vec<Vec<u8>>> {
    check_entry_count(c.remaining(), U16_LEN, count, what)?;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let len = usize::from(c.u16(what)?);
        out.push(c.bytes(len, what)?.to_vec());
    }
    Ok(out)
}

fn nal_units_len(units: &[Vec<u8>]) -> usize {
    units.iter().map(|u| U16_LEN + u.len()).sum()
}

fn write_nal_units(buf: &mut [u8], cursor: &mut usize, units: &[Vec<u8>]) -> Result<()> {
    for unit in units {
        put(
            buf,
            cursor,
            &fit_u16(unit.len(), "parameter set length")?.to_be_bytes(),
        );
        put(buf, cursor, unit);
    }
    Ok(())
}

impl<'a> Parse<'a> for ScalableConfigurationBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let item = parse_box(bytes)?.0;
        let kind = match &item.four_cc() {
            b"svcC" => ScalableConfigKind::Svc,
            b"mvcC" => ScalableConfigKind::Mvc,
            _ => {
                return Err(Error::UnexpectedBox {
                    expected: "svcC or mvcC",
                });
            }
        };
        Self::parse_typed(kind, item.body)
    }
}

impl Serialize for ScalableConfigurationBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.body_len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "ScalableConfigurationBox")?;
        let mut cursor = write_box_header(buf, &self.kind.fourcc(), need)?;
        put(
            buf,
            &mut cursor,
            &[
                self.configuration_version,
                self.profile_indication,
                self.profile_compatibility,
                self.level_indication,
                self.flags,
            ],
        );
        let sps_count = u8::try_from(self.sequence_parameter_sets.len())
            .ok()
            .filter(|n| *n <= SPS_COUNT_MASK)
            .ok_or(Error::InvalidInput("record SPS count"))?;
        put(buf, &mut cursor, &[self.sps_reserved | sps_count]);
        write_nal_units(buf, &mut cursor, &self.sequence_parameter_sets)?;
        put(
            buf,
            &mut cursor,
            &[fit_u8(
                self.picture_parameter_sets.len(),
                "numOfPictureParameterSets",
            )?],
        );
        write_nal_units(buf, &mut cursor, &self.picture_parameter_sets)?;
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// svcP / mvcP
// ---------------------------------------------------------------------------

/// Which priority assignment a [`PriorityAssignmentBox`] states.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum PriorityAssignmentKind {
    /// `svcP`, the SVC priority assignment.
    Svc,
    /// `mvcP`, the MVC view priority assignment.
    Mvc,
}

impl PriorityAssignmentKind {
    /// The box type.
    #[must_use]
    pub const fn fourcc(self) -> [u8; BOX_TYPE_SIZE] {
        match self {
            Self::Svc => SVCP,
            Self::Mvc => MVCP,
        }
    }

    /// The spec label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Svc => "svcP",
            Self::Mvc => "mvcP",
        }
    }
}

broadcast_core::impl_spec_display!(PriorityAssignmentKind);

/// `svcP` or `mvcP`: the URIs naming the priority assignment methods.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct PriorityAssignmentBox {
    kind: PriorityAssignmentKind,
    uris: Vec<String>,
    trailing: Vec<u8>,
}

impl PriorityAssignmentBox {
    /// Build the box.
    ///
    /// # Errors
    /// More than 255 URIs.
    pub fn new(kind: PriorityAssignmentKind, uris: Vec<String>) -> Result<Self> {
        fit_u8(uris.len(), "method_count")?;
        Ok(Self {
            kind,
            uris,
            trailing: Vec::new(),
        })
    }

    /// Whether this is `svcP` or `mvcP`.
    #[must_use]
    pub const fn kind(&self) -> PriorityAssignmentKind {
        self.kind
    }

    /// `PriorityAssignmentURI`, one per method.
    #[must_use]
    pub fn uris(&self) -> &[String] {
        &self.uris
    }

    /// Bytes after the last URI, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    pub(crate) fn parse_typed(kind: PriorityAssignmentKind, body: &[u8]) -> Result<Self> {
        let what = kind.name();
        let mut c = Reader::new(body);
        let count = usize::from(c.u8(what)?);
        check_entry_count(c.remaining(), U8_LEN, count, what)?;
        let mut uris = Vec::with_capacity(count);
        for _ in 0..count {
            let rest = c.rest();
            let end = rest
                .iter()
                .position(|b| *b == 0)
                .ok_or(Error::InvalidInput(what))?;
            let uri = core::str::from_utf8(&rest[..end]).map_err(|_| Error::InvalidInput(what))?;
            uris.push(String::from(uri));
            c = Reader::at(body, body.len() - rest.len() + end + U8_LEN);
        }
        Ok(Self {
            kind,
            uris,
            trailing: c.rest().to_vec(),
        })
    }

    fn body_len(&self) -> usize {
        U8_LEN + self.uris.iter().map(|u| u.len() + U8_LEN).sum::<usize>() + self.trailing.len()
    }
}

impl<'a> Parse<'a> for PriorityAssignmentBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let item = parse_box(bytes)?.0;
        let kind = match &item.four_cc() {
            b"svcP" => PriorityAssignmentKind::Svc,
            b"mvcP" => PriorityAssignmentKind::Mvc,
            _ => {
                return Err(Error::UnexpectedBox {
                    expected: "svcP or mvcP",
                });
            }
        };
        Self::parse_typed(kind, item.body)
    }
}

impl Serialize for PriorityAssignmentBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.body_len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "PriorityAssignmentBox")?;
        let mut cursor = write_box_header(buf, &self.kind.fourcc(), need)?;
        put(
            buf,
            &mut cursor,
            &[fit_u8(self.uris.len(), "method_count")?],
        );
        for uri in &self.uris {
            put(buf, &mut cursor, uri.as_bytes());
            put(buf, &mut cursor, &[0]);
        }
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// vwid
// ---------------------------------------------------------------------------

/// One view a `vwid` box lists that another view is needed to decode.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ReferencedView {
    /// The four reserved bits, as read.
    pub reserved: u8,
    /// `dependent_component_idc`.
    pub dependent_component_idc: u8,
    /// `ref_view_id`.
    pub ref_view_id: u16,
}

impl ReferencedView {
    /// A reference with zero reserved bits.
    #[must_use]
    pub const fn new(dependent_component_idc: u8, ref_view_id: u16) -> Self {
        Self {
            reserved: 0,
            dependent_component_idc,
            ref_view_id,
        }
    }
}

/// One view of a `vwid` box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ViewEntry {
    /// The six reserved bits before `view_id`, as read.
    pub reserved1: u8,
    /// `view_id`.
    pub view_id: u16,
    /// The six reserved bits before `view_order_index`, as read.
    pub reserved2: u8,
    /// `view_order_index`.
    pub view_order_index: u16,
    /// `texture_in_stream`.
    pub texture_in_stream: bool,
    /// `texture_in_track`.
    pub texture_in_track: bool,
    /// `depth_in_stream`.
    pub depth_in_stream: bool,
    /// `depth_in_track`.
    pub depth_in_track: bool,
    /// `base_view_type`.
    pub base_view_type: u8,
    /// The views this one depends on.
    pub reference_views: Vec<ReferencedView>,
}

impl ViewEntry {
    /// A view with zero reserved bits.
    #[must_use]
    pub fn new(view_id: u16, view_order_index: u16, reference_views: Vec<ReferencedView>) -> Self {
        Self {
            reserved1: 0,
            view_id,
            reserved2: 0,
            view_order_index,
            texture_in_stream: false,
            texture_in_track: false,
            depth_in_stream: false,
            depth_in_track: false,
            base_view_type: 0,
            reference_views,
        }
    }
}

/// `vwid`, the view identifier box (F.7.3.1.3).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ViewIdentifierBox {
    version: u8,
    flags: u32,
    head_reserved: u8,
    min_temporal_id: u8,
    max_temporal_id: u8,
    views: Vec<ViewEntry>,
    trailing: Vec<u8>,
}

impl ViewIdentifierBox {
    /// Build a version-0 box.
    #[must_use]
    pub fn new(min_temporal_id: u8, max_temporal_id: u8, views: Vec<ViewEntry>) -> Self {
        Self {
            version: 0,
            flags: 0,
            head_reserved: 0,
            min_temporal_id,
            max_temporal_id,
            views,
            trailing: Vec::new(),
        }
    }

    /// `min_temporal_id`.
    #[must_use]
    pub const fn min_temporal_id(&self) -> u8 {
        self.min_temporal_id
    }

    /// `max_temporal_id`.
    #[must_use]
    pub const fn max_temporal_id(&self) -> u8 {
        self.max_temporal_id
    }

    /// The two reserved bits before `min_temporal_id`, as read.
    #[must_use]
    pub const fn head_reserved(&self) -> u8 {
        self.head_reserved
    }

    /// The listed views.
    #[must_use]
    pub fn views(&self) -> &[ViewEntry] {
        &self.views
    }

    /// Bytes after the views, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for ViewIdentifierBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "vwid";
        let (version, flags, body) = full_box_body(bytes, &VWID, what)?;
        let mut c = Reader::new(body);
        let [head_reserved, min_temporal_id, max_temporal_id] = read_fields(
            c.bytes(U8_LEN, what)?,
            [VWID_HEAD_RESERVED_BITS, TEMPORAL_ID_BITS, TEMPORAL_ID_BITS],
            what,
        )?;
        let num_views = usize::from(c.u16(what)?);
        check_entry_count(c.remaining(), VWID_VIEW_LEN, num_views, what)?;
        let mut views = Vec::with_capacity(num_views);
        for _ in 0..num_views {
            let [reserved1, view_id] = read_fields(
                c.bytes(U16_LEN, what)?,
                [VIEW_RESERVED_BITS, VIEW_ID_BITS],
                what,
            )?;
            let [reserved2, view_order_index] = read_fields(
                c.bytes(U16_LEN, what)?,
                [VIEW_RESERVED_BITS, VIEW_ID_BITS],
                what,
            )?;
            let [
                texture_stream,
                texture_track,
                depth_stream,
                depth_track,
                base_view_type,
                refs,
            ] = read_fields(
                c.bytes(U16_LEN, what)?,
                [
                    FLAG_BITS,
                    FLAG_BITS,
                    FLAG_BITS,
                    FLAG_BITS,
                    BASE_VIEW_TYPE_BITS,
                    VIEW_ID_BITS,
                ],
                what,
            )?;
            let ref_count = usize::try_from(refs).map_err(|_| Error::InvalidInput(what))?;
            check_entry_count(c.remaining(), REF_VIEW_LEN, ref_count, what)?;
            let mut reference_views = Vec::with_capacity(ref_count);
            for _ in 0..ref_count {
                let [reserved, idc, ref_view_id] = read_fields(
                    c.bytes(U16_LEN, what)?,
                    [REF_RESERVED_BITS, DEPENDENT_COMPONENT_BITS, VIEW_ID_BITS],
                    what,
                )?;
                reference_views.push(ReferencedView {
                    reserved: narrow8(reserved)?,
                    dependent_component_idc: narrow8(idc)?,
                    ref_view_id: narrow16(ref_view_id)?,
                });
            }
            views.push(ViewEntry {
                reserved1: narrow8(reserved1)?,
                view_id: narrow16(view_id)?,
                reserved2: narrow8(reserved2)?,
                view_order_index: narrow16(view_order_index)?,
                texture_in_stream: texture_stream != 0,
                texture_in_track: texture_track != 0,
                depth_in_stream: depth_stream != 0,
                depth_in_track: depth_track != 0,
                base_view_type: narrow8(base_view_type)?,
                reference_views,
            });
        }
        Ok(Self {
            version,
            flags,
            head_reserved: narrow8(head_reserved)?,
            min_temporal_id: narrow8(min_temporal_id)?,
            max_temporal_id: narrow8(max_temporal_id)?,
            views,
            trailing: c.rest().to_vec(),
        })
    }
}

impl Serialize for ViewIdentifierBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + FULLBOX_EXTRA_SIZE
                + U8_LEN
                + U16_LEN
                + self
                    .views
                    .iter()
                    .map(|v| VWID_VIEW_LEN + v.reference_views.len() * REF_VIEW_LEN)
                    .sum::<usize>()
                + self.trailing.len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let what = "vwid";
        let need = self.serialized_len();
        need_out(buf, need, "ViewIdentifierBox")?;
        let mut cursor = write_full_box_header(buf, &VWID, need, self.version, self.flags, false)?;
        let mut head = [0u8; U8_LEN];
        write_fields(
            &mut head,
            &[
                (u64::from(self.head_reserved), VWID_HEAD_RESERVED_BITS),
                (u64::from(self.min_temporal_id), TEMPORAL_ID_BITS),
                (u64::from(self.max_temporal_id), TEMPORAL_ID_BITS),
            ],
            what,
        )?;
        put(buf, &mut cursor, &head);
        put(
            buf,
            &mut cursor,
            &fit_u16(self.views.len(), "num_views")?.to_be_bytes(),
        );
        for v in &self.views {
            let mut word = [0u8; VWID_VIEW_LEN];
            write_fields(
                &mut word,
                &[
                    (u64::from(v.reserved1), VIEW_RESERVED_BITS),
                    (u64::from(v.view_id), VIEW_ID_BITS),
                    (u64::from(v.reserved2), VIEW_RESERVED_BITS),
                    (u64::from(v.view_order_index), VIEW_ID_BITS),
                    (u64::from(v.texture_in_stream), FLAG_BITS),
                    (u64::from(v.texture_in_track), FLAG_BITS),
                    (u64::from(v.depth_in_stream), FLAG_BITS),
                    (u64::from(v.depth_in_track), FLAG_BITS),
                    (u64::from(v.base_view_type), BASE_VIEW_TYPE_BITS),
                    (
                        u64::try_from(v.reference_views.len())
                            .map_err(|_| Error::InvalidInput(what))?,
                        VIEW_ID_BITS,
                    ),
                ],
                what,
            )?;
            put(buf, &mut cursor, &word);
            for r in &v.reference_views {
                let mut rword = [0u8; REF_VIEW_LEN];
                write_fields(
                    &mut rword,
                    &[
                        (u64::from(r.reserved), REF_RESERVED_BITS),
                        (
                            u64::from(r.dependent_component_idc),
                            DEPENDENT_COMPONENT_BITS,
                        ),
                        (u64::from(r.ref_view_id), VIEW_ID_BITS),
                    ],
                    what,
                )?;
                put(buf, &mut cursor, &rword);
            }
        }
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// icam / ecam
// ---------------------------------------------------------------------------

/// One camera parameter: its exponent and mantissa (F.7.3.1.1, F.7.3.1.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct CameraParameter {
    /// The exponent part; 63 states an unspecified value.
    pub exponent: u8,
    /// The mantissa part.
    pub mantissa: i64,
}

impl CameraParameter {
    /// Build a parameter.
    #[must_use]
    pub const fn new(exponent: u8, mantissa: i64) -> Self {
        Self { exponent, mantissa }
    }

    fn read(c: &mut Reader<'_>, what: &'static str) -> Result<Self> {
        Ok(Self {
            exponent: c.u8(what)?,
            mantissa: c.i64(what)?,
        })
    }

    fn write(&self, buf: &mut [u8], cursor: &mut usize) {
        put(buf, cursor, &[self.exponent]);
        put(buf, cursor, &self.mantissa.to_be_bytes());
    }
}

/// `icam`, the intrinsic camera parameters box (F.7.3.1.1).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct IntrinsicCameraParametersBox {
    version: u8,
    flags: u32,
    reserved: u8,
    ref_view_id: u16,
    prec_focal_length: u32,
    prec_principal_point: u32,
    prec_skew_factor: u32,
    focal_length: [CameraParameter; CAMERA_PAIR],
    principal_point: [CameraParameter; CAMERA_PAIR],
    skew_factor: CameraParameter,
    trailing: Vec<u8>,
}

impl IntrinsicCameraParametersBox {
    /// Build a version-0 box.
    #[must_use]
    pub fn new(
        ref_view_id: u16,
        precisions: [u32; ICAM_PRECISIONS],
        focal_length: [CameraParameter; CAMERA_PAIR],
        principal_point: [CameraParameter; CAMERA_PAIR],
        skew_factor: CameraParameter,
    ) -> Self {
        let [prec_focal_length, prec_principal_point, prec_skew_factor] = precisions;
        Self {
            version: 0,
            flags: 0,
            reserved: 0,
            ref_view_id,
            prec_focal_length,
            prec_principal_point,
            prec_skew_factor,
            focal_length,
            principal_point,
            skew_factor,
            trailing: Vec::new(),
        }
    }

    /// `ref_view_id`.
    #[must_use]
    pub const fn ref_view_id(&self) -> u16 {
        self.ref_view_id
    }

    /// The six reserved bits before `ref_view_id`, as read.
    #[must_use]
    pub const fn reserved(&self) -> u8 {
        self.reserved
    }

    /// `prec_focal_length`.
    #[must_use]
    pub const fn prec_focal_length(&self) -> u32 {
        self.prec_focal_length
    }

    /// `prec_principal_point`.
    #[must_use]
    pub const fn prec_principal_point(&self) -> u32 {
        self.prec_principal_point
    }

    /// `prec_skew_factor`.
    #[must_use]
    pub const fn prec_skew_factor(&self) -> u32 {
        self.prec_skew_factor
    }

    /// The focal length, horizontal then vertical.
    #[must_use]
    pub const fn focal_length(&self) -> [CameraParameter; CAMERA_PAIR] {
        self.focal_length
    }

    /// The principal point, horizontal then vertical.
    #[must_use]
    pub const fn principal_point(&self) -> [CameraParameter; CAMERA_PAIR] {
        self.principal_point
    }

    /// The skew factor.
    #[must_use]
    pub const fn skew_factor(&self) -> CameraParameter {
        self.skew_factor
    }

    /// Bytes after the fields, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for IntrinsicCameraParametersBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "icam";
        let (version, flags, body) = full_box_body(bytes, &ICAM, what)?;
        let mut c = Reader::new(body);
        let [reserved, ref_view_id] = read_fields(
            c.bytes(U16_LEN, what)?,
            [VIEW_RESERVED_BITS, VIEW_ID_BITS],
            what,
        )?;
        let prec_focal_length = c.u32(what)?;
        let prec_principal_point = c.u32(what)?;
        let prec_skew_factor = c.u32(what)?;
        let focal_length = [
            CameraParameter::read(&mut c, what)?,
            CameraParameter::read(&mut c, what)?,
        ];
        let principal_point = [
            CameraParameter::read(&mut c, what)?,
            CameraParameter::read(&mut c, what)?,
        ];
        let skew_factor = CameraParameter::read(&mut c, what)?;
        Ok(Self {
            version,
            flags,
            reserved: narrow8(reserved)?,
            ref_view_id: narrow16(ref_view_id)?,
            prec_focal_length,
            prec_principal_point,
            prec_skew_factor,
            focal_length,
            principal_point,
            skew_factor,
            trailing: c.rest().to_vec(),
        })
    }
}

impl Serialize for IntrinsicCameraParametersBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + ICAM_BODY_LEN + self.trailing.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "IntrinsicCameraParametersBox")?;
        let mut cursor = write_full_box_header(buf, &ICAM, need, self.version, self.flags, false)?;
        let mut head = [0u8; U16_LEN];
        write_fields(
            &mut head,
            &[
                (u64::from(self.reserved), VIEW_RESERVED_BITS),
                (u64::from(self.ref_view_id), VIEW_ID_BITS),
            ],
            "icam",
        )?;
        put(buf, &mut cursor, &head);
        for p in [
            self.prec_focal_length,
            self.prec_principal_point,
            self.prec_skew_factor,
        ] {
            put(buf, &mut cursor, &p.to_be_bytes());
        }
        for p in self
            .focal_length
            .iter()
            .chain(&self.principal_point)
            .chain(core::iter::once(&self.skew_factor))
        {
            p.write(buf, &mut cursor);
        }
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

/// `ecam`, the extrinsic camera parameters box (F.7.3.1.2).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ExtrinsicCameraParametersBox {
    version: u8,
    flags: u32,
    reserved: u8,
    ref_view_id: u16,
    prec_rotation_param: u8,
    prec_translation_param: u8,
    rotation: [[CameraParameter; ECAM_MATRIX_SIDE]; ECAM_MATRIX_SIDE],
    translation: [CameraParameter; ECAM_MATRIX_SIDE],
    trailing: Vec<u8>,
}

impl ExtrinsicCameraParametersBox {
    /// Build a version-0 box.
    #[must_use]
    pub fn new(
        ref_view_id: u16,
        prec_rotation_param: u8,
        prec_translation_param: u8,
        rotation: [[CameraParameter; ECAM_MATRIX_SIDE]; ECAM_MATRIX_SIDE],
        translation: [CameraParameter; ECAM_MATRIX_SIDE],
    ) -> Self {
        Self {
            version: 0,
            flags: 0,
            reserved: 0,
            ref_view_id,
            prec_rotation_param,
            prec_translation_param,
            rotation,
            translation,
            trailing: Vec::new(),
        }
    }

    /// `ref_view_id`.
    #[must_use]
    pub const fn ref_view_id(&self) -> u16 {
        self.ref_view_id
    }

    /// The six reserved bits before `ref_view_id`, as read.
    #[must_use]
    pub const fn reserved(&self) -> u8 {
        self.reserved
    }

    /// `prec_rotation_param`.
    #[must_use]
    pub const fn prec_rotation_param(&self) -> u8 {
        self.prec_rotation_param
    }

    /// `prec_translation_param`.
    #[must_use]
    pub const fn prec_translation_param(&self) -> u8 {
        self.prec_translation_param
    }

    /// The rotation matrix, row by row.
    #[must_use]
    pub const fn rotation(&self) -> &[[CameraParameter; ECAM_MATRIX_SIDE]; ECAM_MATRIX_SIDE] {
        &self.rotation
    }

    /// The translation vector.
    #[must_use]
    pub const fn translation(&self) -> &[CameraParameter; ECAM_MATRIX_SIDE] {
        &self.translation
    }

    /// Bytes after the fields, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for ExtrinsicCameraParametersBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "ecam";
        let (version, flags, body) = full_box_body(bytes, &ECAM, what)?;
        let mut c = Reader::new(body);
        let [reserved, ref_view_id] = read_fields(
            c.bytes(U16_LEN, what)?,
            [VIEW_RESERVED_BITS, VIEW_ID_BITS],
            what,
        )?;
        let prec_rotation_param = c.u8(what)?;
        let prec_translation_param = c.u8(what)?;
        let zero = CameraParameter::new(0, 0);
        let mut rotation = [[zero; ECAM_MATRIX_SIDE]; ECAM_MATRIX_SIDE];
        let mut translation = [zero; ECAM_MATRIX_SIDE];
        for row in 0..ECAM_MATRIX_SIDE {
            for cell in &mut rotation[row] {
                *cell = CameraParameter::read(&mut c, what)?;
            }
            translation[row] = CameraParameter::read(&mut c, what)?;
        }
        Ok(Self {
            version,
            flags,
            reserved: narrow8(reserved)?,
            ref_view_id: narrow16(ref_view_id)?,
            prec_rotation_param,
            prec_translation_param,
            rotation,
            translation,
            trailing: c.rest().to_vec(),
        })
    }
}

impl Serialize for ExtrinsicCameraParametersBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + FULLBOX_EXTRA_SIZE + ECAM_BODY_LEN + self.trailing.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "ExtrinsicCameraParametersBox")?;
        let mut cursor = write_full_box_header(buf, &ECAM, need, self.version, self.flags, false)?;
        let mut head = [0u8; U16_LEN];
        write_fields(
            &mut head,
            &[
                (u64::from(self.reserved), VIEW_RESERVED_BITS),
                (u64::from(self.ref_view_id), VIEW_ID_BITS),
            ],
            "ecam",
        )?;
        put(buf, &mut cursor, &head);
        put(
            buf,
            &mut cursor,
            &[self.prec_rotation_param, self.prec_translation_param],
        );
        for (row, translation) in self.rotation.iter().zip(&self.translation) {
            for cell in row {
                cell.write(buf, &mut cursor);
            }
            translation.write(buf, &mut cursor);
        }
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// seii, stti, tstb, stmg — id lists
// ---------------------------------------------------------------------------

/// `seii`, the SEI information box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SeiInformationBox {
    required_sei_ids: Vec<u16>,
    not_required_sei_ids: Vec<u16>,
    trailing: Vec<u8>,
}

impl SeiInformationBox {
    /// Build the box.
    #[must_use]
    pub fn new(required_sei_ids: Vec<u16>, not_required_sei_ids: Vec<u16>) -> Self {
        Self {
            required_sei_ids,
            not_required_sei_ids,
            trailing: Vec::new(),
        }
    }

    /// `requiredSEI_ID` values.
    #[must_use]
    pub fn required_sei_ids(&self) -> &[u16] {
        &self.required_sei_ids
    }

    /// `notrequiredSEI_ID` values.
    #[must_use]
    pub fn not_required_sei_ids(&self) -> &[u16] {
        &self.not_required_sei_ids
    }

    /// Bytes after the lists, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }

    pub(crate) fn parse_body(body: &[u8]) -> Result<Self> {
        let what = "seii";
        let mut c = Reader::new(body);
        let required_sei_ids = read_u16_list(&mut c, what)?;
        let not_required_sei_ids = read_u16_list(&mut c, what)?;
        Ok(Self {
            required_sei_ids,
            not_required_sei_ids,
            trailing: c.rest().to_vec(),
        })
    }
}

fn read_u16_list(c: &mut Reader<'_>, what: &'static str) -> Result<Vec<u16>> {
    let count = usize::from(c.u16(what)?);
    check_entry_count(c.remaining(), U16_LEN, count, what)?;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(c.u16(what)?);
    }
    Ok(out)
}

fn write_u16_list(
    buf: &mut [u8],
    cursor: &mut usize,
    list: &[u16],
    what: &'static str,
) -> Result<()> {
    put(buf, cursor, &fit_u16(list.len(), what)?.to_be_bytes());
    for v in list {
        put(buf, cursor, &v.to_be_bytes());
    }
    Ok(())
}

impl<'a> Parse<'a> for SeiInformationBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_body(plain_body(bytes, &SEII, "seii")?)
    }
}

impl Serialize for SeiInformationBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + SEII_COUNTS_LEN
                + (self.required_sei_ids.len() + self.not_required_sei_ids.len()) * U16_LEN
                + self.trailing.len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "SeiInformationBox")?;
        let mut cursor = write_box_header(buf, &SEII, need)?;
        write_u16_list(buf, &mut cursor, &self.required_sei_ids, "numRequiredSEIs")?;
        write_u16_list(
            buf,
            &mut cursor,
            &self.not_required_sei_ids,
            "numNotRequiredSEIs",
        )?;
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

macro_rules! counted_list_box {
    ($(#[$meta:meta])* $name:ident, $fourcc:expr, $label:literal, $item:ty, $item_len:expr,
     $read:expr, $write:expr) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq)]
        #[cfg_attr(feature = "serde", derive(serde::Serialize))]
        #[non_exhaustive]
        pub struct $name {
            version: u8,
            flags: u32,
            items: Vec<$item>,
            trailing: Vec<u8>,
        }

        impl $name {
            /// Build a version-0 box.
            #[must_use]
            pub fn new(items: Vec<$item>) -> Self {
                Self { version: 0, flags: 0, items, trailing: Vec::new() }
            }

            /// The entries, in wire order.
            #[must_use]
            pub fn items(&self) -> &[$item] {
                &self.items
            }

            /// Bytes after the entries, as read.
            #[must_use]
            pub fn trailing(&self) -> &[u8] {
                &self.trailing
            }
        }

        impl<'a> Parse<'a> for $name {
            type Error = Error;

            fn parse(bytes: &'a [u8]) -> Result<Self> {
                let (version, flags, body) = full_box_body(bytes, &$fourcc, $label)?;
                let mut c = Reader::new(body);
                let count = usize::from(c.u16($label)?);
                check_entry_count(c.remaining(), $item_len, count, $label)?;
                let mut items = Vec::with_capacity(count);
                for _ in 0..count {
                    items.push($read(&mut c)?);
                }
                Ok(Self { version, flags, items, trailing: c.rest().to_vec() })
            }
        }

        impl Serialize for $name {
            type Error = Error;

            fn serialized_len(&self) -> usize {
                box_len(
                    BOX_HEADER_MIN_SIZE
                        + FULLBOX_EXTRA_SIZE
                        + U16_LEN
                        + self.items.len() * $item_len
                        + self.trailing.len(),
                )
            }

            fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
                let need = self.serialized_len();
                need_out(buf, need, $label)?;
                let mut cursor =
                    write_full_box_header(buf, &$fourcc, need, self.version, self.flags, false)?;
                put(buf, &mut cursor, &fit_u16(self.items.len(), "item_count")?.to_be_bytes());
                for item in &self.items {
                    $write(item, buf, &mut cursor)?;
                }
                put(buf, &mut cursor, &self.trailing);
                Ok(cursor)
            }
        }
    };
}

counted_list_box!(
    /// `stti`, the sub-track tier box: `tierID` per item.
    SubTrackTierBox, STTI, "stti", u16, U16_LEN,
    |c: &mut Reader<'_>| -> Result<u16> { Ok(c.u16("stti")?) },
    |v: &u16, buf: &mut [u8], cur: &mut usize| -> Result<()> {
        put(buf, cur, &v.to_be_bytes());
        Ok(())
    }
);

counted_list_box!(
    /// `tstb`, the tile sub-track group box: `tileGroupID` per item.
    TileSubTrackGroupBox, TSTB, "tstb", u16, U16_LEN,
    |c: &mut Reader<'_>| -> Result<u16> { Ok(c.u16("tstb")?) },
    |v: &u16, buf: &mut [u8], cur: &mut usize| -> Result<()> {
        put(buf, cur, &v.to_be_bytes());
        Ok(())
    }
);

counted_list_box!(
    /// `stmg`, the MVC sub-track multiview group box: `MultiviewGroupId` per item.
    MvcSubTrackMultiviewGroupBox, STMG, "stmg", u32, U32_LEN,
    |c: &mut Reader<'_>| -> Result<u32> { Ok(c.u32("stmg")?) },
    |v: &u32, buf: &mut [u8], cur: &mut usize| -> Result<()> {
        put(buf, cur, &v.to_be_bytes());
        Ok(())
    }
);

/// One `mstv` item: a view and its temporal level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct MvcSubTrackView {
    /// `view_id`.
    pub view_id: u16,
    /// `temporal_id`.
    pub temporal_id: u8,
    /// The two reserved bits, as read.
    pub reserved: u8,
}

impl MvcSubTrackView {
    /// An item with zero reserved bits.
    #[must_use]
    pub const fn new(view_id: u16, temporal_id: u8) -> Self {
        Self {
            view_id,
            temporal_id,
            reserved: 0,
        }
    }
}

counted_list_box!(
    /// `mstv`, the MVC sub-track view box.
    MvcSubTrackViewBox, MSTV, "mstv", MvcSubTrackView, U16_LEN,
    |c: &mut Reader<'_>| -> Result<MvcSubTrackView> {
        let [view_id, temporal_id, reserved] = read_fields(
            c.bytes(U16_LEN, "mstv")?,
            [VIEW_ID_BITS, MVC_TEMPORAL_BITS, MVC_VIEW_RESERVED_BITS],
            "mstv",
        )?;
        Ok(MvcSubTrackView {
            view_id: narrow16(view_id)?,
            temporal_id: narrow8(temporal_id)?,
            reserved: narrow8(reserved)?,
        })
    },
    |v: &MvcSubTrackView, buf: &mut [u8], cur: &mut usize| -> Result<()> {
        let mut word = [0u8; U16_LEN];
        write_fields(
            &mut word,
            &[
                (u64::from(v.view_id), VIEW_ID_BITS),
                (u64::from(v.temporal_id), MVC_TEMPORAL_BITS),
                (u64::from(v.reserved), MVC_VIEW_RESERVED_BITS),
            ],
            "mstv",
        )?;
        put(buf, cur, &word);
        Ok(())
    }
);

/// One `sstl` item: the layer ids and the ranges they extend over.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SvcSubTrackLayer {
    /// `dependency_id`.
    pub dependency_id: u8,
    /// `quality_id`.
    pub quality_id: u8,
    /// `temporal_id`.
    pub temporal_id: u8,
    /// `priority_id`.
    pub priority_id: u8,
    /// `dependency_id_range`.
    pub dependency_id_range: u8,
    /// `quality_id_range`.
    pub quality_id_range: u8,
    /// `temporal_id_range`.
    pub temporal_id_range: u8,
    /// `priority_id_range`.
    pub priority_id_range: u8,
}

impl SvcSubTrackLayer {
    /// Build an item from the four ids and their four ranges.
    #[must_use]
    pub const fn new(ids: [u8; ID_QUAD], ranges: [u8; ID_QUAD]) -> Self {
        let [dependency_id, quality_id, temporal_id, priority_id] = ids;
        let [
            dependency_id_range,
            quality_id_range,
            temporal_id_range,
            priority_id_range,
        ] = ranges;
        Self {
            dependency_id,
            quality_id,
            temporal_id,
            priority_id,
            dependency_id_range,
            quality_id_range,
            temporal_id_range,
            priority_id_range,
        }
    }
}

counted_list_box!(
    /// `sstl`, the SVC sub-track layer box.
    SvcSubTrackLayerBox, SSTL, "sstl", SvcSubTrackLayer, SSTL_ENTRY_LEN,
    |c: &mut Reader<'_>| -> Result<SvcSubTrackLayer> {
        let [d, q, t, p, dr, qr, tr, pr] = read_fields(
            c.bytes(SSTL_ENTRY_LEN, "sstl")?,
            [
                DEPENDENCY_ID_BITS,
                QUALITY_ID_BITS,
                TEMPORAL_ID_BITS,
                PRIORITY_ID_BITS,
                RANGE_BITS,
                RANGE_BITS,
                RANGE_BITS,
                RANGE_BITS,
            ],
            "sstl",
        )?;
        Ok(SvcSubTrackLayer {
            dependency_id: narrow8(d)?,
            quality_id: narrow8(q)?,
            temporal_id: narrow8(t)?,
            priority_id: narrow8(p)?,
            dependency_id_range: narrow8(dr)?,
            quality_id_range: narrow8(qr)?,
            temporal_id_range: narrow8(tr)?,
            priority_id_range: narrow8(pr)?,
        })
    },
    |v: &SvcSubTrackLayer, buf: &mut [u8], cur: &mut usize| -> Result<()> {
        let mut word = [0u8; SSTL_ENTRY_LEN];
        write_fields(
            &mut word,
            &[
                (u64::from(v.dependency_id), DEPENDENCY_ID_BITS),
                (u64::from(v.quality_id), QUALITY_ID_BITS),
                (u64::from(v.temporal_id), TEMPORAL_ID_BITS),
                (u64::from(v.priority_id), PRIORITY_ID_BITS),
                (u64::from(v.dependency_id_range), RANGE_BITS),
                (u64::from(v.quality_id_range), RANGE_BITS),
                (u64::from(v.temporal_id_range), RANGE_BITS),
                (u64::from(v.priority_id_range), RANGE_BITS),
            ],
            "sstl",
        )?;
        put(buf, cur, &word);
        Ok(())
    }
);

// ---------------------------------------------------------------------------
// iroi
// ---------------------------------------------------------------------------

/// One region of an `iroi` list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct IroiRegion {
    /// `top_left_mb`.
    pub top_left_mb: u32,
    /// `roi_mb_width`.
    pub roi_mb_width: u8,
    /// `roi_mb_height`.
    pub roi_mb_height: u8,
}

impl IroiRegion {
    /// Build a region.
    #[must_use]
    pub const fn new(top_left_mb: u32, roi_mb_width: u8, roi_mb_height: u8) -> Self {
        Self {
            top_left_mb,
            roi_mb_width,
            roi_mb_height,
        }
    }
}

/// The region description of an `iroi` box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum IroiLayout {
    /// `iroi_type` 0: a grid of equal regions.
    Grid {
        /// `grid_roi_mb_width`.
        mb_width: u8,
        /// `grid_roi_mb_height`.
        mb_height: u8,
    },
    /// `iroi_type` 1: an explicit list.
    Regions(Vec<IroiRegion>),
    /// Any other `iroi_type`: its bytes are not described, kept as read.
    Other(Vec<u8>),
}

impl IroiLayout {
    /// The layout's label.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Grid { .. } => "grid",
            Self::Regions(_) => "regions",
            Self::Other(_) => "other",
        }
    }
}

broadcast_core::impl_spec_display!(IroiLayout);

/// `iroi`, the SVC region of interest box (2010 F.8, C.4).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct IroiInfoBox {
    iroi_type: u8,
    reserved: u8,
    layout: IroiLayout,
}

impl IroiInfoBox {
    /// A grid description.
    #[must_use]
    pub fn grid(mb_width: u8, mb_height: u8) -> Self {
        Self {
            iroi_type: IROI_GRID,
            reserved: 0,
            layout: IroiLayout::Grid {
                mb_width,
                mb_height,
            },
        }
    }

    /// An explicit region list.
    #[must_use]
    pub fn regions(regions: Vec<IroiRegion>) -> Self {
        Self {
            iroi_type: IROI_LIST,
            reserved: 0,
            layout: IroiLayout::Regions(regions),
        }
    }

    /// `iroi_type`.
    #[must_use]
    pub const fn iroi_type(&self) -> u8 {
        self.iroi_type
    }

    /// The six reserved bits, as read.
    #[must_use]
    pub const fn reserved(&self) -> u8 {
        self.reserved
    }

    /// The region description.
    #[must_use]
    pub const fn layout(&self) -> &IroiLayout {
        &self.layout
    }
}

impl<'a> Parse<'a> for IroiInfoBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "iroi";
        let body = plain_body(bytes, &IROI, what)?;
        let mut c = Reader::new(body);
        let [iroi_type, reserved] = read_fields(
            c.bytes(U8_LEN, what)?,
            [IROI_TYPE_BITS, IROI_RESERVED_BITS],
            what,
        )?;
        let iroi_type = narrow8(iroi_type)?;
        let layout = match iroi_type {
            IROI_GRID => IroiLayout::Grid {
                mb_width: c.u8(what)?,
                mb_height: c.u8(what)?,
            },
            IROI_LIST => {
                let count = usize::try_from(c.u24(what)?).map_err(|_| Error::InvalidInput(what))?;
                check_entry_count(c.remaining(), IROI_ENTRY_LEN, count, what)?;
                let mut regions = Vec::with_capacity(count);
                for _ in 0..count {
                    regions.push(IroiRegion {
                        top_left_mb: c.u32(what)?,
                        roi_mb_width: c.u8(what)?,
                        roi_mb_height: c.u8(what)?,
                    });
                }
                IroiLayout::Regions(regions)
            }
            _ => IroiLayout::Other(c.rest().to_vec()),
        };
        if !matches!(layout, IroiLayout::Other(_)) && c.remaining() != 0 {
            return Err(Error::InvalidInput(what));
        }
        Ok(Self {
            iroi_type,
            reserved: narrow8(reserved)?,
            layout,
        })
    }
}

impl IroiInfoBox {
    fn body_len(&self) -> usize {
        U8_LEN
            + match &self.layout {
                IroiLayout::Grid { .. } => IROI_GRID_LEN,
                IroiLayout::Regions(r) => IROI_NUM_BYTES + r.len() * IROI_ENTRY_LEN,
                IroiLayout::Other(b) => b.len(),
            }
    }
}

impl Serialize for IroiInfoBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.body_len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "IroiInfoBox")?;
        let mut cursor = write_box_header(buf, &IROI, need)?;
        let mut head = [0u8; U8_LEN];
        write_fields(
            &mut head,
            &[
                (u64::from(self.iroi_type), IROI_TYPE_BITS),
                (u64::from(self.reserved), IROI_RESERVED_BITS),
            ],
            "iroi",
        )?;
        put(buf, &mut cursor, &head);
        match &self.layout {
            IroiLayout::Grid {
                mb_width,
                mb_height,
            } => put(buf, &mut cursor, &[*mb_width, *mb_height]),
            IroiLayout::Regions(regions) => {
                let count = fit_u32(regions.len(), "num_roi")?;
                put(buf, &mut cursor, &count.to_be_bytes()[U8_LEN..]);
                for r in regions {
                    put(buf, &mut cursor, &r.top_left_mb.to_be_bytes());
                    put(buf, &mut cursor, &[r.roi_mb_width, r.roi_mb_height]);
                }
            }
            IroiLayout::Other(bytes) => put(buf, &mut cursor, bytes),
        }
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// sdep, vipr
// ---------------------------------------------------------------------------

/// `sdep`, the sample dependency box (2010 5.3.13.3.1): per switching sample,
/// the relative numbers of the samples it depends on.
///
/// The table runs to the end of the box (its length is `sample_count` from the
/// sample size box, which the box does not repeat), so the groups are read
/// until the box ends; a tail too short for a group is kept as read.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SampleDependencyBox {
    version: u8,
    flags: u32,
    samples: Vec<Vec<i16>>,
    trailing: Vec<u8>,
}

impl SampleDependencyBox {
    /// Build a version-0 box.
    #[must_use]
    pub fn new(samples: Vec<Vec<i16>>) -> Self {
        Self {
            version: 0,
            flags: 0,
            samples,
            trailing: Vec::new(),
        }
    }

    /// For each sample, `relative_sample_number` of every dependency.
    #[must_use]
    pub fn samples(&self) -> &[Vec<i16>] {
        &self.samples
    }

    /// Bytes that do not form a whole group, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for SampleDependencyBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "sdep";
        let (version, flags, body) = full_box_body(bytes, &SDEP, what)?;
        let mut c = Reader::new(body);
        let mut samples = Vec::new();
        loop {
            let mark = c.position();
            let Ok(count) = c.u16(what) else { break };
            let count = usize::from(count);
            if c.remaining() < count * U16_LEN {
                c = Reader::at(body, mark);
                break;
            }
            let mut deps = Vec::with_capacity(count);
            for _ in 0..count {
                deps.push(c.i16(what)?);
            }
            samples.push(deps);
        }
        Ok(Self {
            version,
            flags,
            samples,
            trailing: c.rest().to_vec(),
        })
    }
}

impl Serialize for SampleDependencyBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + FULLBOX_EXTRA_SIZE
                + self
                    .samples
                    .iter()
                    .map(|s| U16_LEN + s.len() * U16_LEN)
                    .sum::<usize>()
                + self.trailing.len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "SampleDependencyBox")?;
        let mut cursor = write_full_box_header(buf, &SDEP, need, self.version, self.flags, false)?;
        for deps in &self.samples {
            put(
                buf,
                &mut cursor,
                &fit_u16(deps.len(), "dependency_count")?.to_be_bytes(),
            );
            for d in deps {
                put(buf, &mut cursor, &d.to_be_bytes());
            }
        }
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

/// One view's content priority in a `vipr` box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ViewPriority {
    /// The six reserved bits, as read.
    pub reserved: u8,
    /// `view_id`.
    pub view_id: u16,
    /// `content_priority_id`; a lower value is a higher priority.
    pub content_priority_id: u32,
}

impl ViewPriority {
    /// An entry with zero reserved bits.
    #[must_use]
    pub const fn new(view_id: u16, content_priority_id: u32) -> Self {
        Self {
            reserved: 0,
            view_id,
            content_priority_id,
        }
    }
}

const VIEW_PRIORITY_LEN: usize = U16_LEN + U32_LEN;

/// `vipr`, the view priority box (2010 C.5): entries to the end of the box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ViewPriorityBox {
    views: Vec<ViewPriority>,
    trailing: Vec<u8>,
}

impl ViewPriorityBox {
    /// Build the box.
    #[must_use]
    pub fn new(views: Vec<ViewPriority>) -> Self {
        Self {
            views,
            trailing: Vec::new(),
        }
    }

    /// The listed views.
    #[must_use]
    pub fn views(&self) -> &[ViewPriority] {
        &self.views
    }

    /// Bytes that do not form a whole entry, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for ViewPriorityBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "vipr";
        let body = plain_body(bytes, &VIPR, what)?;
        Self::parse_body(body)
    }
}

impl ViewPriorityBox {
    /// Parse the box payload (no box header): the view priority triplets to
    /// the end of `body`, bytes after the last whole triplet kept in
    /// [`Self::trailing`].
    pub fn parse_body(body: &[u8]) -> Result<Self> {
        let what = "vipr";
        let whole = body.len() - body.len() % VIEW_PRIORITY_LEN;
        let mut c = Reader::new(&body[..whole]);
        let mut views = Vec::with_capacity(whole / VIEW_PRIORITY_LEN);
        while c.remaining() != 0 {
            let [reserved, view_id] = read_fields(
                c.bytes(U16_LEN, what)?,
                [VIEW_RESERVED_BITS, VIEW_ID_BITS],
                what,
            )?;
            views.push(ViewPriority {
                reserved: narrow8(reserved)?,
                view_id: narrow16(view_id)?,
                content_priority_id: c.u32(what)?,
            });
        }
        Ok(Self {
            views,
            trailing: body[whole..].to_vec(),
        })
    }
}

impl Serialize for ViewPriorityBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(BOX_HEADER_MIN_SIZE + self.views.len() * VIEW_PRIORITY_LEN + self.trailing.len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "ViewPriorityBox")?;
        let mut cursor = write_box_header(buf, &VIPR, need)?;
        for v in &self.views {
            let mut word = [0u8; U16_LEN];
            write_fields(
                &mut word,
                &[
                    (u64::from(v.reserved), VIEW_RESERVED_BITS),
                    (u64::from(v.view_id), VIEW_ID_BITS),
                ],
                "vipr",
            )?;
            put(buf, &mut cursor, &word);
            put(buf, &mut cursor, &v.content_priority_id.to_be_bytes());
        }
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// swtc
// ---------------------------------------------------------------------------

/// `swtc`, the multiview group relation box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct MultiviewGroupRelationBox {
    version: u8,
    flags: u32,
    multiview_group_ids: Vec<u32>,
    relation_attributes: Framed<MultiviewRelationAttributeBox>,
    trailing: Vec<u8>,
}

impl MultiviewGroupRelationBox {
    /// Build a version-0 box.
    #[must_use]
    pub fn new(
        multiview_group_ids: Vec<u32>,
        relation_attributes: MultiviewRelationAttributeBox,
    ) -> Self {
        Self {
            version: 0,
            flags: 0,
            multiview_group_ids,
            relation_attributes: Framed::new(HeaderForm::Compact, relation_attributes),
            trailing: Vec::new(),
        }
    }

    /// `multiview_group_id` values.
    #[must_use]
    pub fn multiview_group_ids(&self) -> &[u32] {
        &self.multiview_group_ids
    }

    /// The `mvra` relation attributes.
    #[must_use]
    pub const fn relation_attributes(&self) -> &MultiviewRelationAttributeBox {
        self.relation_attributes.inner()
    }

    /// The header form the `mvra` box was read with.
    #[must_use]
    pub const fn relation_attributes_form(&self) -> HeaderForm {
        self.relation_attributes.form()
    }

    /// Bytes after the relation attributes box, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for MultiviewGroupRelationBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "swtc";
        let (version, flags, body) = full_box_body(bytes, &SWTC, what)?;
        let mut c = Reader::new(body);
        let count = usize::try_from(c.u32(what)?).map_err(|_| Error::InvalidInput(what))?;
        check_entry_count(c.remaining(), U32_LEN, count, what)?;
        let mut multiview_group_ids = Vec::with_capacity(count);
        for _ in 0..count {
            multiview_group_ids.push(c.u32(what)?);
        }
        let rest = c.rest();
        let used = parse_box(rest)?.1;
        let relation_attributes = Framed::<MultiviewRelationAttributeBox>::parse(&rest[..used])?;
        Ok(Self {
            version,
            flags,
            multiview_group_ids,
            relation_attributes,
            trailing: rest[used..].to_vec(),
        })
    }
}

impl Serialize for MultiviewGroupRelationBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + FULLBOX_EXTRA_SIZE
                + U32_LEN
                + self.multiview_group_ids.len() * U32_LEN
                + self.relation_attributes.serialized_len()
                + self.trailing.len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "MultiviewGroupRelationBox")?;
        let mut cursor = write_full_box_header(buf, &SWTC, need, self.version, self.flags, false)?;
        put(
            buf,
            &mut cursor,
            &fit_u32(self.multiview_group_ids.len(), "num_entries")?.to_be_bytes(),
        );
        for id in &self.multiview_group_ids {
            put(buf, &mut cursor, &id.to_be_bytes());
        }
        cursor += self
            .relation_attributes
            .serialize_into(&mut buf[cursor..])?;
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// 3dpr
// ---------------------------------------------------------------------------

/// One view's grid position in a `3dpr` box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct GridPosition {
    /// The six reserved bits, as read.
    pub reserved: u8,
    /// `grid_pos_view_id`.
    pub view_id: u16,
    /// `grid_pos_x`.
    pub x: i16,
    /// `grid_pos_y`.
    pub y: i16,
}

impl GridPosition {
    /// A position with zero reserved bits.
    #[must_use]
    pub const fn new(view_id: u16, x: i16, y: i16) -> Self {
        Self {
            reserved: 0,
            view_id,
            x,
            y,
        }
    }
}

/// The five fields of a `3dpr` box that are all present or all absent.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct DepthGridExtension {
    /// `depth_hor_mult_minus1`.
    pub depth_hor_mult_minus1: u16,
    /// `depth_ver_mult_minus1`.
    pub depth_ver_mult_minus1: u16,
    /// `depth_hor_rsh`.
    pub depth_hor_rsh: u8,
    /// `depth_ver_rsh`.
    pub depth_ver_rsh: u8,
    /// The grid positions, one per `grid_pos_num_views`.
    pub grid_positions: Vec<GridPosition>,
}

impl DepthGridExtension {
    /// Build the fields: the two multipliers (minus one), the two shifts and
    /// the grid positions.
    #[must_use]
    pub fn new(
        depth_mult_minus1: [u16; CAMERA_PAIR],
        depth_rsh: [u8; CAMERA_PAIR],
        grid_positions: Vec<GridPosition>,
    ) -> Self {
        let [depth_hor_mult_minus1, depth_ver_mult_minus1] = depth_mult_minus1;
        let [depth_hor_rsh, depth_ver_rsh] = depth_rsh;
        Self {
            depth_hor_mult_minus1,
            depth_ver_mult_minus1,
            depth_hor_rsh,
            depth_ver_rsh,
            grid_positions,
        }
    }
}

/// `3dpr`, the MVD depth resolution box.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct MvdDepthResolutionBox {
    depth_width: u16,
    depth_height: u16,
    extension: Option<DepthGridExtension>,
    trailing: Vec<u8>,
}

impl MvdDepthResolutionBox {
    /// Build the box.
    #[must_use]
    pub fn new(depth_width: u16, depth_height: u16, extension: Option<DepthGridExtension>) -> Self {
        Self {
            depth_width,
            depth_height,
            extension,
            trailing: Vec::new(),
        }
    }

    /// `depth_width`.
    #[must_use]
    pub const fn depth_width(&self) -> u16 {
        self.depth_width
    }

    /// `depth_height`.
    #[must_use]
    pub const fn depth_height(&self) -> u16 {
        self.depth_height
    }

    /// The optional grid fields.
    #[must_use]
    pub const fn extension(&self) -> Option<&DepthGridExtension> {
        self.extension.as_ref()
    }

    /// Bytes after the syntax, as read.
    #[must_use]
    pub fn trailing(&self) -> &[u8] {
        &self.trailing
    }
}

impl<'a> Parse<'a> for MvdDepthResolutionBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let what = "3dpr";
        let body = plain_body(bytes, &DPR3, what)?;
        let mut c = Reader::new(body);
        let depth_width = c.u16(what)?;
        let depth_height = c.u16(what)?;
        let extension = if c.remaining() >= DPR3_EXTENSION_FIXED_LEN {
            let depth_hor_mult_minus1 = c.u16(what)?;
            let depth_ver_mult_minus1 = c.u16(what)?;
            let [hor, ver] = read_fields(
                c.bytes(U8_LEN, what)?,
                [DEPTH_SHIFT_BITS, DEPTH_SHIFT_BITS],
                what,
            )?;
            let count = usize::from(c.u16(what)?);
            check_entry_count(c.remaining(), GRID_POSITION_LEN, count, what)?;
            let mut grid_positions = Vec::with_capacity(count);
            for _ in 0..count {
                let [reserved, view_id] = read_fields(
                    c.bytes(U16_LEN, what)?,
                    [GRID_RESERVED_BITS, VIEW_ID_BITS],
                    what,
                )?;
                grid_positions.push(GridPosition {
                    reserved: narrow8(reserved)?,
                    view_id: narrow16(view_id)?,
                    x: c.i16(what)?,
                    y: c.i16(what)?,
                });
            }
            Some(DepthGridExtension {
                depth_hor_mult_minus1,
                depth_ver_mult_minus1,
                depth_hor_rsh: narrow8(hor)?,
                depth_ver_rsh: narrow8(ver)?,
                grid_positions,
            })
        } else {
            None
        };
        Ok(Self {
            depth_width,
            depth_height,
            extension,
            trailing: c.rest().to_vec(),
        })
    }
}

impl Serialize for MvdDepthResolutionBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + DPR3_FIXED_LEN
                + self.extension.as_ref().map_or(0, |e| {
                    DPR3_EXTENSION_FIXED_LEN + e.grid_positions.len() * GRID_POSITION_LEN
                })
                + self.trailing.len(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        need_out(buf, need, "MvdDepthResolutionBox")?;
        let mut cursor = write_box_header(buf, &DPR3, need)?;
        put(buf, &mut cursor, &self.depth_width.to_be_bytes());
        put(buf, &mut cursor, &self.depth_height.to_be_bytes());
        if let Some(e) = &self.extension {
            put(buf, &mut cursor, &e.depth_hor_mult_minus1.to_be_bytes());
            put(buf, &mut cursor, &e.depth_ver_mult_minus1.to_be_bytes());
            let mut shifts = [0u8; U8_LEN];
            write_fields(
                &mut shifts,
                &[
                    (u64::from(e.depth_hor_rsh), DEPTH_SHIFT_BITS),
                    (u64::from(e.depth_ver_rsh), DEPTH_SHIFT_BITS),
                ],
                "3dpr",
            )?;
            put(buf, &mut cursor, &shifts);
            put(
                buf,
                &mut cursor,
                &fit_u16(e.grid_positions.len(), "grid_pos_num_views")?.to_be_bytes(),
            );
            for g in &e.grid_positions {
                let mut word = [0u8; U16_LEN];
                write_fields(
                    &mut word,
                    &[
                        (u64::from(g.reserved), GRID_RESERVED_BITS),
                        (u64::from(g.view_id), VIEW_ID_BITS),
                    ],
                    "3dpr",
                )?;
                put(buf, &mut cursor, &word);
                put(buf, &mut cursor, &g.x.to_be_bytes());
                put(buf, &mut cursor, &g.y.to_be_bytes());
            }
        }
        put(buf, &mut cursor, &self.trailing);
        Ok(cursor)
    }
}

// ---------------------------------------------------------------------------
// The sample-entry children
// ---------------------------------------------------------------------------

/// A box a scalable, multiview or MVD visual sample entry carries, typed.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum ScalableEntryBox {
    /// `svcC` or `mvcC`.
    Config(ScalableConfigurationBox),
    /// `svcP` or `mvcP`.
    Priority(PriorityAssignmentBox),
    /// `vwid`.
    ViewIdentifier(ViewIdentifierBox),
    /// `icam`.
    IntrinsicCamera(IntrinsicCameraParametersBox),
    /// `ecam`.
    ExtrinsicCamera(ExtrinsicCameraParametersBox),
    /// `seii`.
    SeiInformation(SeiInformationBox),
    /// `3dpr`.
    DepthResolution(MvdDepthResolutionBox),
}

impl ScalableEntryBox {
    /// Whether a four-CC is one of these boxes.
    #[must_use]
    pub fn is_scalable_entry_box(fourcc: &[u8; BOX_TYPE_SIZE]) -> bool {
        matches!(
            fourcc,
            b"svcC" | b"mvcC" | b"svcP" | b"mvcP" | b"vwid" | b"icam" | b"ecam" | b"seii" | b"3dpr"
        )
    }

    /// The box type as text.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Config(b) => b.kind.name(),
            Self::Priority(b) => b.kind.name(),
            Self::ViewIdentifier(_) => "vwid",
            Self::IntrinsicCamera(_) => "icam",
            Self::ExtrinsicCamera(_) => "ecam",
            Self::SeiInformation(_) => "seii",
            Self::DepthResolution(_) => "3dpr",
        }
    }

    pub(crate) fn parse_body(fourcc: [u8; BOX_TYPE_SIZE], body: &[u8]) -> Result<Option<Self>> {
        if !Self::is_scalable_entry_box(&fourcc) {
            return Ok(None);
        }
        let mut whole = Vec::with_capacity(BOX_HEADER_MIN_SIZE + body.len());
        let size = fit_u32(BOX_HEADER_MIN_SIZE + body.len(), "box size")?;
        whole.extend_from_slice(&size.to_be_bytes());
        whole.extend_from_slice(&fourcc);
        whole.extend_from_slice(body);
        Self::parse(&whole).map(Some)
    }
}

broadcast_core::impl_spec_display!(ScalableEntryBox);

impl<'a> Parse<'a> for ScalableEntryBox {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Ok(match &parse_box(bytes)?.0.four_cc() {
            b"svcC" | b"mvcC" => Self::Config(ScalableConfigurationBox::parse(bytes)?),
            b"svcP" | b"mvcP" => Self::Priority(PriorityAssignmentBox::parse(bytes)?),
            b"vwid" => Self::ViewIdentifier(ViewIdentifierBox::parse(bytes)?),
            b"icam" => Self::IntrinsicCamera(IntrinsicCameraParametersBox::parse(bytes)?),
            b"ecam" => Self::ExtrinsicCamera(ExtrinsicCameraParametersBox::parse(bytes)?),
            b"seii" => Self::SeiInformation(SeiInformationBox::parse(bytes)?),
            b"3dpr" => Self::DepthResolution(MvdDepthResolutionBox::parse(bytes)?),
            _ => {
                return Err(Error::UnexpectedBox {
                    expected: "a scalable-entry box",
                });
            }
        })
    }
}

impl Serialize for ScalableEntryBox {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        match self {
            Self::Config(b) => b.serialized_len(),
            Self::Priority(b) => b.serialized_len(),
            Self::ViewIdentifier(b) => b.serialized_len(),
            Self::IntrinsicCamera(b) => b.serialized_len(),
            Self::ExtrinsicCamera(b) => b.serialized_len(),
            Self::SeiInformation(b) => b.serialized_len(),
            Self::DepthResolution(b) => b.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::Config(b) => b.serialize_into(buf),
            Self::Priority(b) => b.serialize_into(buf),
            Self::ViewIdentifier(b) => b.serialize_into(buf),
            Self::IntrinsicCamera(b) => b.serialize_into(buf),
            Self::ExtrinsicCamera(b) => b.serialize_into(buf),
            Self::SeiInformation(b) => b.serialize_into(buf),
            Self::DepthResolution(b) => b.serialize_into(buf),
        }
    }
}
