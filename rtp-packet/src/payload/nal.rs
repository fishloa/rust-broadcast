//! The access-unit reassembly shared by the NAL-unit payload formats (H.264
//! RFC 6184, H.265 RFC 7798): single-unit packets, aggregates, fragmentation
//! runs, sequence gaps, marker and timestamp boundaries.
//!
//! Each format supplies a closure that parses one payload into
//! [`PayloadStep`]s; everything about unit boundaries, loss and the damage
//! report lives here once.

use super::{Reassembly, unit_dropped};
use crate::error::Result;
use crate::header::RtpPacket;
use alloc::vec::Vec;
use broadcast_core::Parse;
use broadcast_core::damage::Damage;
use core::ops::Range;

/// Length of a two-octet NAL unit header.
const NAL_HEADER_LEN: usize = 2;

/// The header of a fragmented NAL unit: one octet (H.264) or two (H.265).
#[derive(Debug, Clone, Copy)]
pub(crate) enum FragHeader {
    /// A one-octet NAL unit header.
    One(u8),
    /// A two-octet NAL unit header.
    Two([u8; NAL_HEADER_LEN]),
}

impl FragHeader {
    fn append_to(self, out: &mut Vec<u8>) {
        match self {
            Self::One(octet) => out.push(octet),
            Self::Two(octets) => out.extend_from_slice(&octets),
        }
    }
}

/// What one payload contributed to the access unit under construction.
#[derive(Debug)]
pub(crate) enum PayloadStep {
    /// NAL units, each complete, in order.
    Nals(Vec<Vec<u8>>),
    /// A fragment appended to an open fragmented NAL unit, and whether it
    /// was the last fragment; a continuation must follow its predecessor's
    /// sequence number.
    Fragment {
        /// Where the fragment's bytes sit in this packet.
        body: FragmentBody,
        /// Whether the fragment carries the end of the NAL unit.
        ends: bool,
    },
    /// The start of a fragmented NAL unit: its header and the first
    /// fragment's bytes.
    FragmentStart {
        /// The fragmented NAL unit's header octets.
        header: FragHeader,
        /// First fragment body.
        body: FragmentBody,
        /// Whether the fragment carries the end of the NAL unit.
        ends: bool,
    },
    /// The payload carries nothing for reassembly (empty, keep-alive).
    Skip,
    /// The payload is not one this format decodes; the whole access unit of
    /// its timestamp is discarded and no further packet of that timestamp is
    /// read.
    Unsupported,
}

/// Where a fragment's bytes sit in its packet.
#[derive(Debug, Clone)]
pub(crate) enum FragmentBody {
    /// A range of the RTP payload (the DON-less common case, no copy).
    Payload(Range<usize>),
}

/// The packet facts one payload parser sees.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ParseContext<'a> {
    /// Position of the packet in the input.
    pub(crate) index: usize,
    /// RTP payload.
    pub(crate) payload: &'a [u8],
}

/// Reassemble access units from whole RTP packets in sequence order.
///
/// A unit ends at a marker bit or a timestamp change. A sequence-number gap
/// discards the unit under construction (and any open fragmentation run)
/// unless that unit is already complete (no run open and a timestamp other
/// than the arriving packet's), so one lost packet costs exactly the unit it
/// damaged. A packet with an empty payload is received, not lost: it advances
/// the sequence tracking and carries no media. A continuation fragment with
/// no preceding start is skipped, and so is one whose sequence number does not
/// immediately follow the previous fragment of its run.
fn extend_body(out: &mut Vec<u8>, body: FragmentBody, payload: &[u8]) {
    match body {
        FragmentBody::Payload(range) => out.extend_from_slice(&payload[range]),
    }
}

pub(crate) fn reassemble_with<T, P, U>(
    packets: &[Vec<u8>],
    gap_what: &'static str,
    mut parse_payload: P,
    mut make_unit: U,
) -> Result<Reassembly<T>>
where
    P: FnMut(&ParseContext<'_>, &mut Vec<Damage>) -> Result<PayloadStep>,
    U: FnMut(u32, Vec<Vec<u8>>) -> T,
{
    let mut damage: Vec<Damage> = Vec::new();
    let mut units: Vec<T> = Vec::new();
    let mut cur_nals: Vec<Vec<u8>> = Vec::new();
    let mut cur_ts: Option<u32> = None;
    let mut fu_buf: Vec<u8> = Vec::new();
    let mut fu_active = false;
    let mut fu_expected: u16 = 0;
    let mut last_seq: Option<u16> = None;
    let mut discarded_ts: Option<u32> = None;
    let mut orphan_continuation = false;

    for (index, pkt) in packets.iter().enumerate() {
        let hdr = RtpPacket::parse(pkt)?;
        let payload = hdr.payload;
        let sequence = hdr.sequence_number.get();
        let gap = last_seq.is_some_and(|previous| previous.wrapping_add(1) != sequence);
        last_seq = Some(sequence);
        if gap {
            let complete = !fu_active && cur_ts.is_some_and(|ts| ts != hdr.timestamp);
            if !complete {
                if !cur_nals.is_empty() || fu_active {
                    damage.push(unit_dropped(gap_what, index));
                }
                cur_nals.clear();
            }
            fu_buf.clear();
            fu_active = false;
        }
        if payload.is_empty() {
            continue;
        }
        if let Some(ts) = cur_ts
            && ts == hdr.timestamp
        {
            fu_expected = sequence;
        }
        let _ = fu_expected;
        if discarded_ts == Some(hdr.timestamp) {
            continue;
        }
        if let Some(ts) = cur_ts
            && ts != hdr.timestamp
            && !cur_nals.is_empty()
        {
            units.push(make_unit(ts, core::mem::take(&mut cur_nals)));
        }
        cur_ts = Some(hdr.timestamp);
        let context = ParseContext { index, payload };
        match parse_payload(&context, &mut damage)? {
            PayloadStep::Nals(nals) => cur_nals.extend(nals),
            PayloadStep::FragmentStart { header, body, ends } => {
                fu_buf.clear();
                header.append_to(&mut fu_buf);
                extend_body(&mut fu_buf, body, payload);
                if ends {
                    cur_nals.push(core::mem::take(&mut fu_buf));
                    fu_active = false;
                } else {
                    fu_active = true;
                }
            }
            PayloadStep::Fragment { body, ends } => {
                if !fu_active || sequence != fu_expected {
                    orphan_continuation = !fu_active;
                    continue;
                }
                extend_body(&mut fu_buf, body, payload);
                if ends {
                    cur_nals.push(core::mem::take(&mut fu_buf));
                    fu_active = false;
                }
            }
            PayloadStep::Unsupported => {
                cur_nals.clear();
                fu_buf.clear();
                fu_active = false;
                cur_ts = None;
                discarded_ts = Some(hdr.timestamp);
                continue;
            }
            PayloadStep::Skip => {}
        }
        if orphan_continuation {
            orphan_continuation = false;
            damage.push(unit_dropped(gap_what, index));
            continue;
        }
        if hdr.marker && !fu_active && !cur_nals.is_empty() {
            units.push(make_unit(hdr.timestamp, core::mem::take(&mut cur_nals)));
            cur_ts = None;
        }
    }
    if let Some(ts) = cur_ts
        && !cur_nals.is_empty()
    {
        units.push(make_unit(ts, core::mem::take(&mut cur_nals)));
    }
    Ok(Reassembly { units, damage })
}
