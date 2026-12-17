//! Boundedness of the MP2T RTP transmission-time clock: no row waits for a
//! future PCR and nothing is queued behind it.
//!
//! One PCR, then 50 000 PCR-less TS packets: every `push` returns its row at
//! once, and the live heap stays small under a tight `ThreadCapped` budget
//! (queueing the rows would take megabytes and abort the run).

use test_alloc::ThreadCapped;
use transmux::rtp::Mp2tTransmissionClock;

#[global_allocator]
static ALLOC: ThreadCapped<BUDGET> = ThreadCapped::new();

/// Live-byte budget for this thread: enough for the pushed packet chunks and
/// the rows returned to the caller, far below the ~10 MB 50 000 queued rows
/// would hold.
const BUDGET: usize = 256 << 10;

const TS_PACKET_SIZE: usize = 188;
const MAX_PAYLOAD: usize = 7 * TS_PACKET_SIZE;
const PCRLESS_PACKETS: usize = 50_000;
const PROGRAMME: u16 = 0x0100;
/// TR 101 290's 100 ms PCR step bound.
const MAX_STEP: std::time::Duration = std::time::Duration::from_millis(100);
/// One hour on the 27 MHz clock.
const ONE_HOUR: u64 = 3_600 * 27_000_000;

fn pcr_packet(pcr_27mhz: u64) -> [u8; TS_PACKET_SIZE] {
    pcr_packet_on(PROGRAMME, pcr_27mhz, false)
}

fn pcr_packet_on(pid: u16, pcr_27mhz: u64, discontinuity: bool) -> [u8; TS_PACKET_SIZE] {
    let mut pkt = [0xFFu8; TS_PACKET_SIZE];
    pkt[0] = 0x47;
    pkt[1] = u8::try_from(pid >> 8).expect("high byte");
    pkt[2] = u8::try_from(pid & 0xFF).expect("low byte");
    pkt[3] = 0x20;
    pkt[4] = 183;
    pkt[5] = if discontinuity { 0x90 } else { 0x10 };
    let pcr = mpeg_ts::ts::Pcr::from_27mhz(pcr_27mhz).expect("a valid PCR");
    pkt[6..12].copy_from_slice(&pcr.to_field_bytes());
    pkt
}

fn plain_packet() -> [u8; TS_PACKET_SIZE] {
    let mut pkt = [0xFFu8; TS_PACKET_SIZE];
    pkt[0] = 0x47;
    pkt[1] = u8::try_from(PROGRAMME >> 8).expect("high byte");
    pkt[2] = u8::try_from(PROGRAMME & 0xFF).expect("low byte");
    pkt[3] = 0x10;
    pkt
}

fn ignore(_: mpeg_ts::pcr::PcrEvent) {}

/// The RTP stamps of `packets` pushed one row (seven TS packets) at a time.
fn stamps_by_row(clock: &mut Mp2tTransmissionClock, packets: &[[u8; TS_PACKET_SIZE]]) -> Vec<u32> {
    let mut stamps = Vec::new();
    for row in packets.chunks(7) {
        let bytes: Vec<u8> = row.iter().flatten().copied().collect();
        let rows = clock.push(&bytes, ignore);
        assert_eq!(rows.len(), 1, "one row per seven packets");
        stamps.push(rows[0].timestamp);
    }
    stamps
}

#[test]
fn a_late_pcr_holds_the_stamp_until_the_timeline_catches_up() {
    const TICKS_PER_PACKET: u64 = 100 * 300;
    let pcr_pid = mpeg_ts::pid::Pid::try_new(PROGRAMME).expect("a valid PID");
    let mut clock = Mp2tTransmissionClock::new(0, pcr_pid, MAX_STEP);
    let mut packets = vec![plain_packet(); 7 * 64];
    packets[0] = pcr_packet(0);
    packets[7] = pcr_packet(7 * TICKS_PER_PACKET);
    packets[28] = pcr_packet(8 * TICKS_PER_PACKET);
    let stamps = stamps_by_row(&mut clock, &packets);
    assert!(
        stamps.windows(2).all(|pair| pair[1] >= pair[0]),
        "stamps never step back: {stamps:?}"
    );
    assert!(stamps[3] > stamps[2], "extrapolated at the measured rate");
    assert_eq!(stamps[4], stamps[3], "the late PCR holds the stamp");
    assert!(
        stamps.last().expect("rows") > &stamps[3],
        "the stamp advances again once the timeline catches up: {stamps:?}"
    );
}

/// Whether `stamps` never step back, never jump more than `max_step`, and
/// never hold for more than one row.
fn assert_continuous(stamps: &[u32], max_step: u32) {
    let deltas: Vec<u32> = stamps.windows(2).map(|p| p[1].wrapping_sub(p[0])).collect();
    assert!(deltas.iter().all(|&d| d <= max_step), "no jump: {deltas:?}");
    assert!(
        deltas.windows(2).all(|p| p[0] > 0 || p[1] > 0),
        "no hold longer than one row: {deltas:?}"
    );
}

#[test]
fn an_unflagged_one_hour_pcr_jump_gives_no_rtp_jump_and_no_long_hold() {
    const TICKS_PER_PACKET: u64 = 100 * 300;
    const ROW_90K: u32 = 7 * 100;
    let pcr_pid = mpeg_ts::pid::Pid::try_new(PROGRAMME).expect("a valid PID");
    let mut clock = Mp2tTransmissionClock::new(0, pcr_pid, MAX_STEP);
    let mut packets = vec![plain_packet(); 7 * 40];
    for index in (0..packets.len()).step_by(14) {
        let jump = if index >= 140 { ONE_HOUR } else { 0 };
        packets[index] = pcr_packet(index as u64 * TICKS_PER_PACKET + jump);
    }
    let mut events = Vec::new();
    let mut stamps = Vec::new();
    for row in packets.chunks(7) {
        let bytes: Vec<u8> = row.iter().flatten().copied().collect();
        let rows = clock.push(&bytes, |event| events.push(event));
        stamps.push(rows[0].timestamp);
    }
    assert_eq!(
        events,
        [mpeg_ts::pcr::PcrEvent::Jump {
            packet: 140 * TS_PACKET_SIZE as u64
        }]
    );
    let measured = &stamps[2..];
    assert_continuous(measured, ROW_90K);
    assert_eq!(
        measured.last().expect("rows") - measured[0],
        ROW_90K * (measured.len() as u32 - 1),
        "one row's worth per row across the jump"
    );
}

#[test]
fn the_first_pcr_row_and_the_rows_before_it_stamp_the_initial_offset() {
    const OFFSET: u32 = 0x1234_5678;
    const TICKS_PER_PACKET: u64 = 100 * 300;
    const ROW_90K: u32 = 7 * 100;
    const TEN_HOURS: u64 = 10 * ONE_HOUR;
    let pcr_pid = mpeg_ts::pid::Pid::try_new(PROGRAMME).expect("a valid PID");
    let mut clock = Mp2tTransmissionClock::new(OFFSET, pcr_pid, MAX_STEP);
    let mut packets = vec![plain_packet(); 7 * 12];
    for index in (7..packets.len()).step_by(7) {
        packets[index] = pcr_packet(TEN_HOURS + (index as u64 - 7) * TICKS_PER_PACKET);
    }
    let stamps = stamps_by_row(&mut clock, &packets);
    assert_eq!(stamps[0], OFFSET, "the row before the first PCR");
    assert_eq!(stamps[1], OFFSET, "the first PCR's row");
    for (row, pair) in stamps[2..].windows(2).enumerate() {
        assert_eq!(
            pair[1].wrapping_sub(pair[0]),
            ROW_90K,
            "row {} advances by one row's time",
            row + 3
        );
    }
    assert!(
        stamps[2].wrapping_sub(OFFSET) <= ROW_90K,
        "the clock counts from the first PCR, not from PCR zero: {}",
        stamps[2]
    );
}

#[test]
fn a_discontinuity_at_the_second_pcr_holds_until_the_third_then_is_exact() {
    const OFFSET: u32 = 0x0F00_0000;
    const TICKS_PER_20_PACKETS: u64 = 162_432;
    const PCR_EVERY: usize = 20;
    const NEW_BASE: u64 = 7 * ONE_HOUR;
    let pcr_pid = mpeg_ts::pid::Pid::try_new(PROGRAMME).expect("a valid PID");
    let mut clock = Mp2tTransmissionClock::new(OFFSET, pcr_pid, MAX_STEP);
    let mut packets = vec![plain_packet(); 7 * 30];
    packets[0] = pcr_packet(0);
    for k in 1..packets.len().div_ceil(PCR_EVERY) {
        let pcr = NEW_BASE + (k as u64 - 1) * TICKS_PER_20_PACKETS;
        packets[k * PCR_EVERY] = pcr_packet_on(PROGRAMME, pcr, k == 1);
    }
    let stamps = stamps_by_row(&mut clock, &packets);
    let anchor = |index: usize| (index * TS_PACKET_SIZE + 10) as u64;
    for (row, &stamp) in stamps.iter().enumerate() {
        let start = (row * 7 * TS_PACKET_SIZE) as u64;
        let before_third_pcr = row * 7 + 7 <= 2 * PCR_EVERY;
        let expected = if before_third_pcr {
            OFFSET
        } else {
            let since = (start - anchor(PCR_EVERY)) * TICKS_PER_20_PACKETS
                / (PCR_EVERY * TS_PACKET_SIZE) as u64;
            OFFSET + u32::try_from(since / 300).expect("small")
        };
        assert_eq!(stamp, expected, "row {row}");
    }
    assert!(
        stamps.windows(2).all(|pair| pair[1] >= pair[0]),
        "{stamps:?}"
    );
    let largest = stamps.windows(2).map(|pair| pair[1] - pair[0]).max();
    assert!(
        largest <= Some(u32::try_from(TICKS_PER_20_PACKETS / 300).expect("small")),
        "largest step {largest:?} within one PCR interval"
    );
}

#[test]
fn a_push_split_at_100_bytes_gives_the_same_stamps_as_a_whole_push() {
    const TICKS_PER_PACKET: u64 = 100 * 300;
    let pcr_pid = mpeg_ts::pid::Pid::try_new(PROGRAMME).expect("a valid PID");
    let mut packets = vec![plain_packet(); 7 * 10];
    for index in (3..packets.len()).step_by(10) {
        packets[index] = pcr_packet(index as u64 * TICKS_PER_PACKET);
    }
    let bytes: Vec<u8> = packets.iter().flatten().copied().collect();
    let mut whole = Mp2tTransmissionClock::new(7, pcr_pid, MAX_STEP);
    let expected = whole.push(&bytes, ignore);
    let mut split = Mp2tTransmissionClock::new(7, pcr_pid, MAX_STEP);
    let mut rows = split.push(&bytes[..100], ignore);
    assert!(rows.is_empty(), "no whole TS packet yet");
    rows.extend(split.push(&bytes[100..], ignore));
    assert_eq!(rows, expected);
}

#[test]
fn one_pcr_then_fifty_thousand_pcrless_packets_emit_every_row_at_once() {
    const OFFSET: u32 = 0x1234_5678;
    let pcr_pid = mpeg_ts::pid::Pid::try_new(PROGRAMME).expect("a valid PID");
    let mut clock = Mp2tTransmissionClock::new(OFFSET, pcr_pid, MAX_STEP);

    // The lone PCR: its own packet's row comes back at once, at the offset.
    let first = clock.push(&pcr_packet(0), ignore);
    assert_eq!(
        first.len(),
        1,
        "the PCR packet's row is emitted immediately"
    );
    assert_eq!(first[0].timestamp, OFFSET);

    let plain = plain_packet();
    let mut chunk = [0u8; MAX_PAYLOAD];
    let mut emitted = 0usize;
    let mut stamps = Vec::new();
    for start in (0..PCRLESS_PACKETS).step_by(7) {
        let packets = (PCRLESS_PACKETS - start).min(7);
        chunk[..packets * TS_PACKET_SIZE].fill(0);
        for packet in chunk[..packets * TS_PACKET_SIZE].chunks_exact_mut(TS_PACKET_SIZE) {
            packet.copy_from_slice(&plain);
        }
        let rows = clock.push(&chunk[..packets * TS_PACKET_SIZE], ignore);
        assert_eq!(rows.len(), 1, "row {start} is emitted at once, not held");
        stamps.push(rows[0].timestamp);
        emitted += rows.len();
    }
    assert_eq!(emitted, PCRLESS_PACKETS.div_ceil(7));
    assert!(
        stamps.iter().all(|&stamp| stamp == OFFSET),
        "one PCR: its time"
    );
    assert!(
        ThreadCapped::<BUDGET>::peak() < BUDGET,
        "peak live bytes {} must stay under the {BUDGET}-byte budget",
        ThreadCapped::<BUDGET>::peak()
    );
}
