//! H.222.0 §2.4.2 main-buffer tests: exact boundary conditions, both
//! transfer methods, the still-picture delay, and real broadcast captures.

use broadcast_core::Parse;
use core::time::Duration;
use dvb_conformance::tstd_model::{
    BS_AUDIO_SIZE, BS_SYS_SIZE, Buffer, Event, LevelValues, StreamConfig, Tstd,
};
use dvb_si::tables::pat::PatSection;
use mpeg_ts::pid::Pid;
use mpeg_ts::ts::TsPacket;
use std::io::Read;

const PID_VIDEO: Pid = Pid::from_const(0x0100);
const PID_AUDIO: Pid = Pid::from_const(0x0101);
const TS_PACKET: usize = 188;

fn mpeg2_config() -> StreamConfig {
    StreamConfig::new(
        PID_VIDEO,
        Some(dvb_conformance::tstd_model::VideoCoding::Mpeg2),
    )
    .with_vbv_buffer_size_bits(4096)
    .with_rate_bps(8_000_000)
    .with_mb_size(512)
    .with_levels(LevelValues::unknown().with_mpeg2(8_000_000, 8192))
}

fn audio_config() -> StreamConfig {
    StreamConfig::new(PID_AUDIO, None).with_adts_channels(2)
}

fn has_overflow(events: &[Event], buffer: Buffer) -> bool {
    events
        .iter()
        .any(|e| matches!(e, Event::Overflow { buffer: b, .. } if *b == buffer))
}

#[test]
fn bsys_boundary_is_exact() {
    let now = Duration::ZERO;
    let mut at_capacity = Tstd::new(37_600_000, now);
    at_capacity.feed_system(BS_SYS_SIZE, now);
    assert!(!has_overflow(&at_capacity.take_events(), Buffer::Bsys));

    let mut over = Tstd::new(37_600_000, now);
    over.feed_system(BS_SYS_SIZE + 1, now);
    assert!(has_overflow(&over.take_events(), Buffer::Bsys));
}

#[test]
fn audio_bn_boundary_is_exact() {
    let now = Duration::ZERO;
    let mut model = Tstd::new(37_600_000, now);
    model.add_stream(audio_config(), now);
    model.feed_es(PID_AUDIO, BS_AUDIO_SIZE, now);
    assert!(!has_overflow(&model.take_events(), Buffer::Bn));

    model.feed_es(PID_AUDIO, 1, now);
    assert!(has_overflow(&model.take_events(), Buffer::Bn));
}

#[test]
fn video_leak_method_boundaries() {
    let now = Duration::ZERO;
    let mut model = Tstd::new(37_600_000, now);
    model.add_stream(mpeg2_config(), now);
    model.feed_es(PID_VIDEO, 512, now);
    assert!(!has_overflow(&model.take_events(), Buffer::Mbn));

    model.feed_es(PID_VIDEO, 1, now);
    assert!(has_overflow(&model.take_events(), Buffer::Mbn));

    let later = now + Duration::from_secs(1);
    // H.222.0 §2.4.2.4 leak method: when EBn is full, data stays in MBn.
    model.leak(PID_VIDEO, 512, later);
    assert_eq!(model.occupancy(PID_VIDEO, Buffer::Ebn), Some(512));
    model.leak(PID_VIDEO, 1, later);
    assert!(!has_overflow(&model.take_events(), Buffer::Ebn));
    assert_eq!(model.occupancy(PID_VIDEO, Buffer::Mbn), Some(1));
}

#[test]
fn vbv_delay_method_does_not_leak_on_feed() {
    let now = Duration::ZERO;
    let mut config = mpeg2_config();
    config = config.with_std_descriptor(false).with_vbv_delay(900);
    let mut model = Tstd::new(37_600_000, now);
    model.add_stream(config, now);
    model.feed_es(PID_VIDEO, 513, now + Duration::from_secs(1));
    assert_eq!(model.occupancy(PID_VIDEO, Buffer::Ebn), Some(0));

    model.transfer_vbv(PID_VIDEO, 512, now + Duration::from_secs(1));
    assert_eq!(model.occupancy(PID_VIDEO, Buffer::Ebn), Some(512));
}

#[test]
fn still_picture_delay_allowance() {
    let now = Duration::ZERO;
    let mut config = mpeg2_config();
    config = config.with_still_picture();
    let mut within = Tstd::new(37_600_000, now);
    within.add_stream(config.clone(), now);
    within.feed_es(PID_VIDEO, 1, now);
    within.feed_es(PID_VIDEO, 1, now + Duration::from_secs(59));
    assert!(
        !within
            .take_events()
            .iter()
            .any(|e| matches!(e, Event::DataDelay { .. }))
    );

    let mut over = Tstd::new(37_600_000, now);
    over.add_stream(config, now);
    over.feed_es(PID_VIDEO, 1, now);
    over.remove_access_unit(PID_VIDEO, 1, now + Duration::from_secs(61));
    assert!(
        over.take_events().iter().any(
            |e| matches!(e, Event::DataDelay { limit, .. } if *limit == Duration::from_secs(60))
        )
    );
}

#[test]
fn missing_caller_level_table_is_unmodelled() {
    let now = Duration::ZERO;
    let mut config = mpeg2_config();
    config = config.with_levels(LevelValues::unknown());
    let mut model = Tstd::new(37_600_000, now);
    model.add_stream(config, now);
    assert!(
        model
            .take_events()
            .iter()
            .any(|e| matches!(e, Event::Unmodelled { .. }))
    );
    assert_eq!(model.occupancy(PID_VIDEO, Buffer::Mbn), None);
}

fn section_total(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 3 {
        return None;
    }
    let length = (usize::from(bytes[1] & 0x0F) << 8) | usize::from(bytes[2]);
    Some(length + 3)
}

fn pmt_pids(data: &[u8]) -> Vec<Pid> {
    let mut pids = Vec::new();
    for packet in data.chunks_exact(TS_PACKET) {
        let Ok(packet) = TsPacket::parse(packet) else {
            continue;
        };
        if packet.header.pid.value() != 0 || !packet.header.pusi {
            continue;
        }
        let Some(payload) = packet.payload else {
            continue;
        };
        if payload.is_empty() {
            continue;
        }
        let start = usize::from(payload[0]) + 1;
        let Some(section) = payload.get(start..) else {
            continue;
        };
        let Some(len) = section_total(section) else {
            continue;
        };
        let Some(section) = section.get(..len) else {
            continue;
        };
        if let Ok(pat) = PatSection::parse(section) {
            for entry in pat.entries {
                if entry.program_number != 0 {
                    pids.push(entry.pid);
                }
            }
        }
        if !pids.is_empty() {
            break;
        }
    }
    pids.sort_by_key(|pid| pid.value());
    pids.dedup();
    pids
}

fn pcr_ticks(packet: &[u8]) -> Option<u64> {
    let packet = TsPacket::parse(packet).ok()?;
    let pcr = packet.adaptation_field()?.ok()?.pcr?;
    pcr.to_clock27().ok().map(|clock| clock.ticks())
}

fn real_capture_bsys(name: &str) {
    let Some(path) = test_fixtures::require(name, "tstd_model") else {
        return;
    };
    let mut file = std::fs::File::open(path).expect("open capture");
    let mut data = Vec::new();
    file.read_to_end(&mut data).expect("read capture");
    data.truncate(data.len() / TS_PACKET * TS_PACKET);
    let pmt = pmt_pids(&data);
    assert!(!pmt.is_empty(), "capture must carry a PAT naming a PMT");

    let mut first: Option<(usize, u64)> = None;
    let mut last: Option<(usize, u64)> = None;
    for (index, packet) in data.chunks_exact(TS_PACKET).enumerate() {
        if let Some(ticks) = pcr_ticks(packet) {
            if first.is_none() {
                first = Some((index, ticks));
            }
            last = Some((index, ticks));
        }
    }
    let (first_index, first_ticks) = first.expect("capture carries PCR");
    let (last_index, last_ticks) = last.expect("capture carries repeated PCR");
    let rate = ((last_ticks - first_ticks) as f64 / 27e6 / (last_index - first_index) as f64
        * TS_PACKET as f64) as u64;

    let now = Duration::ZERO;
    let mut model = Tstd::new(rate.max(1), now);
    let mut system_bytes = 0_u64;
    for (index, packet) in data.chunks_exact(TS_PACKET).enumerate() {
        let parsed = TsPacket::parse(packet).expect("valid TS packet");
        let pid = parsed.header.pid.value();
        let is_system = pid <= 3 || pmt.contains(&parsed.header.pid);
        if let (true, Some(payload)) = (is_system, parsed.payload) {
            system_bytes += payload.len() as u64;
            let at = Duration::from_secs_f64(index as f64 * TS_PACKET as f64 / rate.max(1) as f64);
            model.feed_system(payload.len() as u64, at);
        }
    }
    assert!(system_bytes > 0, "capture must carry system data");
    assert!(model.bsys_peak() > 0, "Bsys must fill on {name}");
    let events = model.take_events();
    let overflows = events
        .iter()
        .filter(|event| matches!(event, Event::Overflow { .. }))
        .count();
    assert_eq!(overflows, 0, "Bsys overflow on {name}: {events:?}");
}

#[test]
fn real_capture_public_bsys_no_overflow() {
    real_capture_bsys("ts/france2.ts");
}

#[test]
fn real_capture_private_bsys_no_overflow() {
    real_capture_bsys("ts/france-tnt-uhf32-si-audio.ts");
}

// Published level-table values, cited here because H.222.0 does not carry
// them and no private transcription exists for these codec level tables.
// H.262 | ISO/IEC 13818-2 Table 8-13/8-14, Main Profile/Main Level:
// Rmax = 15 Mbit/s, VBVmax = 1 835 008 bits.
// H.264 | ISO/IEC 14496-10 Annex A Table A-1, level 4.0:
// MaxBR = 25 000 (1200 bit/s units), MaxCPB = 25 000 (1200-byte units).
const MPEG2_MAIN_RMAX_BPS: u64 = 15_000_000;
const MPEG2_MAIN_VBVMAX_BITS: u64 = 1_835_008;
const AVC_L4_MAX_BR_UNITS: u64 = 25_000;
const AVC_L4_MAX_CPB_UNITS: u64 = 25_000;

fn test_levels() -> LevelValues {
    LevelValues::unknown()
        .with_mpeg2(MPEG2_MAIN_RMAX_BPS, MPEG2_MAIN_VBVMAX_BITS)
        .with_avc(AVC_L4_MAX_BR_UNITS, AVC_L4_MAX_CPB_UNITS)
}

fn pmt_streams(data: &[u8]) -> Vec<(Pid, u8)> {
    let mut found = Vec::new();
    for packet in data.chunks_exact(TS_PACKET) {
        let Ok(packet) = TsPacket::parse(packet) else {
            continue;
        };
        if !packet.header.pusi || packet.payload.is_none_or(|p| p.is_empty()) {
            continue;
        }
        let payload = packet.payload.expect("checked above");
        let start = usize::from(payload[0]) + 1;
        let Some(section) = payload.get(start..) else {
            continue;
        };
        let Some(len) = section_total(section) else {
            continue;
        };
        let Some(section) = section.get(..len) else {
            continue;
        };
        if let Ok(pmt) = dvb_si::tables::pmt::PmtSection::parse(section) {
            for stream in pmt.streams {
                found.push((stream.elementary_pid, stream.stream_type.to_u8()));
            }
            if !found.is_empty() {
                break;
            }
        }
    }
    found.sort_by_key(|(pid, _)| pid.value());
    found.dedup();
    found
}

fn real_capture_monitor(name: &str, rate: u64) {
    let Some(path) = test_fixtures::require(name, "tstd_model") else {
        return;
    };
    let mut file = std::fs::File::open(path).expect("open capture");
    let mut data = Vec::new();
    file.read_to_end(&mut data).expect("read capture");
    data.truncate(data.len() / TS_PACKET * TS_PACKET);
    let streams = pmt_streams(&data);
    assert!(!streams.is_empty(), "capture must carry a PMT");
    let config = dvb_conformance::Config::for_profile(broadcast_core::Profile::Server)
        .with_tstd_levels(test_levels())
        .with_tstd_reporting()
        .with_tstd_transport_rate(rate)
        .with_tstd_stream_rate_bps(8_000_000);
    let mut monitor = dvb_conformance::ConformanceMonitor::with_config(config);
    let mut tstd_events = Vec::new();
    for (index, packet) in data.chunks_exact(TS_PACKET).enumerate() {
        let t = Duration::from_secs_f64(index as f64 * TS_PACKET as f64 / rate as f64);
        for event in monitor.feed(packet, t) {
            if let Some(finding) = &event.tstd {
                tstd_events.push((event.pid, finding.name().to_owned(), format!("{finding:?}")));
            }
        }
    }
    let model = monitor.main_tstd();
    for (pid, stream_type) in &streams {
        let video = matches!(stream_type, 0x02 | 0x1B | 0x24);
        let audio = matches!(stream_type, 0x03 | 0x04 | 0x0F | 0x81);
        if *stream_type == 0x02 {
            assert!(
                tstd_events.iter().any(|(event_pid, kind, detail)| {
                    *event_pid == Some(*pid)
                        && kind == "unmodelled"
                        && detail.contains("MissingBufferSize")
                }),
                "{name}: MPEG-2 video PID 0x{pid:04X} must report the missing coded buffer size"
            );
        } else if video {
            assert!(
                model.is_modelled(*pid, Buffer::Mbn) || model.is_modelled(*pid, Buffer::Ebn),
                "{name}: video PID 0x{pid:04X} must have a modelled buffer"
            );
        } else if audio {
            assert!(
                model.is_modelled(*pid, Buffer::Bn),
                "{name}: audio PID 0x{pid:04X} must have a modelled Bn"
            );
        }
    }
    let unexpected: Vec<_> = tstd_events
        .iter()
        .filter(|(_, kind, detail)| *kind == "unmodelled" && !detail.contains("MissingBufferSize"))
        .collect();
    assert!(
        unexpected.is_empty(),
        "{name}: unexpected unmodelled reason: {unexpected:?}"
    );

    let mut peaks = Vec::new();
    for (pid, _) in &streams {
        for buffer in [Buffer::Bsys, Buffer::Bn, Buffer::Mbn, Buffer::Ebn] {
            if let Some(peak) = model.peak_occupancy(*pid, buffer) {
                peaks.push((*pid, buffer, peak));
            }
        }
    }
    assert!(
        peaks.iter().any(|(_, _, peak)| *peak > 0),
        "{name}: no modelled buffer ever filled: {peaks:?}"
    );

    let faults: Vec<_> = tstd_events
        .iter()
        .filter(|(_, name, _)| matches!(name.as_str(), "overflow" | "underflow"))
        .collect();
    assert!(
        faults.is_empty(),
        "{name}: T-STD overflow/underflow: {faults:?}"
    );
}

fn capture_rate(data: &[u8]) -> u64 {
    let mut samples = Vec::new();
    for (index, packet) in data.chunks_exact(TS_PACKET).enumerate() {
        if let Some(ticks) = pcr_ticks(packet) {
            samples.push((index, ticks));
        }
    }
    let mut rates = Vec::new();
    for pair in samples.windows(2) {
        let (first_index, first_ticks) = pair[0];
        let (last_index, last_ticks) = pair[1];
        let delta = last_ticks.saturating_sub(first_ticks);
        if delta > 0 && last_index > first_index {
            rates.push(delta as f64 / 27e6 / (last_index - first_index) as f64 * TS_PACKET as f64);
        }
    }
    rates.sort_by(f64::total_cmp);
    let rate = rates[rates.len() / 2] as u64;
    assert!(rate > 0, "capture must carry usable PCRs");
    rate
}

#[test]
fn whole_monitor_real_capture_france2() {
    let Some(path) = test_fixtures::require("ts/france2.ts", "tstd_model") else {
        return;
    };
    let mut data = Vec::new();
    std::fs::File::open(path)
        .expect("open capture")
        .read_to_end(&mut data)
        .expect("read capture");
    data.truncate(data.len() / TS_PACKET * TS_PACKET);
    // `france2-provenance.md`: 16 000 packets / 3 008 000 bytes = 8 s.
    const FRANCE2_SECONDS: u64 = 8;
    real_capture_monitor("ts/france2.ts", data.len() as u64 / FRANCE2_SECONDS);
}

#[test]
fn whole_monitor_real_capture_tnt_video_head() {
    let Some(path) = test_fixtures::require("ts/france-tnt-uhf32-video-head-6-mb.ts", "tstd_model")
    else {
        return;
    };
    let mut data = Vec::new();
    std::fs::File::open(path)
        .expect("open capture")
        .read_to_end(&mut data)
        .expect("read capture");
    data.truncate(data.len() / TS_PACKET * TS_PACKET);
    real_capture_monitor(
        "ts/france-tnt-uhf32-video-head-6-mb.ts",
        capture_rate(&data),
    );
}

#[test]
fn whole_monitor_real_capture_tnt_video_w30() {
    let Some(path) =
        test_fixtures::require("ts/france-tnt-uhf32-video-w30-mb-10-mb.ts", "tstd_model")
    else {
        return;
    };
    let mut data = Vec::new();
    std::fs::File::open(path)
        .expect("open capture")
        .read_to_end(&mut data)
        .expect("read capture");
    data.truncate(data.len() / TS_PACKET * TS_PACKET);
    real_capture_monitor(
        "ts/france-tnt-uhf32-video-w30-mb-10-mb.ts",
        capture_rate(&data),
    );
}

#[test]
fn whole_monitor_real_capture_hotbird_video_head() {
    let Some(path) = test_fixtures::require("ts/hotbird-mhp-video-head-6-mb.ts", "tstd_model")
    else {
        return;
    };
    let mut data = Vec::new();
    std::fs::File::open(path)
        .expect("open capture")
        .read_to_end(&mut data)
        .expect("read capture");
    data.truncate(data.len() / TS_PACKET * TS_PACKET);
    real_capture_monitor("ts/hotbird-mhp-video-head-6-mb.ts", capture_rate(&data));
}

// Round-3 ground truth. Arithmetic is worked by hand here; the test never
// asks the model what the expected occupancy is.
//
// H.222.0 §2.4.2.4 leak method: Rbxn = Rmax = 8 000 000 bit/s =
// 1 000 000 byte/s. Over 500 µs exactly 500 bytes move MBn -> EBn.
// Feed 512 bytes at t=0: MBn = 512, EBn = 0. At t=500 µs:
// MBn = 512 - 500 = 12, EBn = 500.
#[test]
fn ground_truth_leak_moves_exact_bytes_by_hand() {
    let now = Duration::ZERO;
    let mut model = Tstd::new(37_600_000, now);
    model.add_stream(mpeg2_config(), now);
    model.feed_es(PID_VIDEO, 512, now);
    assert_eq!(model.occupancy(PID_VIDEO, Buffer::Mbn), Some(512));
    assert_eq!(model.occupancy(PID_VIDEO, Buffer::Ebn), Some(0));

    let later = now + Duration::from_micros(500);
    model.feed_es(PID_VIDEO, 0, later);
    assert_eq!(
        model.occupancy(PID_VIDEO, Buffer::Mbn),
        Some(12),
        "MBn must lose exactly Rbx * 500us / 8 = 500 bytes"
    );
    assert_eq!(
        model.occupancy(PID_VIDEO, Buffer::Ebn),
        Some(500),
        "EBn must gain exactly the 500 bytes MBn released"
    );
}

// H.222.0 §2.4.2.4 "Removal of access units": Bn empties only when an AU is
// removed at tdn(j), not continuously at Rxn. 1000 bytes fed at t=0 remain
// 1000 bytes after one idle second until the AU is removed.
#[test]
fn ground_truth_bn_does_not_drain_without_an_access_unit() {
    let now = Duration::ZERO;
    let mut model = Tstd::new(37_600_000, now);
    let config = audio_config().with_vbv_buffer_size_bits(8);
    model.add_stream(config, now);
    model.feed_es(PID_AUDIO, 1000, now);
    let later = now + Duration::from_secs(1);
    model.feed_es(PID_AUDIO, 0, later);
    assert_eq!(
        model.occupancy(PID_AUDIO, Buffer::Bn),
        Some(1000),
        "Bn has no continuous drain in H.222.0 §2.4.2.4"
    );
}

// H.222.0 §2.4.2.7: Bn shall not underflow. 100 bytes present, an AU of
// 101 bytes removed at its DTS: exactly one byte of underflow.
#[test]
fn ground_truth_bn_underflows_by_exactly_one_byte() {
    let now = Duration::ZERO;
    let mut model = Tstd::new(37_600_000, now);
    let config = audio_config().with_vbv_buffer_size_bits(8);
    model.add_stream(config, now);
    model.feed_es(PID_AUDIO, 100, now);
    model.remove_access_unit(PID_AUDIO, 101, now);
    assert!(
        model.take_events().iter().any(|event| matches!(
            event,
            Event::Underflow {
                buffer: Buffer::Bn,
                ..
            }
        )),
        "101 - 100 = 1 byte of Bn underflow must be reported"
    );
    assert_eq!(model.occupancy(PID_AUDIO, Buffer::Bn), Some(0));
}

// H.222.0 §2.4.2.4: every main buffer must be observed non-empty and must
// return to zero. Hand-computed: 512 bytes into MBn, 500 bytes leak in 500us,
// then the 12-byte remainder leaks in 12us (12 bytes / 1e6 B/s = 12us).
#[test]
fn ground_truth_occupancy_trace_is_nonzero_then_empty() {
    let now = Duration::ZERO;
    let mut model = Tstd::new(37_600_000, now);
    model.add_stream(mpeg2_config(), now);
    model.feed_es(PID_VIDEO, 512, now);
    let mid = now + Duration::from_micros(500);
    model.feed_es(PID_VIDEO, 0, mid);
    let drained = mid + Duration::from_micros(12);
    model.feed_es(PID_VIDEO, 0, drained);
    assert_eq!(model.occupancy(PID_VIDEO, Buffer::Mbn), Some(0));
    model.remove_access_unit(PID_VIDEO, 512, drained);
    assert_eq!(model.occupancy(PID_VIDEO, Buffer::Ebn), Some(0));
    assert!(
        model.peak_occupancy(PID_VIDEO, Buffer::Mbn).unwrap_or(0) > 0
            && model.peak_occupancy(PID_VIDEO, Buffer::Ebn).unwrap_or(0) > 0
    );
}

fn ffmpeg_mux(path: &std::path::Path, muxrate: u64) {
    let mut command = std::process::Command::new(test_fixtures::process::tool("ffmpeg"));
    command
        .args([
            "-y",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=64x64:rate=25:duration=2",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=1000:duration=2",
            "-c:v",
            "mpeg2video",
            "-b:v",
            "500k",
            "-c:a",
            "aac",
            "-b:a",
            "128k",
            "-f",
            "mpegts",
            "-muxrate",
        ])
        .arg(muxrate.to_string())
        .arg(path);
    let output = test_fixtures::process::output_bounded(&mut command, Duration::from_secs(60))
        .expect("run ffmpeg");
    assert!(output.status.success(), "ffmpeg failed: {output:?}");
}

fn monitor_generated_with_times(
    data: &[u8],
    rate: u64,
    times: Option<&[Duration]>,
) -> (Vec<String>, Vec<(Pid, Buffer, u64)>) {
    let config = dvb_conformance::Config::for_profile(broadcast_core::Profile::Device)
        .with_tstd_levels(test_levels())
        .with_tstd_reporting()
        .with_tstd_transport_rate(rate)
        .with_tstd_stream_rate_bps(8_000_000);
    let mut monitor = dvb_conformance::ConformanceMonitor::with_config(config);
    let mut events = Vec::new();
    for (index, packet) in data.chunks_exact(TS_PACKET).enumerate() {
        let t = times.map_or_else(
            || Duration::from_secs_f64(index as f64 * TS_PACKET as f64 / rate as f64),
            |values| values[index],
        );
        for event in monitor.feed(packet, t) {
            if let Some(finding) = &event.tstd {
                events.push(format!("{finding:?}"));
            }
        }
    }
    let buffers = [Buffer::Bsys, Buffer::Bn, Buffer::Mbn, Buffer::Ebn];
    let mut peaks = Vec::new();
    for (pid, _) in pmt_streams(data) {
        for buffer in buffers {
            if let Some(peak) = monitor.main_tstd().peak_occupancy(pid, buffer) {
                peaks.push((pid, buffer, peak));
            }
        }
    }
    (events, peaks)
}

fn monitor_generated(data: &[u8], rate: u64) -> (Vec<String>, Vec<(Pid, Buffer, u64)>) {
    monitor_generated_with_times(data, rate, None)
}

#[test]
fn ffmpeg_generated_compliant_and_starved_streams() {
    if !test_fixtures::process::tool_available("ffmpeg", "-version") {
        eprintln!("SKIP: ffmpeg is not available");
        return;
    }
    let scratch = test_fixtures::process::scratch_dir("tstd-ffmpeg");
    let compliant_path = scratch.path().join("compliant.ts");
    let starved_path = scratch.path().join("starved.ts");
    let compliant_rate = 1_000_000 / 8;
    let starved_rate = 300_000 / 8;
    ffmpeg_mux(&compliant_path, 1_000_000);
    ffmpeg_mux(&starved_path, 300_000);

    let compliant = std::fs::read(&compliant_path).expect("read compliant capture");
    let starved_full = std::fs::read(&starved_path).expect("read starved capture");
    // Starvation is visible when audio packets are delivered late: drop
    // every third audio packet while keeping the file's time base.
    let mut starved = Vec::new();
    let mut starved_times = Vec::new();
    let mut audio_pes_open = false;
    for (index, packet) in starved_full.chunks_exact(TS_PACKET).enumerate() {
        let pid = (u16::from(packet[1] & 0x1F) << 8) | u16::from(packet[2]);
        if pid == 0x0101 {
            if (packet[1] & 0x40) != 0 {
                audio_pes_open = true;
            } else if audio_pes_open {
                // Starvation: only the PES header packet is delivered; the
                // rest of each audio access unit is lost.
                continue;
            }
            if (packet[1] & 0x40) != 0 && index > 0 {
                audio_pes_open = true;
            }
        }
        starved.extend_from_slice(packet);
        starved_times.push(Duration::from_secs_f64(
            index as f64 * TS_PACKET as f64 / starved_rate as f64,
        ));
    }
    let (compliant_events, compliant_peaks) = monitor_generated(&compliant, compliant_rate);
    let (starved_events, starved_peaks) =
        monitor_generated_with_times(&starved, starved_rate, Some(&starved_times));

    assert!(
        compliant_peaks.iter().any(|(_, _, peak)| *peak > 0),
        "compliant stream must actually fill a buffer: {compliant_peaks:?}"
    );
    assert!(
        !compliant_events
            .iter()
            .any(|event| event.contains("Underflow")),
        "compliant stream must not underflow: {compliant_events:?}"
    );
    assert!(
        starved_events
            .iter()
            .any(|event| event.contains("Underflow")),
        "starved stream must underflow: {starved_events:?}"
    );
    assert!(
        starved_peaks.iter().any(|(_, _, peak)| *peak > 0),
        "starved stream must actually fill a buffer: {starved_peaks:?}"
    );
}
