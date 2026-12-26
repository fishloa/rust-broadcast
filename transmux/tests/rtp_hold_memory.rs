//! #5182: what the RTP depacketiser holds while it waits for a time or a
//! duration stays within the caller's `max_reorder_window` and `max_au_bytes`,
//! and every access unit is emitted or reported.
#![cfg(feature = "rtp")]

use broadcast_core::ids::TrackId;
use broadcast_core::timescale::Timescale;
use isobmff::{AVCConfigurationBox, AVCDecoderConfigurationRecord};
use test_alloc::ThreadCapped;
use transmux::rtp::RtpMediaKind;
use transmux::{CodecConfig, RtpLossEvent, RtpStreamDepacketiser, RtpStreamLimits, RtpStreamTrack};

const BUDGET: usize = 1 << 30;

#[global_allocator]
static GLOBAL: ThreadCapped<BUDGET> = ThreadCapped::new();

const TRACK: TrackId = TrackId::new(1);
const AAC_CLOCK: Timescale = broadcast_core::timescale!(48_000);
const VIDEO_CLOCK: Timescale = broadcast_core::timescale!(90_000);
/// AAC-LC, 48 kHz, stereo, 1024 samples a frame.
const ASC: [u8; 2] = [0x11, 0x90];
const FRAME: i64 = 1024;
const AAC_UNIT: usize = 8000;
const UNITS: u16 = 2000;
const SLACK: usize = 64 << 10;

fn limits() -> RtpStreamLimits {
    RtpStreamLimits::for_profile(broadcast_core::Profile::Device)
        .with_max_loss_events(std::num::NonZeroUsize::MAX)
}

/// A configuration that says nothing about frame timing.
fn silent_config() -> CodecConfig {
    CodecConfig::Avc {
        config: AVCConfigurationBox::new(AVCDecoderConfigurationRecord {
            configuration_version: 1,
            profile_indication: 66,
            profile_compatibility: 0,
            level_indication: 30,
            length_size_minus_one: 3,
            sps: vec![],
            pps: vec![],
            chroma_format: None,
            bit_depth_luma_minus8: None,
            bit_depth_chroma_minus8: None,
            sps_ext: vec![],
        }),
        width: 0,
        height: 0,
    }
}

fn aac_config() -> CodecConfig {
    transmux::rtp_sdp::aac_config_from_asc_bytes(ASC.to_vec()).expect("ASC")
}

fn packet(seq: u16, timestamp: u32, payload: &[u8]) -> Vec<u8> {
    let mut packet = vec![0x80, 0x80 | 96];
    packet.extend(seq.to_be_bytes());
    packet.extend(timestamp.to_be_bytes());
    packet.extend(7u32.to_be_bytes());
    packet.extend(payload);
    packet
}

fn aac(seq: u16, timestamp: u32, units: usize, len: usize) -> Vec<u8> {
    let mut payload = u16::try_from(units * 16).unwrap().to_be_bytes().to_vec();
    for _ in 0..units {
        payload.extend((u16::try_from(len).unwrap() << 3).to_be_bytes());
    }
    payload.resize(payload.len() + units * len, 0x21);
    packet(seq, timestamp, &payload)
}

#[derive(Default)]
struct Seen {
    times: Vec<(i64, u32)>,
    dropped: usize,
    most_held: usize,
}

/// Pushes `packets` and drops every sample at once, so what stays allocated is what is held.
fn play(
    kind: RtpMediaKind,
    config: CodecConfig,
    clock: Timescale,
    limits: RtpStreamLimits,
    packets: impl Iterator<Item = Vec<u8>>,
) -> Seen {
    let mut depa = RtpStreamDepacketiser::new(
        vec![RtpStreamTrack::new(TRACK, kind, config, clock)],
        limits,
    );
    let mut seen = Seen {
        times: Vec::with_capacity(1 << 13),
        ..Seen::default()
    };
    let before = ThreadCapped::<BUDGET>::live();
    let note = |samples: Vec<transmux::Sample>, seen: &mut Seen| {
        for sample in samples {
            let timing = sample.timing.expect("timed");
            seen.times.push((
                timing.pts().expect("pts"),
                timing.duration().expect("duration"),
            ));
        }
    };
    for packet in packets {
        note(depa.push(TRACK, &packet).expect("push"), &mut seen);
        drop(packet);
        while let Some(event) = depa.poll_loss_event() {
            seen.dropped += usize::from(matches!(event, RtpLossEvent::DroppedAccessUnit { .. }));
        }
        seen.most_held = seen
            .most_held
            .max(ThreadCapped::<BUDGET>::live().saturating_sub(before));
    }
    note(depa.flush(TRACK).expect("flush"), &mut seen);
    while let Some(event) = depa.poll_loss_event() {
        seen.dropped += usize::from(matches!(event, RtpLossEvent::DroppedAccessUnit { .. }));
    }
    seen
}

fn play_aac(limits: RtpStreamLimits, packets: impl Iterator<Item = Vec<u8>>) -> Seen {
    play(RtpMediaKind::Aac, aac_config(), AAC_CLOCK, limits, packets)
}

fn back_to_back(first: i64, units: usize) -> Vec<(i64, u32)> {
    (0..i64::try_from(units).unwrap())
        .map(|n| (first + n * FRAME, 1024))
        .collect()
}

#[test]
fn aac_that_keeps_one_timestamp_is_played_and_held_within_the_window() {
    let limits = limits();
    let seen = play_aac(limits, (0..UNITS).map(|n| aac(n, 5000, 1, AAC_UNIT)));
    println!("held at most {} KiB", seen.most_held >> 10);
    assert!(
        seen.most_held <= limits.max_reorder_window * AAC_UNIT + SLACK,
        "held {} bytes",
        seen.most_held
    );
    assert_eq!(seen.times, back_to_back(5000, usize::from(UNITS)));
    assert_eq!(seen.dropped, 0);
}

#[test]
fn aac_that_keeps_one_timestamp_is_held_within_the_byte_limit() {
    let limits = limits().with_max_au_bytes(100_000);
    let seen = play_aac(limits, (0..UNITS).map(|n| aac(n, 5000, 1, AAC_UNIT)));
    assert!(
        seen.most_held <= limits.max_au_bytes + SLACK,
        "held {} bytes",
        seen.most_held
    );
    assert_eq!(seen.times, back_to_back(5000, usize::from(UNITS)));
    assert_eq!(seen.dropped, 0);
}

#[test]
fn aac_of_one_timestamp_and_no_known_duration_is_reported_unit_for_unit() {
    let limits = limits().with_max_reorder_window(16);
    let seen = play(
        RtpMediaKind::Aac,
        silent_config(),
        AAC_CLOCK,
        limits,
        (0..100)
            .map(|n| aac(n, 5000, 1, 100))
            .chain([aac(100, 5001, 1, 100), aac(101, 6000, 1, 100)]),
    );
    assert!(seen.most_held <= SLACK, "held {} bytes", seen.most_held);
    assert_eq!(seen.times.len() + seen.dropped, 102, "{:?}", seen.times);
    assert!(seen.dropped >= 96, "{} dropped", seen.dropped);
}

/// Groups of several packets under one timestamp: the bound changes neither the times of a group
/// within it nor those of one far beyond it whose next timestamp is where its units end.
#[test]
fn a_group_of_several_packets_is_timed_by_the_next_timestamp_at_any_window() {
    const PACKETS: u16 = 5;
    const PER_PACKET: usize = 4;
    const GROUP: usize = PACKETS as usize * PER_PACKET;
    let groups = || {
        (0..10u16).flat_map(|g| {
            (0..PACKETS).map(move |p| {
                let at = u32::from(g) * u32::try_from(GROUP).unwrap() * 1024;
                aac(g * PACKETS + p, at, PER_PACKET, 50)
            })
        })
    };
    for window in [3, 4, 7, GROUP, 256] {
        let seen = play_aac(limits().with_max_reorder_window(window), groups());
        assert_eq!(seen.times, back_to_back(0, 10 * GROUP), "window {window}");
        assert_eq!(seen.dropped, 0);
    }
}

/// A group whose units are not `1024` ticks apart is still timed by its own step within the
/// window.
#[test]
fn a_group_within_the_window_is_shared_out_over_its_own_step() {
    let packets = (0..6u16).map(|n| aac(n, u32::from(n / 3) * 6000, 2, 50));
    let seen = play_aac(limits(), packets);
    let first: Vec<_> = (0..6).map(|n| (n * 1000, 1000)).collect();
    assert_eq!(seen.times[..6], first[..]);
}

/// After a split group whose next timestamp lies before where its units already played to, the
/// rest of it keeps the known duration.
#[test]
fn the_rest_of_a_split_group_keeps_the_known_duration_when_time_falls_behind() {
    let limits = limits().with_max_reorder_window(8);
    let packets = (0..20u16)
        .map(|n| aac(n, 0, 1, 50))
        .chain([aac(20, 1024, 1, 50)]);
    let seen = play_aac(limits, packets);
    assert_eq!(seen.times[..20], back_to_back(0, 20)[..]);
    assert_eq!(seen.times[20], (1024, 1024));
}

#[test]
fn reordered_video_is_held_within_the_byte_limit_and_loses_nothing() {
    const UNIT: usize = 1 << 20;
    let limits = limits().with_max_au_bytes(4 * UNIT);
    let unit = |n: u16| {
        let mut nal = vec![0x65, 0x88];
        nal.resize(UNIT, 0x11);
        let at = if n < 4 {
            u32::from(n) * 3600
        } else {
            90_000_000 - u32::from(n) * 7200
        };
        packet(n, at, &nal)
    };
    let seen = play(
        RtpMediaKind::H264,
        silent_config(),
        VIDEO_CLOCK,
        limits,
        (0..60).map(unit),
    );
    println!("held at most {} MiB", seen.most_held >> 20);
    assert_eq!(seen.times.len() + seen.dropped, 60);
    assert_eq!(seen.dropped, 0);
    // The start of a run also waits for its decode times: 8 units more.
    assert!(
        seen.most_held <= limits.max_au_bytes + 10 * UNIT,
        "held {} MiB",
        seen.most_held >> 20
    );
}
