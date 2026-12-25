//! H.265 over RTP, RFC 7798: the single NAL unit packet (§4.4.1), the
//! aggregation packet AP (§4.4.2), the fragmentation unit FU (§4.4.3), the
//! PACI carrying packet (§4.4.4) and the access-unit reassembly that reads
//! them back (`private/specs-verified/ietf/specs/rfc7798_rtp_hevc.txt`,
//! extracted to `private/specs-verified/rtp/hevc-rtp/rfc7798-extract.md`).
//!
//! Sans-IO and codec-agnostic beyond the two-octet NAL unit header (§1.1.4): a
//! NAL unit goes in as a byte slice and comes out as a payload or a list of
//! payload ranges, so a caller keeps its own buffer ownership.
//!
//! # Not supported
//!
//! Streams whose transmission order is not the decoding order: a session with
//! `sprop-max-don-diff` greater than 0 carries DONL and DOND fields (§4.6)
//! that this module does not read, and `tx-mode` `MRST` or `MRMT` splits one
//! bitstream over several RTP streams (§1.1.3). Nothing in a payload says that
//! the DONL is there, so the caller must check the session description and must
//! not pass such a stream to [`reassemble`]. The PHES of a PACI is carried
//! verbatim; the TSCI extension inside it (§4.5) is not interpreted.

use super::boundary::{UnitBoundaries, UnitHead, UnitStart};
use super::nal::{self, FragHeader, NalFormat, NalRole, ParseContext, PayloadStep, SlicePlace};
use super::{Reassembly, unit_dropped};
use crate::error::{Error, Result};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use broadcast_common::base64::base64_encode;
use broadcast_core::bits::{BitError, BitReader, BitWriter};
use broadcast_core::damage::{Damage, DamageKind, Severity};
use broadcast_core::error::InvalidValue;
use broadcast_core::len::{fit_u16, need_in, need_out};
use broadcast_core::wire::{Reader, Writer};
use broadcast_core::{Parse, Serialize};
use core::ops::Range;

/// Length of the two-octet NAL unit header and payload header (RFC 7798
/// §1.1.4).
pub const NAL_HEADER_LEN: usize = 2;
/// Payload header Type of an aggregation packet (RFC 7798 §4.4.2).
pub const NAL_TYPE_AP: u8 = 48;
/// Payload header Type of a fragmentation unit (RFC 7798 §4.4.3).
pub const NAL_TYPE_FU: u8 = 49;
/// Payload header Type of a PACI carrying packet (RFC 7798 §4.4.4).
pub const NAL_TYPE_PACI: u8 = 50;
/// Highest `nal_unit_type` of a NAL unit; 48 to 63 are NAL-unit-like
/// structures that never reach a decoder (RFC 7798 §6).
pub const NAL_TYPE_MAX_UNIT: u8 = 47;
/// First IRAP picture type, `BLA_W_LP` (ITU-T H.265 Table 7-1).
pub const NAL_TYPE_IRAP_FIRST: u8 = 16;
/// Last IRAP picture type, `RSV_IRAP_VCL23` (ITU-T H.265 Table 7-1).
pub const NAL_TYPE_IRAP_LAST: u8 = 23;
/// Last VCL NAL unit type, `RSV_VCL31` (ITU-T H.265 Table 7-1).
pub const NAL_TYPE_VCL_LAST: u8 = 31;
/// Video parameter set, `VPS_NUT` (ITU-T H.265 Table 7-1).
pub const NAL_TYPE_VPS: u8 = 32;
/// Sequence parameter set, `SPS_NUT` (ITU-T H.265 Table 7-1).
pub const NAL_TYPE_SPS: u8 = 33;
/// Picture parameter set, `PPS_NUT` (ITU-T H.265 Table 7-1).
pub const NAL_TYPE_PPS: u8 = 34;
/// Access unit delimiter, `AUD_NUT` (ITU-T H.265 Table 7-1), always the first
/// NAL unit of its access unit (§7.4.2.4.4).
pub const NAL_TYPE_AUD: u8 = 35;
/// Supplemental enhancement information before the slices, `PREFIX_SEI_NUT`
/// (ITU-T H.265 Table 7-1).
pub const NAL_TYPE_PREFIX_SEI: u8 = 39;
/// The payload header and FU header that lead every FU payload.
pub const FU_HEADER_LEN: usize = NAL_HEADER_LEN + 1;
/// Width of an aggregation unit's NALU size field (RFC 7798 §4.4.2).
pub const AP_SIZE_LEN: usize = 2;
/// Length of the A, cType, PHSsize, F0, F1, F2 and Y fields of a PACI (RFC
/// 7798 §4.4.4 Figure 11: 1 + 6 + 5 + 3 + 1 bits).
pub const PACI_FIELDS_LEN: usize = 2;
/// Largest PHES the five-bit `PHSsize` field can state (RFC 7798 §4.4.4).
pub const PACI_PHES_MAX: usize = 31;

const PACI_HEADER_LEN: usize = NAL_HEADER_LEN + PACI_FIELDS_LEN;
const TYPE_BITS: u32 = 6;
const LAYER_ID_BITS: u32 = 6;
const TID_BITS: u32 = 3;
const PHSSIZE_BITS: u32 = 5;
const AP_UNITS_MIN: usize = 2;

/// The two-octet NAL unit header, which is also the payload header of every
/// packet: `F` (1 bit), `Type` (6), `LayerId` (6) and `TID` (3) (RFC 7798
/// §1.1.4 Figure 1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct PayloadHeader {
    forbidden: bool,
    unit_type: u8,
    layer_id: u8,
    tid: u8,
}

impl PayloadHeader {
    /// A header from its fields.
    ///
    /// # Errors
    ///
    /// [`Error::FieldOverflow`] for a value wider than its field.
    pub fn new(forbidden: bool, unit_type: u8, layer_id: u8, tid: u8) -> Result<Self> {
        let header = Self {
            forbidden,
            unit_type,
            layer_id,
            tid,
        };
        header.octets()?;
        Ok(header)
    }

    /// `F`, the `forbidden_zero_bit`.
    #[must_use]
    pub fn forbidden(&self) -> bool {
        self.forbidden
    }

    /// `Type`, the `nal_unit_type`.
    #[must_use]
    pub fn unit_type(&self) -> u8 {
        self.unit_type
    }

    /// `LayerId`, the `nuh_layer_id`.
    #[must_use]
    pub fn layer_id(&self) -> u8 {
        self.layer_id
    }

    /// `TID`, the `nuh_temporal_id_plus1`.
    #[must_use]
    pub fn tid(&self) -> u8 {
        self.tid
    }

    /// Whether the type is an IRAP picture (`BLA_W_LP` to `RSV_IRAP_VCL23`,
    /// ITU-T H.265 Table 7-1), a point where decoding can start.
    #[must_use]
    pub fn is_irap(&self) -> bool {
        (NAL_TYPE_IRAP_FIRST..=NAL_TYPE_IRAP_LAST).contains(&self.unit_type)
    }

    fn octets(&self) -> Result<[u8; NAL_HEADER_LEN]> {
        let mut out = [0u8; NAL_HEADER_LEN];
        self.write(&mut BitWriter::new(&mut out))?;
        Ok(out)
    }

    fn write(&self, bits: &mut BitWriter<'_>) -> Result<()> {
        bits.write_field::<Error>(u64::from(self.forbidden), 1, "HEVC F")?;
        bits.write_field::<Error>(u64::from(self.unit_type), TYPE_BITS, "HEVC Type")?;
        bits.write_field::<Error>(u64::from(self.layer_id), LAYER_ID_BITS, "HEVC LayerId")?;
        bits.write_field::<Error>(u64::from(self.tid), TID_BITS, "HEVC TID")
    }

    fn with_type(self, unit_type: u8) -> Self {
        Self { unit_type, ..self }
    }
}

impl<'a> Parse<'a> for PayloadHeader {
    type Error = Error;

    /// Reads the header that leads `bytes`; what follows it is not looked at.
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(bytes, NAL_HEADER_LEN, "HEVC NAL unit header")?;
        let mut bits = BitReader::new(bytes);
        Ok(Self {
            forbidden: read_flag(&mut bits, "HEVC F")?,
            unit_type: read_u8(&mut bits, TYPE_BITS, "HEVC Type")?,
            layer_id: read_u8(&mut bits, LAYER_ID_BITS, "HEVC LayerId")?,
            tid: read_u8(&mut bits, TID_BITS, "HEVC TID")?,
        })
    }
}

impl Serialize for PayloadHeader {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        NAL_HEADER_LEN
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, NAL_HEADER_LEN, "HEVC NAL unit header")?;
        self.write(&mut BitWriter::new(buf))?;
        Ok(NAL_HEADER_LEN)
    }
}

fn read_flag(bits: &mut BitReader<'_>, what: &'static str) -> Result<bool> {
    bits.read_bool(what).map_err(BitError::into_error)
}

fn read_u8(bits: &mut BitReader<'_>, width: u32, what: &'static str) -> Result<u8> {
    let value = bits
        .read_bits(width, what)
        .map_err(BitError::into_error::<Error>)?;
    u8::try_from(value).map_err(|_| invalid(what, value, "wider than one octet"))
}

fn invalid(field: &'static str, value: u64, reason: &'static str) -> Error {
    Error::InvalidValue(InvalidValue::new(field, value, reason))
}

fn nal_unit_header(nal: &[u8]) -> Result<PayloadHeader> {
    let header = PayloadHeader::parse(nal)?;
    if header.unit_type > NAL_TYPE_MAX_UNIT {
        return Err(invalid(
            "nal_unit_type",
            u64::from(header.unit_type),
            "48 to 63 are payload structures, not NAL units",
        ));
    }
    Ok(header)
}

/// A single NAL unit packet: the NAL unit's own header is the payload header
/// (RFC 7798 §4.4.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct SingleNalUnit<'a> {
    header: PayloadHeader,
    body: &'a [u8],
}

impl<'a> SingleNalUnit<'a> {
    /// The packet that carries `nal`, a whole NAL unit with its header.
    ///
    /// # Errors
    ///
    /// [`Error::BufferTooShort`] for a NAL unit without its two-octet header
    /// and [`Error::InvalidValue`] for a type above [`NAL_TYPE_MAX_UNIT`].
    pub fn new(nal: &'a [u8]) -> Result<Self> {
        Ok(Self {
            header: nal_unit_header(nal)?,
            body: &nal[NAL_HEADER_LEN..],
        })
    }

    /// The NAL unit's header.
    #[must_use]
    pub fn header(&self) -> PayloadHeader {
        self.header
    }

    /// The NAL unit after its header.
    #[must_use]
    pub fn body(&self) -> &'a [u8] {
        self.body
    }
}

/// An aggregation packet: two or more NAL units of one access unit (RFC 7798
/// §4.4.2).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AggregationPacket<'a> {
    header: PayloadHeader,
    units: Vec<&'a [u8]>,
}

impl<'a> AggregationPacket<'a> {
    /// The packet that carries `units`, whole NAL units in decoding order. Its
    /// header takes the `F` of any unit and the lowest `LayerId` and `TID` of
    /// them all (RFC 7798 §4.4.2).
    ///
    /// # Errors
    ///
    /// [`Error::InvalidValue`] for fewer than two units or a unit whose type
    /// is above [`NAL_TYPE_MAX_UNIT`], [`Error::BufferTooShort`] for a unit
    /// without its header and [`Error::FieldOverflow`] for one longer than the
    /// 16-bit size field can state.
    pub fn new(units: Vec<&'a [u8]>) -> Result<Self> {
        let mut header: Option<PayloadHeader> = None;
        for unit in &units {
            let next = nal_unit_header(unit)?;
            fit_u16(unit.len(), "HEVC AP NALU size")?;
            header = Some(header.map_or(next, |lowest| PayloadHeader {
                forbidden: lowest.forbidden || next.forbidden,
                unit_type: lowest.unit_type,
                layer_id: lowest.layer_id.min(next.layer_id),
                tid: lowest.tid.min(next.tid),
            }));
        }
        let header = header
            .filter(|_| units.len() >= AP_UNITS_MIN)
            .ok_or_else(|| too_few_units(units.len()))?;
        Ok(Self {
            header: header.with_type(NAL_TYPE_AP),
            units,
        })
    }

    /// The payload header (Type 48).
    #[must_use]
    pub fn header(&self) -> PayloadHeader {
        self.header
    }

    /// The NAL units in order, each with its header.
    #[must_use]
    pub fn units(&self) -> &[&'a [u8]] {
        &self.units
    }

    fn parse_body(header: PayloadHeader, body: &'a [u8]) -> Result<Self> {
        let mut reader = Reader::new(body);
        let mut units = Vec::new();
        while reader.remaining() > 0 {
            let size = usize::from(reader.u16("HEVC AP NALU size")?);
            let unit = reader.bytes(size, "HEVC AP NAL unit")?;
            nal_unit_header(unit)?;
            units.push(unit);
        }
        if units.len() < AP_UNITS_MIN {
            return Err(too_few_units(units.len()));
        }
        Ok(Self { header, units })
    }
}

fn too_few_units(count: usize) -> Error {
    invalid(
        "HEVC AP aggregation units",
        count as u64,
        "an aggregation packet carries at least two",
    )
}

/// A fragmentation unit: part of one NAL unit (RFC 7798 §4.4.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct FragmentationUnit<'a> {
    header: PayloadHeader,
    start: bool,
    end: bool,
    fu_type: u8,
    body: &'a [u8],
}

impl<'a> FragmentationUnit<'a> {
    /// The payload header (Type 49, the `F`, `LayerId` and `TID` of the
    /// fragmented NAL unit).
    #[must_use]
    pub fn header(&self) -> PayloadHeader {
        self.header
    }

    /// `S`: this fragment starts the NAL unit.
    #[must_use]
    pub fn is_start(&self) -> bool {
        self.start
    }

    /// `E`: this fragment ends the NAL unit.
    #[must_use]
    pub fn is_end(&self) -> bool {
        self.end
    }

    /// The header of the fragmented NAL unit, rebuilt from the payload header
    /// and `FuType`.
    #[must_use]
    pub fn nal_header(&self) -> PayloadHeader {
        self.header.with_type(self.fu_type)
    }

    /// The bytes of the NAL unit this fragment carries.
    #[must_use]
    pub fn body(&self) -> &'a [u8] {
        self.body
    }

    fn parse_body(header: PayloadHeader, body: &'a [u8]) -> Result<Self> {
        need_in(body, 1, "HEVC FU header")?;
        let mut bits = BitReader::new(body);
        let start = read_flag(&mut bits, "HEVC FU S")?;
        let end = read_flag(&mut bits, "HEVC FU E")?;
        let fu_type = read_u8(&mut bits, TYPE_BITS, "HEVC FuType")?;
        if start && end {
            return Err(invalid(
                "HEVC FU S and E",
                u64::from(body[0]),
                "a whole NAL unit is never sent in one FU",
            ));
        }
        if fu_type > NAL_TYPE_MAX_UNIT {
            return Err(invalid(
                "HEVC FuType",
                u64::from(fu_type),
                "48 to 63 are payload structures, not NAL units",
            ));
        }
        need_in(body, 1 + 1, "HEVC FU payload")?;
        Ok(Self {
            header,
            start,
            end,
            fu_type,
            body: &body[1..],
        })
    }

    fn fu_header(&self) -> Result<u8> {
        fu_header_octet(self.start, self.end, self.fu_type)
    }
}

fn fu_header_octet(start: bool, end: bool, fu_type: u8) -> Result<u8> {
    let mut octet = [0u8; 1];
    let mut bits = BitWriter::new(&mut octet);
    bits.write_field::<Error>(u64::from(start), 1, "HEVC FU S")?;
    bits.write_field::<Error>(u64::from(end), 1, "HEVC FU E")?;
    bits.write_field::<Error>(u64::from(fu_type), TYPE_BITS, "HEVC FuType")?;
    Ok(octet[0])
}

/// The payload structures that carry NAL units, alone in a packet or inside a
/// PACI (RFC 7798 §4.4).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Structure<'a> {
    /// A single NAL unit packet (§4.4.1).
    Single(SingleNalUnit<'a>),
    /// An aggregation packet (§4.4.2).
    Aggregation(AggregationPacket<'a>),
    /// A fragmentation unit (§4.4.3).
    Fragment(FragmentationUnit<'a>),
}

impl<'a> Structure<'a> {
    /// The structure's RFC 7798 name.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Single(_) => "single NAL unit packet",
            Self::Aggregation(_) => "AP",
            Self::Fragment(_) => "FU",
        }
    }

    /// The structure's payload header.
    #[must_use]
    pub fn header(&self) -> PayloadHeader {
        match self {
            Self::Single(single) => single.header,
            Self::Aggregation(ap) => ap.header,
            Self::Fragment(fu) => fu.header,
        }
    }

    fn parse_body(header: PayloadHeader, body: &'a [u8]) -> Result<Self> {
        match header.unit_type {
            0..=NAL_TYPE_MAX_UNIT => Ok(Self::Single(SingleNalUnit { header, body })),
            NAL_TYPE_AP => AggregationPacket::parse_body(header, body).map(Self::Aggregation),
            NAL_TYPE_FU => FragmentationUnit::parse_body(header, body).map(Self::Fragment),
            other => Err(invalid(
                "HEVC payload structure type",
                u64::from(other),
                "neither a NAL unit, an AP nor an FU",
            )),
        }
    }

    fn body_len(&self) -> usize {
        match self {
            Self::Single(single) => single.body.len(),
            Self::Aggregation(ap) => ap.units.iter().map(|unit| AP_SIZE_LEN + unit.len()).sum(),
            Self::Fragment(fu) => 1 + fu.body.len(),
        }
    }

    fn write_body(&self, buf: &mut [u8]) -> Result<()> {
        let mut writer = Writer::new(buf);
        match self {
            Self::Single(single) => writer.bytes(single.body, "HEVC NAL unit")?,
            Self::Aggregation(ap) => {
                for unit in &ap.units {
                    writer.u16(
                        fit_u16(unit.len(), "HEVC AP NALU size")?,
                        "HEVC AP NALU size",
                    )?;
                    writer.bytes(unit, "HEVC AP NAL unit")?;
                }
            }
            Self::Fragment(fu) => {
                writer.u8(fu.fu_header()?, "HEVC FU header")?;
                writer.bytes(fu.body, "HEVC FU payload")?;
            }
        }
        Ok(())
    }
}

broadcast_core::impl_spec_display!(Structure<'_>);

/// A PACI carrying packet: another structure with a payload header extension
/// in front of it (RFC 7798 §4.4.4 Figure 11).
///
/// The carried structure's own header is not in the packet: `A` holds its `F`,
/// `cType` its `Type`, and the packet's payload header its `LayerId` and
/// `TID`. A PACI cannot carry another PACI (§4.4.4: a single NAL unit, an FU
/// or an AP).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Paci<'a> {
    forbidden: bool,
    extensions: [bool; PACI_EXTENSION_FLAGS],
    reserved_y: bool,
    phes: &'a [u8],
    payload: Structure<'a>,
}

const PACI_EXTENSION_FLAGS: usize = 3;

impl<'a> Paci<'a> {
    /// The packet that carries `payload` behind `phes`. `temporal_scalability`
    /// is `F0`: the PHES starts with a TSCI (RFC 7798 §4.5).
    ///
    /// # Errors
    ///
    /// [`Error::InvalidValue`] for a PHES longer than [`PACI_PHES_MAX`].
    pub fn new(payload: Structure<'a>, temporal_scalability: bool, phes: &'a [u8]) -> Result<Self> {
        if phes.len() > PACI_PHES_MAX {
            return Err(invalid(
                "HEVC PACI PHSsize",
                phes.len() as u64,
                "the five-bit field states at most 31 octets",
            ));
        }
        Ok(Self {
            forbidden: false,
            extensions: [temporal_scalability, false, false],
            reserved_y: false,
            phes,
            payload,
        })
    }

    /// `F0`: the PHES starts with a temporal scalability support extension.
    #[must_use]
    pub fn temporal_scalability(&self) -> bool {
        self.extensions[0]
    }

    /// The payload header extension structure, verbatim.
    #[must_use]
    pub fn phes(&self) -> &'a [u8] {
        self.phes
    }

    /// The carried structure, its payload header restored.
    #[must_use]
    pub fn payload(&self) -> &Structure<'a> {
        &self.payload
    }

    fn parse_body(header: PayloadHeader, body: &'a [u8]) -> Result<Self> {
        need_in(body, PACI_FIELDS_LEN, "HEVC PACI fields")?;
        let mut bits = BitReader::new(body);
        let inner = PayloadHeader {
            forbidden: read_flag(&mut bits, "HEVC PACI A")?,
            unit_type: read_u8(&mut bits, TYPE_BITS, "HEVC PACI cType")?,
            ..header
        };
        let phes_len = usize::from(read_u8(&mut bits, PHSSIZE_BITS, "HEVC PACI PHSsize")?);
        let mut extensions = [false; PACI_EXTENSION_FLAGS];
        for flag in &mut extensions {
            *flag = read_flag(&mut bits, "HEVC PACI F0..2")?;
        }
        let reserved_y = read_flag(&mut bits, "HEVC PACI Y")?;
        let rest = &body[PACI_FIELDS_LEN..];
        need_in(rest, phes_len, "HEVC PACI PHES")?;
        let (phes, rest) = rest.split_at(phes_len);
        Ok(Self {
            forbidden: header.forbidden,
            extensions,
            reserved_y,
            phes,
            payload: Structure::parse_body(inner, rest)?,
        })
    }

    fn header(&self) -> PayloadHeader {
        PayloadHeader {
            forbidden: self.forbidden,
            ..self.payload.header().with_type(NAL_TYPE_PACI)
        }
    }

    fn write_fields(&self, buf: &mut [u8]) -> Result<()> {
        let inner = self.payload.header();
        let mut bits = BitWriter::new(buf);
        bits.write_field::<Error>(u64::from(inner.forbidden), 1, "HEVC PACI A")?;
        bits.write_field::<Error>(u64::from(inner.unit_type), TYPE_BITS, "HEVC PACI cType")?;
        bits.write_field::<Error>(self.phes.len() as u64, PHSSIZE_BITS, "HEVC PACI PHSsize")?;
        for flag in self.extensions {
            bits.write_field::<Error>(u64::from(flag), 1, "HEVC PACI F0..2")?;
        }
        bits.write_field::<Error>(u64::from(self.reserved_y), 1, "HEVC PACI Y")
    }
}

/// One RTP packet's H.265 payload (RFC 7798 §4.4).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Payload<'a> {
    /// A single NAL unit packet, an AP or an FU.
    Structure(Structure<'a>),
    /// One of those behind a payload header extension.
    Paci(Paci<'a>),
}

impl Payload<'_> {
    /// The payload structure's RFC 7798 name.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Structure(structure) => structure.name(),
            Self::Paci(_) => "PACI",
        }
    }
}

broadcast_core::impl_spec_display!(Payload<'_>);

impl<'a> Parse<'a> for Payload<'a> {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let header = PayloadHeader::parse(bytes)?;
        let body = &bytes[NAL_HEADER_LEN..];
        if header.unit_type == NAL_TYPE_PACI {
            Paci::parse_body(header, body).map(Self::Paci)
        } else {
            Structure::parse_body(header, body).map(Self::Structure)
        }
    }
}

impl Serialize for Payload<'_> {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        match self {
            Self::Structure(structure) => NAL_HEADER_LEN + structure.body_len(),
            Self::Paci(paci) => PACI_HEADER_LEN + paci.phes.len() + paci.payload.body_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "HEVC RTP payload")?;
        let (head, body) = buf[..len].split_at_mut(NAL_HEADER_LEN);
        match self {
            Self::Structure(structure) => {
                structure.header().serialize_into(head)?;
                structure.write_body(body)?;
            }
            Self::Paci(paci) => {
                paci.header().serialize_into(head)?;
                let (fields, rest) = body.split_at_mut(PACI_FIELDS_LEN);
                paci.write_fields(fields)?;
                let (phes, rest) = rest.split_at_mut(paci.phes.len());
                phes.copy_from_slice(paci.phes);
                paci.payload.write_body(rest)?;
            }
        }
        Ok(len)
    }
}

/// The payload of an aggregation packet that carries `nals` (RFC 7798
/// §4.4.2).
///
/// # Errors
///
/// As [`AggregationPacket::new`].
pub fn ap<N: AsRef<[u8]>>(nals: &[N]) -> Result<Vec<u8>> {
    let units = nals.iter().map(AsRef::as_ref).collect();
    Payload::Structure(Structure::Aggregation(AggregationPacket::new(units)?)).try_to_bytes()
}

/// One FU packet's share of a NAL unit (RFC 7798 §4.4.3): the octets that lead
/// the payload and the range of the NAL unit that follows them.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FuFragment {
    /// The payload header and the FU header.
    pub head: [u8; FU_HEADER_LEN],
    /// Where this fragment's bytes sit in the NAL unit passed to [`fu`] (the
    /// NAL unit header is never part of a fragment).
    pub range: Range<usize>,
}

/// Split one NAL unit into FU fragments of at most `budget` body bytes each
/// (RFC 7798 §4.4.3).
///
/// # Errors
///
/// [`Error::BufferTooShort`] for a NAL unit without its two-octet header, and
/// [`Error::InvalidValue`] for a zero `budget`, a type above
/// [`NAL_TYPE_MAX_UNIT`], or a NAL unit that fits one fragment: a whole NAL
/// unit is sent as a single NAL unit packet, never as one FU.
pub fn fu(nal: &[u8], budget: usize) -> Result<Vec<FuFragment>> {
    let header = nal_unit_header(nal)?;
    if budget == 0 {
        return Err(invalid(
            "HEVC FU budget",
            0,
            "a fragment needs at least one body byte",
        ));
    }
    let body_len = nal.len() - NAL_HEADER_LEN;
    if body_len <= budget {
        return Err(invalid(
            "HEVC FU budget",
            budget as u64,
            "the NAL unit fits one packet and must not be fragmented",
        ));
    }
    let [first, second] = header.with_type(NAL_TYPE_FU).octets()?;
    let chunks = super::chunks(body_len, budget);
    let last = chunks.len() - 1;
    chunks
        .into_iter()
        .enumerate()
        .map(|(n, body)| {
            Ok(FuFragment {
                head: [
                    first,
                    second,
                    fu_header_octet(n == 0, n == last, header.unit_type)?,
                ],
                range: body.start + NAL_HEADER_LEN..body.end + NAL_HEADER_LEN,
            })
        })
        .collect()
}

/// The parameter sets an H.265 `a=fmtp` carries out of band, each a list of
/// NAL units (RFC 7798 §7.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct SpropParameterSets<'a> {
    /// `sprop-vps`: video parameter set NAL units.
    pub vps: &'a [&'a [u8]],
    /// `sprop-sps`: sequence parameter set NAL units.
    pub sps: &'a [&'a [u8]],
    /// `sprop-pps`: picture parameter set NAL units.
    pub pps: &'a [&'a [u8]],
}

impl<'a> SpropParameterSets<'a> {
    /// Parameter sets from the three lists.
    #[must_use]
    pub fn new(vps: &'a [&'a [u8]], sps: &'a [&'a [u8]], pps: &'a [&'a [u8]]) -> Self {
        Self { vps, sps, pps }
    }
}

/// The SDP `a=fmtp` value of an H.265 stream (RFC 7798 §7.1, §7.2.1): the
/// payload type, a space, then `sprop-vps`, `sprop-sps` and `sprop-pps`, each
/// a comma-separated list of base64 NAL units, `; `-joined. A parameter with
/// no NAL unit is left out; `None` when there is no parameter to state, since
/// an `a=fmtp` line then has nothing to say.
#[must_use]
pub fn fmtp(payload_type: u8, sprop: &SpropParameterSets<'_>) -> Option<String> {
    let parameters: Vec<String> = [
        ("sprop-vps", sprop.vps),
        ("sprop-sps", sprop.sps),
        ("sprop-pps", sprop.pps),
    ]
    .into_iter()
    .filter(|(_, nals)| !nals.is_empty())
    .map(|(name, nals)| {
        let values: Vec<String> = nals.iter().map(|nal| base64_encode(nal)).collect();
        format!("{name}={}", values.join(","))
    })
    .collect();
    (!parameters.is_empty()).then(|| format!("{payload_type} {}", parameters.join("; ")))
}

const GAP_WHAT: &str = "H.265 access unit with a lost RTP packet";
const MALFORMED_WHAT: &str = "H.265 access unit with a malformed RTP payload";
const AP_SALVAGED_WHAT: &str =
    "H.265 aggregation packet that breaks RFC 7798 section 4.4.2 (units that parsed were kept)";

/// One access unit read back from its RTP packets.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AccessUnit {
    /// The raw 32-bit RTP timestamp of the unit's packets (RFC 3550 §5.1).
    pub timestamp: u32,
    /// Whether the unit is a random-access point: it holds an IRAP
    /// slice. After a gap that may have taken its parameter sets the unit counts
    /// only if it still holds a set of each kind: this reader does not know the
    /// session description, or which earlier set is in force.
    pub is_sync: bool,
    /// The unit's NAL units in order, each with its two-octet NAL header.
    pub nals: Vec<Vec<u8>>,
}

/// Reassemble access units from whole RTP packets in sequence order: single
/// NAL unit packets, APs, FU runs, and any of them in a PACI (RFC 7798 §4.4,
/// §6). The stream must not carry decoding order numbers (see the
/// [module documentation](self#not-supported)).
///
/// A unit ends at a marker bit or a timestamp change. A unit that a
/// sequence-number gap damaged is discarded whole, and so is the unit after the
/// gap unless its slices are all there ([`super::boundary`] has the rule); one
/// that may lack what goes before its slices is delivered and reported at
/// [`Severity::Informational`](broadcast_core::damage::Severity). The last unit is discarded when the stream marks its unit ends and
/// that one has no marker. A packet with an empty payload is received, not
/// lost: it advances the sequence tracking and carries no media.
/// A malformed payload, or one of a type RFC 7798 does not define (51 to 63),
/// costs its whole access unit: every packet of that timestamp is discarded
/// rather than delivered with a NAL unit missing. The exception is an
/// aggregation packet that breaks RFC 7798 §4.4.2 (one unit, or a size or unit
/// that breaks off): the units before the break are kept and the packet is
/// reported as `MediaUnitDamaged`. A unit whose
/// FUs do not form whole NAL units (one with no start, or a run that never ends)
/// is discarded too.
///
/// # Errors
///
/// The RTP header's own error for an unparseable packet.
pub fn reassemble(packets: &[Vec<u8>]) -> Result<Vec<AccessUnit>> {
    reassemble_reporting(packets).map(|reassembly| reassembly.units)
}

/// [`reassemble`], with a [`Damage`] report for every access unit discarded and
/// for every sequence-number gap. A unit a gap cost is named by its RTP
/// timestamp, the report's
/// [`media_time`](broadcast_core::damage::DamageLocation::media_time) on the
/// 90 kHz clock.
///
/// # Errors
///
/// As [`reassemble`].
pub fn reassemble_reporting(packets: &[Vec<u8>]) -> Result<Reassembly<AccessUnit>> {
    reassemble_with(packets, UnitBoundaries::new())
}

/// [`reassemble_reporting`] for packets whose first unit's start another reader
/// has judged, for a caller that finds the unit boundaries itself with
/// [`UnitBoundaries`].
///
/// # Errors
///
/// As [`reassemble`].
pub fn reassemble_from(packets: &[Vec<u8>], first: UnitHead) -> Result<Reassembly<AccessUnit>> {
    reassemble_with(packets, UnitBoundaries::resuming(first))
}

fn reassemble_with(
    packets: &[Vec<u8>],
    boundaries: UnitBoundaries,
) -> Result<Reassembly<AccessUnit>> {
    nal::reassemble_with(
        packets,
        boundaries,
        &NalFormat {
            gap_what: GAP_WHAT,
            unit_start,
            parse_payload: payload_step,
            role,
            pairs_fields: false,
            make_unit: |timestamp, nals, start_known| {
                let headers = || nals.iter().filter_map(|nal| PayloadHeader::parse(nal).ok());
                let holds = |kind| headers().any(|header| header.unit_type == kind);
                AccessUnit {
                    timestamp,
                    is_sync: headers().any(|header| header.is_irap())
                        && (start_known
                            || (holds(NAL_TYPE_VPS) && holds(NAL_TYPE_SPS) && holds(NAL_TYPE_PPS))),
                    nals,
                }
            },
        },
    )
}

/// The place of an RTP payload in its access unit: an access unit delimiter
/// opens it (ITU-T H.265 §7.4.2.4.4); a fragment without the start bit and a
/// slice segment whose `first_slice_segment_in_pic_flag` is 0 continue it.
#[must_use]
pub fn unit_start(payload: &[u8]) -> UnitStart {
    let structure = match Payload::parse(payload) {
        Ok(Payload::Structure(structure)) => structure,
        Ok(Payload::Paci(paci)) => paci.payload,
        Err(_) => return UnitStart::MayOpen,
    };
    let (header, body) = match &structure {
        Structure::Single(single) => (single.header, single.body),
        Structure::Aggregation(ap) => match ap.units.first() {
            Some(unit) => match SingleNalUnit::new(unit) {
                Ok(first) => (first.header, first.body),
                Err(_) => return UnitStart::MayOpen,
            },
            None => return UnitStart::MayOpen,
        },
        Structure::Fragment(fu) if fu.start => (fu.nal_header(), fu.body),
        Structure::Fragment(_) => return UnitStart::Continues,
    };
    match header.unit_type {
        NAL_TYPE_AUD => UnitStart::Opens,
        0..=NAL_TYPE_VCL_LAST if nal::slice_place(body) == SlicePlace::Later => {
            UnitStart::Continues
        }
        _ => UnitStart::MayOpen,
    }
}

/// What a NAL unit is to its picture: a slice segment, placed by its
/// `first_slice_segment_in_pic_flag` (ITU-T H.265 §7.3.6.1), or one of those
/// §7.4.2.4.4 puts before the slices. The fields of a frame are pictures, and
/// access units, of their own.
fn role(nal: &[u8]) -> NalRole {
    let Ok(header) = PayloadHeader::parse(nal) else {
        return NalRole::Other;
    };
    match header.unit_type {
        0..=NAL_TYPE_VCL_LAST => NalRole::Slice(nal::slice_place(&nal[NAL_HEADER_LEN..])),
        NAL_TYPE_VPS..=NAL_TYPE_AUD | NAL_TYPE_PREFIX_SEI => NalRole::BeforeSlices,
        _ => NalRole::Other,
    }
}

/// The units of an aggregation packet that do not parse as a whole (fewer than two units,
/// RFC 7798 §4.4.2, or a size or unit that breaks off), up to the first one that does not
/// read: the receiver keeps what it can, the sender broke the rule.
fn salvage_aggregation(payload: &[u8]) -> Vec<&[u8]> {
    let mut units = Vec::new();
    let Some(body) = payload.get(NAL_HEADER_LEN..) else {
        return units;
    };
    if PayloadHeader::parse(payload).is_ok_and(|header| header.unit_type == NAL_TYPE_AP) {
        let mut reader = Reader::new(body);
        while reader.remaining() > 0 {
            let Ok(size) = reader.u16("HEVC AP NALU size") else {
                break;
            };
            let Ok(unit) = reader.bytes(usize::from(size), "HEVC AP NAL unit") else {
                break;
            };
            if nal_unit_header(unit).is_err() {
                break;
            }
            units.push(unit);
        }
    }
    units
}

/// How many NAL units reassembly takes from `payload`: those of an aggregation packet (as far
/// as it reads), one for a single NAL unit packet or the start of a fragmentation unit, none
/// for the rest of one. Counted without copying a unit, so a reader can charge the memory a run
/// of tiny units takes ([`NAL_UNIT_OVERHEAD`](super::NAL_UNIT_OVERHEAD)) before it reassembles.
#[must_use]
pub fn nal_units(payload: &[u8]) -> usize {
    fn of(structure: &Structure<'_>) -> usize {
        match structure {
            Structure::Single(_) => 1,
            Structure::Aggregation(ap) => ap.units.len(),
            Structure::Fragment(fu) => usize::from(fu.start),
        }
    }
    match Payload::parse(payload) {
        Ok(Payload::Structure(structure)) => of(&structure),
        Ok(Payload::Paci(paci)) => of(&paci.payload),
        Err(_) => salvage_aggregation(payload).len(),
    }
}

fn payload_step<'a>(
    context: &ParseContext<'a>,
    damage: &mut Vec<Damage>,
) -> Result<PayloadStep<'a>> {
    let structure = match Payload::parse(context.payload) {
        Ok(Payload::Structure(structure)) => structure,
        Ok(Payload::Paci(paci)) => paci.payload,
        Err(_) => {
            let units = salvage_aggregation(context.payload);
            if units.is_empty() {
                damage.push(unit_dropped(MALFORMED_WHAT, context.index));
                return Ok(PayloadStep::Unsupported);
            }
            damage.push(
                Damage::new(
                    DamageKind::MediaUnitDamaged,
                    Severity::Degraded,
                    AP_SALVAGED_WHAT,
                )
                .with_ordinal(context.index as u64),
            );
            return Ok(PayloadStep::Nals(
                units.into_iter().map(<[u8]>::to_vec).collect(),
            ));
        }
    };
    Ok(match structure {
        Structure::Single(single) => {
            let mut nal = Vec::with_capacity(NAL_HEADER_LEN + single.body.len());
            nal.extend_from_slice(&single.header.octets()?);
            nal.extend_from_slice(single.body);
            PayloadStep::Nals(alloc::vec![nal])
        }
        Structure::Aggregation(ap) => {
            PayloadStep::Nals(ap.units.iter().map(|unit| unit.to_vec()).collect())
        }
        Structure::Fragment(fu) if fu.start => PayloadStep::FragmentStart {
            header: FragHeader::Two(fu.nal_header().octets()?),
            body: fu.body,
            ends: fu.end,
        },
        Structure::Fragment(fu) => PayloadStep::Fragment {
            body: fu.body,
            ends: fu.end,
        },
    })
}
