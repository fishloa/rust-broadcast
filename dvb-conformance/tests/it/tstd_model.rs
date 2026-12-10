//! H.222.0 §2.4.2 main-buffer tests: exact buffer boundaries, the leak, the
//! still-picture delay, typed unmodelled reasons, and real broadcast captures.

use broadcast_core::Parse;
use core::time::Duration;
use dvb_conformance::tstd_model::{
    AccessUnit, AudioCoding, BS_AUDIO_SIZE, BS_SYS_SIZE, Buffer, Event, LevelValues, StreamConfig,
    Tstd, Unmodelled, VideoCoding,
};
use dvb_conformance::{Config, ConformanceMonitor};
use dvb_si::tables::pat::PatSection;
use mpeg_ts::pid::Pid;
use mpeg_ts::ts::TsPacket;

const PID_VIDEO: Pid = Pid::from_const(0x0100);
const PID_AUDIO: Pid = Pid::from_const(0x0101);
const TS_PACKET: usize = 188;

/// MPEG-2 video, vbv_buffer_size 4096 bits (EBSn 512 bytes), Rmax = Rbxn =
/// 8 Mbit/s = 1 byte/µs.
fn mpeg2_config() -> StreamConfig {
    StreamConfig::video(PID_VIDEO, VideoCoding::Mpeg2)
        .with_vbv_buffer_size_bits(4096)
        .with_levels(LevelValues::unknown().with_mpeg2(8_000_000, 8192))
}

fn audio_config() -> StreamConfig {
    StreamConfig::audio(PID_AUDIO, AudioCoding::MpegAudio)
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

// Equation 2-7: transport_rate 37 600 000 byte/s gives Rsys =
// 37 600 000 x 8 / 500 = 601 600 bit/s = 75 200 byte/s, so 1 ms drains 75
// bytes (75.2 rounded down).
#[test]
fn bsys_drains_at_rsys() {
    let now = Duration::ZERO;
    let mut model = Tstd::new(37_600_000, now);
    assert_eq!(model.rsys_bps(), 601_600);
    model.feed_system(1000, now);
    model.feed_system(0, now + Duration::from_millis(1));
    assert_eq!(model.occupancy(PID_VIDEO, Buffer::Bsys), Some(925));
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

// H.222.0 §2.4.2.4 leak method: when EBn is full no data leaves MBn, so the
// excess stays in MBn and EBn never overflows. MBSn = BSmux + BSoh + VBVmax
// - vbv_buffer_size = 32 000 + 10 666 + 8192 - 4096 = 46 762 bits = 5846
// bytes.
#[test]
fn leak_stops_when_ebn_is_full() {
    let now = Duration::ZERO;
    let mut model = Tstd::new(37_600_000, now);
    model.add_stream(mpeg2_config(), now);
    assert_eq!(model.buffer_capacity(PID_VIDEO, Buffer::Mbn), Some(5846));
    model.feed_es(PID_VIDEO, 513, now);
    model.advance_to(now + Duration::from_secs(1) - Duration::from_micros(1));
    assert_eq!(model.occupancy(PID_VIDEO, Buffer::Ebn), Some(512));
    assert_eq!(model.occupancy(PID_VIDEO, Buffer::Mbn), Some(1));
    assert!(!has_overflow(&model.take_events(), Buffer::Ebn));
}

// Rbxn = Rmax = 8 000 000 bit/s = 1 byte/µs: 500 bytes in 500 µs.
#[test]
fn leak_moves_exact_bytes_by_hand() {
    let now = Duration::ZERO;
    let mut model = Tstd::new(37_600_000, now);
    model.add_stream(mpeg2_config(), now);
    model.feed_es(PID_VIDEO, 512, now);
    assert_eq!(model.occupancy(PID_VIDEO, Buffer::Mbn), Some(512));
    model.advance_to(now + Duration::from_micros(500));
    assert_eq!(model.occupancy(PID_VIDEO, Buffer::Mbn), Some(12));
    assert_eq!(model.occupancy(PID_VIDEO, Buffer::Ebn), Some(500));
    model.advance_to(now + Duration::from_micros(512));
    assert_eq!(model.occupancy(PID_VIDEO, Buffer::Mbn), Some(0));
    assert_eq!(model.occupancy(PID_VIDEO, Buffer::Ebn), Some(512));
}

// §2.4.2.4: a PES header leaves MBn, discarded, when the next payload byte
// is transferred. 14 header bytes then 100 payload bytes: after 50 µs MBn
// holds 50 payload bytes and no header; EBn holds 50 payload bytes.
#[test]
fn pes_header_bytes_are_discarded_not_leaked() {
    let now = Duration::ZERO;
    let mut model = Tstd::new(37_600_000, now);
    model.add_stream(mpeg2_config(), now);
    model.begin_access_unit(
        PID_VIDEO,
        AccessUnit::new(Some(Duration::from_secs(1)), 14).with_payload_bytes(100),
        now,
    );
    model.feed_es(PID_VIDEO, 100, now);
    assert_eq!(model.occupancy(PID_VIDEO, Buffer::Mbn), Some(114));
    model.advance_to(now + Duration::from_micros(50));
    assert_eq!(model.occupancy(PID_VIDEO, Buffer::Mbn), Some(50));
    assert_eq!(model.occupancy(PID_VIDEO, Buffer::Ebn), Some(50));
}

// §2.4.2.4: Bn has no continuous drain; it empties only by access-unit
// removal, and the removal takes the access unit with its PES header.
#[test]
fn bn_empties_only_by_removal_at_tdn() {
    let now = Duration::ZERO;
    let mut model = Tstd::new(37_600_000, now);
    model.add_stream(audio_config(), now);
    model.begin_access_unit(
        PID_AUDIO,
        AccessUnit::new(Some(Duration::from_millis(500)), 14).with_payload_bytes(986),
        now,
    );
    model.feed_es(PID_AUDIO, 986, now);
    model.advance_to(Duration::from_millis(499));
    assert_eq!(model.occupancy(PID_AUDIO, Buffer::Bn), Some(1000));
    model.advance_to(Duration::from_millis(500));
    assert_eq!(model.occupancy(PID_AUDIO, Buffer::Bn), Some(0));
    assert!(model.take_events().is_empty());
}

#[test]
fn still_picture_delay_allowance() {
    let run = |config: StreamConfig, decode: Duration| {
        let now = Duration::ZERO;
        let mut model = Tstd::new(37_600_000, now);
        model.add_stream(config, now);
        model.begin_access_unit(PID_VIDEO, AccessUnit::new(Some(decode), 14), now);
        model.feed_es(PID_VIDEO, 100, now);
        model.begin_access_unit(PID_VIDEO, AccessUnit::new(Some(decode * 2), 14), now);
        model.advance_to(decode);
        model.take_events()
    };
    let still = mpeg2_config().with_still_picture();
    assert!(
        !run(still.clone(), Duration::from_secs(59))
            .iter()
            .any(|e| matches!(e, Event::DataDelay { .. }))
    );
    assert!(
        run(still, Duration::from_secs(61)).iter().any(
            |e| matches!(e, Event::DataDelay { limit, .. } if *limit == Duration::from_secs(60))
        )
    );
    assert!(
        run(mpeg2_config(), Duration::from_secs(2)).iter().any(
            |e| matches!(e, Event::DataDelay { limit, .. } if *limit == Duration::from_secs(1))
        )
    );
}

#[test]
fn missing_values_are_typed_unmodelled_reasons() {
    let cases = [
        (
            mpeg2_config().with_levels(LevelValues::unknown()),
            Unmodelled::MissingLevelValue,
        ),
        (
            StreamConfig::video(PID_VIDEO, VideoCoding::Mpeg2)
                .with_levels(LevelValues::unknown().with_mpeg2(8_000_000, 8192)),
            Unmodelled::MissingBufferSize,
        ),
        (
            mpeg2_config()
                .with_std_descriptor(false)
                .with_vbv_delay(900),
            Unmodelled::VbvDelayMethod,
        ),
        (
            mpeg2_config().with_mpeg2_high_level(),
            Unmodelled::MissingRate,
        ),
        (
            StreamConfig::video(PID_VIDEO, VideoCoding::Avc)
                .with_levels(LevelValues::unknown().with_avc(20_000, 25_000))
                .with_hrd_management(),
            Unmodelled::HrdScheme,
        ),
        (
            StreamConfig::audio(PID_VIDEO, AudioCoding::Adts),
            Unmodelled::MissingChannelCount,
        ),
    ];
    for (config, reason) in cases {
        let mut model = Tstd::new(37_600_000, Duration::ZERO);
        model.add_stream(config, Duration::ZERO);
        let events = model.take_events();
        assert!(
            events
                .iter()
                .any(|e| matches!(e, Event::Unmodelled { reason: r, .. } if *r == reason)),
            "{reason}: {events:?}"
        );
        assert_eq!(model.occupancy(PID_VIDEO, Buffer::Mbn), None);
        assert_eq!(model.occupancy(PID_VIDEO, Buffer::Bn), None);
    }
    let mut model = Tstd::new(37_600_000, Duration::ZERO);
    model.add_stream(mpeg2_config().with_std_descriptor(true), Duration::ZERO);
    assert!(
        model.take_events().is_empty(),
        "leak_valid = 1 is the leak method"
    );
}

// §2.4.2.4 ADTS / ISO/IEC 14496-3 table: 6 channels select 8976 bytes.
#[test]
fn adts_channel_count_selects_the_bsn_row() {
    let mut model = Tstd::new(37_600_000, Duration::ZERO);
    model.add_stream(
        StreamConfig::audio(PID_AUDIO, AudioCoding::Adts).with_audio_channels(6),
        Duration::ZERO,
    );
    assert_eq!(model.buffer_capacity(PID_AUDIO, Buffer::Bn), Some(8976));
}

fn read_capture(name: &str) -> Option<Vec<u8>> {
    let path = test_fixtures::require(name, "tstd_model")?;
    let mut data = std::fs::read(path).expect("read capture");
    data.truncate(data.len() / TS_PACKET * TS_PACKET);
    Some(data)
}

fn psi_sections(data: &[u8], pid: u16) -> impl Iterator<Item = &[u8]> {
    data.chunks_exact(TS_PACKET).filter_map(move |packet| {
        let packet = TsPacket::parse(packet).ok()?;
        if packet.header.pid.value() != pid || !packet.header.pusi {
            return None;
        }
        let payload = packet.payload?;
        let section = payload.get(usize::from(*payload.first()?) + 1..)?;
        let length = (usize::from(*section.get(1)? & 0x0F) << 8) | usize::from(*section.get(2)?);
        section.get(..length + 3)
    })
}

/// Program numbers and PMT PIDs of the first PAT.
fn programs(data: &[u8]) -> Vec<(u16, Pid)> {
    psi_sections(data, 0)
        .find_map(|section| PatSection::parse(section).ok())
        .map(|pat| {
            pat.entries
                .iter()
                .filter(|entry| entry.program_number != 0)
                .map(|entry| (entry.program_number, entry.pid))
                .collect()
        })
        .unwrap_or_default()
}

fn pcr_ticks(packet: &[u8]) -> Option<u64> {
    let packet = TsPacket::parse(packet).ok()?;
    let pcr = packet.adaptation_field()?.ok()?.pcr?;
    pcr.to_clock27().ok().map(|clock| clock.ticks())
}

fn real_capture_bsys(name: &str) {
    let Some(data) = read_capture(name) else {
        return;
    };
    let pmt: Vec<Pid> = programs(&data).into_iter().map(|(_, pid)| pid).collect();
    assert!(!pmt.is_empty(), "capture must carry a PAT naming a PMT");
    let mut samples = data
        .chunks_exact(TS_PACKET)
        .enumerate()
        .filter_map(|(index, packet)| pcr_ticks(packet).map(|ticks| (index, ticks)));
    let (first_index, first_ticks) = samples.next().expect("capture carries PCR");
    let (last_index, last_ticks) = samples.last().expect("capture carries repeated PCR");
    let rate = ((last_ticks - first_ticks) as f64 / 27e6 / (last_index - first_index) as f64
        * TS_PACKET as f64) as u64;
    let mut model = Tstd::new(rate.max(1), Duration::ZERO);
    for (index, packet) in data.chunks_exact(TS_PACKET).enumerate() {
        let parsed = TsPacket::parse(packet).expect("valid TS packet");
        let is_system = parsed.header.pid.value() <= 3 || pmt.contains(&parsed.header.pid);
        if let (true, Some(payload)) = (is_system, parsed.payload) {
            let at = Duration::from_secs_f64(index as f64 * TS_PACKET as f64 / rate.max(1) as f64);
            model.feed_system(payload.len() as u64, at);
        }
    }
    assert!(model.bsys_peak() > 0, "Bsys must fill on {name}");
    let events = model.take_events();
    assert!(
        !events.iter().any(|e| matches!(e, Event::Overflow { .. })),
        "Bsys overflow on {name}: {events:?}"
    );
}

#[test]
fn real_capture_public_bsys_no_overflow() {
    real_capture_bsys("ts/france2.ts");
}

#[test]
fn real_capture_private_bsys_no_overflow() {
    real_capture_bsys("ts/france-tnt-uhf32-si-audio.ts");
}
