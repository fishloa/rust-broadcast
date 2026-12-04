//! Indicator 1.4 parity between the live monitor and the shared rule tracker.

use core::time::Duration;

use dvb_conformance::rules::{CcObservation, ContinuityCounterTracker};
use dvb_conformance::{ConformanceMonitor, Indicator};

const TS_PACKET_SIZE: usize = 188;
const PID: u16 = 0x0123;
const CC: u8 = 4;

fn packet(afc: u8, cc: u8) -> [u8; TS_PACKET_SIZE] {
    let mut packet = [0x55u8; TS_PACKET_SIZE];
    packet[0] = 0x47;
    packet[1] = (PID >> 8) as u8;
    packet[2] = PID as u8;
    packet[3] = (afc << 4) | (cc & 0x0F);
    if afc == 0b10 {
        packet[4] = 0;
    }
    packet
}

fn monitor_cc_errors(packets: &[[u8; TS_PACKET_SIZE]]) -> usize {
    let mut monitor = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    let mut preamble = packet(0b01, 0);
    preamble[1] = 0x1F;
    preamble[2] = 0xFE;
    let mut errors = 0;
    for (index, packet) in core::iter::repeat_n(&preamble, 5)
        .chain(packets.iter())
        .enumerate()
    {
        let events = monitor.feed(packet, Duration::from_micros(index as u64 * 40));
        errors += events
            .iter()
            .filter(|event| {
                event.indicator == Indicator::ContinuityCountError
                    && event.pid == Some(mpeg_ts::pid::Pid::from_const(PID))
            })
            .count();
    }
    errors
}

fn tracker_cc_errors(observations: &[(bool, [u8; TS_PACKET_SIZE])]) -> usize {
    let mut tracker = ContinuityCounterTracker::new();
    let pid = mpeg_ts::pid::Pid::from_const(PID);
    observations
        .iter()
        .filter(|(has_payload, raw)| {
            !matches!(
                tracker.observe(
                    pid,
                    CcObservation::new(raw[3] & 0x0F, *has_payload, false, raw)
                ),
                dvb_conformance::rules::CcVerdict::CountAdvanced
                    | dvb_conformance::rules::CcVerdict::CountDuplicate
            )
        })
        .count()
}

/// A payload packet, an adaptation-only packet at the same counter, then the
/// first packet again: the second payload packet is a legal duplicate of the
/// first. The monitor used to replace the stored packet with the adaptation-
/// only one and report a counter mismatch instead.
#[test]
fn an_adaptation_only_packet_does_not_hide_a_legal_duplicate() {
    let payload = packet(0b01, CC);
    let adaptation_only = packet(0b10, CC);
    let packets = [payload, adaptation_only, payload];
    let observations = [(true, payload), (false, adaptation_only), (true, payload)];
    assert_eq!(monitor_cc_errors(&packets), 0);
    assert_eq!(tracker_cc_errors(&observations), 0);
}

/// A reserved `00` adaptation field also never increments the counter.
#[test]
fn a_reserved_adaptation_field_does_not_break_the_counter() {
    let first = packet(0b01, CC);
    let reserved = packet(0b00, CC);
    let next = packet(0b01, CC + 1);
    let packets = [first, reserved, next];
    let observations = [(true, first), (false, reserved), (true, next)];
    assert_eq!(
        monitor_cc_errors(&packets),
        tracker_cc_errors(&observations)
    );
}
