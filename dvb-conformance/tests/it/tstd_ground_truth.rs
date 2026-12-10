//! Hand-computed H.222.0 §2.4.2 T-STD ground truth. Every expected value is
//! worked from the clause's equations in the comments; none is read back from
//! the model.
//!
//! The synthetic stream (`tstd_synth`) delivers byte `i` at `i` µs (equation
//! 2-4 with PCR = 27 × i''), so packet `k` is complete at `188k + 187` µs. Its
//! PES headers are 14 bytes (`PES_header_data_length` 5, PTS only, so DTS =
//! PTS) and every TS payload is 184 bytes.
//!
//! The H.264 level values are Table A-1 level 4.0: MaxBR = 20 000 and
//! MaxCPB = 25 000 (units of 1000 bit/s and 1000 bits; H.222.0 §2.14.3.1
//! scales both by 1200 for the NAL byte stream). Rbxn = 1200 × 20 000 =
//! 24 000 000 bit/s = 3 byte/µs; EBSn = 1200 × 25 000 / 8 = 3 750 000 bytes.

use core::time::Duration;

use dvb_conformance::tstd_model::{Buffer, Event, LevelValues, StreamConfig, Tstd, VideoCoding};
use dvb_conformance::{Config, ConformanceMonitor};
use dvb_si::tables::pmt::StreamType;
use mpeg_ts::pid::Pid;

use crate::tstd_synth::Synth;

const VIDEO: u16 = 0x0100;
const AUDIO: u16 = 0x0101;
const AVC_L4_MAX_BR: u64 = 20_000;
const AVC_L4_MAX_CPB: u64 = 25_000;

fn monitor() -> ConformanceMonitor {
    ConformanceMonitor::with_config(
        Config::for_profile(broadcast_core::Profile::Device)
            .with_tstd_levels(LevelValues::unknown().with_avc(AVC_L4_MAX_BR, AVC_L4_MAX_CPB))
            .with_tstd_reporting(),
    )
}

fn micros(k: usize) -> Duration {
    Duration::from_micros(Synth::packet_end_micros(k))
}

/// Feed every packet, calling `probe(k, monitor)` after packet `k`.
fn run(synth: &Synth, mut probe: impl FnMut(usize, &ConformanceMonitor)) -> Vec<Event> {
    let mut monitor = monitor();
    let mut findings = Vec::new();
    for (k, packet) in synth.packets.iter().enumerate() {
        for event in monitor.feed(packet, micros(k)) {
            if let Some(finding) = &event.tstd {
                findings.push(finding.clone());
            }
        }
        probe(k, &monitor);
    }
    findings
}

fn ebn(monitor: &ConformanceMonitor, pid: u16) -> Option<u64> {
    monitor
        .main_tstd()
        .occupancy(Pid::from_const(pid), Buffer::Ebn)
}

// (a) H.222.0 §2.4.2.4 "Removal of access units": each AU leaves EBn at its
// own tdn(j). Three AVC AUs of 1000, 3000 and 500 payload bytes, PTS 1800,
// 3600, 5400 (tdn = 20, 40, 60 ms), all delivered by packet 34 (6579 µs).
// Their 1014 + 3014 + 514 bytes take packets 9-14, 15-31 and 32-34. At
// 3 byte/µs every payload byte has leaked into EBn long before 19 ms, and the
// last payload byte has carried every preceding PES header out of MBn. The
// packets that follow are PCRs, so after packet k the model is at 188k + 10 µs:
//   packet 106 -> 19 938 µs < 20 ms: EBn = 1000 + 3000 + 500 = 4500, MBn = 0
//   packet 107 -> 20 126 µs >= 20 ms: AU1 removed, EBn = 3500
//   packet 212 -> 39 866 µs < 40 ms: EBn = 3500
//   packet 213 -> 40 054 µs >= 40 ms: AU2 removed, EBn = 500
#[test]
fn removal_pairs_each_access_unit_with_its_own_decode_time() {
    let mut synth = Synth::new(&[(StreamType::H264, VIDEO)]);
    synth.pes(VIDEO, 0xE0, 1800, 1000, false);
    synth.pes(VIDEO, 0xE0, 3600, 3000, false);
    synth.pes(VIDEO, 0xE0, 5400, 500, false);
    synth.idle_until(260);
    let mut seen = Vec::new();
    let findings = run(&synth, |k, monitor| {
        if matches!(k, 106 | 107 | 212 | 213) {
            seen.push((
                k,
                ebn(monitor, VIDEO),
                monitor
                    .main_tstd()
                    .occupancy(Pid::from_const(VIDEO), Buffer::Mbn),
            ));
        }
    });
    assert_eq!(
        seen,
        vec![
            (106, Some(4500), Some(0)),
            (107, Some(3500), Some(0)),
            (212, Some(3500), Some(0)),
            (213, Some(500), Some(0)),
        ]
    );
    assert!(
        !findings
            .iter()
            .any(|f| matches!(f, Event::Underflow { .. } | Event::Overflow { .. })),
        "{findings:?}"
    );
}

// (b) H.222.0 §2.4.2.7 / §2.14.3.1: "Underflow of EBn occurs for AVC access
// unit An(j) when one or more bytes of An(j) are not present in EBn at the
// decoding time tdn(j)." AU1 (1000 payload bytes declared by an exact
// PES_packet_length, tdn 20 ms) has only its
// first packet (14 header + 170 payload bytes) delivered at packet 9; the
// other 830 payload bytes arrive in packets 140-144 (26 507 µs onwards). At
// 20 ms EBn holds 170 bytes of AU1, so the underflow is found at tdn = 20 ms
// with 1000 - 170 = 830 bytes missing, not when a later PES header arrives.
// Once AU2 (200 bytes, tdn 80 ms) closes AU1 the late AU leaves EBn, so by
// packet 199 EBn holds only AU2's 200 bytes.
#[test]
fn late_bytes_underflow_at_the_decoding_time() {
    let mut synth = Synth::new(&[(StreamType::H264, VIDEO)]);
    let rest = synth.pes_split(VIDEO, 0xE0, 1800, &[0xA5; 1000], 1);
    synth.idle_until(140);
    synth.continuation(VIDEO, &rest);
    synth.pes(VIDEO, 0xE0, 7200, 200, false);
    synth.idle_until(200);
    let mut last = None;
    let findings = run(&synth, |k, monitor| {
        if k == 199 {
            last = ebn(monitor, VIDEO);
        }
    });
    let underflows: Vec<_> = findings
        .iter()
        .filter(|f| matches!(f, Event::Underflow { .. }))
        .collect();
    assert_eq!(underflows.len(), 1, "{findings:?}");
    assert!(
        matches!(
            underflows[0],
            Event::Underflow { buffer: Buffer::Ebn, pid, at, .. }
                if *pid == Pid::from_const(VIDEO) && *at == Duration::from_millis(20)
        ),
        "{underflows:?}"
    );
    assert!(
        matches!(underflows[0], Event::Underflow { missing: 830, .. }),
        "{underflows:?}"
    );
    assert_eq!(last, Some(200));
}

// (c) H.222.0 §2.4.2.7: under the leak method MBn "shall empty at least once
// every second". MPEG-2 video with vbv_buffer_size 8000 bits (EBSn 1000
// bytes) and Rmax = Rbxn = 8 000 000 bit/s = 1 byte/µs. 2000 bytes enter MBn
// at t = 0; 1000 leak into EBn by 1000 µs, EBn is then full and no access
// unit is removed, so 1000 bytes stay in MBn: the one-second check made at
// t = 1 s finds MBn never empty. The twin with 500 bytes empties MBn at
// 500 µs and reports nothing.
#[test]
fn mbn_not_emptied_within_one_second() {
    let pid = Pid::from_const(VIDEO);
    let config = StreamConfig::video(pid, VideoCoding::Mpeg2)
        .with_vbv_buffer_size_bits(8000)
        .with_levels(LevelValues::unknown().with_mpeg2(8_000_000, 16_000));
    let run = |bytes: u64| {
        let mut model = Tstd::new(1_000_000, Duration::ZERO);
        model.add_stream(config.clone(), Duration::ZERO);
        model.feed_es(pid, bytes, Duration::ZERO);
        model.advance_to(Duration::from_millis(1500));
        (
            model.take_events(),
            model.occupancy(pid, Buffer::Mbn),
            model.occupancy(pid, Buffer::Ebn),
        )
    };
    let (events, mbn, ebn) = run(2000);
    assert_eq!((mbn, ebn), (Some(1000), Some(1000)));
    assert!(
        events.iter().any(|e| matches!(
            e,
            Event::NotEmptied { pid: p, at } if *p == pid && *at == Duration::from_secs(1)
        )),
        "{events:?}"
    );
    let (events, mbn, ebn) = run(500);
    assert_eq!((mbn, ebn), (Some(0), Some(500)));
    assert!(
        !events.iter().any(|e| matches!(e, Event::NotEmptied { .. })),
        "{events:?}"
    );
}

// (d) H.222.0 §2.4.2.4 "other audio": BSn = 3584 bytes, and §2.4.2.7 "Bn
// shall not overflow". One MPEG-1 audio PES (stream_type 0x03) of seven
// 576-byte Layer II frames (4032 payload bytes), PES_packet_length exact,
// PTS 9000 (100 ms, after the last packet). Bn takes PES header bytes too,
// 184 bytes per packet: after 19 packets 3496 <= 3584, after 20 packets
// 3680 > 3584, so exactly one overflow with occupancy 3680.
#[test]
fn other_audio_bn_overflow_is_reported() {
    let mut synth = Synth::new(&[(StreamType::Mpeg1Audio, AUDIO)]);
    synth.pes_bytes(AUDIO, 0xC0, 9000, &crate::tstd_synth::mp2_frames(7), true);
    synth.idle_until(60);
    let findings = run(&synth, |_, _| {});
    let overflows: Vec<_> = findings
        .iter()
        .filter(|f| matches!(f, Event::Overflow { .. }))
        .collect();
    assert_eq!(overflows.len(), 1, "{findings:?}");
    assert!(
        matches!(
            overflows[0],
            Event::Overflow { buffer: Buffer::Bn, pid, occupancy: 3680, capacity: 3584, .. }
                if *pid == Pid::from_const(AUDIO)
        ),
        "{overflows:?}"
    );
}

// H.222.0 §2.4.2.4: "Decoding times tdn(j + 1), tdn(j + 2), ... of access
// units without encoded DTS or PTS fields which directly follow access unit
// j may be derived from information in the elementary stream." One MPEG-1
// audio PES carries three 576-byte Layer II frames (24 ms each) with PTS
// 2700 (30 ms): tdn = 30, 54 and 78 ms. Its 14 + 1728 bytes take 10 packets.
// The first 4 (14 + 722 bytes, so frame 1 is whole) arrive at packet 9; the
// other 6 arrive from packet `late` on. At packet 230 (43 427 µs) frame 2 is
// in Bn before 54 ms: no underflow. At packet 300 (56 587 µs) frame 2 is
// short at 54 ms by 2 x 576 - 722 = 430 bytes.
fn audio_frames_arriving_from(late: usize) -> Vec<Event> {
    let mut synth = Synth::new(&[(StreamType::Mpeg1Audio, AUDIO)]);
    let rest = synth.pes_split(AUDIO, 0xC0, 2700, &crate::tstd_synth::mp2_frames(3), 4);
    synth.idle_until(late);
    synth.continuation(AUDIO, &rest);
    synth.idle_until(late + 300);
    run(&synth, |_, _| {})
}

#[test]
fn audio_frames_in_one_pes_are_removed_at_their_own_decoding_times() {
    let on_time = audio_frames_arriving_from(230);
    assert!(
        !on_time
            .iter()
            .any(|f| matches!(f, Event::Underflow { .. } | Event::Overflow { .. })),
        "{on_time:?}"
    );
    let late = audio_frames_arriving_from(300);
    let underflows: Vec<_> = late
        .iter()
        .filter(|f| matches!(f, Event::Underflow { .. }))
        .collect();
    assert_eq!(underflows.len(), 1, "{late:?}");
    assert!(
        matches!(
            underflows[0],
            Event::Underflow { buffer: Buffer::Bn, missing: 430, at, .. }
                if *at == Duration::from_millis(54)
        ),
        "{underflows:?}"
    );
}

// F1, H.222.0 §2.4.2.7: EBn underflows only when "one or more bytes of
// An(j) are not present in EBn" at tdn(j). AVC video PES packets carry
// PES_packet_length = 0, so an access unit's size is known only when the
// next PES packet starts. AU1 (1000 payload bytes, tdn 20 ms) arrives whole
// in packets 9-14 and no PES packet follows, while PCRs run on to packet 159
// (29 902 µs): its bytes are all in EBn, so there is no underflow.
#[test]
fn unbounded_pes_without_a_successor_does_not_underflow() {
    let mut synth = Synth::new(&[(StreamType::H264, VIDEO)]);
    synth.pes(VIDEO, 0xE0, 1800, 1000, false);
    synth.idle_until(160);
    let findings = run(&synth, |_, _| {});
    assert!(
        !findings
            .iter()
            .any(|f| matches!(f, Event::Underflow { .. })),
        "{findings:?}"
    );
}

// F1: the same AU with PES_packet_length = 0, only its first packet (170
// payload bytes) at packet 9 and the other 830 bytes in packets 140-144
// (26 507 µs onwards, after tdn = 20 ms). AU2 starting at packet 145 fixes
// AU1's size at 1000 bytes; the verdict is the one due at tdn: 830 bytes
// missing at 20 ms.
#[test]
fn unbounded_pes_underflow_is_judged_once_its_size_is_known() {
    let mut synth = Synth::new(&[(StreamType::H264, VIDEO)]);
    let rest = synth.pes_split_length(VIDEO, 0xE0, 1800, &[0xA5; 1000], 1, false);
    synth.idle_until(140);
    synth.continuation(VIDEO, &rest);
    synth.pes(VIDEO, 0xE0, 7200, 200, false);
    synth.idle_until(200);
    let findings = run(&synth, |_, _| {});
    let underflows: Vec<_> = findings
        .iter()
        .filter(|f| matches!(f, Event::Underflow { .. }))
        .collect();
    assert_eq!(underflows.len(), 1, "{findings:?}");
    assert!(
        matches!(
            underflows[0],
            Event::Underflow { buffer: Buffer::Ebn, missing: 830, at, .. }
                if *at == Duration::from_millis(20)
        ),
        "{underflows:?}"
    );
}

// ETSI TS 102 366 §E.1.3.1.1: a dependent substream frame belongs to the
// access unit of the independent frame before it, so it shares that frame's
// decoding time. One E-AC-3 PES (stream_type 0x06 with an
// enhanced_AC-3_descriptor) carries I0 D0 I1 D1 I2 D2, each 512 bytes, PTS
// 2700: I0/D0 decode at 30 ms, I1/D1 at 62 ms, I2/D2 at 94 ms. The 14 + 3072
// bytes arrive by packet 25; Bn = 3086.
//   packet 170 -> 31 970 µs: I0 + header + D0 removed, Bn = 3086 - 1038 = 2048
//   packet 331 -> 62 238 µs: I1 + D1 removed, Bn = 1024
#[test]
fn eac3_dependent_frames_share_the_independent_decoding_time() {
    let descriptor = [0x7A_u8, 0x01, 0x00];
    let mut synth =
        Synth::with_descriptors(&[(StreamType::PesPrivateData, AUDIO, &descriptor[..])]);
    let mut payload = Vec::new();
    for _ in 0..3 {
        payload.extend(crate::tstd_synth::eac3_frame(0, 255));
        payload.extend(crate::tstd_synth::eac3_frame(1, 255));
    }
    synth.pes_bytes(AUDIO, 0xBD, 2700, &payload, true);
    synth.idle_until(340);
    let mut seen = Vec::new();
    let findings = run(&synth, |k, monitor| {
        if matches!(k, 170 | 331) {
            seen.push((
                k,
                monitor
                    .main_tstd()
                    .occupancy(Pid::from_const(AUDIO), Buffer::Bn),
            ));
        }
    });
    assert_eq!(
        seen,
        vec![(170, Some(2048)), (331, Some(1024))],
        "{findings:?}"
    );
}

// One PES packet without a PTS must not end the model of its PID. AU1 (500
// bytes, tdn 20 ms), then a PES packet with no PTS or DTS (300 bytes), then
// AU3 (400 bytes, tdn 60 ms), all exact-length and in by packet 16. The
// untimed bytes cannot be given a decoding time of their own, so they leave
// EBn with the next timed access unit:
//   packet 107 -> 20 126 µs: AU1 removed, EBn = 300 + 400 = 700
//   packet 319 -> 59 982 µs: EBn = 700
//   packet 320 -> 60 170 µs: AU3 and the untimed bytes removed, EBn = 0
#[test]
fn an_untimed_pes_does_not_stop_the_model() {
    let mut synth = Synth::new(&[(StreamType::H264, VIDEO)]);
    synth.pes(VIDEO, 0xE0, 1800, 500, true);
    synth.pes_untimed(VIDEO, 0xE0, 300);
    synth.pes(VIDEO, 0xE0, 5400, 400, true);
    synth.idle_until(330);
    let mut seen = Vec::new();
    let findings = run(&synth, |k, monitor| {
        if matches!(k, 107 | 319 | 320) {
            seen.push((k, ebn(monitor, VIDEO)));
        }
    });
    assert_eq!(
        seen,
        vec![(107, Some(700)), (319, Some(700)), (320, Some(0))],
        "{findings:?}"
    );
    assert!(
        !findings
            .iter()
            .any(|f| matches!(f, Event::Underflow { .. } | Event::Overflow { .. })),
        "{findings:?}"
    );
}
