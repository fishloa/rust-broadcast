//! Loss recovery against a genuine libsrt, over a UDP relay that drops chosen
//! datagrams (r08-SRT-W1, W2, W4; issue #1131's independent oracle for the
//! NAK path — `tests/it/io_loss_recovery.rs` only ever exchanges NAKs between two
//! halves of this crate).
//!
//! * `libsrt_listener_naks_are_served_by_our_sender`: our caller sends through
//!   a relay that drops a run and some isolated first-time DATA packets;
//!   libsrt's receiver reports them in NAKs (a range and singles, encoded by
//!   libsrt) and our sender must find and retransmit exactly those.
//! * `libsrt_sender_recovers_losses_reported_in_our_naks`: a libsrt caller
//!   sends through a relay that drops the same pattern; *our* receiver's NAKs
//!   (coalesced ranges and singles) must be understood by libsrt's sender.
//! * `libsrt_sender_recovers_a_hundreds_of_losses_list_from_our_periodic_nak`:
//!   450 isolated losses, with every small NAK the relay sees swallowed, so
//!   recovery rests entirely on our *periodic* NAK — whose loss list (about
//!   1.8 kB) must be split to fit the MTU or libsrt, which reads at most one
//!   MTU per datagram, never sees it.
//!
//! Skips LOUDLY when `srt-live-transmit` is missing (`SRT_REQUIRE_LIBSRT=1`
//! turns that into a failure). Waits are bounded; the relay's reads wake only
//! to notice its stop flag.

#![cfg(feature = "tokio")]

use std::io::ErrorKind;
use std::net::{SocketAddr, UdpSocket};
use std::num::NonZeroU32;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use test_fixtures::process::KillOnDrop;

use broadcast_net::net::UdpOptions;
use broadcast_net::udp_bind;
use srt_runtime::handshake_sm::HandshakeConfig;
use srt_runtime::io::{SrtListener, SrtSocket, SrtSocketConfig};
use srt_runtime::packet::{ControlPacket, SRT_HEADER_LEN, SrtPacket};
use tokio::net::UdpSocket as TokioUdpSocket;

include!("support/skip.rs");
include!("support/libsrt_spawn.rs");
include!("support/libsrt_stderr.rs");

const TEST_TIMEOUT: Duration = Duration::from_secs(600);
/// Small payloads, so that a thousand of them fit a kernel UDP buffer in one
/// go (the periodic-NAK test needs hundreds of losses outstanding at once).
const PAYLOAD_LEN: usize = 256;
/// First byte of a synchronisation datagram (never the first byte of a
/// numbered chunk, whose first four bytes are a big-endian index < 2^24).
const SYNC_MARKER: u8 = 0xFF;
/// Receive buffer every socket this file owns asks for: a thousand 256-byte
/// payloads plus their per-datagram kernel overhead fit with room to spare, so
/// the kernel never drops what the loss pattern did not choose to drop. The
/// kernel may grant less (or, on Linux, double it); the granted sizes are in
/// every failure message.
const RECV_BUFFER_BYTES: u32 = 4 * 1024 * 1024;

fn udp_options() -> UdpOptions {
    UdpOptions::new().with_recv_buffer_bytes(NonZeroU32::new(RECV_BUFFER_BYTES).unwrap())
}

fn bind_sized(what: &str) -> (UdpSocket, usize) {
    let socket = udp_bind::bind_udp("127.0.0.1:0".parse().unwrap(), &udp_options())
        .unwrap_or_else(|e| panic!("bind {what}: {e}"));
    socket.set_nonblocking(false).unwrap();
    let granted = udp_bind::recv_buffer_size(&socket).unwrap();
    (socket, granted)
}

fn chunk(index: u32) -> Vec<u8> {
    let mut c: Vec<u8> = (0..PAYLOAD_LEN)
        .map(|i| u8::try_from(i % 251).unwrap().wrapping_add(index as u8))
        .collect();
    c[..4].copy_from_slice(&index.to_be_bytes());
    c
}

/// The chunk index a first-time DATA payload carries, if it is one of this
/// test's numbered chunks (not a sync datagram or anything else).
fn chunk_index(payload: &[u8]) -> Option<u32> {
    (payload.len() == PAYLOAD_LEN && payload.first() != Some(&SYNC_MARKER))
        .then(|| u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]))
}

/// The path MTU the relay enforces: a datagram whose IP packet (payload + 20 B
/// IPv4 + 8 B UDP) exceeds it is dropped, as a real 1500-byte path would drop
/// or refuse it. Loopback itself would carry far larger datagrams, which would
/// hide an oversize NAK.
const PATH_MTU: usize = 1500;
const IP_UDP_HEADERS: usize = 28;

/// A UDP relay between a client and a server (an optional `blackhole` chunk is
/// dropped on every transmission, retransmissions included). A first-time DATA datagram from
/// the client carrying numbered chunk `i` is dropped when `forward_drop(i)`
/// says so; a datagram from the server is dropped when `backward_drop` says so
/// for the parsed packet. Everything else is forwarded unchanged. (Dropping by
/// chunk index, not by arrival ordinal, keeps the pattern independent of how
/// many sync datagrams libsrt happened to pass first.)
struct Relay {
    front_port: u16,
    forward_dropped: Arc<AtomicUsize>,
    backward_dropped: Arc<AtomicUsize>,
    /// Datagrams dropped for exceeding [`PATH_MTU`], in either direction.
    oversize_dropped: Arc<AtomicUsize>,
    /// One past the highest numbered chunk index libsrt has sent through the
    /// relay: how far libsrt has got reading the feed.
    chunks_seen: Arc<AtomicU32>,
    trace: Arc<Mutex<Vec<String>>>,
    recv_buffers: String,
    journal: Arc<Mutex<Journal>>,
    stop: Arc<AtomicBool>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

const TRACE_LIMIT: usize = 400;

/// The kernel's default socket receive buffer, which is what the adapter's
/// listener socket gets: `SrtListener::bind` offers no receive-buffer option.
fn rcvbuf_defaults() -> String {
    std::fs::read_to_string("/proc/sys/net/core/rmem_default")
        .map_or_else(|_| "unknown".to_owned(), |v| v.trim().to_owned())
}

#[derive(Default)]
struct Journal {
    chunk_seqs: std::collections::HashMap<u32, u32>,
    first_stamps: std::collections::HashMap<u32, u32>,
    retransmit_stamps: Vec<(u32, u32)>,
    events: Vec<JournalEvent>,
    last_data_ms: f64,
    last_control_ms: f64,
    last_nak_ms: f64,
}

struct JournalEvent {
    ms: f64,
    what: &'static str,
    first: u32,
    last: u32,
    dropped: bool,
}

impl Journal {
    fn record(&mut self, ms: f64, what: &'static str, first: u32, last: u32, dropped: bool) {
        self.events.push(JournalEvent {
            ms,
            what,
            first,
            last,
            dropped,
        });
    }

    fn report(&self, chunk: u32) -> String {
        let Some(&seq) = self.chunk_seqs.get(&chunk) else {
            return format!("chunk {chunk} was never sent by libsrt");
        };
        let mut out = format!(
            "chunk {chunk} is sequence {seq:#X}; last packet from libsrt at {:.3} ms, last control packet from us at {:.3} ms, last NAK from us at {:.3} ms\n",
            self.last_data_ms, self.last_control_ms, self.last_nak_ms
        );
        for e in self
            .events
            .iter()
            .filter(|e| e.first <= seq && seq <= e.last)
        {
            out.push_str(&format!(
                "{:>9.3} ms {} {:#X}..{:#X}{}\n",
                e.ms,
                e.what,
                e.first,
                e.last,
                if e.dropped {
                    " (dropped by the relay)"
                } else {
                    ""
                }
            ));
        }
        out
    }
}

fn push_trace(trace: &Mutex<Vec<String>>, started: std::time::Instant, line: &str) {
    let mut lines = trace.lock().unwrap_or_else(PoisonError::into_inner);
    if lines.len() < TRACE_LIMIT {
        lines.push(format!(
            "{:>8.3} ms {line}",
            started.elapsed().as_secs_f64() * 1e3
        ));
    }
}

impl Relay {
    fn kernel_udp_drops() -> String {
        std::fs::read_to_string("/proc/net/udp").map_or_else(
            |_| "no /proc/net/udp".to_owned(),
            |table| {
                table
                    .lines()
                    .enumerate()
                    .filter(|(row, line)| {
                        *row == 0 || line.split_whitespace().last().is_some_and(|d| d != "0")
                    })
                    .map(|(_, line)| line.to_owned())
                    .collect::<Vec<_>>()
                    .join("\n")
            },
        )
    }

    fn journal(&self, chunk: u32) -> String {
        self.journal
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .report(chunk)
    }

    /// The timestamp each sequence number was first sent with, and every `(sequence number,
    /// timestamp)` a retransmission carried, as the relay saw them.
    fn stamps(&self) -> (std::collections::HashMap<u32, u32>, Vec<(u32, u32)>) {
        let j = self.journal.lock().unwrap_or_else(PoisonError::into_inner);
        (j.first_stamps.clone(), j.retransmit_stamps.clone())
    }

    fn trace(&self) -> String {
        format!(
            "{}\n{}",
            self.recv_buffers,
            self.trace
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .join("\n")
        )
    }

    fn spawn(
        server: SocketAddr,
        forward_drop: impl Fn(u32) -> bool + Send + 'static,
        backward_drop: impl Fn(&SrtPacket<'_>) -> bool + Send + 'static,
        blackhole: Option<u32>,
    ) -> Self {
        let (front, front_granted) = bind_sized("front");
        let (back, back_granted) = bind_sized("back");
        let (front, back) = (Arc::new(front), Arc::new(back));
        let recv_buffers = format!(
            "relay SO_RCVBUF requested {RECV_BUFFER_BYTES}, granted front {front_granted} back {back_granted}"
        );
        back.connect(server).expect("connect back");
        let poll = Some(Duration::from_millis(100));
        front.set_read_timeout(poll).unwrap();
        back.set_read_timeout(poll).unwrap();
        let front_port = front.local_addr().unwrap().port();
        let client: Arc<Mutex<Option<SocketAddr>>> = Arc::new(Mutex::new(None));
        let forward_dropped = Arc::new(AtomicUsize::new(0));
        let backward_dropped = Arc::new(AtomicUsize::new(0));
        let oversize_dropped = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let chunks_seen = Arc::new(AtomicU32::new(0));
        let trace = Arc::new(Mutex::new(Vec::new()));
        let journal = Arc::new(Mutex::new(Journal::default()));
        let started = std::time::Instant::now();
        // A read that merely woke up to check `stop`, or reported the ICMP
        // "port unreachable" of an earlier datagram (the server process may
        // not have bound its port yet), is not the end of the relay.
        let transient = |e: &std::io::Error| {
            matches!(
                e.kind(),
                ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::ConnectionRefused
            )
        };

        let forward = {
            let (front, back, client, stop, dropped, oversize, trace, seen, journal) = (
                Arc::clone(&front),
                Arc::clone(&back),
                Arc::clone(&client),
                Arc::clone(&stop),
                Arc::clone(&forward_dropped),
                Arc::clone(&oversize_dropped),
                Arc::clone(&trace),
                Arc::clone(&chunks_seen),
                Arc::clone(&journal),
            );
            std::thread::spawn(move || {
                let mut buf = [0u8; 2048];
                while !stop.load(Ordering::Relaxed) {
                    match front.recv_from(&mut buf) {
                        Ok((n, src)) => {
                            *client.lock().unwrap_or_else(PoisonError::into_inner) = Some(src);
                            if n + IP_UDP_HEADERS > PATH_MTU {
                                oversize.fetch_add(1, Ordering::Relaxed);
                                continue;
                            }
                            let packet = SrtPacket::parse(&buf[..n]);
                            let ms = started.elapsed().as_secs_f64() * 1e3;
                            let mut drop_it = false;
                            if let Ok(SrtPacket::Data(d)) = &packet {
                                if let Some(index) = chunk_index(d.data) {
                                    seen.fetch_max(index + 1, Ordering::Relaxed);
                                    drop_it = (!d.retransmitted && forward_drop(index))
                                        || blackhole == Some(index);
                                    if !d.retransmitted {
                                        let mut j =
                                            journal.lock().unwrap_or_else(PoisonError::into_inner);
                                        j.chunk_seqs.insert(index, d.seq_number);
                                    }
                                }
                                let mut j = journal.lock().unwrap_or_else(PoisonError::into_inner);
                                j.last_data_ms = ms;
                                if d.retransmitted {
                                    j.retransmit_stamps
                                        .push((d.seq_number, d.timestamp.value()));
                                } else {
                                    j.first_stamps.insert(d.seq_number, d.timestamp.value());
                                }
                                j.record(
                                    ms,
                                    if d.retransmitted {
                                        "retransmission"
                                    } else {
                                        "data"
                                    },
                                    d.seq_number,
                                    d.seq_number,
                                    drop_it,
                                );
                                if d.retransmitted {
                                    drop(j);
                                    push_trace(
                                        &trace,
                                        started,
                                        &format!("fwd retransmission seq {:?}", d.seq_number),
                                    );
                                }
                            }
                            if drop_it {
                                dropped.fetch_add(1, Ordering::Relaxed);
                                continue;
                            }
                            if let Err(e) = back.send(&buf[..n]) {
                                push_trace(&trace, started, &format!("relay send failed: {e}"));
                            }
                        }
                        Err(e) if transient(&e) => {}
                        Err(e) => {
                            push_trace(
                                &trace,
                                started,
                                &format!("forward relay thread ended: {e}"),
                            );
                            break;
                        }
                    }
                }
            })
        };
        let backward = {
            let (front, back, client, stop, dropped, oversize, trace, journal) = (
                Arc::clone(&front),
                Arc::clone(&back),
                Arc::clone(&client),
                Arc::clone(&stop),
                Arc::clone(&backward_dropped),
                Arc::clone(&oversize_dropped),
                Arc::clone(&trace),
                Arc::clone(&journal),
            );
            std::thread::spawn(move || {
                let mut buf = [0u8; 2048];
                while !stop.load(Ordering::Relaxed) {
                    match back.recv(&mut buf) {
                        Ok(n) => {
                            if n + IP_UDP_HEADERS > PATH_MTU {
                                oversize.fetch_add(1, Ordering::Relaxed);
                                continue;
                            }
                            let packet = SrtPacket::parse(&buf[..n]);
                            let ms = started.elapsed().as_secs_f64() * 1e3;
                            let drop_it = packet.as_ref().is_ok_and(&backward_drop);
                            if let Ok(SrtPacket::Control(control)) = &packet {
                                let mut j = journal.lock().unwrap_or_else(PoisonError::into_inner);
                                j.last_control_ms = ms;
                                if let ControlPacket::Nak(nak) = control {
                                    j.last_nak_ms = ms;
                                    for entry in &nak.entries {
                                        let (first, last) = match entry {
                                            srt_runtime::packet::LossListEntry::Single(a) => {
                                                (a.value(), a.value())
                                            }
                                            srt_runtime::packet::LossListEntry::Range(a, b) => {
                                                (a.value(), b.value())
                                            }
                                            _ => continue,
                                        };
                                        j.record(ms, "NAK", first, last, drop_it);
                                    }
                                }
                                drop(j);
                                if !matches!(
                                    control,
                                    ControlPacket::Ack(_) | ControlPacket::AckAck(_)
                                ) {
                                    push_trace(&trace, started, &format!("back {control:?}"));
                                }
                            }
                            if drop_it {
                                dropped.fetch_add(1, Ordering::Relaxed);
                                continue;
                            }
                            let to = *client.lock().unwrap_or_else(PoisonError::into_inner);
                            if let Some(to) = to {
                                let _ = front.send_to(&buf[..n], to);
                            }
                        }
                        Err(e) if transient(&e) => {}
                        Err(e) => {
                            push_trace(
                                &trace,
                                started,
                                &format!("backward relay thread ended: {e}"),
                            );
                            break;
                        }
                    }
                }
            })
        };
        Self {
            front_port,
            forward_dropped,
            backward_dropped,
            oversize_dropped,
            chunks_seen,
            trace,
            recv_buffers,
            journal,
            stop,
            threads: vec![forward, backward],
        }
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

/// Chunks the relay drops: a run (one NAK range) and some isolated packets.
/// The last chunk of each 20-chunk window (19, 39, 59) is never among them: a
/// lost *last* packet reveals no gap, and the next window is only sent once
/// this one has been delivered.
fn drop_pattern(index: u32) -> bool {
    matches!(index, 3..=7 | 20 | 31 | 32 | 45)
}
const DROP_PATTERN_LEN: usize = 5 + 1 + 2 + 1;

/// Our caller → relay → libsrt listener → UDP.
#[tokio::test]
async fn libsrt_listener_naks_are_served_by_our_sender() {
    skip_unless_tools!("srt-live-transmit" => "-version");
    tokio::time::timeout(TEST_TIMEOUT, async {
        const CHUNKS: u32 = 60;
        let discard = TokioUdpSocket::bind("127.0.0.1:0").await.unwrap();
        let discard_port = discard.local_addr().unwrap().port();
        let (libsrt, listen_port) = spawn_libsrt_ready(&[LIBSRT_BOUND_LINE], |port| {
            vec![
                // libsrt 1.5.x busy-loops its TSBPD thread once a gap outlives its
                // latency with TLPKTDROP off, so any host stall that long ends the run.
                // Without timed delivery the receiver still NAKs and waits for the
                // retransmission, whatever the host does.
                format!("srt://:{port}?tsbpdmode=false"),
                format!("udp://127.0.0.1:{discard_port}"),
            ]
        });
        let mut _libsrt = KillOnDrop(libsrt);
        let relay = Relay::spawn(
            format!("127.0.0.1:{listen_port}").parse().unwrap(),
            drop_pattern,
            |_| false,
            None,
        );
        let mut caller = SrtSocket::connect(
            format!("127.0.0.1:{}", relay.front_port)
                .parse::<SocketAddr>()
                .unwrap(),
            SrtSocketConfig::new(crate::without_tlpktdrop(), crate::io_support::io_config(), udp_options()),
        )
        .await
        .expect("connect through the relay");

        for index in 0..CHUNKS {
            caller.send(&chunk(index)).await.expect("send");
        }
        let mut buf = vec![0u8; 65536];
        for index in 0..CHUNKS {
            let n = tokio::time::timeout(Duration::from_secs(15), discard.recv(&mut buf))
                .await
                .unwrap_or_else(|_| {
                    let mut late = Vec::new();
                    while let Ok(n) = discard.try_recv(&mut buf) {
                        late.push(chunk_index(&buf[..n]));
                    }
                    panic!(
                        "chunk {index} never recovered after the relay's loss; libsrt exit {:?}; still readable {late:?}; our stats {:?}; relay dropped fwd {} back {}; libsrt stderr:\n{}\nrelay trace:\n{}",
                        _libsrt.0.try_wait(),
                        caller.stats(),
                        relay.forward_dropped.load(Ordering::Relaxed),
                        relay.backward_dropped.load(Ordering::Relaxed),
                        libsrt_stderr(listen_port),
                        relay.trace(),
                    )
                })
                .expect("recv");
            assert_eq!(&buf[..n], chunk(index).as_slice(), "chunk {index}");
        }
        assert_eq!(
            relay.forward_dropped.load(Ordering::Relaxed),
            DROP_PATTERN_LEN,
            "the relay must really have dropped the pattern"
        );
    })
    .await
    .expect("test timed out");
}

/// Our caller → relay → libsrt listener with timed delivery on: libsrt is the receiver that would
/// schedule a repaired packet from its timestamp, so the relay checks that each retransmission
/// carries the timestamp its packet was first sent with.
#[tokio::test]
async fn retransmissions_to_libsrt_carry_the_first_transmission_timestamp() {
    skip_unless_tools!("srt-live-transmit" => "-version");
    tokio::time::timeout(TEST_TIMEOUT, async {
        const CHUNKS: u32 = 60;
        const LATENCY_MS: u32 = 5000;
        let discard = TokioUdpSocket::bind("127.0.0.1:0").await.unwrap();
        let discard_port = discard.local_addr().unwrap().port();
        let (libsrt, listen_port) = spawn_libsrt_ready(&[LIBSRT_BOUND_LINE], |port| {
            vec![
                format!("srt://:{port}?latency={LATENCY_MS}"),
                format!("udp://127.0.0.1:{discard_port}"),
            ]
        });
        let _libsrt = KillOnDrop(libsrt);
        let relay = Relay::spawn(
            format!("127.0.0.1:{listen_port}").parse().unwrap(),
            drop_pattern,
            |_| false,
            None,
        );
        let mut caller = SrtSocket::connect(
            format!("127.0.0.1:{}", relay.front_port)
                .parse::<SocketAddr>()
                .unwrap(),
            SrtSocketConfig::new(
                crate::without_tlpktdrop().with_latency(Duration::from_millis(LATENCY_MS.into())),
                crate::io_support::io_config(),
                udp_options(),
            ),
        )
        .await
        .expect("connect through the relay");

        for index in 0..CHUNKS {
            caller.send(&chunk(index)).await.expect("send");
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        let mut buf = vec![0u8; 65536];
        for index in 0..CHUNKS {
            let n = tokio::time::timeout(Duration::from_secs(15), discard.recv(&mut buf))
                .await
                .unwrap_or_else(|_| {
                    panic!(
                        "chunk {index} never recovered; our stats {:?}; libsrt stderr:\n{}\nrelay trace:\n{}",
                        caller.stats(),
                        libsrt_stderr(listen_port),
                        relay.trace(),
                    )
                })
                .expect("recv");
            assert_eq!(&buf[..n], chunk(index).as_slice(), "chunk {index}");
        }

        let (first, retransmitted) = relay.stamps();
        assert!(
            retransmitted.len() >= DROP_PATTERN_LEN,
            "{} retransmissions for {DROP_PATTERN_LEN} dropped packets",
            retransmitted.len()
        );
        for (seq, stamp) in retransmitted {
            assert_eq!(
                Some(&stamp),
                first.get(&seq),
                "the retransmission of {seq:#X} must carry the timestamp of its first transmission"
            );
        }
    })
    .await
    .expect("test timed out");
}

/// Datagrams fed to libsrt's `udp://` source between two checks that it has
/// read them. That socket belongs to libsrt, so this file cannot size it: the
/// feed is paced instead, and a datagram arriving to its full buffer would be
/// lost before libsrt ever saw it.
const FEED_BATCH: u32 = 100;

async fn relay_reaches(relay: &Relay, chunks: u32) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    while relay.chunks_seen.load(Ordering::Relaxed) < chunks {
        assert!(
            tokio::time::Instant::now() < deadline,
            "libsrt sent no chunk past {} of the {chunks} fed to it; relay trace:\n{}",
            relay.chunks_seen.load(Ordering::Relaxed),
            relay.trace()
        );
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

/// Spacing of the sync markers fed while a window is awaited.
const TRAILING_MARKER_INTERVAL: Duration = Duration::from_millis(50);

/// Feed numbered chunks to a libsrt caller's `udp://` source and collect them
/// from `receiver`, windowed (a window is only followed by the next once it has
/// been delivered), after a sync phase that waits for libsrt to be connected.
///
/// While a window is awaited the feeder keeps sending sync markers
/// (`trailing_markers`). A receiver learns of a loss only from a packet that
/// arrives after the gap, so a lost run at the very end of the feed would
/// otherwise never be reported in a NAK and SRT promises no recovery for it; a
/// marker arriving after the lost tail turns it into an ordinary gap.
async fn feed_and_collect(
    src_port: u16,
    receiver: &mut SrtSocket,
    relay: &Relay,
    chunks: u32,
    window: u32,
    trailing_markers: bool,
) {
    let feed = TokioUdpSocket::bind("127.0.0.1:0").await.unwrap();
    let target = ("127.0.0.1", src_port);
    // libsrt drops what its UDP source sees until its SRT side has connected.
    let mut ticker = tokio::time::interval(Duration::from_millis(50));
    loop {
        tokio::select! {
            _ = ticker.tick() => {
                feed.send_to(&[SYNC_MARKER; 64], target).await.unwrap();
            }
            r = receiver.recv() => {
                if r.expect("recv").expect("connection ended").first() == Some(&SYNC_MARKER) {
                    break;
                }
            }
        }
    }
    let mut next = 0u32;
    while next < chunks {
        let end = (next + window).min(chunks);
        for index in next..end {
            feed.send_to(&chunk(index), target).await.unwrap();
            if (index + 1) % FEED_BATCH == 0 {
                relay_reaches(relay, index + 1).await;
            }
        }
        let mut expected = next;
        while expected < end {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
            let mut markers = tokio::time::interval(TRAILING_MARKER_INTERVAL);
            let received = loop {
                tokio::select! {
                    _ = markers.tick(), if trailing_markers => {
                        feed.send_to(&[SYNC_MARKER; 64], target).await.unwrap();
                    }
                    r = tokio::time::timeout_at(deadline, receiver.recv()) => break r,
                }
            };
            let diagnostics = || {
                format!(
                    "our stats {:?}; our SO_RCVBUF requested {RECV_BUFFER_BYTES}, granted {:?}; libsrt sent chunks up to {}; relay dropped fwd {} back {}; libsrt stderr:\n{}\nrelay trace:\n{}\nper-sequence record:\n{}\nsockets that dropped datagrams in the kernel:\n{}\nkernel default receive buffer: {}",
                    receiver.stats(),
                    receiver.recv_buffer_size(),
                    relay.chunks_seen.load(Ordering::Relaxed),
                    relay.forward_dropped.load(Ordering::Relaxed),
                    relay.backward_dropped.load(Ordering::Relaxed),
                    libsrt_stderr(src_port),
                    relay.trace(),
                    relay.journal(expected),
                    Relay::kernel_udp_drops(),
                    rcvbuf_defaults(),
                )
            };
            let payload = match received {
                Err(_) => panic!("chunk {expected} was never delivered; {}", diagnostics()),
                Ok(Ok(Some(payload))) => payload,
                Ok(Ok(None)) => panic!(
                    "connection ended before chunk {expected}; {}",
                    diagnostics()
                ),
                Ok(Err(e)) => panic!(
                    "recv failed before chunk {expected}: {e}; {}",
                    diagnostics()
                ),
            };
            if payload.first() == Some(&SYNC_MARKER) {
                continue; // a late sync datagram
            }
            assert_eq!(payload, chunk(expected), "chunk {expected}");
            expected += 1;
        }
        next = end;
    }
}

async fn our_listener_behind_a_relay(
    config: HandshakeConfig,
    libsrt_options: &str,
    blackhole: Option<u32>,
    forward_drop: impl Fn(u32) -> bool + Send + 'static,
    backward_drop: impl Fn(&SrtPacket<'_>) -> bool + Send + 'static,
) -> (SrtSocket, Relay, KillOnDrop, u16) {
    let mut listener = SrtListener::bind(
        "127.0.0.1:0".parse::<SocketAddr>().unwrap(),
        SrtSocketConfig::new(config, crate::io_support::io_config(), udp_options()),
    )
    .await
    .expect("bind");
    let bound = listener.local_addr().unwrap();
    let accept = tokio::spawn(async move { listener.accept().await.expect("accept") });
    let relay = Relay::spawn(bound, forward_drop, backward_drop, blackhole);
    let (libsrt, src_port) = spawn_libsrt_ready(&[LIBSRT_UDP_SOURCE_BOUND_LINE], |src_port| {
        vec![
            format!("-chunk:{PAYLOAD_LEN}"),
            format!("udp://:{src_port}"),
            format!("srt://127.0.0.1:{}?{libsrt_options}", relay.front_port),
        ]
    });
    let libsrt = KillOnDrop(libsrt);
    let receiver = tokio::time::timeout(Duration::from_secs(120), accept)
        .await
        .expect("accept timed out")
        .expect("join");
    (receiver, relay, libsrt, src_port)
}

/// libsrt caller → relay → our listener: our NAKs reach libsrt's sender
/// intact (ranges and singles) and it retransmits.
#[tokio::test]
async fn libsrt_sender_recovers_losses_reported_in_our_naks() {
    skip_unless_tools!("srt-live-transmit" => "-version");
    tokio::time::timeout(TEST_TIMEOUT, async {
        let (mut receiver, relay, _libsrt, src_port) = our_listener_behind_a_relay(
            crate::without_tlpktdrop().with_latency(Duration::from_millis(500)),
            "tlpktdrop=0&latency=120",
            None,
            drop_pattern,
            |_| false,
        )
        .await;
        feed_and_collect(src_port, &mut receiver, &relay, 60, 20, true).await;
        assert!(
            relay.forward_dropped.load(Ordering::Relaxed) > 0,
            "the relay must really have dropped data"
        );
    })
    .await
    .expect("test timed out");
}

/// The final chunks of the feed are lost on the way. A receiver detects a loss
/// only from a later packet, so the sync markers the feeder keeps sending after
/// the last chunk are what let the tail be reported in a NAK and recovered.
#[tokio::test]
async fn a_lost_tail_of_the_feed_is_recovered_once_markers_follow_it() {
    skip_unless_tools!("srt-live-transmit" => "-version");
    tokio::time::timeout(TEST_TIMEOUT, async {
        const CHUNKS: u32 = 60;
        const TAIL: u32 = 5;
        let (mut receiver, relay, _libsrt, src_port) = our_listener_behind_a_relay(
            crate::without_tlpktdrop(),
            "tlpktdrop=0&latency=120",
            None,
            |index| index >= CHUNKS - TAIL,
            |_| false,
        )
        .await;
        feed_and_collect(src_port, &mut receiver, &relay, CHUNKS, CHUNKS, true).await;
        assert_eq!(
            relay.forward_dropped.load(Ordering::Relaxed),
            usize::try_from(TAIL).unwrap(),
            "the relay must have dropped the whole tail"
        );
    })
    .await
    .expect("test timed out");
}

/// 450 isolated losses; every NAK the relay can see that fits one range entry
/// is swallowed, so what recovers the stream is our *periodic* NAK, whose
/// loss list is far larger than one MTU. The relay models a 1500-byte path: it
/// drops (and counts) any datagram that would not fit, which is what the
/// unsplit NAK would hit on a real network — loopback itself would carry it.
#[tokio::test]
async fn libsrt_sender_recovers_a_hundreds_of_losses_list_from_our_periodic_nak() {
    skip_unless_tools!("srt-live-transmit" => "-version");
    tokio::time::timeout(TEST_TIMEOUT, async {
        const CHUNKS: u32 = 1_000;
        const FIRST_LOSS: u32 = 20;
        const LAST_LOSS: u32 = 920;
        const SMALL_NAK_LIST_LEN: usize = 8;
        let periodic_nak_forwarded = Arc::new(AtomicBool::new(false));
        let (mut receiver, relay, _libsrt, src_port) = our_listener_behind_a_relay(
            // Neither side may advertise TLPKTDROP. libsrt's own
            // `tlpktdrop=0` is not enough: its sender-side drop and its
            // "regular packets before retransmissions" rule are both keyed on
            // the flag *we* advertise, so a recovery that a host stall pushes
            // past one second ended in a DROPREQ (a skipped chunk) or in no
            // retransmission at all.
            crate::without_tlpktdrop(),
            "tlpktdrop=0&latency=120",
            None,
            // Drop every other first-time chunk in the range (isolated
            // losses: one single-entry NAK each). Even indices only, so the
            // last chunk (999) is kept.
            |index| (FIRST_LOSS..LAST_LOSS).contains(&index) && index % 2 == 0,
            // Small NAKs are swallowed only until the first periodic NAK has
            // passed: a loss detected after the last periodic NAK is reported
            // by a lone small NAK, which swallowing for good would strand.
            move |packet| {
                let SrtPacket::Control(ControlPacket::Nak(nak)) = packet else {
                    return false;
                };
                if ControlPacket::Nak(nak.clone()).serialized_len() - SRT_HEADER_LEN
                    > SMALL_NAK_LIST_LEN
                {
                    periodic_nak_forwarded.store(true, Ordering::Relaxed);
                    return false;
                }
                !periodic_nak_forwarded.load(Ordering::Relaxed)
            },
        )
        .await;
        feed_and_collect(src_port, &mut receiver, &relay, CHUNKS, CHUNKS, true).await;
        assert_eq!(
            relay.forward_dropped.load(Ordering::Relaxed),
            usize::try_from((LAST_LOSS - FIRST_LOSS) / 2).unwrap(),
            "the relay must have dropped the 450 isolated packets"
        );
        assert!(
            relay.backward_dropped.load(Ordering::Relaxed) > 0,
            "the relay must have swallowed small NAKs, forcing the periodic one"
        );
        assert_eq!(
            relay.oversize_dropped.load(Ordering::Relaxed),
            0,
            "a datagram exceeded the {PATH_MTU}-byte path MTU: the periodic NAK was not split"
        );
    })
    .await
    .expect("test timed out");
}

/// The negotiated TLPKTDROP flag decides whether a gap may be skipped. With a
/// libsrt caller that disabled it (`tlpktdrop=0`) the flag is not negotiated,
/// and a chunk lost for good (every transmission of it is dropped, libsrt
/// keeps retransmitting) must stall delivery behind it — our receiver must not
/// give up on it after the latency and acknowledge a packet it never got. The
/// chunks before it still arrive; none after it does, however long we wait.
#[tokio::test]
async fn without_negotiated_tlpktdrop_a_lost_chunk_stalls_delivery_behind_it() {
    skip_unless_tools!("srt-live-transmit" => "-version");
    tokio::time::timeout(TEST_TIMEOUT, async {
        const LOST: u32 = 5;
        let (mut receiver, relay, _libsrt, src_port) = our_listener_behind_a_relay(
            crate::handshake_config(), // 120 ms latency
            "tlpktdrop=0&latency=120",
            Some(LOST),
            |_| false,
            |_| false,
        )
        .await;
        // Sync (libsrt drops its source's data until connected), then 20 chunks.
        let feed = TokioUdpSocket::bind("127.0.0.1:0").await.unwrap();
        let target = ("127.0.0.1", src_port);
        let mut ticker = tokio::time::interval(Duration::from_millis(50));
        loop {
            tokio::select! {
                _ = ticker.tick() => {
                    feed.send_to(&[SYNC_MARKER; 64], target).await.unwrap();
                }
                r = receiver.recv() => {
                    if r.expect("recv").expect("ended").first() == Some(&SYNC_MARKER) {
                        break;
                    }
                }
            }
        }
        for index in 0..20u32 {
            feed.send_to(&chunk(index), target).await.unwrap();
        }
        // 0..LOST arrive in order.
        let mut next = 0u32;
        while next < LOST {
            let payload = tokio::time::timeout(Duration::from_secs(120), receiver.recv())
                .await
                .expect("the chunks before the loss must arrive")
                .expect("recv")
                .expect("ended");
            if payload.first() == Some(&SYNC_MARKER) {
                continue;
            }
            assert_eq!(payload, chunk(next));
            next += 1;
        }
        // Nothing may follow, for several multiples of the 120 ms latency and
        // its 150 ms too-late threshold.
        let after = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let p = receiver.recv().await.expect("recv")?;
                if p.first() != Some(&SYNC_MARKER) {
                    break Some(p);
                }
            }
        })
        .await;
        assert!(
            after.is_err(),
            "delivery went past the lost chunk even though TLPKTDROP was not negotiated: {:?}",
            after.ok().flatten().map(|p| chunk_index(&p))
        );
        assert!(
            relay.forward_dropped.load(Ordering::Relaxed) >= 1,
            "the relay must have dropped the blackholed chunk"
        );
    })
    .await
    .expect("test timed out");
}
