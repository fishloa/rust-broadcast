//! The SRT caller against real peers over loopback UDP: `srt-runtime`'s own tokio listener, and
//! libsrt's `srt-live-transmit` (clear and passphrase-encrypted). The libsrt tests skip loudly when
//! the binary is not on `PATH`; `SRT_REQUIRE_LIBSRT=1` makes the skip a failure.

use std::collections::BTreeMap;
use std::net::UdpSocket;
use std::process::{Command, Stdio};
use std::time::Duration;
use test_fixtures::process::{KillOnDrop, free_udp_port};

use crate::support::replay::{SampleRec, replay_paced};
use crate::support::srt_sim::config_with_seed;
use crate::support::udp_host::{TS_PACKET, ts_datagrams};
use crate::support::wire_host::WireHost;
use broadcast_client::{Event, SrtEncryption, SrtKeyLength};
use srt_runtime::handshake_sm::HandshakeConfig;
use srt_runtime::io::{SrtListener, SrtSocketConfig};

const SMALL: &str = "ts/h264-aac.ts";
const LIVE_CAPTURE: &str = "ts/live-channels/tf-1-8-mb.ts";
const LIVE_PREFIX_BYTES: usize = 1_500_000;
const FAST_BPS: u64 = 100_000_000;
const SEND_INTERVAL: Duration = Duration::from_millis(2);
const DRAIN_MARGIN_MS: u64 = 1_500;
const RUN_DEADLINE: Duration = Duration::from_secs(40);
const PASSPHRASE: &str = "0123456789abcdef";
const PAYLOAD_PACKETS: usize = 7;
const SYNC_MARKER: u8 = 0xA5;
const SYNC_LEN: usize = 64;
const SYNC_INTERVAL: Duration = Duration::from_millis(50);
const LOCAL_SRT_LATENCY_MS: u16 = 3_000;
const DRAIN: Duration = Duration::from_millis(LOCAL_SRT_LATENCY_MS as u64 + DRAIN_MARGIN_MS);

fn libsrt_available() -> bool {
    let found = std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|dir| dir.join("srt-live-transmit").is_file())
    });
    test_fixtures::process::require_tool_probed(found, "srt-live-transmit", "SRT_REQUIRE_LIBSRT");
    found
}

fn baseline(ts: &[u8]) -> Vec<SampleRec> {
    replay_paced(
        ts,
        test_harness::client::config(),
        PAYLOAD_PACKETS * TS_PACKET,
        FAST_BPS,
    )
    .samples()
}

/// The lossy live capture (`LIVE_CAPTURE`) lost transport packets throughout, so
/// nearly every PES crosses a continuity gap: under the default `Drop` policy
/// `PesAssembler` discards them (ISO/IEC 13818-1 §2.4.3.3) and no track
/// resolves from the 1.5 MB prefix, whereas the transport is what is under
/// test here. `DeliverFlagged` is the policy for a capture that lost packets:
/// the damaged units are handed on flagged, so both the HTTP baseline and the
/// SRT caller see the same samples.
fn delivering(mut config: broadcast_client::Config) -> broadcast_client::Config {
    config.ts_http = config.ts_http.with_ts_demux(
        test_harness::client::DEFAULT_TS_DEMUX
            .with_damaged_units(transmux::UnitLossPolicy::DeliverFlagged),
    );
    config
}

fn delivering_baseline(ts: &[u8]) -> Vec<SampleRec> {
    replay_paced(
        ts,
        delivering(test_harness::client::config()),
        PAYLOAD_PACKETS * TS_PACKET,
        FAST_BPS,
    )
    .samples()
}

#[test]
fn the_caller_plays_a_srt_runtime_listener_stream_exactly() {
    let ts = test_fixtures::read(SMALL);
    let want = baseline(&ts);
    let datagrams = ts_datagrams(&ts, PAYLOAD_PACKETS);
    let (tx, rx) = std::sync::mpsc::channel();
    let server = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let mut listener = SrtListener::bind(
                "127.0.0.1:0",
                SrtSocketConfig::new(
                    HandshakeConfig::for_profile(broadcast_core::Profile::Headend)
                        .with_latency(core::time::Duration::from_millis(120))
                        .with_mtu(1500)
                        .with_max_flow_window_size(8192)
                        .with_retransmit_after(core::time::Duration::from_micros(83_333))
                        .with_max_retries(12)
                        .with_latency(Duration::from_millis(u64::from(LOCAL_SRT_LATENCY_MS))),
                    srt_io_config(),
                    broadcast_net::net::UdpOptions::new(),
                ),
            )
            .await
            .unwrap();
            tx.send(listener.local_addr().unwrap().port()).unwrap();
            let mut socket = listener.accept().await.unwrap();
            for d in &datagrams {
                socket.send(d).await.unwrap();
                tokio::time::sleep(SEND_INTERVAL).await;
            }
            tokio::time::sleep(Duration::from_millis(u64::from(LOCAL_SRT_LATENCY_MS) + 600)).await;
        });
    });
    let port = rx.recv().unwrap();
    let mut config = config_with_seed(test_harness::client::config());
    config.srt.latency = Duration::from_millis(u64::from(LOCAL_SRT_LATENCY_MS));
    let mut host = WireHost::open(&format!("srt://127.0.0.1:{port}"), config);
    let finished = host.run_until(RUN_DEADLINE, |h| {
        h.closes >= 1 && h.count(|e| matches!(e, Event::Sample { .. })) > 0
    });
    server.join().unwrap();
    assert!(finished, "the stream never ended");
    assert_eq!(host.replay().samples(), want);
    assert_eq!(host.session.datagram_stats().lost, 0);
}

fn libsrt_stream_is_intact(passphrase: Option<&str>, key_length: SrtKeyLength, test: &str) {
    if !libsrt_available() {
        return;
    }
    let Some(ts) = test_fixtures::require_bytes(LIVE_CAPTURE, test) else {
        return;
    };
    let ts = &ts[..LIVE_PREFIX_BYTES / TS_PACKET * TS_PACKET];
    let want: BTreeMap<(String, Option<i64>), u64> = delivering_baseline(ts)
        .into_iter()
        .map(|s| ((s.track, s.dts), s.hash))
        .collect();
    let srt_port = free_udp_port();
    let src = UdpSocket::bind("127.0.0.1:0").unwrap();
    let src_port = free_udp_port();
    let mut cmd = Command::new(test_fixtures::process::tool("srt-live-transmit"));
    let mut listen = format!("srt://:{srt_port}?latency={LOCAL_SRT_LATENCY_MS}");
    if let Some(p) = passphrase {
        listen.push_str(&format!(
            "&passphrase={p}&pbkeylen={}",
            key_length_bytes(key_length)
        ));
    }
    let _libsrt = KillOnDrop(
        cmd.arg("-loglevel:error")
            .arg(format!("-chunk:{}", PAYLOAD_PACKETS * TS_PACKET))
            .arg(format!("udp://:{src_port}"))
            .arg(listen)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn srt-live-transmit"),
    );
    let mut config = config_with_seed(delivering(test_harness::client::config()));
    config.srt.latency = Duration::from_millis(u64::from(LOCAL_SRT_LATENCY_MS));
    if let Some(p) = passphrase {
        config.srt.encryption = Some(SrtEncryption::new(p, key_length));
    }
    let mut host = WireHost::open(&format!("srt://127.0.0.1:{srt_port}"), config);
    let datagrams = ts_datagrams(ts, PAYLOAD_PACKETS);
    let connected = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let feeder_connected = connected.clone();
    let feeder = std::thread::spawn(move || {
        // libsrt drops what its UDP source sees until its SRT side has connected.
        while !feeder_connected.load(std::sync::atomic::Ordering::Relaxed) {
            let _ = src.send_to(&[SYNC_MARKER; SYNC_LEN], ("127.0.0.1", src_port));
            std::thread::sleep(SYNC_INTERVAL);
        }
        for d in &datagrams {
            let _ = src.send_to(d, ("127.0.0.1", src_port));
            std::thread::sleep(SEND_INTERVAL);
        }
    });
    host.run_until(RUN_DEADLINE, |h| {
        if h.session.datagram_stats().malformed > 0 {
            connected.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        feeder.is_finished()
    });
    connected.store(true, std::sync::atomic::Ordering::Relaxed);
    host.run_until(DRAIN, |_| false);
    feeder.join().unwrap();
    let samples = host.replay().samples();
    assert!(
        samples.len() * 5 >= want.len(),
        "{test}: only {} of {} samples arrived ({:?})",
        samples.len(),
        want.len(),
        host.session.datagram_stats()
    );
    let mut wrong = 0;
    for s in &samples {
        match want.get(&(s.track.clone(), s.dts)) {
            Some(h) if *h == s.hash => {}
            _ => wrong += 1,
        }
    }
    assert_eq!(wrong, 0, "{test}: {wrong} samples differ from the source");
    assert_eq!(host.session.datagram_stats().undecryptable, 0);
}

fn key_length_bytes(k: SrtKeyLength) -> usize {
    match k {
        SrtKeyLength::Aes128 => 16,
        SrtKeyLength::Aes192 => 24,
        _ => 32,
    }
}

#[test]
fn the_caller_plays_a_libsrt_listener_clear() {
    libsrt_stream_is_intact(None, SrtKeyLength::Aes128, "libsrt clear");
}

#[test]
fn the_caller_decrypts_a_libsrt_listener_stream_for_every_key_length() {
    for k in [
        SrtKeyLength::Aes128,
        SrtKeyLength::Aes192,
        SrtKeyLength::Aes256,
    ] {
        libsrt_stream_is_intact(Some(PASSPHRASE), k, &format!("libsrt {k}"));
    }
}

#[test]
fn a_wrong_passphrase_is_refused_by_libsrt() {
    if !libsrt_available() {
        return;
    }
    let srt_port = free_udp_port();
    let src_port = free_udp_port();
    let _libsrt = KillOnDrop(
        Command::new(test_fixtures::process::tool("srt-live-transmit"))
            .arg("-loglevel:error")
            .arg(format!("udp://:{src_port}"))
            .arg(format!(
                "srt://:{srt_port}?passphrase={PASSPHRASE}&pbkeylen=16"
            ))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn srt-live-transmit"),
    );
    let mut config = config_with_seed(test_harness::client::config());
    config.srt.encryption = Some(SrtEncryption::new(
        "another-passphrase-xyz",
        SrtKeyLength::Aes128,
    ));
    let mut host = WireHost::open(&format!("srt://127.0.0.1:{srt_port}"), config);
    let refused = host.run_until(Duration::from_secs(10), |h| {
        h.count(|e| {
            matches!(
                e,
                Event::Error {
                    kind: broadcast_client::ErrorKind::SrtRejected { .. },
                    ..
                }
            )
        }) > 0
    });
    assert!(refused, "libsrt did not refuse the wrong passphrase");
}

const DROP_EVERY: u64 = 25;
const PROXY_POLL: Duration = Duration::from_millis(20);

struct LossyProxy {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    threads: Vec<std::thread::JoinHandle<()>>,
    pub port: u16,
    pub dropped: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

impl LossyProxy {
    fn start(upstream_port: u16) -> Self {
        use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
        use std::sync::{Arc, Mutex};
        let front = UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = front.local_addr().unwrap().port();
        let back = UdpSocket::bind("127.0.0.1:0").unwrap();
        back.connect(("127.0.0.1", upstream_port)).unwrap();
        front.set_read_timeout(Some(PROXY_POLL)).unwrap();
        back.set_read_timeout(Some(PROXY_POLL)).unwrap();
        let client = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let dropped = Arc::new(AtomicU64::new(0));
        let (front_b, back_b) = (front.try_clone().unwrap(), back.try_clone().unwrap());
        let (c1, s1) = (client.clone(), stop.clone());
        let up = std::thread::spawn(move || {
            let mut buf = [0u8; 2048];
            while !s1.load(Ordering::Relaxed) {
                if let Ok((n, from)) = front.recv_from(&mut buf) {
                    *c1.lock().unwrap() = Some(from);
                    let _ = back.send(&buf[..n]);
                }
            }
        });
        let (c2, s2, d2) = (client, stop.clone(), dropped.clone());
        let down = std::thread::spawn(move || {
            let mut buf = [0u8; 2048];
            let mut data_seen = 0u64;
            while !s2.load(Ordering::Relaxed) {
                if let Ok(n) = back_b.recv(&mut buf) {
                    let is_data = buf[0] & 0x80 == 0;
                    if is_data {
                        data_seen += 1;
                        if data_seen % DROP_EVERY == 7 {
                            d2.fetch_add(1, Ordering::Relaxed);
                            continue;
                        }
                    }
                    if let Some(to) = *c2.lock().unwrap() {
                        let _ = front_b.send_to(&buf[..n], to);
                    }
                }
            }
        });
        Self {
            stop,
            threads: vec![up, down],
            port,
            dropped,
        }
    }
}

impl Drop for LossyProxy {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        for t in self.threads.drain(..) {
            let _ = t.join();
        }
    }
}

#[test]
fn libsrt_retransmissions_repair_a_lossy_link() {
    let test = "libsrt lossy link";
    if !libsrt_available() {
        return;
    }
    let Some(ts) = test_fixtures::require_bytes(LIVE_CAPTURE, test) else {
        return;
    };
    let ts = &ts[..LIVE_PREFIX_BYTES / TS_PACKET * TS_PACKET];
    let want: BTreeMap<(String, Option<i64>), u64> = delivering_baseline(ts)
        .into_iter()
        .map(|s| ((s.track, s.dts), s.hash))
        .collect();
    let srt_port = free_udp_port();
    let src = UdpSocket::bind("127.0.0.1:0").unwrap();
    let src_port = free_udp_port();
    let _libsrt = KillOnDrop(
        Command::new(test_fixtures::process::tool("srt-live-transmit"))
            .arg("-loglevel:error")
            .arg(format!("-chunk:{}", PAYLOAD_PACKETS * TS_PACKET))
            .arg(format!("udp://:{src_port}"))
            .arg(format!("srt://:{srt_port}?latency={LOCAL_SRT_LATENCY_MS}"))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn srt-live-transmit"),
    );
    let proxy = LossyProxy::start(srt_port);
    let mut config = config_with_seed(delivering(test_harness::client::config()));
    config.srt.latency = Duration::from_millis(u64::from(LOCAL_SRT_LATENCY_MS));
    let mut host = WireHost::open(&format!("srt://127.0.0.1:{}", proxy.port), config);
    let datagrams = ts_datagrams(ts, PAYLOAD_PACKETS);
    let connected = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let feeder_connected = connected.clone();
    let feeder = std::thread::spawn(move || {
        // libsrt drops what its UDP source sees until its SRT side has connected.
        while !feeder_connected.load(std::sync::atomic::Ordering::Relaxed) {
            let _ = src.send_to(&[SYNC_MARKER; SYNC_LEN], ("127.0.0.1", src_port));
            std::thread::sleep(SYNC_INTERVAL);
        }
        for d in &datagrams {
            let _ = src.send_to(d, ("127.0.0.1", src_port));
            std::thread::sleep(SEND_INTERVAL);
        }
    });
    host.run_until(RUN_DEADLINE, |h| {
        if h.session.datagram_stats().malformed > 0 {
            connected.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        feeder.is_finished()
    });
    connected.store(true, std::sync::atomic::Ordering::Relaxed);
    host.run_until(DRAIN, |_| false);
    feeder.join().unwrap();
    let dropped = proxy.dropped.load(std::sync::atomic::Ordering::Relaxed);
    let samples = host.replay().samples();
    assert!(dropped >= 10, "the proxy dropped only {dropped} packets");
    assert!(
        samples.len() * 5 >= want.len() * 4,
        "{} of {}",
        samples.len(),
        want.len()
    );
    assert!(
        samples
            .iter()
            .all(|s| want.get(&(s.track.clone(), s.dts)) == Some(&s.hash)),
        "a repaired stream must be byte-identical to the source"
    );
    let stats = host.session.datagram_stats();
    assert!(
        stats.lost * 4 <= dropped,
        "libsrt's retransmissions must recover most of the {dropped} dropped packets: {stats:?}"
    );
}

fn srt_io_config() -> srt_runtime::io::IoConfig {
    use core::time::Duration;
    srt_runtime::io::IoConfig::for_profile(broadcast_core::Profile::Headend)
        .with_max_datagram(1500)
        .with_timeouts(
            broadcast_net::timeouts::Timeouts::for_profile(broadcast_core::Profile::Headend)
                .with_connect(Duration::from_secs(10))
                .with_handshake(Duration::from_secs(5))
                .with_read_idle(Duration::from_secs(5))
                .with_write(Duration::from_secs(5)),
        )
        .with_cadence(srt_runtime::link::LinkCadence {
            handshake_retransmit: Duration::from_millis(250),
            keepalive: Duration::from_secs(1),
            km_resend: Duration::from_millis(500),
            kmreq_min_interval: Duration::from_millis(100),
        })
        .with_listener(
            srt_runtime::io::ListenerLimits::for_profile(broadcast_core::Profile::Headend)
                .with_max_pending(1024)
                .with_pending_tick(Duration::from_millis(100))
                .with_cookie_key_rotation(Duration::from_secs(60))
                .with_recent_accept_ttl(Duration::from_secs(10)),
        )
        .with_arq(test_harness::client::srt_arq_bounds())
        .with_drift_sample_count(1000)
        .with_channels(srt_runtime::io::ChannelCapacities {
            rx: core::num::NonZeroUsize::new(4096).expect("non-zero"),
            unrouted: core::num::NonZeroUsize::new(1024).expect("non-zero"),
            send: core::num::NonZeroUsize::new(1024).expect("non-zero"),
            deliver: core::num::NonZeroUsize::new(4096).expect("non-zero"),
            accept: core::num::NonZeroUsize::new(64).expect("non-zero"),
        })
        .with_max_bw(srt_runtime::livecc::MaxBwConfig::Set(125_000_000))
        .with_close(srt_runtime::io::CloseTimings::for_profile(
            broadcast_core::Profile::Server,
        ))
}
