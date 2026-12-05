//! SRT push delivers ONE continuous MPEG-2 TS, not one restarted TS per frame
//! (issue #1024, audit r07-C1).
//!
//! Before the fix every pushed sample went through a fresh one-shot
//! a one-shot TS mux, so the receiver saw PAT/PMT before every frame, the
//! continuity counters restarting at 0 and the same PTS/PCR on every frame.
//! Here a committed fixture is demuxed, fed through the **real**
//! `PushTransportEgress<SrtTransport>` one sample at a time (exactly what a
//! live push output does) into a loopback `SrtListener`, and the bytes the
//! listener receives are checked with
//!
//! - a minimal independent packet walker: continuity counters valid on every
//!   PID, PAT/PMT no more often than the repetition interval (and at least
//!   every 500 ms), per-PID DTS strictly monotonic and equal to the source
//!   timeline (including the cross-track offset), and
//! - the independent ETSI TR 101 290 monitor (`dvb-conformance`).
//!
//! A sample-by-sample feed must also equal a whole-`Media` mux packet for
//! packet on every PID; only the PAT/PMT placement may differ.

use std::collections::BTreeMap;
use std::time::Duration;

use dvb_conformance::{ConformanceMonitor, Indicator};
use media_plane::PushEgress;
use media_plane::SampleCursorItem;
use mpeg_ts::ts::TsPacket;
use multimux::push::{PushTransport, SrtTransport, SrtTransportConfig};
use srt_runtime::io::{SocketStats, SrtListener, SrtSocketConfig};
use test_harness::collect::Collected as Media;
use transmux::mux_stage::{MuxInput, MuxOutput};
use transmux::{DEFAULT_PSI_INTERVAL, Sample, TsMuxStage};

const PKT: usize = 188;
const PAT_PID: u16 = 0x0000;
const PMT_PID: u16 = 0x1000;
const TS_HZ: i128 = 90_000;
/// Negotiated TSBPD latency: long enough that a scheduler stall on a loaded
/// machine delays a packet far less than the too-late drop threshold
/// (1.25 x latency), so a starved runtime cannot drop payload behind the
/// continuity-count check.
const LATENCY_MS: u64 = 3000;
/// Deadline for the source's exact end-of-stream byte count. A timeout fails
/// loudly with the bytes received instead of silently ending the capture.
const GUARD: Duration = Duration::from_secs(60);
/// The PSI interval the default muxer promises, plus one sample of slack.
const PSI_BOUND_TICKS: u64 = 500 * 90;

fn fixture(rel: &str) -> Vec<u8> {
    let p = test_fixtures::root().join(rel);
    std::fs::read(&p).unwrap_or_else(|e| panic!("fixture {rel}: {e}"))
}

fn demux(rel: &str) -> Media {
    test_harness::collect::media_from_ts(&fixture(rel)).expect("demux")
}

/// Every sample of `media`, in decode order across tracks (what a live feed
/// delivers), as `(track index, sample)`.
fn interleaved(media: &Media) -> Vec<(usize, Sample)> {
    let mut all: Vec<(i128, usize, Sample)> = Vec::new();
    for (ti, t) in media.tracks.iter().enumerate() {
        let ts = i128::from(t.spec.timescale.get());
        for s in &t.samples {
            let dts = i128::from(s.timing.and_then(|t| t.dts()).expect("timed sample"));
            all.push((dts * TS_HZ / ts, ti, s.clone()));
        }
    }
    all.sort_by_key(|(k, ti, _)| (*k, *ti));
    all.into_iter().map(|(_, ti, s)| (ti, s)).collect()
}

struct Pkt<'a>(&'a [u8]);

impl Pkt<'_> {
    fn pid(&self) -> u16 {
        (u16::from(self.0[1] & 0x1F) << 8) | u16::from(self.0[2])
    }
    fn pusi(&self) -> bool {
        self.0[1] & 0x40 != 0
    }
    fn cc(&self) -> u8 {
        self.0[3] & 0x0F
    }
    fn has_payload(&self) -> bool {
        self.0[3] & 0x10 != 0
    }
    fn pcr90(&self) -> Option<u64> {
        let af = TsPacket::parse(self.0).ok()?.adaptation_field()?.ok()?;
        Some(af.pcr?.base())
    }
    fn payload(&self) -> &[u8] {
        let start = if self.0[3] & 0x20 != 0 {
            5 + usize::from(self.0[4])
        } else {
            4
        };
        &self.0[start.min(PKT)..]
    }
}

fn packets(ts: &[u8]) -> Vec<Pkt<'_>> {
    assert_eq!(ts.len() % PKT, 0, "received bytes are whole TS packets");
    ts.chunks_exact(PKT)
        .map(|c| {
            assert_eq!(c[0], 0x47, "sync byte");
            Pkt(c)
        })
        .collect()
}

fn read_ts33(b: &[u8]) -> u64 {
    (u64::from(b[0] >> 1) & 0x07) << 30
        | u64::from(b[1]) << 22
        | (u64::from(b[2]) >> 1) << 15
        | u64::from(b[3]) << 7
        | u64::from(b[4]) >> 1
}

/// `(pts, dts)` of the PES that starts in `p` (DTS falls back to PTS).
fn pes_times(p: &Pkt<'_>) -> Option<(u64, u64)> {
    let pl = p.payload();
    if !p.pusi() || pl.len() < 14 || pl[..3] != [0, 0, 1] {
        return None;
    }
    let flags = pl[7] >> 6;
    if flags < 2 {
        return None;
    }
    let pts = read_ts33(&pl[9..14]);
    let dts = if flags == 3 {
        read_ts33(&pl[14..19])
    } else {
        pts
    };
    Some((pts, dts))
}

fn assert_cc_valid(ts: &[u8]) {
    let mut last: BTreeMap<u16, u8> = BTreeMap::new();
    for (i, p) in packets(ts).iter().enumerate() {
        if let Some(&prev) = last.get(&p.pid()) {
            let want = if p.has_payload() {
                (prev + 1) & 0x0F
            } else {
                prev
            };
            assert_eq!(p.cc(), want, "pid {:#x} packet {i}: CC broke", p.pid());
        }
        last.insert(p.pid(), p.cc());
    }
}

/// PCR-clock time (90 kHz) of each PAT start.
fn pat_times(ts: &[u8]) -> Vec<u64> {
    let mut now = 0u64;
    let mut out = Vec::new();
    for p in packets(ts) {
        if let Some(t) = p.pcr90() {
            now = t;
        }
        if p.pid() == PAT_PID && p.pusi() {
            out.push(now);
        }
    }
    out
}

/// Per-PID packet lists with PAT/PMT and PCR-only packets dropped.
fn es_packets(ts: &[u8]) -> BTreeMap<u16, Vec<Vec<u8>>> {
    let mut m: BTreeMap<u16, Vec<Vec<u8>>> = BTreeMap::new();
    for p in packets(ts) {
        if p.pid() == PAT_PID || p.pid() == PMT_PID || !p.has_payload() {
            continue;
        }
        m.entry(p.pid()).or_default().push(p.0.to_vec());
    }
    m
}

/// Push `samples` through the real SRT push egress into a loopback listener
/// and return every byte the listener received.
async fn push_over_srt(
    media: &Media,
    samples: &[(usize, Sample)],
    expected_len: usize,
) -> (Vec<u8>, SocketStats) {
    let mut listener = SrtListener::bind(
        "127.0.0.1:0".parse::<std::net::SocketAddr>().unwrap(),
        SrtSocketConfig::new(
            multimux::client_defaults::srt_handshake_config(),
            srt_io_config(),
            broadcast_net::net::UdpOptions::new(),
        ),
    )
    .await
    .expect("bind");
    let bound = listener.local_addr().expect("addr");

    let receiver = tokio::spawn(async move {
        let mut sock = tokio::time::timeout(GUARD, listener.accept())
            .await
            .expect("accept must not hang")
            .expect("accept");
        let deadline = tokio::time::Instant::now() + GUARD;
        let mut got = Vec::new();
        while got.len() < expected_len {
            match tokio::time::timeout_at(deadline, sock.recv()).await {
                Ok(Ok(Some(data))) => got.extend_from_slice(&data),
                Ok(Ok(None)) => panic!("sender closed after {} of {expected_len} bytes", got.len()),
                Ok(Err(e)) => panic!("recv failed: {e}"),
                Err(_) => panic!(
                    "receiver never reached end of stream: {} of {expected_len} bytes ({} packets)",
                    got.len(),
                    got.len() / PKT
                ),
            }
        }
        let stats = sock.stats();
        (got, stats)
    });

    let url = format!("srt://{bound}?latency={LATENCY_MS}");
    let transport = tokio::time::timeout(
        GUARD,
        SrtTransport::connect(&url, &SrtTransportConfig::default()),
    )
    .await
    .expect("connect must not hang")
    .expect("connect");
    let mut egress = multimux::push::PushTransportEgress::new(transport);
    let specs: Vec<_> = media.tracks.iter().map(|t| t.spec.clone()).collect();
    let ids = specs.iter().map(|s| s.track_id).collect::<Vec<_>>();
    assert!(matches!(
        egress.negotiate(&specs),
        media_plane::NegotiationOutcome::Accepted(_)
    ));
    for (ti, sample) in samples {
        let item = SampleCursorItem::Timed {
            track_id: ids[*ti],
            sample: sample.clone(),
        };
        egress.send(&item).expect("encode");
        egress.flush_transmit().await.expect("flush");
    }
    egress.flush_mux().await.expect("flush held packets");
    egress.flush_transmit().await.expect("flush");
    tokio::time::timeout(GUARD, receiver)
        .await
        .expect("receiver must finish")
        .expect("receiver task")
}

/// Source timeline in 90 kHz relative to the earliest first DTS.
fn expected_dts(media: &Media) -> Vec<Vec<f64>> {
    let origin = media
        .tracks
        .iter()
        .map(|t| {
            let d = t.samples[0].timing.and_then(|t| t.dts()).unwrap() as f64;
            d * 90_000.0 / f64::from(t.spec.timescale.get())
        })
        .fold(f64::MAX, f64::min);
    media
        .tracks
        .iter()
        .map(|t| {
            t.samples
                .iter()
                .map(|s| {
                    s.timing.and_then(|t| t.dts()).unwrap() as f64 * 90_000.0
                        / f64::from(t.spec.timescale.get())
                        - origin
                })
                .collect()
        })
        .collect()
}

async fn check_fixture(rel: &str) {
    let media = demux(rel);
    assert!(media.tracks.len() >= 2, "{rel}: want video+audio");
    let samples = interleaved(&media);
    let whole = mux_ts(&media);
    let (got, stats) = push_over_srt(&media, &samples, whole.len()).await;
    assert!(!got.is_empty(), "{rel}: nothing received");
    assert_eq!(
        got.len(),
        whole.len(),
        "{rel}: SRT delivered a partial stream"
    );
    // TSBPD silently skips packets that arrive past their play time by more
    // than the too-late threshold, which under a starved runtime is expected
    // live SRT behaviour, not push-path loss. The large negotiated latency
    // above exists so that cannot happen here: a non-zero counter is a real
    // drop and would make the continuity-count check below fail for the
    // wrong reason. The receiver now waits for the source's exact byte count,
    // so an idle gap cannot truncate the tail.
    assert_eq!(
        stats,
        SocketStats::default(),
        "{rel}: the receiver dropped payload, so the CC check cannot judge the push path"
    );

    // 1. Continuity counters valid on every PID across the whole push.
    assert_cc_valid(&got);

    // 2. PAT/PMT: not per frame, but at least every 500 ms of media time.
    let pats = pat_times(&got);
    assert!(
        pats.len() * 4 < samples.len(),
        "{rel}: {} PATs for {} samples — PSI per frame",
        pats.len(),
        samples.len()
    );
    let max_gap = pats.windows(2).map(|w| w[1] - w[0]).max().unwrap_or(0);
    assert!(max_gap <= PSI_BOUND_TICKS, "{rel}: PAT gap {max_gap} ticks");
    assert_eq!(
        pats.len(),
        packets(&got)
            .iter()
            .filter(|p| p.pid() == PMT_PID && p.pusi())
            .count(),
        "{rel}: PAT/PMT travel together"
    );

    // 3. Per-PID DTS strictly monotonic and equal to the source timeline,
    //    including the cross-track offset (one shared origin).
    let mut by_pid: BTreeMap<u16, Vec<(u64, u64)>> = BTreeMap::new();
    for p in packets(&got) {
        if let Some(t) = pes_times(&p) {
            by_pid.entry(p.pid()).or_default().push(t);
        }
    }
    assert_eq!(by_pid.len(), media.tracks.len(), "{rel}: one PID per track");
    let want = expected_dts(&media);
    let mut shift: Option<f64> = None;
    for (times, want_t) in by_pid.values().zip(&want) {
        assert_eq!(times.len(), want_t.len(), "{rel}: one PES per sample");
        assert!(
            times.windows(2).all(|w| w[1].1 > w[0].1),
            "{rel}: DTS not strictly monotonic"
        );
        for ((_, dts), w) in times.iter().zip(want_t) {
            let s = *dts as f64 - w;
            let base = *shift.get_or_insert(s);
            assert!(
                (s - base).abs() <= 1.5,
                "{rel}: DTS {dts} off the source timeline (shift {s} vs {base})"
            );
        }
    }

    // 4. Independent TR 101 290 monitor: PAT/PMT/CC/CRC clean.
    let mut mon = ConformanceMonitor::new(core::num::NonZeroUsize::MAX);
    let mut now = 0u64;
    let mut bad = Vec::new();
    for p in packets(&got) {
        if let Some(t) = p.pcr90() {
            now = t;
        }
        let at = Duration::from_micros(now * 1_000_000 / 90_000);
        for ev in mon.feed(p.0, at) {
            if matches!(
                ev.indicator,
                Indicator::PatError2
                    | Indicator::PmtError2
                    | Indicator::ContinuityCountError
                    | Indicator::CrcError
            ) {
                bad.push(format!("{:?} {}", ev.indicator, ev.detail));
            }
        }
    }
    assert!(bad.is_empty(), "{rel}: TR 101 290: {bad:?}");

    // 5. Sample-by-sample == whole-Media, per PID, byte for byte.
    assert_eq!(
        es_packets(&got),
        es_packets(&whole),
        "{rel}: per-sample push differs from a whole-Media mux beyond PSI placement"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn srt_push_av_offset_is_one_continuous_ts() {
    check_fixture("dash/timeline/av_offset.ts").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn srt_push_h264_aac_is_one_continuous_ts() {
    check_fixture("ts/h264-aac.ts").await;
}

/// The transport-level pin without a socket: feeding the TS muxer stage sample
/// by sample is the egress path's whole behaviour.
#[test]
fn streaming_mux_sample_by_sample_equals_whole_media() {
    use broadcast_core::stage::Stage;
    let media = demux("ts/h264-aac.ts");
    let mut mux = TsMuxStage::new(
        Some(DEFAULT_PSI_INTERVAL),
        u64::MAX,
        test_harness::limits::ts_max_pcr_fill(),
    );
    for track in &media.tracks {
        Stage::feed(
            &mut mux,
            MuxInput::Track(Box::new(track.spec.clone())),
            broadcast_core::stage::Instant::ZERO,
        )
        .expect("announce");
    }
    let mut out = Vec::new();
    for (ti, s) in interleaved(&media) {
        Stage::feed(
            &mut mux,
            MuxInput::Sample {
                track: media.tracks[ti].spec.track_id,
                sample: s.clone(),
            },
            broadcast_core::stage::Instant::ZERO,
        )
        .expect("feed");
        while let Some(item) = Stage::poll(&mut mux) {
            if let MuxOutput::Bytes(chunk) = item {
                out.extend_from_slice(&chunk);
            }
        }
    }
    Stage::finish(&mut mux).expect("finish");
    while let Some(item) = Stage::poll(&mut mux) {
        if let MuxOutput::Bytes(chunk) = item {
            out.extend_from_slice(&chunk);
        }
    }
    let whole = mux_ts(&media);
    assert_eq!(out, whole, "one continuous stream, byte for byte");
    assert_cc_valid(&out);
    assert_eq!(es_packets(&out), es_packets(&whole));
}

/// Mux a whole `Media` through one TS muxer stage.
fn mux_ts(media: &Media) -> Vec<u8> {
    let mut stage = TsMuxStage::new(
        Some(DEFAULT_PSI_INTERVAL),
        u64::MAX,
        test_harness::limits::ts_max_pcr_fill(),
    );
    let out = test_harness::collect::drive(&mut stage, media, broadcast_core::stage::Instant::ZERO)
        .expect("mux to TS");
    let mut bytes = Vec::new();
    for output in out {
        if let MuxOutput::Bytes(chunk) = output {
            bytes.extend_from_slice(&chunk);
        }
    }
    bytes
}

fn srt_io_config() -> srt_runtime::io::IoConfig {
    use core::time::Duration;
    srt_runtime::io::IoConfig::new(
        1500,
        broadcast_net::timeouts::Timeouts::new(
            Duration::from_secs(10),
            Duration::from_secs(5),
            Duration::from_secs(5),
            Duration::from_secs(5),
        ),
        srt_runtime::link::LinkCadence {
            handshake_retransmit: Duration::from_millis(250),
            keepalive: Duration::from_secs(1),
            km_resend: Duration::from_millis(500),
            kmreq_min_interval: Duration::from_millis(100),
        },
        srt_runtime::io::ListenerLimits {
            max_pending: 1024,
            pending_tick: Duration::from_millis(100),
            cookie_key_rotation: Duration::from_secs(60),
            recent_accept_ttl: Duration::from_secs(10),
        },
        multimux::client_defaults::SRT_ARQ_BOUNDS,
        multimux::client_defaults::SRT_DRIFT_SAMPLE_COUNT,
        multimux::client_defaults::SRT_CHANNELS,
        srt_runtime::livecc::MaxBwConfig::Set(125_000_000),
        srt_runtime::io::CloseTimings::for_profile(broadcast_core::Profile::Server),
    )
    .expect("valid config")
}
