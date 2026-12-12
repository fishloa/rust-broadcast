//! PCR-step detection (TR 101 290 indicator 2.3b) over a real capture.
//!
//! Oracle: `fixtures/ts/france-pcr-discontinuity.ts`, a 2688-packet slice of a
//! French DTT capture carrying five PCR PIDs. A byte-level walk of every
//! adaptation field finds exactly one PCR jump: PID 0x0208, packet index 1251,
//! about 10 s forward, `discontinuity_indicator == 1` (legally flagged). The
//! other PCR PIDs step by a steady ~35 ms. The unflagged case is real-fixture
//! fault injection: clear only the `discontinuity_indicator` bit at that
//! packet, leaving the genuine jump with no indicator (ISO/IEC 13818-1
//! §2.4.3.5, ETSI TR 101 290 §5.2.2 indicator 2.3b).

use core::time::Duration;

use broadcast_common::clock33::{PCR_HZ, PCR_WRAP_27MHZ, pcr_signed_distance};
use mpeg_ts::TS_PACKET_SIZE;
use mpeg_ts::pcr::PcrDiscDetector;
use mpeg_ts::pid::Pid;
use mpeg_ts::ts::TsPacket;
use mpeg_ts::{OwnedTsPacket, Pcr};

const FIXTURE: &str = "ts/france-pcr-discontinuity.ts";
const DISC_PACKET_INDEX: usize = 1251;
const DISC_PID: Pid = Pid::from_const(0x0208);
const AF_FLAGS_OFFSET: usize = 5;
const AF_DISCONTINUITY: u8 = 0x80;
const TR_101_290_LIMIT: Duration = Duration::from_millis(100);

fn load() -> Vec<u8> {
    std::fs::read(test_fixtures::path(FIXTURE)).expect("fixture")
}

fn unflag(buf: &mut [u8]) {
    let flags = &mut buf[DISC_PACKET_INDEX * TS_PACKET_SIZE + AF_FLAGS_OFFSET];
    assert_eq!(*flags & AF_DISCONTINUITY, AF_DISCONTINUITY);
    *flags &= !AF_DISCONTINUITY;
}

fn unflagged_breaks(bytes: &[u8]) -> Vec<(usize, Pid)> {
    let mut detector = PcrDiscDetector::new(TR_101_290_LIMIT);
    bytes
        .chunks_exact(TS_PACKET_SIZE)
        .enumerate()
        .filter_map(|(i, p)| detector.feed(p).map(|pid| (i, pid)))
        .collect()
}

#[test]
fn the_untouched_capture_has_only_its_flagged_break_so_nothing_is_reported() {
    assert_eq!(unflagged_breaks(&load()), Vec::new());
}

#[test]
fn the_fault_injected_break_is_reported_once_at_the_known_offset() {
    let mut input = load();
    unflag(&mut input);
    assert_eq!(
        unflagged_breaks(&input),
        vec![(DISC_PACKET_INDEX, DISC_PID)]
    );
}

#[test]
fn a_flagged_break_is_excused_by_its_indicator_not_by_its_size() {
    let mut detector = PcrDiscDetector::new(Duration::from_millis(1));
    let flagged = load();
    let reported: Vec<_> = flagged
        .chunks_exact(TS_PACKET_SIZE)
        .enumerate()
        .filter_map(|(i, p)| detector.feed(p).map(|pid| (i, pid)))
        .filter(|(i, _)| *i == DISC_PACKET_INDEX)
        .collect();
    assert_eq!(reported, Vec::new());
}

const STEADY_PID: Pid = Pid::from_const(0x0078);
const STEP_INDEX: usize = 2;
const TICKS_PER_MS: i64 = (PCR_HZ / 1_000) as i64;

fn pcr_of(packet: &[u8]) -> Option<u64> {
    let ts = TsPacket::parse(packet).ok()?;
    let af = ts.adaptation_field()?.ok()?;
    Some(af.pcr?.to_clock27().ok()?.ticks())
}

fn pid_of(packet: &[u8]) -> Pid {
    TsPacket::parse(packet).expect("packet").header.pid
}

/// Rewrites the PCRs of `STEADY_PID` from its `STEP_INDEX`-th onward so that the
/// step into that PCR is `step_ms` (signed), every later step staying as captured.
/// Returns the bytes and the packet index of the stepped PCR.
fn with_step(step_ms: i64, flag: bool) -> (Vec<u8>, usize) {
    let mut bytes = load();
    let mut seen = 0usize;
    let mut previous = 0u64;
    let mut shift = 0i64;
    let mut stepped = 0usize;
    for (i, chunk) in bytes.chunks_exact_mut(TS_PACKET_SIZE).enumerate() {
        if pid_of(chunk) != STEADY_PID {
            continue;
        }
        let Some(pcr) = pcr_of(chunk) else { continue };
        if seen == STEP_INDEX {
            shift = pcr_signed_distance(previous, pcr) - step_ms * TICKS_PER_MS;
            stepped = i;
        }
        if seen >= STEP_INDEX {
            let moved = (pcr as i64 - shift).rem_euclid(PCR_WRAP_27MHZ as i64);
            let packet: &mut [u8; TS_PACKET_SIZE] = chunk.try_into().expect("188");
            OwnedTsPacket::set_pcr(packet, Pcr::from_27mhz(moved as u64).expect("range"))
                .expect("pcr slot");
            if seen == STEP_INDEX && flag {
                packet[AF_FLAGS_OFFSET] |= AF_DISCONTINUITY;
            }
        }
        previous = pcr;
        seen += 1;
    }
    (bytes, stepped)
}

#[test]
fn a_backward_step_of_50_ms_without_the_indicator_is_reported() {
    let (bytes, at) = with_step(-50, false);
    assert_eq!(unflagged_breaks(&bytes), vec![(at, STEADY_PID)]);
}

#[test]
fn a_backward_step_of_50_ms_with_the_indicator_is_not_reported() {
    let (bytes, _) = with_step(-50, true);
    assert_eq!(unflagged_breaks(&bytes), Vec::new());
}

#[test]
fn a_forward_step_of_50_ms_is_not_reported() {
    let (bytes, _) = with_step(50, false);
    assert_eq!(unflagged_breaks(&bytes), Vec::new());
}

#[test]
fn a_forward_step_of_150_ms_is_reported() {
    let (bytes, at) = with_step(150, false);
    assert_eq!(unflagged_breaks(&bytes), vec![(at, STEADY_PID)]);
}
