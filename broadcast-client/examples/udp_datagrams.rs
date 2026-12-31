//! Play MPEG-TS from UDP multicast through a [`Session`], with the host's
//! socket replaced by datagrams cut from a committed capture.
//!
//! For a `udp://` URL the session asks the host to bind with
//! [`Action::UdpBind`] (the address and the socket options, including the
//! multicast join). The host reports the bound socket with
//! [`Session::on_connected`] and then hands every received datagram to
//! [`Session::on_data`], one call per datagram, on its own monotonic clock.

mod support;

use broadcast_client::{Action, ConnId, Event, Session};
use broadcast_core::stage::Instant;
use url::Url;

const TS_PACKET: usize = 188;
const PACKETS_PER_DATAGRAM: usize = 7;
const DATAGRAM_INTERVAL_US: u64 = 1_000;
const FLUSH_AFTER_US: u64 = 1_000_000;

fn now(us: u64) -> Instant {
    Instant::from_micros(us)
}

fn drain(session: &mut Session, at: Instant, socket: &mut Option<ConnId>) {
    while let Some(action) = session.poll(at) {
        if let Action::UdpBind {
            conn,
            addr,
            options,
        } = action
        {
            println!("bind {addr} with {options:?}");
            session.on_connected(conn, at);
            *socket = Some(conn);
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let capture = test_fixtures::read("ts/h264-aac.ts");
    let mut session = Session::open(
        Url::parse("udp://239.1.1.1:5000")?,
        support::config(),
        now(0),
    )?;

    let mut socket = None;
    let mut clock = 0;
    drain(&mut session, now(clock), &mut socket);
    let conn = socket.ok_or("the session did not ask for a socket")?;

    for datagram in capture.chunks(TS_PACKET * PACKETS_PER_DATAGRAM) {
        clock += DATAGRAM_INTERVAL_US;
        session.on_data(conn, datagram, now(clock));
        drain(&mut session, now(clock), &mut socket);
    }
    clock += FLUSH_AFTER_US;
    drain(&mut session, now(clock), &mut socket);

    let mut tracks = 0;
    let mut samples = 0;
    while let Some(event) = session.next_event() {
        match event {
            Event::Tracks(set) => tracks = set.len(),
            Event::Sample { .. } => samples += 1,
            _ => {}
        }
    }
    let stats = session.datagram_stats();
    println!("{tracks} tracks, {samples} samples, datagram stats {stats:?}");
    if tracks == 0 || samples == 0 {
        return Err("expected tracks and samples from the datagrams".into());
    }
    Ok(())
}
