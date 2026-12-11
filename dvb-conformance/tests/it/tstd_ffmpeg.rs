//! H.222.0 §2.4.2 T-STD starvation on ffmpeg-generated streams.
//!
//! One AVC + MPEG-1 Layer II source is muxed twice by ffmpeg's `mpegts`
//! muxer: once with a mux rate above the streams' needs and once below it.
//! With too low a mux rate the muxer cannot deliver each access unit before
//! its DTS, so its bytes arrive (by the PCR clock) after tdn(j): the T-STD
//! must report that as EBn/Bn underflow. No packet is deleted or edited.
//! Skips loudly when ffmpeg is not installed.

use core::time::Duration;

use dvb_conformance::tstd_model::{Buffer, Event, LevelValues};
use dvb_conformance::{Config, ConformanceMonitor};
use mpeg_ts::pid::Pid;

const PACKET: usize = 188;
/// ffmpeg's default `mpegts` elementary PIDs (`-mpegts_start_pid` 0x0100).
const VIDEO: Pid = Pid::from_const(0x0100);
const AUDIO: Pid = Pid::from_const(0x0101);
/// H.264 Table A-1 level 4.0 (units of 1000 bit/s and 1000 bits).
const AVC_L4_MAX_BR: u64 = 20_000;
const AVC_L4_MAX_CPB: u64 = 25_000;
const VIDEO_RATE: &str = "1500k";
/// ffmpeg's audio PES payload target and its maximum demux-decode delay. Its
/// defaults (2930 bytes, 0.7 s) deliver 128 kbit/s audio up to 11 kB ahead
/// of decoding, far beyond the 3584-byte "other audio" Bn of H.222.0
/// §2.4.2.4 (the model reports the overflow), so both muxes ask for smaller
/// audio PES packets sent closer to their decoding time.
const PES_PAYLOAD_SIZE: &str = "1024";
const MUX_DELAY_SECS: &str = "0.15";
const AUDIO_RATE: &str = "128k";
/// Comfortably above 1.5 Mbit/s video + 128 kbit/s audio + overhead.
const COMPLIANT_MUXRATE: u64 = 3_000_000;
/// Below the video rate alone: access units must arrive after their DTS.
const STARVED_MUXRATE: u64 = 800_000;

fn mux(path: &std::path::Path, muxrate: u64) -> bool {
    let mut command = std::process::Command::new(test_fixtures::process::tool("ffmpeg"));
    command
        .args([
            "-y",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=640x360:rate=25:duration=6",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=1000:sample_rate=48000:duration=6",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-x264-params",
            "nal-hrd=cbr",
            "-b:v",
            VIDEO_RATE,
            "-minrate",
            VIDEO_RATE,
            "-maxrate",
            VIDEO_RATE,
            "-bufsize",
            VIDEO_RATE,
            "-c:a",
            "mp2",
            "-b:a",
            AUDIO_RATE,
            "-f",
            "mpegts",
            "-pes_payload_size",
            PES_PAYLOAD_SIZE,
            "-muxdelay",
            MUX_DELAY_SECS,
            "-muxrate",
        ])
        .arg(muxrate.to_string())
        .arg(path);
    let output = test_fixtures::process::output_bounded(&mut command, Duration::from_secs(120))
        .expect("run ffmpeg");
    assert!(output.status.success(), "ffmpeg failed: {output:?}");
    true
}

struct Outcome {
    findings: Vec<Event>,
    ebn_peak: Option<u64>,
    mbn_peak: Option<u64>,
    bn_peak: Option<u64>,
}

fn monitor(data: &[u8], muxrate: u64) -> Outcome {
    let config = Config::for_profile(broadcast_core::Profile::Device)
        .with_tstd_levels(LevelValues::unknown().with_avc(AVC_L4_MAX_BR, AVC_L4_MAX_CPB))
        .with_tstd_reporting();
    let mut monitor = ConformanceMonitor::with_config(config);
    let mut findings = Vec::new();
    let byte_rate = muxrate / 8;
    for (index, packet) in data.chunks_exact(PACKET).enumerate() {
        let t = Duration::from_micros((index * PACKET) as u64 * 1_000_000 / byte_rate);
        for event in monitor.feed(packet, t) {
            if let Some(finding) = &event.tstd {
                findings.push(finding.clone());
            }
        }
    }
    let model = monitor.main_tstd();
    Outcome {
        findings,
        ebn_peak: model.peak_occupancy(VIDEO, Buffer::Ebn),
        mbn_peak: model.peak_occupancy(VIDEO, Buffer::Mbn),
        bn_peak: model.peak_occupancy(AUDIO, Buffer::Bn),
    }
}

fn underflows(findings: &[Event]) -> Vec<&Event> {
    findings
        .iter()
        .filter(|f| matches!(f, Event::Underflow { .. }))
        .collect()
}

#[test]
fn rate_starved_mux_underflows_and_compliant_twin_does_not() {
    if !test_fixtures::process::tool_available("ffmpeg", "-version") {
        eprintln!("SKIP rate_starved_mux_underflows_and_compliant_twin_does_not: ffmpeg not found");
        return;
    }
    let scratch = test_fixtures::process::scratch_dir("tstd-ffmpeg");
    let compliant_path = scratch.path().join("compliant.ts");
    let starved_path = scratch.path().join("starved.ts");
    assert!(mux(&compliant_path, COMPLIANT_MUXRATE));
    assert!(mux(&starved_path, STARVED_MUXRATE));
    let compliant = std::fs::read(&compliant_path).expect("read compliant mux");
    let starved = std::fs::read(&starved_path).expect("read starved mux");

    let good = monitor(&compliant, COMPLIANT_MUXRATE);
    eprintln!(
        "compliant: EBn peak {:?}, MBn peak {:?}, Bn peak {:?}",
        good.ebn_peak, good.mbn_peak, good.bn_peak
    );
    assert!(
        good.ebn_peak.is_some_and(|peak| peak > 0),
        "EBn never filled"
    );
    assert!(good.bn_peak.is_some_and(|peak| peak > 0), "Bn never filled");
    assert!(
        good.findings
            .iter()
            .all(|f| !matches!(f, Event::Underflow { .. } | Event::Overflow { .. })),
        "compliant mux must not under- or overflow: {:?}",
        good.findings
    );

    let bad = monitor(&starved, STARVED_MUXRATE);
    let starved_underflows = underflows(&bad.findings);
    eprintln!(
        "starved: {} underflows, first {:?}",
        starved_underflows.len(),
        starved_underflows.first()
    );
    assert!(
        starved_underflows.iter().any(|f| matches!(
            f,
            Event::Underflow { buffer: Buffer::Ebn, pid, .. } if *pid == VIDEO
        )),
        "a mux rate below the video rate must underflow EBn: {:?}",
        bad.findings
    );
}
