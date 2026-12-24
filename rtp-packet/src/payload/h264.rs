//! H.264 over RTP — RFC 6184: the single-NAL packet (§5.6), STAP-A aggregation
//! (§5.7.1) and FU-A fragmentation (§5.8), and the access-unit reassembly that
//! reads them back (`private/specs-verified/ietf/specs/rfc6184_rtp_h264.txt`).
//!
//! Sans-IO and codec-agnostic beyond the three-bit NAL header: a NAL unit goes
//! in as a byte slice and comes out as a payload or a list of payload ranges,
//! so a caller keeps its own buffer ownership (a fragment is a range of the
//! NAL it came from, never a copy).

use super::nal;
use super::{Reassembly, unit_dropped};
use crate::error::{Error, Result};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use broadcast_core::error::{BufferTooShort, InvalidValue};
use broadcast_core::wire::Reader;
use core::ops::Range;

/// `nal_unit_type` mask of a NAL header octet (RFC 6184 §1.3).
pub const NAL_TYPE_MASK: u8 = 0x1F;
/// `F|NRI` mask of a NAL header octet: the top three bits.
pub const NAL_FNRI_MASK: u8 = 0xE0;
/// `NRI` mask of a NAL header octet.
pub const NAL_NRI_MASK: u8 = 0x60;
/// `F` (forbidden_zero_bit) mask of a NAL header octet.
pub const NAL_FORBIDDEN_MASK: u8 = 0x80;
/// STAP-A aggregation packet NAL type (RFC 6184 §5.7.1).
pub const NAL_TYPE_STAP_A: u8 = 24;
/// FU-A fragmentation unit NAL type (RFC 6184 §5.8).
pub const NAL_TYPE_FU_A: u8 = 28;
/// STAP-B aggregation packet NAL type (RFC 6184 §5.7.1).
pub const NAL_TYPE_STAP_B: u8 = 25;
/// MTAP16 multi-time aggregation packet NAL type (RFC 6184 §5.7.2).
pub const NAL_TYPE_MTAP16: u8 = 26;
/// MTAP24 multi-time aggregation packet NAL type (RFC 6184 §5.7.2).
pub const NAL_TYPE_MTAP24: u8 = 27;
/// FU-B fragmentation unit NAL type (RFC 6184 §5.8).
pub const NAL_TYPE_FU_B: u8 = 29;
/// NAL type of a coded slice of an IDR picture (ITU-T H.264 Table 7-1).
pub const NAL_TYPE_IDR: u8 = 5;
/// FU header `S` (start) bit (RFC 6184 §5.8).
pub const FU_START_MASK: u8 = 0x80;
/// FU header `E` (end) bit (RFC 6184 §5.8).
pub const FU_END_MASK: u8 = 0x40;
/// STAP-A per-NAL size-prefix width: 16 bits (RFC 6184 §5.7.1).
pub const STAP_A_SIZE_LEN: usize = 2;
/// The FU indicator and FU header that lead every FU-A payload.
pub const FU_A_HEADER_LEN: usize = 2;

/// The SDP `a=fmtp` value of an H.264 `packetization-mode=1` stream (RFC 6184
/// §8.1): the payload type, then `packetization-mode`, `profile-level-id` (six
/// hex digits) and `sprop-parameter-sets` (comma-separated base64 parameter
/// sets), `; `-joined.
#[must_use]
pub fn fmtp(payload_type: u8, profile_level_id: &str, sprop_parameter_sets: &str) -> String {
    format!(
        "{payload_type} packetization-mode=1; profile-level-id={profile_level_id}; sprop-parameter-sets={sprop_parameter_sets}"
    )
}

/// The payload of a STAP-A packet aggregating `nals` (RFC 6184 §5.7.1).
///
/// The aggregate's NAL header carries `F` set if any NAL's is, the highest
/// `NRI` of the set, and type 24.
///
/// # Errors
///
/// [`Error::InvalidValue`] (`stap_a_nal_size`) for a NAL longer than the
/// 16-bit size prefix can state.
pub fn stap_a<N: AsRef<[u8]>>(nals: &[N]) -> Result<Vec<u8>> {
    let mut max_nri = 0u8;
    let mut forbidden = 0u8;
    let mut total = 1usize;
    for nal in nals {
        let nal = nal.as_ref();
        if let Some(&octet) = nal.first() {
            max_nri = max_nri.max(octet & NAL_NRI_MASK);
            forbidden |= octet & NAL_FORBIDDEN_MASK;
        }
        total += STAP_A_SIZE_LEN + nal.len();
    }
    let mut out = Vec::with_capacity(total);
    out.push(forbidden | max_nri | NAL_TYPE_STAP_A);
    for nal in nals {
        let nal = nal.as_ref();
        let size = u16::try_from(nal.len()).map_err(|_| {
            Error::InvalidValue(InvalidValue::new(
                "stap_a_nal_size",
                nal.len() as u64,
                "exceeds 16-bit STAP-A size prefix",
            ))
        })?;
        out.extend_from_slice(&size.to_be_bytes());
        out.extend_from_slice(nal);
    }
    Ok(out)
}

/// One FU-A packet's share of a fragmented NAL (RFC 6184 §5.8): the two
/// leading octets and the slice of the NAL body that follows them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FuAFragment {
    /// FU indicator: the NAL's `F|NRI` with type 28.
    pub indicator: u8,
    /// FU header: `S`/`E` bits and the NAL's own type.
    pub header: u8,
    /// Where this fragment's bytes sit in the NAL passed to [`fu_a`] (the NAL
    /// header octet is index 0 and is never part of a fragment).
    pub range: Range<usize>,
    /// Whether this is the NAL's last fragment (`E` set).
    pub last: bool,
}

/// Split one NAL into FU-A fragments of at most `budget` body bytes each
/// (RFC 6184 §5.8).
///
/// # Errors
///
/// [`Error::InvalidValue`] for an empty NAL or a zero `budget`.
pub fn fu_a(nal: &[u8], budget: usize) -> Result<Vec<FuAFragment>> {
    let Some(&nal_octet) = nal.first() else {
        return Err(Error::InvalidValue(InvalidValue::new(
            "fu_a_nal",
            0,
            "cannot fragment an empty NAL",
        )));
    };
    if budget == 0 {
        return Err(Error::InvalidValue(InvalidValue::new(
            "fu_a_budget",
            0,
            "a fragment needs at least one body byte",
        )));
    }
    let indicator = (nal_octet & NAL_FNRI_MASK) | NAL_TYPE_FU_A;
    let nal_type = nal_octet & NAL_TYPE_MASK;
    let chunks = super::chunks(nal.len() - 1, budget);
    let count = chunks.len();
    Ok(chunks
        .into_iter()
        .enumerate()
        .map(|(f, body)| {
            let last = f == count - 1;
            let mut header = nal_type;
            if f == 0 {
                header |= FU_START_MASK;
            }
            if last {
                header |= FU_END_MASK;
            }
            FuAFragment {
                indicator,
                header,
                range: body.start + 1..body.end + 1,
                last,
            }
        })
        .collect())
}

const GAP_WHAT: &str = "H.264 access unit with a lost RTP packet";
const UNSUPPORTED_WHAT: &str = "H.264 access unit with an unsupported RTP packet type";

/// One access unit read back from its RTP packets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessUnit {
    /// The raw 32-bit RTP timestamp of the unit's packets (RFC 3550 §5.1).
    pub timestamp: u32,
    /// Whether the unit holds an IDR slice (a random-access point).
    pub is_sync: bool,
    /// The unit's NAL units in order, each with its NAL header octet.
    pub nals: Vec<Vec<u8>>,
}

/// Reassemble access units from whole RTP packets in sequence order:
/// single-NAL packets, STAP-A aggregates and FU-A runs (RFC 6184 §5.6-§5.8).
///
/// A unit ends at a marker bit or a timestamp change. A sequence-number gap
/// discards the unit under construction (and any open FU-A run) unless that
/// unit is already complete (no FU-A run open and a timestamp other than the
/// arriving packet's), so one lost packet costs exactly the unit it damaged.
/// A packet with an empty payload is received, not lost: it advances the
/// sequence tracking and carries no media. STAP-B, MTAP16, MTAP24, FU-B and
/// the unspecified types 30 and 31 (RFC 6184 Table 1) are not decoded: such a packet is skipped
/// and its whole access unit (every packet of that timestamp) is discarded
/// rather than delivered with a NAL missing or corrupt. A continuation fragment with no
/// preceding start is skipped. A malformed aggregate contributes none of its
/// NALs.
///
/// # Errors
///
/// The RTP header's own error for an unparseable packet, and
/// [`Error::BufferTooShort`] for a truncated STAP-A size prefix or NAL or a
/// payload too short for the FU header.
pub fn reassemble(packets: &[Vec<u8>]) -> Result<Vec<AccessUnit>> {
    reassemble_reporting(packets).map(|reassembly| reassembly.units)
}

/// [`reassemble`], with a [`Damage`](broadcast_core::damage::Damage) report for
/// every access unit discarded for an unsupported packet type and for every
/// unit a sequence-number gap cost.
///
/// # Errors
///
/// As [`reassemble`].
pub fn reassemble_reporting(packets: &[Vec<u8>]) -> Result<Reassembly<AccessUnit>> {
    nal::reassemble_with(
        packets,
        GAP_WHAT,
        |context, damage| {
            let payload = context.payload;
            let packet_type = payload[0] & NAL_TYPE_MASK;
            if matches!(
                packet_type,
                NAL_TYPE_STAP_B..=NAL_TYPE_MTAP24 | NAL_TYPE_FU_B..=NAL_TYPE_MASK
            ) {
                damage.push(unit_dropped(UNSUPPORTED_WHAT, context.index));
                return Ok(nal::PayloadStep::Unsupported);
            }
            match packet_type {
                NAL_TYPE_STAP_A => {
                    let mut off = 1usize;
                    let mut stap_nals: Vec<Vec<u8>> = Vec::new();
                    while off < payload.len() {
                        if off + STAP_A_SIZE_LEN > payload.len() {
                            return Err(Error::BufferTooShort(BufferTooShort::new(
                                off + STAP_A_SIZE_LEN,
                                payload.len(),
                                "STAP-A size prefix",
                            )));
                        }
                        let size = Reader::at(payload, off).u16("STAP-A size prefix")? as usize;
                        off += STAP_A_SIZE_LEN;
                        let end = off + size;
                        if end > payload.len() {
                            return Err(Error::BufferTooShort(BufferTooShort::new(
                                end,
                                payload.len(),
                                "STAP-A NAL",
                            )));
                        }
                        stap_nals.push(payload[off..end].to_vec());
                        off = end;
                    }
                    Ok(nal::PayloadStep::Nals(stap_nals))
                }
                NAL_TYPE_FU_A => {
                    if payload.len() < FU_A_HEADER_LEN {
                        return Err(Error::BufferTooShort(BufferTooShort::new(
                            FU_A_HEADER_LEN,
                            payload.len(),
                            "FU-A header",
                        )));
                    }
                    let fu_indicator = payload[0];
                    let fu_header = payload[1];
                    let body = nal::FragmentBody::Payload(FU_A_HEADER_LEN..payload.len());
                    let ends = fu_header & FU_END_MASK != 0;
                    if fu_header & FU_START_MASK != 0 {
                        let rebuilt = (fu_indicator & NAL_FNRI_MASK) | (fu_header & NAL_TYPE_MASK);
                        Ok(nal::PayloadStep::FragmentStart {
                            header: nal::FragHeader::One(rebuilt),
                            body,
                            ends,
                        })
                    } else {
                        Ok(nal::PayloadStep::Fragment { body, ends })
                    }
                }
                _ => Ok(nal::PayloadStep::Nals(alloc::vec![payload.to_vec()])),
            }
        },
        |timestamp, nals| AccessUnit {
            timestamp,
            is_sync: nals.iter().any(|n| {
                n.first()
                    .is_some_and(|&o| (o & NAL_TYPE_MASK) == NAL_TYPE_IDR)
            }),
            nals,
        },
    )
}
