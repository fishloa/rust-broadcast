//! RTP payload formats: the framing of one media format inside an RTP packet's
//! payload, bytes in and bytes out, with no media model.
//!
//! * [`h264`] — H.264 single-NAL, STAP-A and FU-A packetisation (RFC 6184);
//! * [`h265`] — H.265 single, aggregation and fragmentation packets (RFC 7798);
//! * [`aac`] — MPEG-4 generic AU headers, mode `AAC-hbr` (RFC 3640);
//! * [`klv`] — SMPTE ST 336 KLV units (RFC 6597);
//! * [`mp2t`] — MPEG-2 transport stream packets (RFC 2250 §2);
//! * [`st2110_20`] — SMPTE ST 2110-20 uncompressed video (RFC 4175 based);
//! * [`st2110_30`] — SMPTE ST 2110-30 PCM audio (`L16`/`L24`, RFC 3551/3190);
//! * `av3a` (feature `av3a`) — AV3A-AATF audio (T/AI 109.7-2024 §10.1).
//!
//! [`boundary`] decides what a run of lost packets leaves known about the
//! access units around it; H.264, H.265 and `transmux` share it.
//!
//! Each module owns the payload layout only. The RTP fixed header (RFC 3550
//! §5.1) is [`RtpPacket`](crate::RtpPacket), and an adapter that maps a
//! container's samples onto these formats owns the sample model.

pub mod aac;
#[cfg(feature = "av3a")]
pub mod av3a;
pub mod boundary;
pub mod h264;
pub mod h265;
pub mod klv;
pub mod mp2t;
pub(crate) mod nal;
pub use nal::NAL_UNIT_OVERHEAD;
pub mod st2110_20;
pub mod st2110_30;

use alloc::string::String;
use alloc::vec::Vec;
use broadcast_core::damage::{Damage, DamageKind, Severity};
use core::ops::Range;

/// The units read back from a run of RTP packets, with a report of every unit
/// the reader discarded rather than deliver damaged.
///
/// Each report carries the position in the input of the packet that caused it
/// as [`DamageLocation::ordinal`](broadcast_core::damage::DamageLocation::ordinal).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Reassembly<T> {
    /// The units that came back whole, in order.
    pub units: Vec<T>,
    /// What was discarded, in input order.
    pub damage: Vec<Damage>,
}

impl<T> Reassembly<T> {
    /// The same report over units converted by `convert`.
    #[must_use]
    pub fn map<U>(self, convert: impl FnMut(T) -> U) -> Reassembly<U> {
        Reassembly {
            units: self.units.into_iter().map(convert).collect(),
            damage: self.damage,
        }
    }
}

/// One `a=fmtp` entry a payload format does not type: a bare `name` or a
/// `name=value` pair (RFC 8866 §6.15), kept in the order it was read so a
/// parameter list renders back with it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct FmtpParam {
    /// The parameter name.
    pub name: String,
    /// The value after `=`, `None` for a bare name.
    pub value: Option<String>,
}

impl FmtpParam {
    /// An entry.
    #[must_use]
    pub fn new(name: &str, value: Option<&str>) -> Self {
        Self {
            name: name.into(),
            value: value.map(Into::into),
        }
    }

    pub(crate) fn from_entry(entry: &str) -> Self {
        match entry.split_once('=') {
            Some((name, value)) => Self::new(name.trim(), Some(value.trim())),
            None => Self::new(entry, None),
        }
    }
}

impl core::fmt::Display for FmtpParam {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match &self.value {
            Some(value) => write!(f, "{}={value}", self.name),
            None => f.write_str(&self.name),
        }
    }
}

pub(crate) fn fmtp_entries(params: &str) -> impl Iterator<Item = &str> {
    params.split(';').map(str::trim).filter(|e| !e.is_empty())
}

pub(crate) fn unit_dropped(what: &'static str, packet_index: usize) -> Damage {
    Damage::new(DamageKind::MediaUnitDropped, Severity::Degraded, what).with_location(
        broadcast_core::damage::DamageLocation::new().with_ordinal(packet_index as u64),
    )
}

/// The byte ranges that split `len` bytes into pieces of at most `budget`
/// bytes; an empty input is one empty piece. `budget` must be non-zero.
pub(crate) fn chunks(len: usize, budget: usize) -> Vec<Range<usize>> {
    let count = len.div_ceil(budget).max(1);
    (0..count)
        .map(|n| n * budget..((n + 1) * budget).min(len))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn map_converts_units_and_keeps_damage() {
        let reassembly = Reassembly {
            units: vec![1u8, 2],
            damage: vec![unit_dropped("unit", 3)],
        };
        let mapped = reassembly.map(|unit| u16::from(unit) * 10);
        assert_eq!(mapped.units, vec![10, 20]);
        assert_eq!(mapped.damage, vec![unit_dropped("unit", 3)]);
        assert_eq!(mapped.damage[0].location().ordinal(), Some(3));
    }

    #[test]
    fn chunks_cover_the_input_and_keep_an_empty_piece() {
        assert_eq!(chunks(5, 2), vec![0..2, 2..4, 4..5]);
        assert_eq!(chunks(4, 2), vec![0..2, 2..4]);
        assert_eq!(chunks(0, 2), vec![0..0]);
    }
}
