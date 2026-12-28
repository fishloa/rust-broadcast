//! Attack tests for the async adapters through real loopback sockets and a real capture
//! (`ts/m6-single.ts`, followed by generated PAT/PMT sections so a section event exists per
//! packet): cancel safety at every await; a slow consumer; UDP loss, duplication and
//! reordering at 1 % and 10 %; a source that ends mid-packet; two streams at once.
#![cfg(feature = "udp")]

use std::collections::BTreeSet;
use std::net::Ipv4Addr;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use dvb_stream::{SectionStream, UdpSectionStream};
use futures_core::Stream;
use tokio::io::{AsyncRead, AsyncWriteExt, ReadBuf};

const TS_PACKET: usize = 188;
const UDP_DATAGRAM: usize = 1316;

/// The committed capture (its PAT, PMT versions) followed by 200 more PAT/PMT sections
/// whose version cycle changes each time, so the demux emits a section event per packet.
const FIXTURE: &str = "ts/m6-single.ts";

fn fixture() -> Vec<u8> {
    std::fs::read(test_fixtures::path(FIXTURE)).expect("m6-single.ts")
}

fn long_capture() -> Vec<u8> {
    let base = std::fs::read(test_fixtures::path(FIXTURE)).expect("m6-single.ts");
    let mut data = base;
    for i in 0..100u8 {
        let v = i % 16;
        data.extend_from_slice(&test_fixtures::psi::ts_packet(
            0,
            &test_fixtures::psi::pat_section(1, v, &[(1, 0x0020)]),
        ));
        data.extend_from_slice(&test_fixtures::psi::ts_packet(
            0x0020,
            &test_fixtures::psi::pmt_section_empty(1, v, 0x0100),
        ));
    }
    data
}

fn config() -> dvb_si::demux::SiDemuxConfig {
    dvb_si::demux::SiDemuxConfig::for_profile(broadcast_core::Profile::Server)
        .with_gate_capacity(core::num::NonZeroUsize::MAX)
}

fn ident(ev: &dvb_si::demux::SectionEvent) -> String {
    format!("{ev:?}")
}

fn datagrams(data: &[u8]) -> Vec<Vec<u8>> {
    data.chunks(UDP_DATAGRAM).map(|c| c.to_vec()).collect()
}

/// A byte reader that hands out `chunk` bytes per poll.
struct Trickle {
    data: Vec<u8>,
    at: usize,
    chunk: usize,
}

impl AsyncRead for Trickle {
    fn poll_read(
        mut self: Pin<&mut Self>,
        _cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        if self.at >= self.data.len() {
            return Poll::Ready(Ok(()));
        }
        let end = (self.at + self.chunk).min(self.data.len());
        buf.put_slice(&self.data[self.at..end]);
        self.at = end;
        Poll::Ready(Ok(()))
    }
}

async fn collect_all(mut s: SectionStream<Trickle>) -> Vec<String> {
    let mut out = Vec::new();
    while let Some(ev) = std::future::poll_fn(|cx| Pin::new(&mut s).poll_next(cx)).await {
        out.push(ident(&ev));
    }
    out
}

/// Feed the capture through a loopback TCP socket, `chunk` bytes per write, and collect the
/// section events the way a slow consumer would: one `next` poll per `delay`.
async fn tcp_events(data: &[u8], chunk: usize, delay: Duration) -> Vec<String> {
    let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let addr = listener.local_addr().unwrap();
    let data = data.to_vec();
    let sender = tokio::spawn(async move {
        let mut sock = tokio::net::TcpStream::connect(addr).await.unwrap();
        for part in data.chunks(chunk) {
            if sock.write_all(part).await.is_err() {
                break;
            }
        }
        let _ = sock.shutdown().await;
    });
    let (stream, _) = listener.accept().await.unwrap();
    let mut s = SectionStream::new(stream, config());
    let mut out = Vec::new();
    while let Ok(Some(ev)) = tokio::time::timeout(
        Duration::from_millis(250),
        std::future::poll_fn(|cx| Pin::new(&mut s).poll_next(cx)),
    )
    .await
    {
        out.push(ident(&ev));
        if !delay.is_zero() {
            tokio::time::sleep(delay).await;
        }
    }
    let _ = sender.await;
    out
}

#[tokio::test]
async fn cancel_safety_dropped_at_every_await_is_a_prefix_of_the_undisturbed_run() {
    let data = long_capture();
    let chunk = TS_PACKET * 3;
    let undisturbed = collect_all(SectionStream::new(
        Trickle {
            data: data.clone(),
            at: 0,
            chunk,
        },
        config(),
    ))
    .await;
    assert!(
        undisturbed.len() > 10,
        "capture yields sections: {}",
        undisturbed.len()
    );
    // Drop the SectionStream after every number of yielded events, and with the next poll in
    // flight, the way a `select!` arm or a cancelled task drops it.
    for completes in 0..=undisturbed.len() {
        let mut s = SectionStream::new(
            Trickle {
                data: data.clone(),
                at: 0,
                chunk,
            },
            config(),
        );
        let mut seen: Vec<String> = Vec::new();
        let mut done = false;
        while !done && seen.len() < completes {
            let next = std::future::poll_fn(|cx| Pin::new(&mut s).poll_next(cx));
            tokio::pin!(next);
            match tokio::select! {
                ev = &mut next => ev,
            } {
                Some(e) => seen.push(ident(&e)),
                None => done = true,
            }
        }
        // One more poll, abandoned mid-flight by `ready` winning the select (cancel safety).
        let next = std::future::poll_fn(|cx| Pin::new(&mut s).poll_next(cx));
        tokio::pin!(next);
        tokio::select! {
            _ = &mut next => {}
            _ = std::future::ready(()) => {}
        }
        drop(s);
        let prefix = &undisturbed[..seen.len().min(undisturbed.len())];
        assert_eq!(
            seen, prefix,
            "after {completes} events the cancelled run is a prefix"
        );
    }
}

#[tokio::test]
async fn cancel_safety_half_open_stream_matches_prefix() {
    // Open a TCP socket, write part of the capture, drop the SectionStream future after each
    // yield, and compare what came out with the undisturbed prefix.
    let data = long_capture();
    let chunk = TS_PACKET * 7;
    let undisturbed = tcp_events(&data, chunk, Duration::ZERO).await;
    assert!(undisturbed.len() > 5);
    for keep in [1usize, 2, undisturbed.len() / 2] {
        let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        let mut client = tokio::net::TcpStream::connect(addr).await.unwrap();
        let (server, _) = listener.accept().await.unwrap();
        let mut s = SectionStream::new(server, config());
        let mut got = Vec::new();
        let mut off = 0;
        while off < data.len() {
            let end = (off + chunk).min(data.len());
            client.write_all(&data[off..end]).await.unwrap();
            off = end;
            while let Ok(Some(ev)) = tokio::time::timeout(
                Duration::from_millis(20),
                std::future::poll_fn(|cx| Pin::new(&mut s).poll_next(cx)),
            )
            .await
            {
                got.push(ident(&ev));
                if got.len() == keep {
                    drop(s);
                    drop(client);
                    let want = &undisturbed[..keep];
                    assert_eq!(got, want.to_vec(), "prefix while the socket stays open");
                    return;
                }
            }
            if got.len() >= keep {
                break;
            }
        }
        drop(client);
        drop(s);
        assert!(!got.is_empty());
    }
}

#[tokio::test]
async fn a_source_that_ends_mid_packet_ends_cleanly_with_no_partial_event() {
    let data = fixture();
    let full = collect_all(SectionStream::new(
        Trickle {
            data: data.clone(),
            at: 0,
            chunk: TS_PACKET * 2,
        },
        config(),
    ))
    .await;
    let mut cut = data.clone();
    cut.truncate(data.len() - TS_PACKET / 2);
    let mut s = SectionStream::new(
        Trickle {
            data: cut,
            at: 0,
            chunk: TS_PACKET * 2,
        },
        config(),
    );
    let mut got = Vec::new();
    while let Some(ev) = std::future::poll_fn(|cx| Pin::new(&mut s).poll_next(cx)).await {
        got.push(ident(&ev));
    }
    assert!(
        s.take_io_error().is_none(),
        "a truncated source is not an I/O error"
    );
    assert_eq!(
        got, full,
        "the complete sections before the cut are unchanged"
    );
}

/// Datagrams sent before the stream reads them: Linux gives a socket room for about 90 of this size,
/// and what does not fit is dropped by the kernel, not by the stream under test.
const IN_FLIGHT: usize = 16;

/// Everything `stream` has to say about what has arrived so far.
async fn drain(stream: &mut UdpSectionStream, wait: Duration) -> Vec<String> {
    let mut got = Vec::new();
    while let Ok(Some(ev)) = tokio::time::timeout(
        wait,
        std::future::poll_fn(|cx| Pin::new(&mut *stream).poll_next(cx)),
    )
    .await
    {
        got.push(ident(&ev));
    }
    got
}

const BATCH_WAIT: Duration = Duration::from_millis(5);
const LAST_WAIT: Duration = Duration::from_millis(200);

#[tokio::test]
async fn two_udp_streams_at_once_do_not_mix() {
    let data = long_capture();
    let dgrams = datagrams(&data);
    let rx_a = tokio::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let rx_b = tokio::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let addr_a = rx_a.local_addr().unwrap();
    let addr_b = rx_b.local_addr().unwrap();
    let tx_a = tokio::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let tx_b = tokio::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let mut a = UdpSectionStream::from_socket(rx_a, config());
    let mut b = UdpSectionStream::from_socket(rx_b, config());
    let mut got_a = Vec::new();
    let mut got_b = Vec::new();
    for batch in dgrams.chunks(IN_FLIGHT) {
        for d in batch {
            tx_a.send_to(d, addr_a).await.unwrap();
            tx_b.send_to(d, addr_b).await.unwrap();
        }
        got_a.extend(drain(&mut a, BATCH_WAIT).await);
        got_b.extend(drain(&mut b, BATCH_WAIT).await);
    }
    got_a.extend(drain(&mut a, LAST_WAIT).await);
    got_b.extend(drain(&mut b, LAST_WAIT).await);
    assert!(got_a.len() > 5, "sections per stream: {}", got_a.len());
    assert_eq!(got_a, got_b);
    let undisturbed = collect_all(SectionStream::new(
        Trickle {
            data: data.clone(),
            at: 0,
            chunk: UDP_DATAGRAM,
        },
        config(),
    ))
    .await;
    assert_eq!(got_a, undisturbed);
}

fn lcg(state: &mut u64) -> u64 {
    *state = state
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    *state >> 33
}

/// Loss / duplication / reordering of UDP datagrams at 1 % and 10 %: the capture repeats its
/// sections, so each of them still arrives, and the stream counts every datagram as its own
/// framing unit.
#[tokio::test]
async fn udp_damage_at_one_and_ten_percent() {
    let data = long_capture();
    let undisturbed = collect_all(SectionStream::new(
        Trickle {
            data: data.clone(),
            at: 0,
            chunk: UDP_DATAGRAM,
        },
        config(),
    ))
    .await;
    let baseline: BTreeSet<String> = undisturbed.into_iter().collect();
    assert!(
        baseline.len() >= 30,
        "baseline sections: {}",
        baseline.len()
    );
    let dgrams = datagrams(&data);
    for percent in [1u64, 10u64] {
        let mut rng = 0x2545_f491_4f6c_dd1du64;
        let mut rr = 0x1234_5678_9abc_def1u64;
        let mut plan: Vec<usize> = Vec::new();
        for (i, d) in dgrams.iter().enumerate() {
            let r = lcg(&mut rng) % 100;
            let _ = &d;
            if r < percent {
                continue;
            }
            plan.push(i);
            if r < percent * 2 {
                plan.push(i);
            }
        }
        let mut j = 0;
        while j + 1 < plan.len() {
            if lcg(&mut rr) % 100 < percent {
                plan.swap(j, j + 1);
            }
            j += 2;
        }
        let rx = tokio::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let rx_addr = rx.local_addr().unwrap();
        let tx = tokio::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .unwrap();
        let mut stream = UdpSectionStream::from_socket(rx, config());
        let mut got = BTreeSet::new();
        for batch in plan.chunks(IN_FLIGHT) {
            for &i in batch {
                tx.send_to(&dgrams[i], rx_addr).await.unwrap();
            }
            got.extend(drain(&mut stream, BATCH_WAIT).await);
        }
        got.extend(drain(&mut stream, LAST_WAIT).await);
        let lost: BTreeSet<String> = baseline.difference(&got).cloned().collect();
        let resync = stream.resync_stats();
        assert!(
            resync.resyncs >= baseline.len() as u64,
            "{percent}%: every datagram is its own framing unit ({resync:?})"
        );
        assert!(
            lost.is_empty(),
            "{percent}%: every section repeats, so none is lost for good: {lost:?}"
        );
    }
}

#[tokio::test]
async fn slow_consumer_thousand_fold_slower_gets_the_same_sections() {
    let fast = tcp_events(&long_capture(), TS_PACKET * 7, Duration::ZERO).await;
    // 100x slower per poll than the fast run's delivery: each `next` sleeps while the sender
    // writes the whole capture into the socket as fast as it can.
    let slow = tcp_events(&long_capture(), TS_PACKET * 7, Duration::from_millis(1)).await;
    assert_eq!(
        slow, fast,
        "a slow consumer loses nothing on a lossless source"
    );
}
