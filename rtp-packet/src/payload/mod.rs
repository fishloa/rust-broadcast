//! RTP payload formats: the framing of one media format inside an RTP packet's
//! payload, bytes in and bytes out, with no media model.
//!
//! * [`h264`] — H.264 single-NAL, STAP-A and FU-A packetisation (RFC 6184);
//! * [`aac`] — MPEG-4 generic AU headers, mode `AAC-hbr` (RFC 3640);
//! * [`klv`] — SMPTE ST 336 KLV units (RFC 6597);
//! * [`mp2t`] — MPEG-2 transport stream packets (RFC 2250 §2);
//! * `av3a` (feature `av3a`) — AV3A-AATF audio (T/AI 109.7-2024 §10.1).
//!
//! Each module owns the payload layout only. The RTP fixed header (RFC 3550
//! §5.1) is [`RtpPacket`](crate::RtpPacket), and an adapter that maps a
//! container's samples onto these formats owns the sample model.

pub mod aac;
#[cfg(feature = "av3a")]
pub mod av3a;
pub mod h264;
pub mod klv;
pub mod mp2t;

use alloc::vec::Vec;
use core::ops::Range;

/// The byte ranges that split `len` bytes into pieces of at most `budget`
/// bytes; an empty input is one empty piece. `budget` must be non-zero.
pub(crate) fn chunks(len: usize, budget: usize) -> Vec<Range<usize>> {
    let count = len.div_ceil(budget).max(1);
    (0..count)
        .map(|n| n * budget..((n + 1) * budget).min(len))
        .collect()
}
