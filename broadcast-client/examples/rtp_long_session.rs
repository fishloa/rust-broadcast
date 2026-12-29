//! Benchmark: one million RTP MP2T datagrams through [`Session`], released build.
//!
//! Prints per-run elapsed nanoseconds and the session's datagram stats. Used to compare a
//! branch against `origin/main`; not part of the public API.

mod support;

use broadcast_client::{Action, ConnId, Event, Session};
use broadcast_core::Serialize;
use broadcast_core::stage::Instant;
use rtp_packet::payload::mp2t;
use rtp_packet::{RtpPacket, Ssrc};
use url::Url;

const TS_PACKET: usize = 188;
const DATAGRAMS: u32 = 1_000_000;

fn now(us: u64) -> Instant {
    Instant::from_micros(us)
}

fn rtp_datagram(seq: u16, ssrc: u32, payload: &[u8]) -> Vec<u8> {
    let packet = RtpPacket {
        marker: false,
        payload_type: mp2t::PAYLOAD_TYPE,
        sequence_number: seq.into(),
        timestamp: u32::from(seq) * 90,
        ssrc: Ssrc::new(ssrc),
        csrc: Vec::new(),
        extension: None,
        padding: None,
        payload,
    };
    let mut buf = vec![0u8; packet.serialized_len()];
    packet.serialize_into(&mut buf).expect("serialize");
    buf
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let runs: usize = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(5);
    let mut session = Session::open(
        Url::parse("rtp://239.1.1.1:5000")?,
        support::config(),
        now(0),
    )?;
    let mut socket: Option<ConnId> = None;
    let mut clock = 0u64;
    let drain = |session: &mut Session, at: Instant, socket: &mut Option<ConnId>| {
        while let Some(action) = session.poll(at) {
            if let Action::UdpBind { conn, .. } = action {
                session.on_connected(conn);
                *socket = Some(conn);
            }
        }
    };
    drain(&mut session, now(clock), &mut socket);
    let conn = socket.ok_or("no socket")?;
    let body = [0u8; TS_PACKET];
    let mut times = Vec::new();
    for run in 0..runs {
        let starts = run as u32 * DATAGRAMS;
            let begin = std::time::Instant::now();
            for i in 0..DATAGRAMS {
            clock += 1_000;
            let seq = (starts as u16).wrapping_add(i as u16);
            let wire = rtp_datagram(seq, 0xA1A1_A1A1, &body);
            session.on_data(conn, &wire, now(clock));
            drain(&mut session, now(clock), &mut socket);
            while let Some(event) = session.next_event() {
                if let Event::Discontinuity = event {
                    // no discontinuity expected
                }
            }
        }
        let elapsed = begin.elapsed().as_nanos();
        times.push(elapsed);
        clock += 60_000_000;
        drain(&mut session, now(clock), &mut socket);
    }
    times.sort_unstable();
    let median = times[times.len() / 2];
    println!(
        "median_ns={median} stats={:?} payload_bytes={}",
        session.datagram_stats(),
        session.payload_bytes()
    );
    Ok(())
}
