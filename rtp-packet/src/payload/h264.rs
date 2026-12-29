//! H.264 over RTP — RFC 6184: the single-NAL packet (§5.6), STAP-A aggregation
//! (§5.7.1) and FU-A fragmentation (§5.8), and the access-unit reassembly that
//! reads them back (`private/specs-verified/ietf/specs/rfc6184_rtp_h264.txt`).
//!
//! Sans-IO and codec-agnostic beyond the three-bit NAL header: a NAL unit goes
//! in as a byte slice and comes out as a payload or a list of payload ranges,
//! so a caller keeps its own buffer ownership (a fragment is a range of the
//! NAL it came from, never a copy).

use super::boundary::{UnitBoundaries, UnitHead, UnitStart};
use super::nal::{self, FragHeader, NalFormat, NalRole, ParseContext, PayloadStep, SlicePlace};
use super::{Reassembly, unit_dropped};
use crate::error::{Error, Result};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use broadcast_core::damage::Damage;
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
/// NAL type of a coded slice of a non-IDR picture (ITU-T H.264 Table 7-1).
pub const NAL_TYPE_NON_IDR: u8 = 1;
/// NAL type of coded slice data partition A (ITU-T H.264 Table 7-1).
pub const NAL_TYPE_PARTITION_A: u8 = 2;
/// NAL type of coded slice data partition B (ITU-T H.264 Table 7-1).
pub const NAL_TYPE_PARTITION_B: u8 = 3;
/// NAL type of coded slice data partition C (ITU-T H.264 Table 7-1).
pub const NAL_TYPE_PARTITION_C: u8 = 4;
/// NAL type of supplemental enhancement information (ITU-T H.264 Table 7-1).
pub const NAL_TYPE_SEI: u8 = 6;
/// NAL type of a sequence parameter set (ITU-T H.264 Table 7-1).
pub const NAL_TYPE_SPS: u8 = 7;
/// NAL type of a picture parameter set (ITU-T H.264 Table 7-1).
pub const NAL_TYPE_PPS: u8 = 8;
/// NAL type of an access unit delimiter (ITU-T H.264 Table 7-1), always the
/// first NAL unit of its access unit (§7.4.1.2.3).
pub const NAL_TYPE_AUD: u8 = 9;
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
const MIN_FRAGMENTS: usize = 2;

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

/// [`fmtp`] with no space after each `;`: the compact spelling, the same three
/// parameters in the same order (what a WHEP answer carries).
#[must_use]
pub fn fmtp_compact(
    payload_type: u8,
    profile_level_id: &str,
    sprop_parameter_sets: &str,
) -> String {
    fmtp(payload_type, profile_level_id, sprop_parameter_sets).replace("; ", ";")
}

/// The `profile-level-id` of an H.264 stream's parameter sets (RFC 6184 §8.1):
/// the six hex digits of `profile_idc`, the profile-constraint flags and
/// `level_idc` (the `avcC` record's first three configuration bytes).
#[must_use]
pub fn profile_level_id(
    profile_indication: u8,
    profile_compatibility: u8,
    level_indication: u8,
) -> String {
    format!("{profile_indication:02X}{profile_compatibility:02X}{level_indication:02X}")
}

/// The `sprop-parameter-sets` value of an H.264 stream (RFC 6184 §8.1):
/// the SPS NAL units' base64, then the PPS NAL units', comma-separated.
#[must_use]
pub fn sprop_parameter_sets<'a>(
    sps: impl IntoIterator<Item = &'a [u8]>,
    pps: impl IntoIterator<Item = &'a [u8]>,
) -> String {
    let mut out = String::new();
    for nal in sps.into_iter().chain(pps) {
        if !out.is_empty() {
            out.push(',');
        }
        out.push_str(&broadcast_common::base64::base64_encode(nal));
    }
    out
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
/// There are always at least two: the start and the end bit must not be set
/// in the same FU header, so a NAL that fits one fragment is cut in half (the
/// second half of a lone NAL header is empty, which §5.8 allows). Send such a
/// NAL as a single NAL unit packet instead.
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
    let body_len = nal.len() - 1;
    let mut chunks = super::chunks(body_len, budget);
    if chunks.len() == 1 {
        let first_len = body_len.div_ceil(MIN_FRAGMENTS);
        chunks = alloc::vec![0..first_len, first_len..body_len];
    }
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
    /// Whether the unit is a random-access point: it holds an IDR
    /// slice. After a gap that may have taken its parameter sets the unit counts
    /// only if it still holds a set of each kind: this reader does not know the
    /// session description, or which earlier set is in force.
    pub is_sync: bool,
    /// The unit's NAL units in order, each with its NAL header octet.
    pub nals: Vec<Vec<u8>>,
}

/// Reassemble access units from whole RTP packets in sequence order:
/// single-NAL packets, STAP-A aggregates and FU-A runs (RFC 6184 §5.6-§5.8).
///
/// A unit ends at a marker bit or a timestamp change. A unit that a
/// sequence-number gap damaged is discarded whole, and so is the unit after the
/// gap unless its slices are all there ([`super::boundary`] has the rule); one
/// that may lack what goes before its slices is delivered and reported at
/// [`Severity::Informational`](broadcast_core::damage::Severity). The last unit is discarded when the stream marks its unit ends and
/// that one has no marker. A packet with an empty payload is received, not
/// lost: it advances the sequence tracking and carries no media. STAP-B, MTAP16, MTAP24, FU-B and
/// the unspecified types 30 and 31 (RFC 6184 Table 1) are not decoded: such a packet is skipped
/// and its whole access unit (every packet of that timestamp) is discarded
/// rather than delivered with a NAL missing or corrupt. The same goes for a unit
/// whose FU-A fragments do not form whole NALs (one with no start, or a run that
/// never ends). A malformed aggregate contributes none of its NALs.
///
/// # Errors
///
/// The RTP header's own error for an unparseable packet, and
/// [`Error::BufferTooShort`] for a truncated STAP-A size prefix or NAL or a
/// payload too short for the FU header.
pub fn reassemble(packets: &[Vec<u8>]) -> Result<Vec<AccessUnit>> {
    reassemble_reporting(packets).map(|reassembly| reassembly.units)
}

/// [`reassemble`], with a [`Damage`] report for
/// every access unit discarded and for every sequence-number gap. A discarded
/// unit is named by its RTP timestamp, the report's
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
            pairs_fields: true,
            make_unit: |timestamp, nals, start_known| {
                let holds = |kind| {
                    nals.iter()
                        .any(|n: &Vec<u8>| n.first().is_some_and(|&o| (o & NAL_TYPE_MASK) == kind))
                };
                AccessUnit {
                    timestamp,
                    is_sync: holds(NAL_TYPE_IDR)
                        && (start_known || (holds(NAL_TYPE_SPS) && holds(NAL_TYPE_PPS))),
                    nals,
                }
            },
        },
    )
}

/// The place of an RTP payload in its access unit: an access unit delimiter
/// opens it (ITU-T H.264 §7.4.1.2.3); a fragment without the start bit and a data
/// partition B or C continue it. A slice may open it whatever its
/// `first_mb_in_slice`, since slices can come in any order (§7.4.3).
#[must_use]
pub fn unit_start(payload: &[u8]) -> UnitStart {
    let Some(&octet) = payload.first() else {
        return UnitStart::MayOpen;
    };
    let nal_type = match octet & NAL_TYPE_MASK {
        NAL_TYPE_STAP_A => match payload.get(1 + STAP_A_SIZE_LEN) {
            Some(inner) => inner & NAL_TYPE_MASK,
            None => return UnitStart::MayOpen,
        },
        NAL_TYPE_FU_A => match payload.get(1) {
            Some(fu_header) if fu_header & FU_START_MASK != 0 => fu_header & NAL_TYPE_MASK,
            Some(_) => return UnitStart::Continues,
            None => return UnitStart::MayOpen,
        },
        nal_type => nal_type,
    };
    match nal_type {
        NAL_TYPE_AUD => UnitStart::Opens,
        NAL_TYPE_PARTITION_B | NAL_TYPE_PARTITION_C => UnitStart::Continues,
        _ => UnitStart::MayOpen,
    }
}

/// What a NAL unit is to its picture: a slice, placed by its
/// `first_mb_in_slice` (ITU-T H.264 §7.3.3), or one of those §7.4.1.2.3 puts
/// before the slices.
fn role(nal: &[u8]) -> NalRole {
    let Some(&octet) = nal.first() else {
        return NalRole::Other;
    };
    match octet & NAL_TYPE_MASK {
        NAL_TYPE_NON_IDR | NAL_TYPE_PARTITION_A | NAL_TYPE_IDR => {
            NalRole::Slice(nal::slice_place(&nal[1..]))
        }
        NAL_TYPE_PARTITION_B | NAL_TYPE_PARTITION_C => NalRole::Slice(SlicePlace::Later),
        NAL_TYPE_SEI | NAL_TYPE_SPS | NAL_TYPE_PPS | NAL_TYPE_AUD => NalRole::BeforeSlices,
        _ => NalRole::Other,
    }
}

/// How many NAL units reassembly takes from `payload`: those of a STAP-A as far as its sizes
/// read, one for a single-NAL packet or the start of an FU-A, none for the rest of an FU-A.
/// Counted from the sizes alone, with no copy, so a reader can charge the memory a run of
/// tiny units takes ([`NAL_UNIT_OVERHEAD`](super::NAL_UNIT_OVERHEAD)) before it reassembles.
#[must_use]
pub fn nal_units(payload: &[u8]) -> usize {
    let Some(&first) = payload.first() else {
        return 0;
    };
    match first & NAL_TYPE_MASK {
        NAL_TYPE_STAP_A => {
            let mut off = 1usize;
            let mut units = 0usize;
            while let Some(size) = payload.get(off..off + STAP_A_SIZE_LEN) {
                let size = usize::from(u16::from_be_bytes([size[0], size[1]]));
                off += STAP_A_SIZE_LEN + size;
                if off > payload.len() {
                    break;
                }
                units += 1;
            }
            units
        }
        NAL_TYPE_FU_A => usize::from(payload.get(1).is_some_and(|h| h & FU_START_MASK != 0)),
        _ => 1,
    }
}

fn payload_step<'a>(
    context: &ParseContext<'a>,
    damage: &mut Vec<Damage>,
) -> Result<PayloadStep<'a>> {
    let payload = context.payload;
    match payload[0] & NAL_TYPE_MASK {
        NAL_TYPE_STAP_B..=NAL_TYPE_MTAP24 | NAL_TYPE_FU_B..=NAL_TYPE_MASK => {
            damage.push(unit_dropped(UNSUPPORTED_WHAT, context.index));
            Ok(PayloadStep::Unsupported)
        }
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
            Ok(PayloadStep::Nals(stap_nals))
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
            let body = &payload[FU_A_HEADER_LEN..];
            let ends = fu_header & FU_END_MASK != 0;
            if fu_header & FU_START_MASK != 0 {
                let rebuilt = (fu_indicator & NAL_FNRI_MASK) | (fu_header & NAL_TYPE_MASK);
                Ok(PayloadStep::FragmentStart {
                    header: FragHeader::One(rebuilt),
                    body,
                    ends,
                })
            } else {
                Ok(PayloadStep::Fragment { body, ends })
            }
        }
        _ => Ok(PayloadStep::Nals(alloc::vec![payload.to_vec()])),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::sync::atomic::{AtomicUsize, Ordering};

    static PARSED: AtomicUsize = AtomicUsize::new(0);

    fn counted<'a>(
        context: &ParseContext<'a>,
        damage: &mut Vec<Damage>,
    ) -> Result<PayloadStep<'a>> {
        PARSED.fetch_add(1, Ordering::Relaxed);
        payload_step(context, damage)
    }

    fn packet(seq: u16, ts: u32, payload: &[u8]) -> Vec<u8> {
        let mut p = alloc::vec![0x80u8, 0x80 | 96];
        p.extend_from_slice(&seq.to_be_bytes());
        p.extend_from_slice(&ts.to_be_bytes());
        p.extend_from_slice(&[0; 4]);
        p.extend_from_slice(payload);
        p
    }

    #[test]
    fn units_after_gaps_ask_whether_the_input_has_field_pairs_once() {
        const UNITS: usize = 200;
        let slice = [NAL_TYPE_NON_IDR, 0x80, 0];
        let packets: Vec<Vec<u8>> = (0..UNITS)
            .map(|n| packet((n * 3) as u16, n as u32 * 3000, &slice))
            .collect();
        PARSED.store(0, Ordering::Relaxed);
        let out = nal::reassemble_with(
            &packets,
            UnitBoundaries::new(),
            &NalFormat {
                gap_what: GAP_WHAT,
                unit_start,
                parse_payload: counted,
                role,
                pairs_fields: true,
                make_unit: |timestamp, nals, _| AccessUnit {
                    timestamp,
                    is_sync: false,
                    nals,
                },
            },
        )
        .expect("reassemble");
        assert_eq!(out.units.len(), UNITS);
        let parsed = PARSED.load(Ordering::Relaxed);
        assert_eq!(parsed, 2 * UNITS, "one pass to read, one scan of the input");
    }

    const SPS: [u8; 4] = [NAL_TYPE_SPS, 0x42, 0xC0, 0x1E];
    const LATER_SLICE: [u8; 3] = [NAL_TYPE_IDR, 0x40, 0];

    fn unmarked(seq: u16, ts: u32, payload: &[u8]) -> Vec<u8> {
        let mut p = packet(seq, ts, payload);
        p[1] &= 0x7F;
        p
    }

    #[test]
    fn a_unit_opened_by_a_parameter_set_lacks_no_slice_whichever_comes_first() {
        let set_then_slice = [unmarked(0, 0, &SPS), packet(1, 0, &LATER_SLICE)];
        let out = reassemble_reporting(&set_then_slice).expect("reassemble");
        assert_eq!(out.units.len(), 1, "no loss: {:?}", out.damage);
        assert!(out.damage.is_empty());

        let slice_alone = [packet(1, 0, &LATER_SLICE)];
        let out = reassemble_reporting(&slice_alone).expect("reassemble");
        assert!(out.units.is_empty(), "its first slice may be lost");
    }
}
