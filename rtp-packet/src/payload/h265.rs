//! H.265 over RTP — RFC 7798: the single NAL unit packet (§4.4.1), the
//! aggregation packet AP (§4.4.2), the fragmentation unit FU (§4.4.3), the
//! PACI carrying packet (§4.4.4), the DONL/DOND decoding order fields (§4.6)
//! and the access-unit reassembly that reads them back
//! (`private/specs-verified/ietf/specs/rfc7798_rtp_hevc.txt`, extracted to
//! `private/specs-verified/rtp/hevc-rtp/rfc7798-extract.md`).
//!
//! Sans-IO and codec-agnostic beyond the two-octet NAL unit header (F, Type,
//! LayerId, TID: RFC 7798 §1.1.4): a NAL unit goes in as a byte slice and
//! comes out as a payload, so a caller keeps its own buffer ownership.
//!
//! When the caller declares `sprop-max-don-diff` greater than 0 the packets
//! carry the DONL/DOND decoding order fields and may arrive out of decoding
//! order: [`reassemble_with_don`] reorders them by absolute decoding order
//! number (RFC 7798 §4.6, §6), holding up to the caller's bound.

use super::nal::{self, ParseContext, PayloadStep};
use super::{Reassembly, unit_dropped};
use crate::error::{Error, Result};
use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use broadcast_common::base64::base64_encode;
use broadcast_core::Parse;
use broadcast_core::damage::Damage;
use broadcast_core::error::InvalidValue;
use core::ops::Range;

/// Payload header first octet of a PACI packet (Type 50, F=0).
const RTP_PAYLOAD_PACI_TYPE_OCTET: u8 = (NAL_TYPE_PACI << 1) & NAL_TYPE_MASK;
/// `F` (forbidden_zero_bit) mask of the payload header's first octet.
pub const NAL_FORBIDDEN_MASK: u8 = 0x80;
/// `Type` (`nal_unit_type`) mask of the first octet.
pub const NAL_TYPE_MASK: u8 = 0x7E;
/// `LayerId` (`nuh_layer_id`) mask of the second octet.
pub const NAL_LAYER_ID_MASK: u8 = 0xF8;
/// `TID` (`nuh_temporal_id_plus1`) mask of the second octet.
pub const NAL_TID_MASK: u8 = 0x07;
/// Length of the two-octet NAL unit header / payload header (RFC 7798 §1.1.4).
pub const NAL_HEADER_LEN: usize = 2;
/// Aggregation packet payload header Type (RFC 7798 §4.4.2).
pub const NAL_TYPE_AP: u8 = 48;
/// Fragmentation unit payload header Type (RFC 7798 §4.4.3).
pub const NAL_TYPE_FU: u8 = 49;
/// PACI carrying packet payload header Type (RFC 7798 §4.4.4).
pub const NAL_TYPE_PACI: u8 = 50;
/// Highest `nal_unit_type` of a NAL unit proper; 48..=63 are NAL-unit-like
/// structures (RFC 7798 §6).
pub const NAL_TYPE_MAX_UNIT: u8 = 47;
/// Type of a coded slice of an IDR picture with no leading pictures (ITU-T
/// H.265 Table 7-1).
pub const NAL_TYPE_IDR_W_RADL: u8 = 19;
/// Type of a coded slice of an IDR picture with leading pictures (ITU-T H.265
/// Table 7-1).
pub const NAL_TYPE_IDR_N_LP: u8 = 20;
/// First IRAP picture type: BLA_W_LP (ITU-T H.265 Table 7-1).
pub const NAL_TYPE_BLA_W_LP: u8 = 16;
/// Last IRAP picture type (CRA_NUT, ITU-T H.265 Table 7-1).
pub const NAL_TYPE_RSV_IRAP_VCL23: u8 = 23;
/// FU header `S` (start) bit (RFC 7798 §4.4.3 Figure 10).
pub const FU_START_MASK: u8 = 0x80;
/// FU header `E` (end) bit (RFC 7798 §4.4.3 Figure 10).
pub const FU_END_MASK: u8 = 0x40;
/// FU header `FuType` mask (RFC 7798 §4.4.3 Figure 10).
pub const FU_TYPE_MASK: u8 = 0x3F;
/// Width of the DONL/DOND decoding order field (RFC 7798 §4.6).
pub const DON_LEN: usize = 2;
/// Width of an AP aggregation unit's NALU size field (RFC 7798 §4.4.2).
pub const AP_SIZE_LEN: usize = 2;
/// The payload header and FU header that lead every FU payload.
pub const FU_HEADER_LEN: usize = NAL_HEADER_LEN + 1;
/// Payload header and the A/cType/PHSsize/F/Y octet that lead a PACI (§4.4.4).
pub const PACI_HEADER_LEN: usize = NAL_HEADER_LEN + 1;
/// Largest `PHSsize` a PACI may declare (RFC 7798 §4.4.4: at most 32 octets).
pub const PACI_PHES_MAX: usize = 32;
/// `PHSsize` bits of the PACI's third octet.
const PACI_PHSSIZE_MASK: u8 = 0x1F;
/// `cType` bits of the PACI's third octet.
const PACI_CTYPE_MASK: u8 = 0x7E;
/// `A` bit (the PACI payload's `F`) of the PACI's third octet.
const PACI_A_MASK: u8 = 0x80;
/// A DON step at or beyond this distance steps backward (RFC 7798 §4.6).
const DON_BACKWARD_STEP: u32 = (u16::MAX as u32) >> 1;
/// The DON modulus, one past the largest `u16`.
const DON_MODULUS: u32 = (u16::MAX as u32) + 1;
/// Shift of a header's `LayerId` in the second octet.
const LAYER_ID_SHIFT: u32 = 3;
/// Shift of a header's `Type` in the first octet.
const TYPE_SHIFT: u32 = 1;
/// Smallest number of aggregation units an AP carries (RFC 7798 §4.4.2).
const AP_UNITS_MIN: usize = 2;
/// Index of the FU header octet after the payload header.
const FU_HEADER_INDEX: usize = NAL_HEADER_LEN;
/// Index of the PACI control octet after the payload header.
const PACI_CONTROL_INDEX: usize = NAL_HEADER_LEN;

/// Split a payload header (two octets) into its `F`, `Type`, `LayerId` and
/// `TID` fields (RFC 7798 §1.1.4).
#[must_use]
pub fn payload_header(octets: [u8; NAL_HEADER_LEN]) -> PayloadHeader {
    PayloadHeader {
        forbidden: octets[0] & NAL_FORBIDDEN_MASK,
        unit_type: (octets[0] & NAL_TYPE_MASK) >> TYPE_SHIFT,
        layer_id: (octets[1] & NAL_LAYER_ID_MASK) >> LAYER_ID_SHIFT,
        tid: octets[1] & NAL_TID_MASK,
    }
}

/// The two-octet NAL unit header (RFC 7798 §1.1.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct PayloadHeader {
    /// `F` bit, kept as its mask bit (0 or `0x80`).
    pub forbidden: u8,
    /// `nal_unit_type`.
    pub unit_type: u8,
    /// `nuh_layer_id`.
    pub layer_id: u8,
    /// `nuh_temporal_id_plus1`.
    pub tid: u8,
}

impl PayloadHeader {
    /// A header from its fields; `forbidden` is masked to its bit, `unit_type`
    /// to six bits, `layer_id` to six bits and `tid` to three.
    #[must_use]
    pub fn new(forbidden: u8, unit_type: u8, layer_id: u8, tid: u8) -> Self {
        Self {
            forbidden: forbidden & NAL_FORBIDDEN_MASK,
            unit_type: unit_type & (NAL_TYPE_MASK >> 1),
            layer_id: layer_id & (NAL_LAYER_ID_MASK >> LAYER_ID_SHIFT),
            tid: tid & NAL_TID_MASK,
        }
    }

    /// The two wire octets.
    #[must_use]
    pub fn octets(&self) -> [u8; NAL_HEADER_LEN] {
        let first = (self.forbidden & NAL_FORBIDDEN_MASK)
            | ((self.unit_type << TYPE_SHIFT) & NAL_TYPE_MASK);
        let second =
            ((self.layer_id << LAYER_ID_SHIFT) & NAL_LAYER_ID_MASK) | (self.tid & NAL_TID_MASK);
        [first, second]
    }

    /// Whether `unit_type` is an IRAP picture type (BLA_W_LP..=RSV_IRAP_VCL23).
    #[must_use]
    pub fn is_irap(&self) -> bool {
        (NAL_TYPE_BLA_W_LP..=NAL_TYPE_RSV_IRAP_VCL23).contains(&self.unit_type)
    }
}

/// The SDP `a=fmtp` value of an H.265 stream (RFC 7798 §7.1, §7.2.1): the
/// payload type, then `sprop-vps`, `sprop-sps` and `sprop-pps`, each a
/// comma-separated list of base64 NAL units, `; `-joined. A parameter with no
/// NAL unit is left out, leaving only the payload type when there are none.
#[must_use]
pub fn fmtp(payload_type: u8, sprop: &SpropParameterSets<'_>) -> String {
    let mut out = format!("{payload_type}");
    for (name, nals) in [
        ("sprop-vps", sprop.vps),
        ("sprop-sps", sprop.sps),
        ("sprop-pps", sprop.pps),
    ] {
        if nals.is_empty() {
            continue;
        }
        out.push_str("; ");
        out.push_str(name);
        out.push('=');
        for (index, nal) in nals.iter().enumerate() {
            if index > 0 {
                out.push(',');
            }
            out.push_str(&base64_encode(nal));
        }
    }
    out
}

/// The out-of-band parameter sets an H.265 SDP `a=fmtp` carries (RFC 7798
/// §7.1): `sprop-vps`, `sprop-sps` and `sprop-pps`, each a list of NAL units.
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

    /// No parameter sets.
    #[must_use]
    pub fn none() -> Self {
        Self::default()
    }
}

/// The payload of a single NAL unit packet (RFC 7798 §4.4.1): the two-octet
/// payload header, the conditional DONL, and the NAL unit payload data.
///
/// `don` is whether `sprop-max-don-diff` is greater than 0 (the DONL field
/// MUST be present then and MUST NOT be present otherwise).
///
/// # Errors
///
/// [`Error::InvalidValue`] when `don` is set and `nal` is too short to hold
/// its header and the DONL, or [`Error::InvalidValue`] for an empty NAL.
pub fn single(nal: &[u8], don: Option<u16>) -> Result<Vec<u8>> {
    if nal.len() < NAL_HEADER_LEN {
        return Err(Error::BufferTooShort(
            broadcast_core::error::BufferTooShort::new(
                NAL_HEADER_LEN,
                nal.len(),
                "HEVC NAL unit header",
            ),
        ));
    }
    let mut out = Vec::with_capacity(nal.len() + if don.is_some() { DON_LEN } else { 0 });
    out.extend_from_slice(&nal[..NAL_HEADER_LEN]);
    if let Some(don) = don {
        out.extend_from_slice(&don.to_be_bytes());
    }
    out.extend_from_slice(&nal[NAL_HEADER_LEN..]);
    Ok(out)
}

/// One aggregation unit of an AP: a single NAL unit, optionally with the DOND
/// field before it (RFC 7798 §4.4.2 Figure 5 and Figure 8).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AggregationUnit {
    nal: Vec<u8>,
    dond: Option<u8>,
}

impl AggregationUnit {
    /// A unit without a DOND field (the first unit of the packet, or any unit
    /// when `sprop-max-don-diff` is 0).
    #[must_use]
    pub fn new(nal: Vec<u8>) -> Self {
        Self { nal, dond: None }
    }

    /// A unit after the first: its DON is the preceding unit's plus `dond + 1`
    /// modulo 65536.
    #[must_use]
    pub fn with_dond(nal: Vec<u8>, dond: u8) -> Self {
        Self {
            nal,
            dond: Some(dond),
        }
    }

    /// The NAL unit, including its two-octet header.
    #[must_use]
    pub fn nal(&self) -> &[u8] {
        &self.nal
    }

    /// The `DOND` field, when the unit carries one.
    #[must_use]
    pub fn dond(&self) -> Option<u8> {
        self.dond
    }
}

/// The payload of an aggregation packet (RFC 7798 §4.4.2): the payload header
/// with Type 48, the conditional DONL, and two or more aggregation units.
///
/// The header's `F` is set if any NAL's is, its `LayerId` the lowest of the
/// units, its `TID` the lowest of the units, as §4.4.2 requires.
///
/// # Errors
///
/// [`Error::InvalidValue`] for fewer than two units, an empty unit, or a NAL
/// longer than the 16-bit size field can state; [`Error::BufferTooShort`] for a
/// unit shorter than its two-octet NAL header.
pub fn ap(units: &[AggregationUnit], don: Option<u16>) -> Result<Vec<u8>> {
    if units.len() < AP_UNITS_MIN {
        return Err(Error::InvalidValue(InvalidValue::new(
            "h265_ap_units",
            units.len() as u64,
            "an aggregation packet carries two or more aggregation units",
        )));
    }
    let mut forbidden = 0u8;
    let mut layer_id = u8::MAX;
    let mut tid = u8::MAX;
    let mut total = NAL_HEADER_LEN + if don.is_some() { DON_LEN } else { 0 };
    for (position, unit) in units.iter().enumerate() {
        if unit.nal.len() < NAL_HEADER_LEN {
            return Err(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    NAL_HEADER_LEN,
                    unit.nal.len(),
                    "HEVC NAL unit header",
                ),
            ));
        }
        let header = payload_header([unit.nal[0], unit.nal[1]]);
        forbidden |= header.forbidden;
        layer_id = layer_id.min(header.layer_id);
        tid = tid.min(header.tid);
        let dond_len = usize::from(position > 0 && unit.dond.is_some());
        total += dond_len + AP_SIZE_LEN + unit.nal.len();
    }
    let mut out = Vec::with_capacity(total);
    let head = PayloadHeader::new(
        forbidden,
        NAL_TYPE_AP,
        if layer_id == u8::MAX { 0 } else { layer_id },
        if tid == u8::MAX { 0 } else { tid },
    );
    out.extend_from_slice(&head.octets());
    if let Some(don) = don {
        out.extend_from_slice(&don.to_be_bytes());
    }
    for (position, unit) in units.iter().enumerate() {
        if position > 0
            && let Some(dond) = unit.dond
        {
            out.push(dond);
        }
        let size = u16::try_from(unit.nal.len()).map_err(|_| {
            Error::InvalidValue(InvalidValue::new(
                "h265_ap_nal_size",
                unit.nal.len() as u64,
                "exceeds the 16-bit NALU size field",
            ))
        })?;
        out.extend_from_slice(&size.to_be_bytes());
        out.extend_from_slice(&unit.nal);
    }
    Ok(out)
}

/// One FU packet's share of a fragmented NAL unit (RFC 7798 §4.4.3): the
/// payload header (Type 49, the NAL's F/LayerId/TID), the FU header and the
/// fragment body.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FuFragment {
    header: [u8; NAL_HEADER_LEN],
    fu_header: u8,
    range: Range<usize>,
    first: bool,
    last: bool,
}

impl FuFragment {
    /// The payload header: the fragmented NAL's F, LayerId and TID, Type 49.
    #[must_use]
    pub fn header(&self) -> [u8; NAL_HEADER_LEN] {
        self.header
    }

    /// The FU header: `S`, `E` and the fragmented NAL's `FuType`.
    #[must_use]
    pub fn fu_header(&self) -> u8 {
        self.fu_header
    }

    /// Where this fragment's bytes sit in the NAL passed to [`fu`] (the
    /// two-octet NAL header is never part of a fragment).
    #[must_use]
    pub fn range(&self) -> Range<usize> {
        self.range.clone()
    }

    /// Whether this is the NAL's first fragment (`S` set).
    #[must_use]
    pub fn is_first(&self) -> bool {
        self.first
    }

    /// Whether this is the NAL's last fragment (`E` set).
    #[must_use]
    pub fn is_last(&self) -> bool {
        self.last
    }
}

/// The payload of one FU packet carrying `fragment` (RFC 7798 §4.4.3): the
/// payload header, the FU header, the DONL when `don` is given and `S` is set,
/// and the fragment bytes.
///
/// `don` MUST be `Some` on the first fragment and `None` on later ones when
/// `sprop-max-don-diff` is greater than 0 (RFC 7798 §4.4.3).
///
/// # Errors
///
/// [`Error::InvalidValue`] when `don` is given on a fragment that does not
/// start the NAL unit, or when the fragment's range lies beyond `nal`.
pub fn fu_payload(nal: &[u8], fragment: &FuFragment, don: Option<u16>) -> Result<Vec<u8>> {
    if don.is_some() && !fragment.first {
        return Err(Error::InvalidValue(InvalidValue::new(
            "h265_fu_don",
            u64::from(fragment.fu_header),
            "the DONL field is present only on an FU with S set",
        )));
    }
    if fragment.range.end > nal.len() {
        return Err(Error::InvalidValue(InvalidValue::new(
            "h265_fu_range",
            fragment.range.end as u64,
            "fragment range lies beyond the NAL unit",
        )));
    }
    let body_len = fragment.range.len();
    let mut out =
        Vec::with_capacity(FU_HEADER_LEN + if don.is_some() { DON_LEN } else { 0 } + body_len);
    out.extend_from_slice(&fragment.header);
    out.push(fragment.fu_header);
    if let Some(don) = don {
        out.extend_from_slice(&don.to_be_bytes());
    }
    out.extend_from_slice(&nal[fragment.range.clone()]);
    Ok(out)
}

const fn fu_type_of(header: PayloadHeader) -> u8 {
    header.unit_type
}

/// Split one NAL unit into FU fragments of at most `budget` body bytes each
/// (RFC 7798 §4.4.3).
///
/// A NAL unit whose body is at most `budget` bytes is returned as one fragment
/// with both `S` and `E` set, which RFC 7798 §4.4.3 does not allow as an FU:
/// the caller puts such a NAL in a single NAL unit packet instead.
///
/// # Errors
///
/// [`Error::BufferTooShort`] for a NAL shorter than its two-octet header, and
/// [`Error::InvalidValue`] for a zero `budget`.
pub fn fu(nal: &[u8], budget: usize) -> Result<Vec<FuFragment>> {
    if nal.len() < NAL_HEADER_LEN {
        return Err(Error::BufferTooShort(
            broadcast_core::error::BufferTooShort::new(
                NAL_HEADER_LEN,
                nal.len(),
                "HEVC NAL unit header",
            ),
        ));
    }
    if budget == 0 {
        return Err(Error::InvalidValue(InvalidValue::new(
            "h265_fu_budget",
            0,
            "a fragment needs at least one body byte",
        )));
    }
    let header = payload_header([nal[0], nal[1]]);
    let fu_hdr = PayloadHeader::new(header.forbidden, NAL_TYPE_FU, header.layer_id, header.tid);
    let fu_header_octets = fu_hdr.octets();
    let fu_type = fu_type_of(header);
    let chunks = super::chunks(nal.len() - NAL_HEADER_LEN, budget);
    let count = chunks.len();
    Ok(chunks
        .into_iter()
        .enumerate()
        .map(|(f, body)| {
            let first = f == 0;
            let last = f == count - 1;
            let mut fu_header = fu_type;
            if first {
                fu_header |= FU_START_MASK;
            }
            if last {
                fu_header |= FU_END_MASK;
            }
            FuFragment {
                header: fu_header_octets,
                fu_header,
                range: body.start + NAL_HEADER_LEN..body.end + NAL_HEADER_LEN,
                first,
                last,
            }
        })
        .collect())
}

/// The payload of a PACI packet (RFC 7798 §4.4.4): the payload header with
/// Type 50, the `A`/`cType`/`PHSsize`/`F0..2`/`Y` octet, the PHES (`phes`,
/// whose length is `PHSsize`) and the inner packet's bytes after its own
/// two-octet header.
///
/// The inner payload may be a single NAL unit packet, an FU or an AP (RFC 7798
/// §4.4.4.1); its two-octet header is not repeated: its `F` bit becomes `A`,
/// its `Type` becomes `cType`, and its `LayerId`/`TID` are copied into the
/// PACI's payload header. The PHES is carried verbatim; only the TSCI extension
/// (`F0`, §4.5) is defined by the RFC.
///
/// # Errors
///
/// [`Error::BufferTooShort`] for an inner payload shorter than its two-octet
/// header, and [`Error::InvalidValue`] for a PHES longer than
/// [`PACI_PHES_MAX`] octets.
pub fn paci(inner: &[u8], phes: &[u8]) -> Result<Vec<u8>> {
    if inner.len() < NAL_HEADER_LEN {
        return Err(Error::BufferTooShort(
            broadcast_core::error::BufferTooShort::new(
                NAL_HEADER_LEN,
                inner.len(),
                "HEVC inner payload header",
            ),
        ));
    }
    if phes.len() > PACI_PHES_MAX {
        return Err(Error::InvalidValue(InvalidValue::new(
            "h265_paci_phssize",
            phes.len() as u64,
            "PACI PHSsize is at most 32 octets",
        )));
    }
    let header = payload_header([inner[0], inner[1]]);
    let mut out = Vec::with_capacity(PACI_HEADER_LEN + phes.len() + inner.len() - NAL_HEADER_LEN);
    let paci_hdr = PayloadHeader::new(0, NAL_TYPE_PACI, header.layer_id, header.tid);
    out.extend_from_slice(&paci_hdr.octets());
    let a_bit = if header.forbidden != 0 {
        PACI_A_MASK
    } else {
        0
    };
    let phes_len = u8::try_from(phes.len()).map_err(|_| {
        Error::InvalidValue(InvalidValue::new(
            "h265_paci_phssize",
            phes.len() as u64,
            "PACI PHSsize is at most 32 octets",
        ))
    })?;
    let third =
        a_bit | ((header.unit_type << 1) & PACI_CTYPE_MASK) | (phes_len & PACI_PHSSIZE_MASK);
    out.push(third);
    out.extend_from_slice(phes);
    out.extend_from_slice(&inner[NAL_HEADER_LEN..]);
    Ok(out)
}

/// One parsed RFC 7798 payload: a single NAL unit packet (§4.4.1), an
/// aggregation packet (§4.4.2), a fragmentation unit (§4.4.3) or a PACI
/// carrying packet (§4.4.4, its PHES kept verbatim and its inner payload
/// unwrapped).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Payload {
    /// A single NAL unit packet: the two-octet payload header, the
    /// conditional DONL and the NAL payload data (the unit without its
    /// header).
    Single {
        /// The two payload header octets.
        header: [u8; NAL_HEADER_LEN],
        /// The DONL field, when `sprop-max-don-diff` is greater than 0.
        don: Option<u16>,
        /// The payload data after the header and DONL.
        body: Vec<u8>,
    },
    /// An aggregation packet: its payload header, conditional DONL and
    /// aggregation units.
    Aggregation {
        /// The two payload header octets (Type 48).
        header: [u8; NAL_HEADER_LEN],
        /// The DONL field, when `sprop-max-don-diff` is greater than 0.
        don: Option<u16>,
        /// The aggregation units in order.
        units: Vec<AggregationUnit>,
    },
    /// A fragmentation unit: its payload header, the FU header, the DONL on
    /// a starting fragment and the fragment bytes.
    Fragment {
        /// The two payload header octets (Type 49).
        header: [u8; NAL_HEADER_LEN],
        /// The FU header (`S`, `E`, `FuType`).
        fu_header: u8,
        /// The DONL field: `Some` only on a starting fragment under
        /// `sprop-max-don-diff` greater than 0.
        don: Option<u16>,
        /// The fragment body.
        body: Vec<u8>,
    },
    /// A PACI carrying packet: its payload header, the A/cType/PHSsize/F/Y
    /// octet, the PHES and the unwrapped inner payload.
    Paci {
        /// The payload header octets (Type 50).
        header: [u8; NAL_HEADER_LEN],
        /// The A/cType/PHSsize/F0..2/Y octet.
        control: u8,
        /// The payload header extension structure, verbatim.
        phes: Vec<u8>,
        /// The inner payload with its two-octet header restored.
        inner: Box<Payload>,
    },
}

impl Payload {
    /// The RFC 7798 payload structure's token.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Single { .. } => "single",
            Self::Aggregation { .. } => "aggregation",
            Self::Fragment { .. } => "fragment",
            Self::Paci { .. } => "paci",
        }
    }

    /// Parse a payload under the `sprop-max-don-diff` regime `use_don`
    /// (whether it is greater than 0, so DONL/DOND are present).
    ///
    /// # Errors
    ///
    /// [`Error::BufferTooShort`] or [`Error::InvalidValue`] for a payload
    /// that does not fit its structure.
    pub fn parse(payload: &[u8], use_don: bool) -> Result<Self> {
        if payload.len() < NAL_HEADER_LEN {
            return Err(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(
                    NAL_HEADER_LEN,
                    payload.len(),
                    "HEVC payload header",
                ),
            ));
        }
        let header = [payload[0], payload[1]];
        let unit_type = payload_header(header).unit_type;
        match unit_type {
            NAL_TYPE_AP => {
                let mut off = NAL_HEADER_LEN;
                let don = if use_don {
                    let value = payload
                        .get(off..off + DON_LEN)
                        .map(|b| u16::from_be_bytes([b[0], b[1]]))
                        .ok_or_else(|| short(off + DON_LEN, payload.len(), "HEVC AP DONL"))?;
                    off += DON_LEN;
                    Some(value)
                } else {
                    None
                };
                let mut units = Vec::new();
                while off < payload.len() {
                    let dond = if use_don && !units.is_empty() {
                        let value = *payload
                            .get(off)
                            .ok_or_else(|| short(off + 1, payload.len(), "HEVC AP DOND"))?;
                        off += 1;
                        Some(value)
                    } else {
                        None
                    };
                    let size = payload
                        .get(off..off + AP_SIZE_LEN)
                        .map(|b| usize::from(u16::from_be_bytes([b[0], b[1]])))
                        .ok_or_else(|| short(off + AP_SIZE_LEN, payload.len(), "HEVC AP size"))?;
                    off += AP_SIZE_LEN;
                    let nal = payload
                        .get(off..off + size)
                        .ok_or_else(|| short(off + size, payload.len(), "HEVC AP NAL"))?
                        .to_vec();
                    off += size;
                    units.push(match dond {
                        Some(dond) => AggregationUnit::with_dond(nal, dond),
                        None => AggregationUnit::new(nal),
                    });
                }
                Ok(Self::Aggregation { header, don, units })
            }
            NAL_TYPE_FU => {
                if payload.len() < FU_HEADER_LEN {
                    return Err(short(FU_HEADER_LEN, payload.len(), "HEVC FU header"));
                }
                let fu_header = payload[FU_HEADER_INDEX];
                let mut off = FU_HEADER_LEN;
                let don = if use_don && fu_header & FU_START_MASK != 0 {
                    let value = payload
                        .get(off..off + DON_LEN)
                        .map(|b| u16::from_be_bytes([b[0], b[1]]))
                        .ok_or_else(|| short(off + DON_LEN, payload.len(), "HEVC FU DONL"))?;
                    off += DON_LEN;
                    Some(value)
                } else {
                    None
                };
                Ok(Self::Fragment {
                    header,
                    fu_header,
                    don,
                    body: payload[off..].to_vec(),
                })
            }
            NAL_TYPE_PACI => {
                if payload.len() < PACI_HEADER_LEN {
                    return Err(short(PACI_HEADER_LEN, payload.len(), "HEVC PACI header"));
                }
                let control = payload[PACI_CONTROL_INDEX];
                let phs_size = usize::from(control & PACI_PHSSIZE_MASK);
                if phs_size > PACI_PHES_MAX {
                    return Err(Error::InvalidValue(InvalidValue::new(
                        "h265_paci_phssize",
                        phs_size as u64,
                        "PACI PHSsize is at most 32 octets",
                    )));
                }
                let phes = payload
                    .get(PACI_HEADER_LEN..PACI_HEADER_LEN + phs_size)
                    .ok_or_else(|| short(PACI_HEADER_LEN + phs_size, payload.len(), "PACI PHES"))?
                    .to_vec();
                let inner_type = (control & PACI_CTYPE_MASK) >> 1;
                let forbidden = if control & PACI_A_MASK != 0 {
                    NAL_FORBIDDEN_MASK
                } else {
                    0
                };
                let mut inner = Vec::with_capacity(payload.len() - PACI_HEADER_LEN);
                inner.push(forbidden | ((inner_type << 1) & NAL_TYPE_MASK));
                inner.push(payload[1] & (NAL_LAYER_ID_MASK | NAL_TID_MASK));
                inner.extend_from_slice(&payload[PACI_HEADER_LEN + phs_size..]);
                let inner = Self::parse(&inner, use_don)?;
                Ok(Self::Paci {
                    header,
                    control,
                    phes,
                    inner: Box::new(inner),
                })
            }
            _ => {
                let mut off = NAL_HEADER_LEN;
                let don = if use_don {
                    let value = payload
                        .get(off..off + DON_LEN)
                        .map(|b| u16::from_be_bytes([b[0], b[1]]))
                        .ok_or_else(|| short(off + DON_LEN, payload.len(), "HEVC DONL"))?;
                    off += DON_LEN;
                    Some(value)
                } else {
                    None
                };
                Ok(Self::Single {
                    header,
                    don,
                    body: payload[off..].to_vec(),
                })
            }
        }
    }

    /// The wire bytes of this payload (the exact inverse of [`Self::parse`]).
    ///
    /// # Errors
    ///
    /// [`Error::InvalidValue`] when a NAL unit is longer than the 16-bit AP
    /// size field can state, or a PACI PHES exceeds [`PACI_PHES_MAX`].
    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        match self {
            Self::Single { header, don, body } => {
                let mut out = Vec::with_capacity(NAL_HEADER_LEN + DON_LEN + body.len());
                out.extend_from_slice(header);
                if let Some(don) = don {
                    out.extend_from_slice(&don.to_be_bytes());
                }
                out.extend_from_slice(body);
                Ok(out)
            }
            Self::Aggregation { header, don, units } => {
                let mut out = Vec::new();
                out.extend_from_slice(header);
                if let Some(don) = don {
                    out.extend_from_slice(&don.to_be_bytes());
                }
                for (position, unit) in units.iter().enumerate() {
                    if position > 0
                        && let Some(dond) = unit.dond()
                    {
                        out.push(dond);
                    }
                    let size = u16::try_from(unit.nal().len()).map_err(|_| {
                        Error::InvalidValue(InvalidValue::new(
                            "h265_ap_nal_size",
                            unit.nal().len() as u64,
                            "exceeds the 16-bit NALU size field",
                        ))
                    })?;
                    out.extend_from_slice(&size.to_be_bytes());
                    out.extend_from_slice(unit.nal());
                }
                Ok(out)
            }
            Self::Fragment {
                header,
                fu_header,
                don,
                body,
            } => {
                let mut out = Vec::with_capacity(FU_HEADER_LEN + DON_LEN + body.len());
                out.extend_from_slice(header);
                out.push(*fu_header);
                if let Some(don) = don {
                    out.extend_from_slice(&don.to_be_bytes());
                }
                out.extend_from_slice(body);
                Ok(out)
            }
            Self::Paci {
                header,
                control,
                phes,
                inner,
            } => {
                if phes.len() > PACI_PHES_MAX {
                    return Err(Error::InvalidValue(InvalidValue::new(
                        "h265_paci_phssize",
                        phes.len() as u64,
                        "PACI PHSsize is at most 32 octets",
                    )));
                }
                let inner_bytes = inner.to_bytes()?;
                let mut out = Vec::with_capacity(PACI_HEADER_LEN + phes.len() + inner_bytes.len());
                out.push(RTP_PAYLOAD_PACI_TYPE_OCTET);
                out.push(header[1]);
                out.push(*control);
                out.extend_from_slice(phes);
                out.extend_from_slice(&inner_bytes[NAL_HEADER_LEN..]);
                Ok(out)
            }
        }
    }
}

broadcast_core::impl_spec_display!(Payload);

fn short(need: usize, have: usize, what: &'static str) -> Error {
    Error::BufferTooShort(broadcast_core::error::BufferTooShort::new(need, have, what))
}

const GAP_WHAT: &str = "H.265 access unit with a lost RTP packet";
const MALFORMED_WHAT: &str = "H.265 packet with a malformed payload";

/// What one decoded payload is: the NAL units it contributed, or a fragment.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Decoded {
    Nals(Vec<Vec<u8>>),
    Fragment {
        header: [u8; NAL_HEADER_LEN],
        body: Vec<u8>,
        first: bool,
        ends: bool,
        don: Option<u16>,
    },
}

/// One access unit read back from its RTP packets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessUnit {
    /// The raw 32-bit RTP timestamp of the unit's packets (RFC 3550 §5.1).
    pub timestamp: u32,
    /// Whether the unit holds an IRAP slice (a random-access point).
    pub is_sync: bool,
    /// The unit's NAL units in order, each with its two-octet NAL header.
    pub nals: Vec<Vec<u8>>,
}

/// Reassemble access units from whole RTP packets in transmission order, with
/// `sprop-max-don-diff` equal to 0: single NAL unit packets, APs, FUs and PACI
/// packets (RFC 7798 §4.4, §6).
///
/// A unit ends at a marker bit or a timestamp change. A sequence-number gap
/// discards the unit under construction (and any open FU run) unless that unit
/// is already complete, so one lost packet costs exactly the unit it damaged.
/// A malformed payload (an AP whose size fields overrun it, an FU shorter than
/// its headers, an FU with both `S` and `E` set, a continuation FU with no
/// start) discards the unit under construction and is reported as damage; the
/// stream continues. A fragmented NAL unit is delivered only whole.
///
/// # Errors
///
/// The RTP header's own error for an unparseable packet.
pub fn reassemble(packets: &[Vec<u8>]) -> Result<Vec<AccessUnit>> {
    reassemble_reporting(packets).map(|reassembly| reassembly.units)
}

/// [`reassemble`], with a [`Damage`] report for every access unit a lost or
/// malformed packet cost.
///
/// # Errors
///
/// As [`reassemble`].
pub fn reassemble_reporting(packets: &[Vec<u8>]) -> Result<Reassembly<AccessUnit>> {
    nal::reassemble_with(packets, GAP_WHAT, parse_payload, |timestamp, nals| {
        AccessUnit {
            timestamp,
            is_sync: nals_are_sync(&nals),
            nals,
        }
    })
}

fn nals_are_sync(nals: &[Vec<u8>]) -> bool {
    nals.iter().any(|nal| {
        nal.get(..NAL_HEADER_LEN)
            .is_some_and(|h| payload_header([h[0], h[1]]).is_irap())
    })
}

fn parse_payload(context: &ParseContext<'_>, damage: &mut Vec<Damage>) -> Result<PayloadStep> {
    let mut malformed = false;
    let DecodedPacket { decoded, .. } = decode_one(context.payload, false, &mut malformed)?;
    match decoded {
        Ok(Decoded::Nals(nals)) if nals.is_empty() => Ok(PayloadStep::Skip),
        Ok(Decoded::Nals(nals)) => Ok(PayloadStep::Nals(nals)),
        Ok(Decoded::Fragment {
            header,
            first,
            ends,
            ..
        }) => {
            let body = nal::FragmentBody::Payload(FU_HEADER_LEN..context.payload.len());
            if first {
                Ok(PayloadStep::FragmentStart {
                    header: nal::FragHeader::Two(header),
                    body,
                    ends,
                })
            } else {
                Ok(PayloadStep::Fragment { body, ends })
            }
        }
        Err(()) => {
            damage.push(unit_dropped(MALFORMED_WHAT, context.index));
            Ok(PayloadStep::Skip)
        }
    }
}

/// The result of decoding one payload: `Err(())` is malformed.
type DecodeOutcome = core::result::Result<Decoded, ()>;

/// One decoded payload with the DONL/DOND fields it carried, if any: the
/// first unit's DONL and each later aggregation unit's DOND.
#[derive(Debug, Clone)]
struct DecodedPacket {
    decoded: DecodeOutcome,
    don: Option<(u16, Vec<u8>)>,
}

/// The decoding order fields of one payload: its DONL and DOND list.
type DonFields = (u16, Vec<u8>);

fn decode_one(payload: &[u8], use_don: bool, malformed: &mut bool) -> Result<DecodedPacket> {
    if payload.len() < NAL_HEADER_LEN {
        *malformed = true;
        return Ok(DecodedPacket {
            decoded: Err(()),
            don: None,
        });
    }
    let header = payload_header([payload[0], payload[1]]);
    Ok(match header.unit_type {
        NAL_TYPE_AP => {
            let Some((cleaned, don)) = strip_aggregate_don(payload, use_don) else {
                *malformed = true;
                return Ok(DecodedPacket {
                    decoded: Err(()),
                    don: None,
                });
            };
            let mut malformed_ap = false;
            let decoded = decode_ap(&cleaned, &mut malformed_ap);
            *malformed |= malformed_ap;
            DecodedPacket { decoded, don }
        }
        NAL_TYPE_FU => {
            let Some((cleaned, don)) = strip_fu_don(payload, use_don) else {
                *malformed = true;
                return Ok(DecodedPacket {
                    decoded: Err(()),
                    don: None,
                });
            };
            let mut malformed_fu = false;
            let decoded = decode_fu(&cleaned, &mut malformed_fu);
            *malformed |= malformed_fu;
            DecodedPacket { decoded, don }
        }
        NAL_TYPE_PACI => {
            let mut inner_malformed = false;
            let packet = decode_paci(payload, use_don, &mut inner_malformed);
            *malformed |= inner_malformed;
            packet
        }
        t if t > NAL_TYPE_PACI => {
            *malformed = true;
            DecodedPacket {
                decoded: Err(()),
                don: None,
            }
        }
        _ => {
            let Some((cleaned, don)) = strip_unit_don(payload, use_don) else {
                *malformed = true;
                return Ok(DecodedPacket {
                    decoded: Err(()),
                    don: None,
                });
            };
            let mut nal = Vec::with_capacity(cleaned.len());
            nal.extend_from_slice(&cleaned[..NAL_HEADER_LEN]);
            nal.extend_from_slice(&cleaned[NAL_HEADER_LEN..]);
            DecodedPacket {
                decoded: Ok(Decoded::Nals(alloc::vec![nal])),
                don,
            }
        }
    })
}

fn strip_unit_don(payload: &[u8], use_don: bool) -> Option<(Vec<u8>, Option<DonFields>)> {
    if !use_don {
        return Some((payload.to_vec(), None));
    }
    if payload.len() < NAL_HEADER_LEN + DON_LEN {
        return None;
    }
    let don = u16::from_be_bytes([payload[NAL_HEADER_LEN], payload[NAL_HEADER_LEN + 1]]);
    let mut cleaned = Vec::with_capacity(payload.len() - DON_LEN);
    cleaned.extend_from_slice(&payload[..NAL_HEADER_LEN]);
    cleaned.extend_from_slice(&payload[NAL_HEADER_LEN + DON_LEN..]);
    Some((cleaned, Some((don, Vec::new()))))
}

fn strip_aggregate_don(payload: &[u8], use_don: bool) -> Option<(Vec<u8>, Option<DonFields>)> {
    if !use_don {
        return Some((payload.to_vec(), None));
    }
    if payload.len() < NAL_HEADER_LEN + DON_LEN {
        return None;
    }
    let first = u16::from_be_bytes([payload[NAL_HEADER_LEN], payload[NAL_HEADER_LEN + 1]]);
    let mut off = NAL_HEADER_LEN + DON_LEN;
    let mut cleaned = Vec::with_capacity(payload.len() - DON_LEN);
    cleaned.extend_from_slice(&payload[..NAL_HEADER_LEN]);
    let mut donds = Vec::new();
    let mut first_unit = true;
    while off < payload.len() {
        if !first_unit {
            donds.push(*payload.get(off)?);
            off += 1;
        }
        if off + AP_SIZE_LEN > payload.len() {
            return None;
        }
        let size = usize::from(u16::from_be_bytes([payload[off], payload[off + 1]]));
        let end = off.checked_add(AP_SIZE_LEN)?.checked_add(size)?;
        if end > payload.len() {
            return None;
        }
        cleaned.extend_from_slice(&payload[off..end]);
        off = end;
        first_unit = false;
    }
    Some((cleaned, Some((first, donds))))
}

fn strip_fu_don(payload: &[u8], use_don: bool) -> Option<(Vec<u8>, Option<DonFields>)> {
    if payload.len() < FU_HEADER_LEN {
        return None;
    }
    if !use_don || payload[FU_HEADER_INDEX] & FU_START_MASK == 0 {
        return Some((payload.to_vec(), None));
    }
    if payload.len() < FU_HEADER_LEN + DON_LEN {
        return None;
    }
    let don = u16::from_be_bytes([payload[FU_HEADER_LEN], payload[FU_HEADER_LEN + 1]]);
    let mut cleaned = Vec::with_capacity(payload.len() - DON_LEN);
    cleaned.extend_from_slice(&payload[..FU_HEADER_LEN]);
    cleaned.extend_from_slice(&payload[FU_HEADER_LEN + DON_LEN..]);
    Some((cleaned, Some((don, Vec::new()))))
}

fn decode_ap(cleaned: &[u8], malformed: &mut bool) -> DecodeOutcome {
    let mut off = NAL_HEADER_LEN;
    let mut nals = Vec::new();
    while off < cleaned.len() {
        if off + AP_SIZE_LEN > cleaned.len() {
            *malformed = true;
            return Err(());
        }
        let size = usize::from(u16::from_be_bytes([cleaned[off], cleaned[off + 1]]));
        off += AP_SIZE_LEN;
        let end = off + size;
        if end > cleaned.len() || size < NAL_HEADER_LEN {
            *malformed = true;
            return Err(());
        }
        nals.push(cleaned[off..end].to_vec());
        off = end;
    }
    if nals.len() < AP_UNITS_MIN {
        *malformed = true;
        return Err(());
    }
    Ok(Decoded::Nals(nals))
}

fn decode_fu(cleaned: &[u8], malformed: &mut bool) -> DecodeOutcome {
    if cleaned.len() < FU_HEADER_LEN {
        *malformed = true;
        return Err(());
    }
    let header = payload_header([cleaned[0], cleaned[1]]);
    let fu_header = cleaned[FU_HEADER_INDEX];
    let first = fu_header & FU_START_MASK != 0;
    let ends = fu_header & FU_END_MASK != 0;
    let fu_type = fu_header & FU_TYPE_MASK;
    if first && ends {
        *malformed = true;
        return Err(());
    }
    let body = &cleaned[FU_HEADER_LEN..];
    if body.is_empty() {
        *malformed = true;
        return Err(());
    }
    let rebuilt = PayloadHeader::new(header.forbidden, fu_type, header.layer_id, header.tid);
    Ok(Decoded::Fragment {
        header: rebuilt.octets(),
        body: body.to_vec(),
        first,
        ends,
        don: None,
    })
}

fn decode_paci(payload: &[u8], use_don: bool, malformed: &mut bool) -> DecodedPacket {
    let fail = || DecodedPacket {
        decoded: Err(()),
        don: None,
    };
    if payload.len() < PACI_HEADER_LEN {
        *malformed = true;
        return fail();
    }
    let third = payload[PACI_CONTROL_INDEX];
    let phs_size = usize::from(third & PACI_PHSSIZE_MASK);
    if phs_size > PACI_PHES_MAX || payload.len() < PACI_HEADER_LEN + phs_size {
        *malformed = true;
        return fail();
    }
    let inner_type = (third & PACI_CTYPE_MASK) >> 1;
    let forbidden = if third & PACI_A_MASK != 0 {
        NAL_FORBIDDEN_MASK
    } else {
        0
    };
    let mut inner = Vec::with_capacity(payload.len() - PACI_HEADER_LEN);
    inner.push(forbidden | ((inner_type << 1) & NAL_TYPE_MASK));
    inner.push(payload[1] & (NAL_LAYER_ID_MASK | NAL_TID_MASK));
    inner.extend_from_slice(&payload[PACI_HEADER_LEN + phs_size..]);
    match decode_one(&inner, use_don, &mut false) {
        Ok(decoded) => decoded,
        Err(_) => {
            *malformed = true;
            fail()
        }
    }
}

/// One NAL unit placed by its absolute decoding order number.
struct Reordered {
    abs_don: i64,
    order: u64,
    nal: Vec<u8>,
}

/// Reassemble access units from whole RTP packets when `sprop-max-don-diff` is
/// greater than 0: every packet carries DONL/DOND fields and the packets may
/// arrive out of decoding order (RFC 7798 §4.6, §6).
///
/// Each packet's NAL units are parsed as in [`reassemble_reporting`], and each
/// NAL unit's `AbsDon` is derived from its DON as §4.6 states. The units are
/// held in the de-packetisation buffer. `max_don_diff` is the SDP's
/// `sprop-max-don-diff` and `max_nalus` is the buffer bound in NAL units
/// (`sprop-depack-buf-nalus`): while the buffer holds more than `max_nalus` NAL
/// units, or the span between its greatest and smallest `AbsDon` is at least
/// `max_don_diff`, it releases the one with the smallest `AbsDon`. At the end
/// of the packets everything held is released, in increasing `AbsDon` order,
/// ties kept in transmission order.
///
/// Each released NAL unit is delivered in the access unit of its own RTP
/// timestamp. A unit is delivered once it is complete: when a packet carrying
/// a different timestamp arrives after its last packet was received (its
/// higher-timestamp units cannot arrive later in a monotonic timestamp
/// stream), or, when a timestamp repeats out of order, when releasing a unit
/// has passed every packet received so far. The final units are delivered at
/// the end, by timestamp.
///
/// A malformed packet, or one whose required DONL/DOND is missing, is reported
/// as damage and skipped.
///
/// # Errors
///
/// The RTP header's own error for an unparseable packet.
pub fn reassemble_with_don(
    packets: &[Vec<u8>],
    max_don_diff: u16,
    max_nalus: usize,
) -> Result<Reassembly<AccessUnit>> {
    let mut damage: Vec<Damage> = Vec::new();
    let mut held: Vec<Reordered> = Vec::new();
    let mut units: Vec<AccessUnit> = Vec::new();
    let mut cur_ts: Option<u32> = None;
    let mut last_ts: u32 = 0;
    let mut cur_nals: Vec<(i64, u64, Vec<u8>)> = Vec::new();
    let mut fu_buf: Vec<u8> = Vec::new();
    let mut fu_active = false;
    let mut fu_expected: u16 = 0;
    let mut fu_abs: i64 = 0;
    let mut last_seq: Option<u16> = None;
    let mut don_state = DonState::default();
    let mut order: u64 = 0;

    for (index, pkt) in packets.iter().enumerate() {
        let hdr = crate::header::RtpPacket::parse(pkt)?;
        let payload = hdr.payload;
        let sequence = hdr.sequence_number.get();
        let gap = last_seq.is_some_and(|previous| previous.wrapping_add(1) != sequence);
        last_seq = Some(sequence);
        if gap {
            if fu_active || !cur_nals.is_empty() {
                damage.push(unit_dropped(GAP_WHAT, index));
            }
            fu_buf.clear();
            fu_active = false;
            cur_nals.clear();
        }
        if payload.is_empty() {
            continue;
        }
        if let Some(ts) = cur_ts
            && ts != hdr.timestamp
        {
            finish_unit(&mut units, &mut cur_nals, ts);
        }
        cur_ts = Some(hdr.timestamp);
        last_ts = hdr.timestamp;
        let mut malformed = false;
        let DecodedPacket {
            decoded,
            don: don_fields,
        } = decode_one(payload, true, &mut malformed)?;
        let (decoded, don_fields) = match decoded {
            Ok(decoded) => (decoded, don_fields),
            Err(()) => {
                damage.push(unit_dropped(MALFORMED_WHAT, index));
                continue;
            }
        };
        match decoded {
            Decoded::Nals(nals) => {
                let Some((first_don, donds)) = don_fields else {
                    damage.push(unit_dropped(MALFORMED_WHAT, index));
                    continue;
                };
                let mut don = first_don;
                for (n, nal) in nals.into_iter().enumerate() {
                    let abs = don_state.observe(don);
                    if n > 0
                        && let Some(&dond) = donds.get(n - 1)
                    {
                        don = don.wrapping_add(u16::from(dond)).wrapping_add(1);
                    }
                    order += 1;
                    held.push(Reordered {
                        abs_don: abs,
                        order,
                        nal,
                    });
                }
            }
            Decoded::Fragment {
                header,
                body,
                first,
                ends,
                don,
            } => {
                if first {
                    let Some(don_value) = don else {
                        damage.push(unit_dropped(MALFORMED_WHAT, index));
                        continue;
                    };
                    fu_abs = don_state.observe(don_value);
                    fu_buf.clear();
                    fu_buf.extend_from_slice(&header);
                    fu_buf.extend_from_slice(&body);
                    if ends {
                        let nal = core::mem::take(&mut fu_buf);
                        fu_active = false;
                        order += 1;
                        held.push(Reordered {
                            abs_don: fu_abs,
                            order,
                            nal,
                        });
                    } else {
                        fu_active = true;
                        fu_expected = sequence.wrapping_add(1);
                    }
                } else if fu_active && sequence == fu_expected {
                    fu_buf.extend_from_slice(&body);
                    if ends {
                        let nal = core::mem::take(&mut fu_buf);
                        fu_active = false;
                        order += 1;
                        held.push(Reordered {
                            abs_don: fu_abs,
                            order,
                            nal,
                        });
                    } else {
                        fu_expected = sequence.wrapping_add(1);
                    }
                }
            }
        }
        held.sort_by_key(|r| (r.abs_don, r.order));
        while ready(&held, max_don_diff, max_nalus) {
            let r = held.remove(0);
            cur_nals.push((r.abs_don, r.order, r.nal));
        }
        if hdr.marker && !fu_active {
            finish_unit(&mut units, &mut cur_nals, hdr.timestamp);
            cur_ts = None;
        }
    }
    held.sort_by_key(|r| (r.abs_don, r.order));
    for r in held {
        cur_nals.push((r.abs_don, r.order, r.nal));
    }
    if let Some(ts) = cur_ts {
        finish_unit(&mut units, &mut cur_nals, ts);
    } else if !cur_nals.is_empty() {
        finish_unit(&mut units, &mut cur_nals, last_ts);
    }
    Ok(Reassembly { units, damage })
}

/// Whether the de-packetisation buffer holds more than `max_nalus` units, or
/// a span of at least `max_don_diff` between its smallest and greatest
/// `AbsDon`; `held` is sorted by `AbsDon`.
fn ready(held: &[Reordered], max_don_diff: u16, max_nalus: usize) -> bool {
    if held.len() > max_nalus {
        return true;
    }
    match (held.first(), held.last()) {
        (Some(min), Some(max)) => max.abs_don - min.abs_don >= i64::from(max_don_diff),
        _ => false,
    }
}

fn finish_unit(units: &mut Vec<AccessUnit>, cur_nals: &mut Vec<(i64, u64, Vec<u8>)>, ts: u32) {
    if cur_nals.is_empty() {
        return;
    }
    cur_nals.sort_by_key(|(abs, order, _)| (*abs, *order));
    let nals: Vec<Vec<u8>> = cur_nals.drain(..).map(|(_, _, nal)| nal).collect();
    units.push(AccessUnit {
        timestamp: ts,
        is_sync: nals_are_sync(&nals),
        nals,
    });
}

/// The DON arithmetic of RFC 7798 §4.6: `AbsDon` from the previous DON and
/// `AbsDon`.
#[derive(Default)]
struct DonState {
    last: Option<u16>,
    abs: i64,
}

impl DonState {
    fn observe(&mut self, don: u16) -> i64 {
        let abs = match self.last {
            None => i64::from(don),
            Some(prev) => {
                let step = if don == prev {
                    0
                } else if don > prev {
                    if don - prev < DON_BACKWARD_STEP as u16 {
                        i64::from(don - prev)
                    } else {
                        -(i64::from(prev) + i64::from(DON_MODULUS as u16) - i64::from(don))
                    }
                } else if prev - don >= DON_BACKWARD_STEP as u16 {
                    i64::from(DON_MODULUS as u16) - i64::from(prev) + i64::from(don)
                } else {
                    -(i64::from(prev) - i64::from(don))
                };
                self.abs + step
            }
        };
        self.last = Some(don);
        self.abs = abs;
        abs
    }
}
