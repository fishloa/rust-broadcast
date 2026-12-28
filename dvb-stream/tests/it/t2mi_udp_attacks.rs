//! T2-MI over a UDP socket on loopback: the attacks of #4955, area 1.
//!
//! The committed capture `t2mi/colombia-capital-t2mi.ts` is cut into 1316-byte datagrams of 7
//! TS packets each. Loss, repetition and swapping at 0.1 %, 1 % and 10 % keep almost every
//! T2-MI packet; the hostile streams (a declared-long packet, jumping `packet_count`, changing
//! stream ids, every packet CRC-broken, a PLP that never starts a baseband frame, every PLP id
//! cycled, random bytes) all leave the same `UdpT2miStream` recovering on the healthy tail
//! that follows.
//!
//! The regression tests count what arrives, never elapsed time. The full-size measurements of
//! the audit are in the `t2mi_udp_measure_*` tests, run by hand with `--ignored --nocapture`.

#![cfg(feature = "udp")]

use std::net::Ipv4Addr;
use std::pin::Pin;
use std::task::Poll;
use std::time::Duration;

use dvb_stream::UdpT2miStream;
use futures_core::Stream;
use mpeg_ts::pid::Pid;

const T2MI_PID: Pid = Pid::from_const(0x0040);
const TS_PACKET: usize = 188;
const DATAGRAM_PACKETS: usize = 7;
const HEALTHY_PACKETS_FROM: usize = 4000;
const DATAGRAM: usize = DATAGRAM_PACKETS * TS_PACKET;

fn fixture_packets() -> Vec<Vec<u8>> {
    let data = test_fixtures::read("t2mi/colombia-capital-t2mi.ts");
    data.chunks_exact(TS_PACKET).map(<[u8]>::to_vec).collect()
}

fn datagrams(packets: &[Vec<u8>]) -> Vec<Vec<u8>> {
    packets
        .chunks(DATAGRAM_PACKETS)
        .map(|c| c.concat())
        .collect()
}

fn lcg(state: &mut u64) -> u64 {
    *state = state
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    *state >> 33
}

#[derive(Debug, Clone, Copy)]
enum Damage {
    Lost,
    Repeated,
    Swapped,
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        lcg(&mut self.0)
    }

    fn permille(&mut self) -> u64 {
        self.next() % 1000
    }
}

/// One `UdpT2miStream` over a bound loopback socket, with the count of events seen.
struct Receiver {
    stream: UdpT2miStream,
    events: usize,
}

impl Receiver {
    fn new(socket: tokio::net::UdpSocket) -> Self {
        Self {
            stream: UdpT2miStream::from_socket(socket, T2MI_PID),
            events: 0,
        }
    }

    /// Drain everything the stream has to give until it is `Pending`, then stop. Bounded at
    /// `limit` events so a broken stream cannot spin forever.
    async fn drain_ready(&mut self, limit: usize) -> usize {
        let mut got = 0;
        while got < limit {
            let ready = std::future::poll_fn(|cx| {
                Poll::Ready(Pin::new(&mut self.stream).poll_next(cx).is_ready())
            })
            .await;
            if !ready {
                break;
            }
            got += 1;
            self.events += 1;
        }
        got
    }

    /// Drain for `budget`, then stop: a hang guard on a stream that has gone quiet.
    async fn drain_for(&mut self, budget: Duration) -> usize {
        let deadline = tokio::time::Instant::now() + budget;
        let mut got = 0;
        loop {
            let now = tokio::time::Instant::now();
            if now >= deadline {
                break;
            }
            let item = tokio::time::timeout(
                deadline - now,
                std::future::poll_fn(|cx| Pin::new(&mut self.stream).poll_next(cx)),
            )
            .await;
            match item {
                Ok(Some(_)) => {
                    got += 1;
                    self.events += 1;
                }
                Ok(None) | Err(_) => break,
            }
        }
        got
    }
}

async fn receiver_socket() -> (tokio::net::UdpSocket, std::net::SocketAddr) {
    let rx = tokio::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .expect("bind rx");
    let addr = rx.local_addr().expect("rx addr");
    (rx, addr)
}

async fn sender_socket() -> tokio::net::UdpSocket {
    tokio::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .expect("bind tx")
}

/// Send `dgrams` with the receiver reading between sends, so the kernel's small socket buffer
/// never drops for lack of a reader.
async fn send_and_read(
    tx: &tokio::net::UdpSocket,
    addr: std::net::SocketAddr,
    receiver: &mut Receiver,
    dgrams: &[Vec<u8>],
) {
    for d in dgrams {
        tx.send_to(d, addr).await.expect("send");
        receiver.drain_ready(DATAGRAM_PACKETS * 4).await;
    }
}

/// A damaged stream at `permille` per mille of datagrams, with `seed` picking which ones.
async fn damaged_events(damage: Damage, permille: u64, seed: u64) -> usize {
    let packets = fixture_packets();
    let dgrams = datagrams(&packets);
    let (rx, addr) = receiver_socket().await;
    let tx = sender_socket().await;
    let mut receiver = Receiver::new(rx);
    let mut rng = Rng(seed);
    let mut modified = Vec::new();
    for i in 0..dgrams.len() {
        if rng.permille() < permille {
            match damage {
                Damage::Lost => continue,
                Damage::Repeated => modified.push(dgrams[i].clone()),
                Damage::Swapped => {
                    let j = (i + 1) % dgrams.len();
                    modified.push(dgrams[j].clone());
                    modified.push(dgrams[i].clone());
                }
            }
        }
        modified.push(dgrams[i].clone());
    }
    tx.send_to(&modified[0], addr).await.expect("send first");
    send_and_read(&tx, addr, &mut receiver, &modified[1..]).await;
    receiver.drain_for(Duration::from_millis(200)).await;
    receiver.events
}

#[tokio::test]
async fn t2mi_udp_damage_recovers() {
    let baseline = damaged_events(Damage::Lost, 0, 1).await;
    assert!(
        baseline > 100,
        "the capture yields T2-MI events: {baseline}"
    );
    for (damage, permille) in [
        (Damage::Lost, 1),
        (Damage::Lost, 10),
        (Damage::Lost, 100),
        (Damage::Repeated, 1),
        (Damage::Repeated, 10),
        (Damage::Repeated, 100),
        (Damage::Swapped, 1),
        (Damage::Swapped, 10),
        (Damage::Swapped, 100),
    ] {
        let events = damaged_events(damage, permille, 7).await;
        eprintln!("damage {damage:?} at {permille} permille: events {events} of {baseline}");
        assert!(
            events * 2 > baseline,
            "{damage:?} at {permille} permille lost more than half the events: {events} of {baseline}"
        );
    }
}

fn wrap_ts(t2mi: &[u8], cc: &mut u8) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut at = 0;
    let mut first = true;
    while at < t2mi.len() {
        let mut pkt = vec![0xFFu8; 188];
        pkt[0] = 0x47;
        let pusi = if first { 0x40 } else { 0 };
        pkt[1] = pusi | ((T2MI_PID.value() >> 8) as u8 & 0x1F);
        pkt[2] = T2MI_PID.value() as u8;
        *cc = (*cc + 1) & 0x0F;
        pkt[3] = 0x10 | *cc;
        let start = if first {
            pkt[4] = 0;
            5
        } else {
            4
        };
        let take = (188 - start).min(t2mi.len() - at);
        pkt[start..start + take].copy_from_slice(&t2mi[at..at + take]);
        at += take;
        first = false;
        out.push(pkt);
    }
    out
}

fn make_t2mi(packet_type: u8, stream_id: u8, packet_count: u8, payload: &[u8]) -> Vec<u8> {
    let bits = u16::try_from(payload.len() * 8).expect("payload fits in u16 bits");
    let mut pkt = vec![
        packet_type,
        packet_count,
        stream_id & 0x07,
        0x00,
        (bits >> 8) as u8,
        bits as u8,
    ];
    pkt.extend_from_slice(payload);
    let crc = broadcast_common::crc32_mpeg2::compute(&pkt);
    pkt.extend_from_slice(&crc.to_be_bytes());
    pkt
}

fn bbframe_payload(plp: u8, frame: u8, start: bool, body: &[u8]) -> Vec<u8> {
    let mut p = vec![frame, plp, u8::from(start) << 7];
    p.extend_from_slice(body);
    p
}

fn into_datagrams(ts: &[Vec<u8>]) -> Vec<Vec<u8>> {
    ts.chunks(DATAGRAM_PACKETS)
        .map(|chunk| chunk.concat())
        .collect()
}

/// The hostile stream then the healthy tail. The hostile stream is a well-formed TS stream on
/// the T2-MI PID that is not playable media: the healthy tail must still come through after
/// it. Returns the healthy events and the hostile events (the CRC gate's own yield).
async fn hostile_then_healthy(hostile: &[Vec<u8>], healthy: &[Vec<u8>]) -> (usize, usize) {
    let (rx, addr) = receiver_socket().await;
    let tx = sender_socket().await;
    let mut receiver = Receiver::new(rx);
    for d in hostile {
        tx.send_to(d, addr).await.expect("send hostile");
        receiver.drain_ready(DATAGRAM_PACKETS * 4).await;
    }
    let hostile_events = receiver.events;
    receiver.drain_for(Duration::from_millis(50)).await;
    let before = receiver.events;
    for d in healthy {
        tx.send_to(d, addr).await.expect("send healthy");
        receiver.drain_ready(DATAGRAM_PACKETS * 4).await;
    }
    receiver.drain_for(Duration::from_millis(200)).await;
    (receiver.events - before, hostile_events)
}

#[tokio::test]
async fn t2mi_udp_hostile_streams_are_survived() {
    let packets = fixture_packets();
    let tail = datagrams(&packets[HEALTHY_PACKETS_FROM..]);
    let mut cc = 0u8;

    // A packet whose header claims the 16-bit maximum: 0xFFFF payload bits = 8202 bytes, more
    // than any T2-MI packet can be (the header gives at most 65535 bits). The bytes sent stop
    // short of it, so the stream is waiting for the rest when the healthy tail starts. The
    // next PUSI in the tail closes it (ETSI TS 102 773 §6.1.1).
    let mut big = vec![0x20u8, 0x00, 0x00, 0x00, 0xFF, 0xFF];
    big.extend(std::iter::repeat_n(0xAAu8, 50));
    let crc = broadcast_common::crc32_mpeg2::compute(&big);
    big.extend_from_slice(&crc.to_be_bytes());
    let hostile = into_datagrams(&wrap_ts(&big, &mut cc));
    let (healthy, _) = hostile_then_healthy(&hostile, &tail).await;
    assert!(
        healthy > 50,
        "healthy tail after a declared-long packet: {healthy}"
    );

    // packet_count jumps 0, 255, 0, 255 ...
    let mut ts = Vec::new();
    for i in 0..200u32 {
        let count = if i % 2 == 0 { 0 } else { 255 };
        let pl = bbframe_payload((i % 16) as u8, i as u8, i % 2 == 0, &[0xAA; 10]);
        ts.extend(wrap_ts(&make_t2mi(0x00, 0, count, &pl), &mut cc));
    }
    let (healthy, _) = hostile_then_healthy(&into_datagrams(&ts), &tail).await;
    assert!(
        healthy > 50,
        "healthy tail after jumping packet_count: {healthy}"
    );

    // stream id changes every packet
    let mut ts = Vec::new();
    for i in 0..500u32 {
        let pl = bbframe_payload(1, i as u8, true, &[0xBB; 10]);
        ts.extend(wrap_ts(
            &make_t2mi(0x00, (i % 8) as u8, i as u8, &pl),
            &mut cc,
        ));
    }
    let (healthy, _) = hostile_then_healthy(&into_datagrams(&ts), &tail).await;
    assert!(
        healthy > 50,
        "healthy tail after changing stream ids: {healthy}"
    );

    // every packet CRC-broken
    let mut ts = Vec::new();
    for i in 0..3000u32 {
        let pl = bbframe_payload((i % 256) as u8, i as u8, true, &[0xCC; 10]);
        let mut t = make_t2mi(0x00, 0, i as u8, &pl);
        let n = t.len();
        t[n - 1] ^= 0xFF;
        ts.extend(wrap_ts(&t, &mut cc));
    }
    let (healthy, hostile) = hostile_then_healthy(&into_datagrams(&ts), &tail).await;
    assert_eq!(hostile, 0, "no CRC-broken packet is ever yielded");
    assert!(
        healthy > 50,
        "healthy tail after CRC-broken packets: {healthy}"
    );

    // a PLP that never starts a baseband frame
    let mut ts = Vec::new();
    for i in 0..2000u32 {
        let pl = bbframe_payload(7, i as u8, false, &[0xDD; 20]);
        ts.extend(wrap_ts(&make_t2mi(0x00, 0, i as u8, &pl), &mut cc));
    }
    let (healthy, _) = hostile_then_healthy(&into_datagrams(&ts), &tail).await;
    assert!(
        healthy > 50,
        "healthy tail after a never-started PLP: {healthy}"
    );

    // every PLP id cycled
    let mut ts = Vec::new();
    for i in 0..1000u32 {
        let pl = bbframe_payload((i % 256) as u8, i as u8, true, &[]);
        ts.extend(wrap_ts(&make_t2mi(0x00, 0, i as u8, &pl), &mut cc));
    }
    let (healthy, _) = hostile_then_healthy(&into_datagrams(&ts), &tail).await;
    assert!(healthy > 50, "healthy tail after every PLP id: {healthy}");

    // random bytes on the T2-MI PID
    let mut rng = Rng(0x5EED);
    let mut random = Vec::new();
    for _ in 0..500 {
        let mut d = vec![0u8; DATAGRAM];
        for chunk in d.chunks_mut(8) {
            let v = rng.next().to_le_bytes();
            chunk.copy_from_slice(&v[..chunk.len()]);
        }
        random.push(d);
    }
    let (healthy, hostile) = hostile_then_healthy(&random, &tail).await;
    assert_eq!(hostile, 0, "random bytes are never a T2-MI packet");
    assert!(healthy > 50, "healthy tail after random bytes: {healthy}");
}

fn proc_status_kb(field: &str) -> u64 {
    let Ok(text) = std::fs::read_to_string("/proc/self/status") else {
        return 0;
    };
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix(field) {
            return rest
                .trim_start_matches(':')
                .split_whitespace()
                .next()
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
        }
    }
    0
}

/// The audit's full-size measurement: 60 000 random datagrams at the loopback rate, with the
/// healthy tail after them. Not run in the suite.
#[tokio::test]
#[ignore = "measurement: 60 000 random datagrams"]
async fn t2mi_udp_measure_random_bytes() {
    let packets = fixture_packets();
    let tail = datagrams(&packets[HEALTHY_PACKETS_FROM..]);
    let mut rng = Rng(0x5EED);
    let mut random = Vec::new();
    for _ in 0..60_000 {
        let mut d = vec![0u8; DATAGRAM];
        for chunk in d.chunks_mut(8) {
            let v = rng.next().to_le_bytes();
            chunk.copy_from_slice(&v[..chunk.len()]);
        }
        random.push(d);
    }
    let rss0 = proc_status_kb("VmRSS");
    let (healthy, hostile) = hostile_then_healthy(&random, &tail).await;
    let rss1 = proc_status_kb("VmRSS");
    eprintln!(
        "T2MI 60000 random datagrams: healthy_events={healthy} hostile_events={hostile} rss {rss0}->{rss1} kB"
    );
    assert_eq!(hostile, 0);
    assert!(healthy > 50);
}
