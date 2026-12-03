//! Per-PID PES reassembly from TS payloads.
//!
//! In PES-over-TS there is no `pointer_field`: a TS packet with
//! `payload_unit_start_indicator = 1` *begins* a PES packet, and continuation
//! packets (`PUSI = 0`) append to it. A PES therefore runs from one PUSI to the
//! next (the unbounded-video case, `PES_packet_length = 0`, is handled the same
//! way — flushed when the next unit starts or at end of stream).

use alloc::vec::Vec;

/// Reassembles PES packets for a single PID from successive TS payloads.
///
/// Feed each TS packet's payload with its `payload_unit_start_indicator`;
/// [`feed`](Self::feed) returns the **previous** completed PES's bytes when a new
/// unit starts. Call [`flush`](Self::flush) at end of stream for the last one.
/// The returned `Vec<u8>` is ready for [`crate::PesPacket::parse`].
///
/// Rules (ISO/IEC 13818-1 §2.4.3.2, all literal, all tested):
/// - payload before the first PUSI is ignored (a mid-stream join must not
///   prepend unrelated bytes to the first unit);
/// - a PUSI packet closes the in-progress unit (returned if non-empty) and
///   starts a new one with its own payload;
/// - a unit that would exceed the caller's `max_unit_size` is discarded and
///   nothing accumulates until the next PUSI restarts it. A PES with
///   `PES_packet_length == 0` is unbounded by design (§2.4.3.7, video only),
///   so the cap is what stops a stream that never sends another PUSI from
///   exhausting memory; it is the caller's, with no library default;
/// - [`flush`](Self::flush) returns the final unit, which has no following
///   PUSI to close it.
#[derive(Debug, Clone)]
pub struct PesAssembler {
    buf: Vec<u8>,
    started: bool,
    max_unit_size: usize,
}

impl PesAssembler {
    /// A new, empty assembler that discards any PES growing past
    /// `max_unit_size` bytes.
    #[must_use]
    pub fn new(max_unit_size: usize) -> Self {
        Self {
            buf: Vec::new(),
            started: false,
            max_unit_size,
        }
    }

    /// The configured cap, in bytes.
    #[must_use]
    pub fn max_unit_size(&self) -> usize {
        self.max_unit_size
    }

    /// Bytes currently buffered in the in-progress unit.
    #[must_use]
    pub fn len(&self) -> usize {
        self.buf.len()
    }

    /// Bytes allocated for the in-progress unit: what the buffer holds in
    /// memory, which exceeds [`len`](Self::len) by what a declared
    /// `PES_packet_length` reserved ahead of the bytes arriving.
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.buf.capacity()
    }

    /// Whether the in-progress unit buffer is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// Whether a unit is currently in progress (started by a PUSI).
    #[must_use]
    pub fn is_started(&self) -> bool {
        self.started
    }

    /// Feed one TS packet's payload for this PID.
    ///
    /// `payload_unit_start` is the packet's `payload_unit_start_indicator`.
    /// Returns the bytes of the now-complete previous PES packet, if any.
    #[must_use]
    pub fn feed(&mut self, payload_unit_start: bool, payload: &[u8]) -> Option<Vec<u8>> {
        if payload_unit_start {
            let completed = if self.started && !self.buf.is_empty() {
                Some(core::mem::take(&mut self.buf))
            } else {
                self.buf.clear();
                None
            };
            if payload.len() > self.max_unit_size {
                self.started = false;
            } else {
                self.started = true;
                let announced = crate::packet::announced_len(payload).min(self.max_unit_size);
                self.buf.reserve_exact(announced.max(payload.len()));
                self.buf.extend_from_slice(payload);
            }
            return completed;
        }
        if !self.started {
            return None;
        }
        if self.buf.len().saturating_add(payload.len()) > self.max_unit_size {
            self.buf.clear();
            self.started = false;
            return None;
        }
        self.buf.extend_from_slice(payload);
        None
    }

    /// Take the final buffered PES at end of stream, if any, and reset.
    #[must_use]
    pub fn flush(&mut self) -> Option<Vec<u8>> {
        self.started = false;
        if self.buf.is_empty() {
            None
        } else {
            Some(core::mem::take(&mut self.buf))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PesPacket;

    const TEST_CAP: usize = 1 << 24;

    #[test]
    fn reassembles_across_packets_and_flushes() {
        let mut a = PesAssembler::new(TEST_CAP);
        // PES #1 split over 2 TS payloads.
        assert_eq!(
            a.feed(true, &[0x00, 0x00, 0x01, 0xE0, 0x00, 0x00, 0x80]),
            None
        );
        assert_eq!(
            a.feed(false, &[0x80, 0x05, 0x21, 0x00, 0x01, 0x00, 0x01]),
            None
        );
        assert_eq!(a.feed(false, &[0xAA, 0xBB]), None);
        // PES #2 starts → #1 emitted.
        let first = a
            .feed(
                true,
                &[0x00, 0x00, 0x01, 0xC0, 0x00, 0x00, 0x80, 0x00, 0x00, 0x11],
            )
            .expect("first PES emitted on next unit start");
        let p1 = PesPacket::parse(&first).unwrap();
        assert!(p1.stream_id.is_video());
        assert_eq!(p1.payload, &[0xAA, 0xBB]);
        // flush → #2.
        let second = a.flush().expect("second PES flushed");
        let p2 = PesPacket::parse(&second).unwrap();
        assert!(p2.stream_id.is_audio());
        assert!(a.flush().is_none());
    }

    /// A PES with no following PUSI (e.g. `PES_packet_length == 0` video) must
    /// not grow past the cap (audit r01-W13): the oversized PES is dropped and
    /// the next PUSI restarts cleanly.
    #[test]
    fn oversized_pes_is_discarded_not_buffered_forever() {
        let mut a = PesAssembler::new(100);
        assert_eq!(a.feed(true, &[0xAA; 60]), None);
        assert_eq!(a.feed(false, &[0xBB; 60]), None); // 120 > 100: discarded
        assert_eq!(a.feed(false, &[0xCC; 10]), None); // ignored, not re-started
        assert_eq!(
            a.feed(true, &[0xDD; 3]),
            None,
            "nothing to emit: the PES was dropped"
        );
        assert_eq!(a.flush().as_deref(), Some([0xDD; 3].as_slice()));
    }

    #[test]
    fn ignores_continuation_before_first_start() {
        let mut a = PesAssembler::new(TEST_CAP);
        assert_eq!(a.feed(false, &[0xDE, 0xAD]), None); // mid-stream join
        assert!(a.flush().is_none());
    }

    /// The assembler never reads `PES_packet_length`, so a header declaring the
    /// 16-bit maximum buffers only the bytes actually supplied.
    #[test]
    fn a_header_declaring_the_maximum_length_buffers_only_the_bytes_fed() {
        let mut a = PesAssembler::new(TEST_CAP);
        let header = [0x00u8, 0x00, 0x01, 0xE0, 0xFF, 0xFF, 0x80, 0x00, 0x00];
        assert_eq!(a.feed(true, &header), None);
        assert_eq!(a.len(), header.len());
        assert!(a.is_started());
    }
}
