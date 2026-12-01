//! SMPTE ST 336 KLV units over RTP — RFC 6597: the unit's bytes follow the RTP
//! fixed header with no payload header of their own. A unit larger than a
//! packet is split in byte order across packets that share one timestamp, the
//! marker bit set on the last (or only) packet.

use super::{Reassembly, unit_dropped};
use crate::error::{Error, Result};
use crate::header::RtpPacket;
use alloc::vec::Vec;
use broadcast_core::Parse;
use broadcast_core::damage::Damage;
use broadcast_core::error::InvalidValue;
use core::ops::Range;

/// RFC 6597 SDP encoding name for SMPTE ST 336 KLV.
pub const ENCODING_NAME: &str = "smpte336m";

const GAP_WHAT: &str = "KLV unit with a lost RTP packet";

/// The split of a KLV unit of `unit_len` bytes into packet payloads of at most
/// `budget` bytes, as ranges of the unit; the last range's packet carries the
/// marker bit.
///
/// # Errors
///
/// [`Error::InvalidValue`] for an empty unit or a zero `budget`.
pub fn fragments(unit_len: usize, budget: usize) -> Result<Vec<Range<usize>>> {
    if unit_len == 0 || budget == 0 {
        return Err(Error::InvalidValue(InvalidValue {
            field: "klv_fragments",
            value: 0,
            reason: "a KLV unit and a packet budget each need at least one byte",
        }));
    }
    Ok(super::chunks(unit_len, budget))
}

/// Reassemble KLV units from whole RTP packets in arrival order.
///
/// A unit is complete at the packet whose marker bit is set or, when a final
/// packet was lost, at a timestamp change. A sequence-number gap (RFC 3550
/// §5.1) discards the unit under construction and every later packet of that
/// timestamp, so a unit with a missing fragment is never returned as complete.
///
/// # Errors
///
/// The RTP header's own error for an unparseable packet.
pub fn reassemble(packets: &[Vec<u8>]) -> Result<Vec<Vec<u8>>> {
    reassemble_reporting(packets).map(|reassembly| reassembly.units)
}

/// [`reassemble`], with a [`Damage`](broadcast_core::damage::Damage) report for
/// every unit a sequence-number gap discarded.
///
/// # Errors
///
/// The RTP header's own error for an unparseable packet.
pub fn reassemble_reporting(packets: &[Vec<u8>]) -> Result<Reassembly<Vec<u8>>> {
    let mut units: Vec<Vec<u8>> = Vec::new();
    let mut damage: Vec<Damage> = Vec::new();
    let mut cur: Vec<u8> = Vec::new();
    let mut cur_ts: Option<u32> = None;
    let mut last_seq: Option<u16> = None;
    let mut discarded_ts: Option<u32> = None;

    for (index, pkt) in packets.iter().enumerate() {
        let hdr = RtpPacket::parse(pkt)?;
        let sequence = hdr.sequence_number.get();
        let gap = last_seq.is_some_and(|previous| previous.wrapping_add(1) != sequence);
        last_seq = Some(sequence);
        if gap {
            damage.push(unit_dropped(GAP_WHAT, index));
            cur.clear();
            discarded_ts = Some(hdr.timestamp);
            cur_ts = None;
        }
        if discarded_ts == Some(hdr.timestamp) {
            if hdr.marker {
                discarded_ts = None;
            }
            continue;
        }
        if let Some(ts) = cur_ts
            && ts != hdr.timestamp
            && !cur.is_empty()
        {
            units.push(core::mem::take(&mut cur));
        }
        cur_ts = Some(hdr.timestamp);
        cur.extend_from_slice(hdr.payload);
        if hdr.marker {
            units.push(core::mem::take(&mut cur));
            cur_ts = None;
        }
    }
    if !cur.is_empty() {
        units.push(cur);
    }
    Ok(Reassembly { units, damage })
}
