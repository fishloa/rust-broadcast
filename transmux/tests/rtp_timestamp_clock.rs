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

fn pcr_packet(pcr_27mhz: u64) -> [u8; TS_PACKET_SIZE] {
    let mut pkt = [0xFFu8; TS_PACKET_SIZE];
    pkt[0] = 0x47;
    pkt[1] = u8::try_from(PROGRAMME >> 8).expect("high byte");
    pkt[2] = u8::try_from(PROGRAMME & 0xFF).expect("low byte");
    pkt[3] = 0x20;
    pkt[4] = 183;
    pkt[5] = 0x10;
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

#[test]
fn one_pcr_then_fifty_thousand_pcrless_packets_emit_every_row_at_once() {
    const OFFSET: u32 = 0x1234_5678;
    let pcr_pid = mpeg_ts::pid::Pid::try_new(PROGRAMME).expect("a valid PID");
    let mut clock = Mp2tTransmissionClock::new(OFFSET, pcr_pid);

    // The lone PCR: its own packet's row comes back at once, at the offset.
    let first = clock.push(&pcr_packet(0));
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
        let rows = clock.push(&chunk[..packets * TS_PACKET_SIZE]);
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
