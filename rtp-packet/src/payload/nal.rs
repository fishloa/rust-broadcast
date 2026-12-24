//! The access-unit reassembly shared by the NAL-unit payload formats (H.264
//! RFC 6184, H.265 RFC 7798): single-unit packets, aggregates, fragmentation
//! runs, sequence gaps, marker and timestamp boundaries.
//!
//! Each format supplies a function that parses one payload into a
//! [`PayloadStep`]; everything about unit boundaries, loss and the damage
//! report lives here once.

use super::{Reassembly, unit_dropped};
use crate::error::Result;
use crate::header::RtpPacket;
use alloc::vec::Vec;
use broadcast_core::Parse;
use broadcast_core::damage::Damage;

/// The header of a fragmented NAL unit: one octet (H.264) or two (H.265).
#[derive(Debug, Clone, Copy)]
pub(crate) enum FragHeader {
    /// A one-octet NAL unit header.
    One(u8),
    /// A two-octet NAL unit header.
    Two([u8; super::h265::NAL_HEADER_LEN]),
}

impl FragHeader {
    fn append_to(self, out: &mut Vec<u8>) {
        match self {
            Self::One(octet) => out.push(octet),
            Self::Two(octets) => out.extend_from_slice(&octets),
        }
    }
}

/// What one payload contributes to the access unit under construction.
#[derive(Debug)]
pub(crate) enum PayloadStep<'a> {
    /// NAL units, each complete, in order.
    Nals(Vec<Vec<u8>>),
    /// The start of a fragmented NAL unit.
    FragmentStart {
        /// The NAL unit's own header.
        header: FragHeader,
        /// The first fragment's bytes.
        body: &'a [u8],
        /// Whether the fragment also ends the NAL unit.
        ends: bool,
    },
    /// A continuation of the open fragmented NAL unit.
    Fragment {
        /// The fragment's bytes.
        body: &'a [u8],
        /// Whether the fragment ends the NAL unit.
        ends: bool,
    },
    /// The payload is not one this format decodes (the format has reported
    /// why): the whole access unit of its timestamp is discarded.
    Unsupported,
}

/// The packet facts a payload parser sees.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ParseContext<'a> {
    /// Position of the packet in the input.
    pub(crate) index: usize,
    /// RTP payload, never empty.
    pub(crate) payload: &'a [u8],
}

/// Reassemble access units from whole RTP packets in sequence order.
///
/// A unit ends at a marker bit or a timestamp change. A sequence-number gap
/// discards the unit under construction (and any open fragmentation run)
/// unless that unit is already complete (no run open and a timestamp other
/// than the arriving packet's). What arrives after the gap with the same
/// timestamp is still delivered, as a unit that lacks what came before it. A
/// gap is reported once, at the packet that
/// revealed it, when it cost a unit: one that was under construction, or one
/// that the arriving packet continues without its start. A packet with an
/// empty payload is received, not lost: it advances the sequence tracking and
/// carries no media. A continuation fragment with no preceding start is
/// skipped.
pub(crate) fn reassemble_with<T>(
    packets: &[Vec<u8>],
    gap_what: &'static str,
    parse_payload: for<'a> fn(&ParseContext<'a>, &mut Vec<Damage>) -> Result<PayloadStep<'a>>,
    make_unit: impl Fn(u32, Vec<Vec<u8>>) -> T,
) -> Result<Reassembly<T>> {
    let mut damage: Vec<Damage> = Vec::new();
    let mut units: Vec<T> = Vec::new();
    let mut cur_nals: Vec<Vec<u8>> = Vec::new();
    let mut cur_ts: Option<u32> = None;
    let mut fu_buf: Vec<u8> = Vec::new();
    let mut fu_active = false;
    let mut last_seq: Option<u16> = None;
    let mut discarded_ts: Option<u32> = None;

    for (index, pkt) in packets.iter().enumerate() {
        let hdr = RtpPacket::parse(pkt)?;
        let payload = hdr.payload;
        let sequence = hdr.sequence_number.get();
        let gap = last_seq.is_some_and(|previous| previous.wrapping_add(1) != sequence);
        last_seq = Some(sequence);
        let mut unreported_gap = gap;
        if gap {
            let complete = !fu_active && cur_ts.is_some_and(|ts| ts != hdr.timestamp);
            if !complete {
                if !cur_nals.is_empty() || fu_active {
                    damage.push(unit_dropped(gap_what, index));
                    unreported_gap = false;
                }
                cur_nals.clear();
            }
            fu_buf.clear();
            fu_active = false;
        }
        if payload.is_empty() || discarded_ts == Some(hdr.timestamp) {
            continue;
        }
        if let Some(ts) = cur_ts
            && ts != hdr.timestamp
            && !cur_nals.is_empty()
        {
            units.push(make_unit(ts, core::mem::take(&mut cur_nals)));
        }
        cur_ts = Some(hdr.timestamp);
        let ended = match parse_payload(&ParseContext { index, payload }, &mut damage)? {
            PayloadStep::Nals(nals) => {
                cur_nals.extend(nals);
                false
            }
            PayloadStep::FragmentStart { header, body, ends } => {
                fu_buf.clear();
                header.append_to(&mut fu_buf);
                fu_buf.extend_from_slice(body);
                fu_active = true;
                ends
            }
            PayloadStep::Fragment { body, ends } => {
                if !fu_active {
                    if unreported_gap {
                        damage.push(unit_dropped(gap_what, index));
                    }
                    continue;
                }
                fu_buf.extend_from_slice(body);
                ends
            }
            PayloadStep::Unsupported => {
                cur_nals.clear();
                fu_buf.clear();
                fu_active = false;
                cur_ts = None;
                discarded_ts = Some(hdr.timestamp);
                continue;
            }
        };
        if ended {
            cur_nals.push(core::mem::take(&mut fu_buf));
            fu_active = false;
        }
        if hdr.marker && !fu_active && !cur_nals.is_empty() {
            units.push(make_unit(hdr.timestamp, core::mem::take(&mut cur_nals)));
            cur_ts = None;
        }
    }
    if let Some(ts) = cur_ts
        && !cur_nals.is_empty()
    {
        units.push(make_unit(ts, cur_nals));
    }
    Ok(Reassembly { units, damage })
}
