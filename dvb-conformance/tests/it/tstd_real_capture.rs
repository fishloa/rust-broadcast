//! The H.222.0 §2.4.2 main-buffer model through `ConformanceMonitor` on real
//! broadcast captures, one program at a time (§2.4.2.3). Every modelled
//! stream must fill its buffers to a level its bit rate makes plausible, and
//! the peaks are printed.

use core::time::Duration;

use broadcast_core::Parse;
use dvb_conformance::tstd_model::{Buffer, Event, LevelValues, Unmodelled};
use dvb_conformance::{Config, ConformanceMonitor};
use dvb_si::tables::pat::PatSection;
use mpeg_ts::ts::TsPacket;

const TS_PACKET: usize = 188;

// Level tables are not in H.222.0; these are the published rows, cited:
// H.262 Table 8-13/8-14, Main Profile @ Main Level: Rmax = 15 000 000 bit/s,
// VBVmax = 1 835 008 bits. H.264 Table A-1, level 4.0: MaxBR = 20 000 and
// MaxCPB = 25 000 (units of 1000 bit/s and 1000 bits). Every AVC stream in
// these captures signals level 4.0.
const MPEG2_MP_ML_RMAX_BPS: u64 = 15_000_000;
const MPEG2_MP_ML_VBVMAX_BITS: u64 = 1_835_008;
const AVC_L4_MAX_BR: u64 = 20_000;
const AVC_L4_MAX_CPB: u64 = 25_000;

fn levels() -> LevelValues {
    LevelValues::unknown()
        .with_mpeg2(MPEG2_MP_ML_RMAX_BPS, MPEG2_MP_ML_VBVMAX_BITS)
        .with_avc(AVC_L4_MAX_BR, AVC_L4_MAX_CPB)
}

fn read_capture(name: &str) -> Option<Vec<u8>> {
    let path = test_fixtures::require(name, "tstd_real_capture")?;
    let mut data = std::fs::read(path).expect("read capture");
    data.truncate(data.len() / TS_PACKET * TS_PACKET);
    Some(data)
}

fn program_numbers(data: &[u8]) -> Vec<u16> {
    data.chunks_exact(TS_PACKET)
        .filter_map(|packet| {
            let packet = TsPacket::parse(packet).ok()?;
            if packet.header.pid.value() != 0 || !packet.header.pusi {
                return None;
            }
            let payload = packet.payload?;
            let section = payload.get(usize::from(*payload.first()?) + 1..)?;
            let length =
                (usize::from(*section.get(1)? & 0x0F) << 8) | usize::from(*section.get(2)?);
            PatSection::parse(section.get(..length + 3)?).ok()
        })
        .next()
        .map(|pat| {
            pat.entries
                .iter()
                .map(|entry| entry.program_number)
                .filter(|&number| number != 0)
                .collect()
        })
        .unwrap_or_default()
}

#[derive(Debug, Default)]
struct Totals {
    video: usize,
    audio: usize,
}

/// Run one program of `name` and check every modelled stream's peaks.
fn check_program(name: &str, data: &[u8], program: u16, totals: &mut Totals) {
    let config = Config::for_profile(broadcast_core::Profile::Server)
        .with_tstd_levels(levels())
        .with_tstd_reporting()
        .with_tstd_program(program);
    let mut monitor = ConformanceMonitor::with_config(config);
    let mut findings = Vec::new();
    for (index, packet) in data.chunks_exact(TS_PACKET).enumerate() {
        monitor.feed(packet, Duration::from_micros(index as u64));
        findings.extend_from_slice(monitor.tstd_findings());
    }
    let model = monitor.main_tstd();
    for pid in model.stream_pids().collect::<Vec<_>>() {
        if let Some(ebn) = model.peak_occupancy(pid, Buffer::Ebn) {
            let mbn = model.peak_occupancy(pid, Buffer::Mbn).unwrap_or(0);
            let ebs = model.buffer_capacity(pid, Buffer::Ebn).unwrap_or(0);
            let mbs = model.buffer_capacity(pid, Buffer::Mbn).unwrap_or(0);
            eprintln!(
                "{name} program {program} PID 0x{:04X}: EBn peak {ebn} / {ebs}, MBn peak {mbn} / {mbs}",
                pid.value()
            );
            // A 2-8 Mbit/s broadcast AVC stream buffers about 0.3-1.5 s of
            // video ahead of decoding: 75 kB to 1.5 MB in EBn. Each packet's
            // payload enters MBn when the packet is complete, so MBn holds at
            // least one TS payload (184 bytes) and, as the transport rate is
            // close to Rbxn = 24 Mbit/s, never more than MBSn.
            assert!(
                (75_000..=1_500_000).contains(&ebn),
                "{name} 0x{:04X}: EBn peak {ebn} outside 75 kB..1.5 MB",
                pid.value()
            );
            assert!(
                (184..=mbs).contains(&mbn),
                "{name} 0x{:04X}: MBn peak {mbn} outside 184..{mbs}",
                pid.value()
            );
            totals.video += 1;
        }
        if let Some(bn) = model.peak_occupancy(pid, Buffer::Bn) {
            let bs = model.buffer_capacity(pid, Buffer::Bn).unwrap_or(0);
            eprintln!(
                "{name} program {program} PID 0x{:04X}: Bn peak {bn} / {bs}",
                pid.value()
            );
            // At least one audio frame with its PES header (a 96 kbit/s
            // MPEG-1 Layer II frame at 48 kHz is 288 bytes) and at most BSn.
            assert!(
                (288..=bs).contains(&bn),
                "{name} 0x{:04X}: Bn peak {bn} outside 288..{bs}",
                pid.value()
            );
            totals.audio += 1;
        }
    }
    let faults: Vec<&Event> = findings
        .iter()
        .filter(|f| !matches!(f, Event::Unmodelled { .. }))
        .collect();
    for fault in &faults {
        eprintln!("{name} program {program}: {fault:?}");
    }
    assert!(faults.is_empty(), "{name} program {program}: {faults:?}");
    let unexpected: Vec<&Event> = findings
        .iter()
        .filter(|f| {
            !matches!(
                f,
                Event::Unmodelled {
                    reason: Unmodelled::MissingBufferSize | Unmodelled::Scrambled,
                    ..
                }
            )
        })
        .filter(|f| matches!(f, Event::Unmodelled { .. }))
        .collect();
    assert!(
        unexpected.is_empty(),
        "{name} program {program}: unexpected unmodelled reason {unexpected:?}"
    );
}

fn check_capture(name: &str, video: usize, audio: usize) {
    let Some(data) = read_capture(name) else {
        return;
    };
    let mut totals = Totals::default();
    let programs = program_numbers(&data);
    assert!(!programs.is_empty(), "{name}: no PAT");
    for program in programs {
        check_program(name, &data, program, &mut totals);
    }
    assert_eq!(
        (totals.video, totals.audio),
        (video, audio),
        "{name}: modelled video and audio streams"
    );
}

#[test]
fn france2_avc_and_eac3() {
    check_capture("ts/france2.ts", 1, 3);
}

#[test]
fn tnt_video_head() {
    check_capture("ts/france-tnt-uhf32-video-head-6-mb.ts", 5, 12);
}

#[test]
fn tnt_video_w30() {
    check_capture("ts/france-tnt-uhf32-video-w30-mb-10-mb.ts", 5, 12);
}

#[test]
fn hotbird_mpeg2_and_mpeg_audio() {
    check_capture("ts/hotbird-mhp-video-head-6-mb.ts", 0, 7);
}
