//! Main Profile interop with librist's own tools, both ways, over loopback:
//! our tunnel client sends a stream that `ristreceiver -p 1` plays out, and
//! `ristsender -p 1` sends a stream our tunnel server receives; each in the
//! clear and with PSK AES-128. The transport stream is the plain capture's
//! (`private/fixtures/rist/main-profile/main-plain.dgrams`), and what comes out must
//! be that stream, packet for packet.
//!
//! Skips loudly when the tools are not on `PATH`; `RIST_REQUIRE_LIBRIST=1`
//! makes the skip a failure. Every librist process is killed on drop.

use std::net::UdpSocket;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant as StdInstant};

use broadcast_core::stage::Instant;
use broadcast_core::{Parse, Profile, Serialize};
use rist_runtime::tunnel::endpoint::{Role, Tunnel, TunnelConfig, TunnelEvent, TunnelTimings};
use rist_runtime::tunnel::{GrePacket, MacAddress, TunnelPayload};
use rist_runtime::{ReportPart, RistReceiverCompound, RistSenderCompound};
use rtp_packet::rtcp::{ReceiverReport, SenderReport};
use rtp_packet::{RtpPacket, SeqNo, Ssrc};
use test_fixtures::process::{KillOnDrop, free_udp_port, tool};

const PT_MP2T: u8 = 33;
const RTP_PORT: u16 = 1968;
const RTCP_PORT: u16 = 1969;
const LOCAL_RTP_PORT: u16 = 32769;
const LOCAL_RTCP_PORT: u16 = 32768;
const SSRC: u32 = 0x5253_0000;
const PACKETS: usize = 300;
const MAX_DATAGRAM: usize = 2048;
const STEP: Duration = Duration::from_millis(2);
const RTCP_EVERY: Duration = Duration::from_millis(100);
const HANG_GUARD: Duration = Duration::from_secs(20);
#[cfg(feature = "psk")]
const PASSPHRASE: &str = "interop-passphrase";

fn librist_present() -> bool {
    let present = ["ristsender", "ristreceiver"]
        .iter()
        .all(|t| test_fixtures::process::tool_path(t).is_some());
    if !present {
        assert!(
            std::env::var_os("RIST_REQUIRE_LIBRIST").is_none(),
            "RIST_REQUIRE_LIBRIST is set but librist's tools are not on PATH"
        );
        eprintln!("SKIP librist_main_interop: ristsender/ristreceiver not on PATH");
    }
    present
}

/// The plain capture's transport-stream payloads, in RTP order.
fn stream() -> Option<Vec<Vec<u8>>> {
    let mut packets: Vec<(u16, Vec<u8>)> = Vec::new();
    for d in crate::main_profile_captures::capture("main-plain")? {
        if !d.from_sender {
            continue;
        }
        let packet = GrePacket::parse(&d.bytes).unwrap();
        let payload = TunnelPayload::parse_for(packet.header.protocol_type, packet.body).unwrap();
        if let Some(udp) = payload.reduced_overhead()
            && let Ok(rtp) = RtpPacket::parse(udp.payload)
            && rtp.payload_type == PT_MP2T
        {
            packets.push((rtp.sequence_number.get(), rtp.payload.to_vec()));
        }
    }
    packets.sort_by_key(|(s, _)| *s);
    Some(packets.into_iter().take(PACKETS).map(|(_, p)| p).collect())
}

fn spawn(name: &str, args: &[String]) -> KillOnDrop {
    KillOnDrop(
        Command::new(tool(name))
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap_or_else(|e| panic!("spawn {name}: {e}")),
    )
}

fn psk_args(psk: bool) -> Vec<String> {
    if psk {
        #[cfg(feature = "psk")]
        return vec!["-s".into(), PASSPHRASE.into(), "-e".into(), "128".into()];
    }
    Vec::new()
}

fn tunnel(role: Role, psk: bool) -> Tunnel {
    let config = TunnelConfig::new(
        role,
        MacAddress::new([0x02, 0, 0, 0, 0, 0x2A]),
        TunnelTimings::for_profile(Profile::Server),
    );
    if psk {
        #[cfg(feature = "psk")]
        {
            use rist_runtime::tunnel::PskKeyLength;
            use rist_runtime::tunnel::endpoint::{PskConfig, PskLimits};
            use rist_runtime::tunnel::psk::Passphrase;
            let psk = PskConfig::new(
                Passphrase::new(PASSPHRASE.as_bytes()),
                PskKeyLength::Aes128,
                PskLimits::for_profile(Profile::Server),
            );
            return Tunnel::with_psk(config, psk, Box::new(crate::support_nonces::OsRandom))
                .unwrap();
        }
    }
    Tunnel::new(config).unwrap()
}

struct Driver {
    socket: UdpSocket,
    tunnel: Tunnel,
    base: StdInstant,
}

impl Driver {
    fn now(&self) -> Instant {
        Instant::after_epoch(self.base.elapsed())
    }

    fn pump(&mut self, events: &mut Vec<TunnelEvent>) {
        let mut buf = [0u8; MAX_DATAGRAM];
        while let Ok(n) = self.socket.recv(&mut buf) {
            let now = self.now();
            self.tunnel.on_datagram(&buf[..n], now).unwrap();
        }
        let now = self.now();
        if self.tunnel.next_deadline().is_some_and(|d| d <= now) {
            self.tunnel.on_deadline(now).unwrap();
        }
        while let Some(out) = self.tunnel.poll() {
            let _ = self.socket.send(&out);
        }
        events.extend(std::iter::from_fn(|| self.tunnel.next_event()));
    }
}

fn rtp(seq: usize, payload: &[u8]) -> Vec<u8> {
    RtpPacket {
        marker: false,
        payload_type: PT_MP2T,
        sequence_number: SeqNo::new(seq as u16),
        timestamp: (seq as u32) * 3600,
        ssrc: Ssrc::new(SSRC),
        csrc: vec![],
        extension: None,
        padding: None,
        payload,
    }
    .try_to_bytes()
    .unwrap()
}

fn sender_report() -> Vec<u8> {
    RistSenderCompound::new(
        ReportPart::Sr(SenderReport::new(Ssrc::new(SSRC), 0, 0, 0, 0, 0, vec![])),
        "rust-broadcast",
    )
    .try_to_bytes()
    .unwrap()
}

fn receiver_report() -> Vec<u8> {
    RistReceiverCompound::new(
        ReportPart::Rr(ReceiverReport::new(Ssrc::new(SSRC | 1), vec![])),
        "rust-broadcast",
    )
    .try_to_bytes()
    .unwrap()
}

fn ours_to_ristreceiver(psk: bool) {
    if !librist_present() {
        return;
    }
    let Some(ts) = stream() else {
        eprintln!("SKIP librist_main_interop: the Main Profile capture is not checked out");
        return;
    };
    let tunnel_port = free_udp_port();
    let out = UdpSocket::bind("127.0.0.1:0").unwrap();
    out.set_read_timeout(Some(STEP)).unwrap();
    let mut args = vec![
        "-p".into(),
        "1".into(),
        "-i".into(),
        format!("rist://@127.0.0.1:{tunnel_port}"),
        "-o".into(),
        format!("udp://127.0.0.1:{}", out.local_addr().unwrap().port()),
    ];
    args.extend(psk_args(psk));
    let _receiver = spawn("ristreceiver", &args);

    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket.connect(("127.0.0.1", tunnel_port)).unwrap();
    socket.set_nonblocking(true).unwrap();
    let mut d = Driver {
        socket,
        tunnel: tunnel(Role::Client, psk),
        base: StdInstant::now(),
    };
    let start = d.now();
    d.tunnel.start(start).unwrap();
    let mut events = Vec::new();
    let mut received: Vec<u8> = Vec::new();
    let mut next = 0usize;
    let mut last_rtcp = StdInstant::now() - RTCP_EVERY;
    let expected: Vec<u8> = ts.concat();
    let begun = StdInstant::now();
    while received.len() < expected.len() && begun.elapsed() < HANG_GUARD {
        d.pump(&mut events);
        let up = events.contains(&TunnelEvent::Up);
        if up && last_rtcp.elapsed() >= RTCP_EVERY {
            d.tunnel
                .send_datagram(LOCAL_RTCP_PORT, RTCP_PORT, &sender_report())
                .unwrap();
            last_rtcp = StdInstant::now();
        }
        if up && next < ts.len() {
            d.tunnel
                .send_datagram(LOCAL_RTP_PORT, RTP_PORT, &rtp(next, &ts[next]))
                .unwrap();
            next += 1;
        }
        let mut buf = [0u8; MAX_DATAGRAM];
        if let Ok(n) = out.recv(&mut buf) {
            received.extend_from_slice(&buf[..n]);
        }
    }
    assert!(
        events
            .iter()
            .any(|e| matches!(e, TunnelEvent::KeepAlive { .. })),
        "ristreceiver never sent a keep-alive we could read: {events:?}"
    );
    assert_eq!(
        received.len(),
        expected.len(),
        "ristreceiver played out {} of {} bytes",
        received.len(),
        expected.len()
    );
    assert_eq!(received, expected, "ristreceiver's output is our stream");
}

fn ristsender_to_ours(psk: bool) {
    if !librist_present() {
        return;
    }
    let Some(ts) = stream() else {
        eprintln!("SKIP librist_main_interop: the Main Profile capture is not checked out");
        return;
    };
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    let tunnel_port = socket.local_addr().unwrap().port();
    socket.set_nonblocking(true).unwrap();
    let input_port = free_udp_port();
    let mut args = vec![
        "-p".into(),
        "1".into(),
        "-i".into(),
        format!("udp://@127.0.0.1:{input_port}"),
        "-o".into(),
        format!("rist://127.0.0.1:{tunnel_port}"),
    ];
    args.extend(psk_args(psk));
    let _sender = spawn("ristsender", &args);

    let mut buf = [0u8; MAX_DATAGRAM];
    let waiting = StdInstant::now();
    let peer = loop {
        if let Ok((_, from)) = socket.peek_from(&mut buf) {
            break from;
        }
        assert!(waiting.elapsed() < HANG_GUARD, "ristsender never connected");
        std::thread::sleep(STEP);
    };
    socket.connect(peer).unwrap();
    let mut d = Driver {
        socket,
        tunnel: tunnel(Role::Server, psk),
        base: StdInstant::now(),
    };
    let feed = UdpSocket::bind("127.0.0.1:0").unwrap();
    let mut events = Vec::new();
    let mut media: Vec<(u16, Vec<u8>)> = Vec::new();
    let mut next = 0usize;
    let mut last_rtcp = StdInstant::now() - RTCP_EVERY;
    let begun = StdInstant::now();
    while media.len() < ts.len() && begun.elapsed() < HANG_GUARD {
        d.pump(&mut events);
        for e in events.drain(..) {
            if let TunnelEvent::Datagram { payload, .. } = e
                && let Ok(rtp) = RtpPacket::parse(&payload)
                && rtp.payload_type == PT_MP2T
                && media.iter().all(|(s, _)| *s != rtp.sequence_number.get())
            {
                media.push((rtp.sequence_number.get(), rtp.payload.to_vec()));
            }
        }
        if d.tunnel.state() == rist_runtime::tunnel::endpoint::TunnelState::Up
            && last_rtcp.elapsed() >= RTCP_EVERY
        {
            d.tunnel
                .send_datagram(RTCP_PORT, LOCAL_RTCP_PORT, &receiver_report())
                .unwrap();
            last_rtcp = StdInstant::now();
        }
        if next < ts.len() && begun.elapsed() > Duration::from_millis(500) {
            feed.send_to(&ts[next], ("127.0.0.1", input_port)).unwrap();
            next += 1;
        }
        std::thread::sleep(STEP);
    }
    media.sort_by_key(|(s, _)| *s);
    let got: Vec<u8> = media.into_iter().flat_map(|(_, p)| p).collect();
    assert_eq!(
        got.len(),
        ts.concat().len(),
        "we received {} bytes",
        got.len()
    );
    assert_eq!(got, ts.concat(), "what we received is what ristsender read");
}

#[test]
fn our_client_streams_to_ristreceiver() {
    ours_to_ristreceiver(false);
}

#[test]
fn ristsender_streams_to_our_server() {
    ristsender_to_ours(false);
}

#[cfg(feature = "psk")]
#[test]
fn our_client_streams_to_ristreceiver_with_psk() {
    ours_to_ristreceiver(true);
}

#[cfg(feature = "psk")]
#[test]
fn ristsender_streams_to_our_server_with_psk() {
    ristsender_to_ours(true);
}
