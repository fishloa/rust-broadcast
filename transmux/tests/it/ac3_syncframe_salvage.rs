//! AC-3 / E-AC-3 syncframe salvage from damaged PES units (#5053).
//!
//! A damaged AC-3 / E-AC-3 PES unit (a continuity gap caught it, or a bounded
//! unit closed short) is kept frame by frame under EITHER `UnitLossPolicy`: a
//! syncframe whose own `crc2` verifies — AC-3 `crc2` (ATSC A/52-2018 / ETSI TS
//! 102 366 §4.4.5.2: "the 16-bit CRC applies to the entire syncframe") or the
//! E-AC-3 single CRC (§E.2.2: "covers the entire syncframe"; algorithm
//! §6.10.1) — is delivered; a syncframe that fails it is not delivered, under
//! either policy (a decoder cannot conceal a corrupt audio frame the way it
//! conceals a damaged video slice), and each dropped syncframe is a `Damage`
//! report (`audio frame`). The CRC predicate is `broadcast-bitstream`'s own
//! (`eac3_frame_crc_ok`); no second CRC is written here.
//!
//! Real captures (private; skip loudly when `SKIP_PRIVATE_FIXTURES=1` or the
//! private checkout is absent): `ts/france-tnt-m6-eac3-zenith.ts` and
//! `ts/live-channels/tf-1-8-mb.ts`.

use broadcast_bitstream::ac3_syncframe::eac3_frame_crc_ok;
use std::collections::BTreeMap;
use test_harness::ac3::eac3_bsi;
use transmux::UnitLossPolicy;
use transmux::pipeline::CodecConfig;
use transmux::ts_demux::{DemuxEvent, StreamingTsDemux};

const WHO: &str = "transmux/tests/it/ac3_syncframe_salvage.rs";

/// Per E-AC-3 PID: `(samples, damaged flags, crc-valid samples)` of one run.
type Shape = BTreeMap<u16, (usize, usize, usize)>;

fn run_ts(bytes: &[u8], policy: UnitLossPolicy) -> (Shape, Vec<Vec<u8>>, usize, usize) {
    let mut demux =
        StreamingTsDemux::new(test_harness::collect::ts_limits().with_damaged_units(policy));
    for chunk in bytes.chunks(64 * 1024) {
        demux.feed(chunk).expect("valid timing");
    }
    demux.finish().expect("valid timing");
    let mut pid_of = BTreeMap::new();
    let mut shape: Shape = BTreeMap::new();
    let mut crc_bad_delivered = 0usize;
    let mut audio_frame_drops = 0usize;
    let mut delivered: Vec<Vec<u8>> = Vec::new();
    while let Some(event) = demux.poll_event() {
        match event {
            DemuxEvent::TrackAdded(spec) => {
                if matches!(spec.config, CodecConfig::Eac3 { .. })
                    && let Some(pid) = spec.source_pid
                {
                    pid_of.insert(spec.track_id, pid.value());
                    shape.entry(pid.value()).or_default();
                }
            }
            DemuxEvent::Sample {
                track_id, sample, ..
            } => {
                if let Some(pid) = pid_of.get(&track_id) {
                    delivered.push(sample.data.to_vec());
                    let entry = shape.entry(*pid).or_default();
                    entry.0 += 1;
                    entry.1 += usize::from(sample.flags.damaged);
                    let ok = eac3_frame_crc_ok(&sample.data);
                    entry.2 += usize::from(ok);
                    crc_bad_delivered += usize::from(!ok);
                }
            }
            DemuxEvent::Damage(damage) if damage.what() == "audio frame" => {
                audio_frame_drops += 1;
            }
            _ => {}
        }
    }
    (shape, delivered, crc_bad_delivered, audio_frame_drops)
}

/// `(PID, samples, damaged, crc-valid)` rows of the E-AC-3 tracks, for a map
/// keyed by PID.
fn rows(shape: &Shape) -> Vec<(u16, usize, usize, usize)> {
    shape
        .iter()
        .map(|(&pid, &(samples, damaged, ok))| (pid, samples, damaged, ok))
        .collect()
}

/// `ts/france-tnt-m6-eac3-zenith.ts`: every E-AC-3 unit is damaged and nearly
/// every syncframe fails its CRC. Under `Drop` (the branch-head result: no
/// E-AC-3 track at all) the two PIDs 0x82 and 0x83 now deliver the one
/// CRC-valid syncframe each damaged units still carry; under `DeliverFlagged`
/// the head delivered 19/23/24 samples (PIDs 0x82/0x83/0x84), every one of
/// them failing the CRC: now 0x82 delivers 1 and 0x83 delivers 2 CRC-valid
/// syncframes and 0x84 (no CRC-valid frame) is not announced.
#[test]
fn m6_zenith_eac3_tracks_deliver_their_crc_valid_syncframes_under_both_policies() {
    let Some(bytes) = test_fixtures::require_bytes("ts/france-tnt-m6-eac3-zenith.ts", WHO) else {
        return;
    };
    let (drop_shape, _, drop_bad, _) = run_ts(&bytes, UnitLossPolicy::Drop);
    let (df_shape, _, df_bad, _) = run_ts(&bytes, UnitLossPolicy::DeliverFlagged);
    // Before (branch head): Drop delivered no E-AC-3 track; DeliverFlagged
    // delivered [(130, 19), (131, 23), (132, 24)] samples, 0 CRC-valid.
    assert_eq!(
        rows(&drop_shape),
        vec![(130, 1, 0, 1), (131, 1, 0, 1)],
        "Drop: CRC-valid syncframes salvaged from damaged PES"
    );
    assert_eq!(
        rows(&df_shape),
        vec![(130, 1, 0, 1), (131, 2, 0, 2)],
        "DeliverFlagged: CRC-valid syncframes salvaged from damaged PES"
    );
    assert_eq!(
        drop_bad, 0,
        "every delivered syncframe passes the CRC check"
    );
    assert_eq!(df_bad, 0, "every delivered syncframe passes the CRC check");
    // The CRC-valid count delivered now beats the head (0 under both).
    let drop_total: usize = drop_shape.values().map(|s| s.2).sum();
    let df_total: usize = df_shape.values().map(|s| s.2).sum();
    assert_eq!(
        (drop_total, df_total),
        (2, 3),
        "CRC-valid frames delivered (head: 0/0)"
    );
}

/// `ts/live-channels/tf-1-8-mb.ts`: a live lossy capture with healthy E-AC-3
/// traffic and damaged stretches. Head: Drop delivered 222/228/234 samples
/// (all CRC-valid), DeliverFlagged 277/280/279 of which 243/245/250 were
/// CRC-valid (98 failed the CRC and were delivered anyway). Now every
/// delivered frame passes the CRC check, and the salvage adds the CRC-valid
/// frames of damaged units: Drop 271/279/285; DeliverFlagged 299/312/346.
#[test]
fn tf1_eac3_tracks_deliver_only_crc_valid_syncframes_and_salvage_more() {
    let Some(bytes) = test_fixtures::require_bytes("ts/live-channels/tf-1-8-mb.ts", WHO) else {
        return;
    };
    let (drop_shape, _, drop_bad, _drop_drops) = run_ts(&bytes, UnitLossPolicy::Drop);
    let (df_shape, _, df_bad, df_drops) = run_ts(&bytes, UnitLossPolicy::DeliverFlagged);
    let counts = |shape: &Shape| -> Vec<(u16, usize)> {
        rows(shape).into_iter().map(|(p, s, _, _)| (p, s)).collect()
    };
    assert_eq!(
        counts(&drop_shape),
        vec![(130, 271), (131, 279), (132, 285)],
        "Drop: head had 222/228/234"
    );
    assert_eq!(
        counts(&df_shape),
        vec![(130, 299), (131, 314), (132, 346)],
        "DeliverFlagged: head had 277/280/279"
    );
    assert_eq!(
        drop_bad, 0,
        "every delivered syncframe passes the CRC check"
    );
    assert_eq!(df_bad, 0, "every delivered syncframe passes the CRC check");
    // Before: CRC-valid delivered under DeliverFlagged 243/245/250 = 738;
    // now 299+314+346 = 959, all of them valid.
    let df_total: usize = df_shape.values().map(|s| s.2).sum();
    assert!(
        df_total > 738,
        "more CRC-valid frames than the head: {df_total}"
    );
    // Under DeliverFlagged the damaged units carry syncframes that fail the
    // CRC: each is dropped and reported. Under Drop the units the salvage
    // reaches hold only CRC-valid frames in this capture, so nothing is
    // reported there.
    assert!(df_drops > 0, "each dropped syncframe is reported");
}

/// A synthetic damaged unit: four E-AC-3 syncframes in one bounded PES that
/// declares more than it carries (the next PUSI closes it short, so the
/// assembler hands it out through `pop_lost`). Frame 2 has one byte flipped in
/// its body, so its `crc2` fails. Under either policy the three syncframes
/// that verify are delivered (byte-exact), the flipped one is not, and the
/// drop is one `audio frame` Damage report.
#[test]
fn a_flipped_byte_in_one_syncframe_of_a_damaged_unit_is_delivered_only_through_its_crc() {
    // Frame 2 has one byte flipped in its body -> its crc2 fails.
    let f0 = eac3_bsi(0, 0, 191, 2, false, 0, 3, None, None);
    let f1 = eac3_bsi(0, 0, 191, 2, false, 0, 3, None, None);
    let mut f2 = eac3_bsi(0, 0, 191, 2, false, 0, 3, None, Some(1));
    let f3 = eac3_bsi(0, 0, 191, 2, false, 0, 3, None, None);
    let mid = f2.len() / 2;
    f2[mid] ^= 0x10;
    assert!(!eac3_frame_crc_ok(&f2), "flipped byte breaks crc2");
    assert!(eac3_frame_crc_ok(&f0) && eac3_frame_crc_ok(&f1) && eac3_frame_crc_ok(&f3));
    let mut payload = Vec::new();
    payload.extend_from_slice(&f0);
    payload.extend_from_slice(&f1);
    payload.extend_from_slice(&f2);
    payload.extend_from_slice(&f3);
    // One bounded PES declaring more than it carries (`PES_packet_length`
    // 500 bytes past the frames): the next PUSI closes it short, so the
    // assembler discards it as a short unit and hands it out through
    // `pop_lost` (OnGap::HandOut), under either policy.
    let mut pes = vec![0x00, 0x00, 0x01, 0xBD];
    let declared = 3 + 5 + payload.len() + 500;
    pes.extend_from_slice(&(declared as u16).to_be_bytes());
    pes.extend_from_slice(&[0x80, 0x80, 0x05]);
    pes.extend_from_slice(&[0x21, 0x00, 0x01, 0x00, 0x01]);
    pes.extend_from_slice(&payload);
    assert!(
        pes.len() > 2 * (188 - 4),
        "the unit spans several TS packets"
    );
    let mut ts = ts_head();
    ts.extend_from_slice(&pes_packets(ES_PID, 0, &pes));
    // A second, intact PES after it so the track has a later access unit.
    let good = eac3_bsi(0, 0, 127, 2, false, 0, 3, None, None);
    let mut pes2 = vec![0x00, 0x00, 0x01, 0xBD];
    pes2.extend_from_slice(&((3 + 5 + good.len()) as u16).to_be_bytes());
    pes2.extend_from_slice(&[0x80, 0x80, 5]);
    pes2.extend_from_slice(&[0x21, 0x00, 0x01, 0x00, 0x01]);
    pes2.extend_from_slice(&good);
    let cc_after = (pes.len().div_ceil(188 - 4)) as u8;
    ts.extend_from_slice(&pes_packets(ES_PID, cc_after, &pes2));

    for policy in [UnitLossPolicy::Drop, UnitLossPolicy::DeliverFlagged] {
        let (shape, delivered, bad, drops) = run_ts(&ts, policy);
        assert_eq!(bad, 0, "{policy:?}: no CRC-invalid frame is delivered");
        let (samples, _, ok) = shape.get(&ES_PID).copied().unwrap_or_default();
        assert_eq!(
            ok, samples,
            "{policy:?}: every delivered frame verifies: {shape:?}"
        );
        assert_eq!(
            samples, 4,
            "{policy:?}: 3 salvaged + the good unit: {shape:?}"
        );
        assert_eq!(
            drops, 1,
            "{policy:?}: the one dropped syncframe is reported"
        );
        // The three CRC-valid syncframes of the damaged unit and the later
        // good unit are delivered, byte-exact; the flipped one is not.
        assert!(delivered.iter().any(|d| d[..] == f0[..]), "{policy:?}: f0");
        assert!(delivered.iter().any(|d| d[..] == f1[..]), "{policy:?}: f1");
        assert!(delivered.iter().any(|d| d[..] == f3[..]), "{policy:?}: f3");
        assert!(
            delivered.iter().any(|d| d[..] == good[..]),
            "{policy:?}: good"
        );
        assert!(
            !delivered.iter().any(|d| d[..] == f2[..]),
            "{policy:?}: the flipped f2"
        );
    }
}

const STREAM_TYPE_EAC3: u8 = 0x87;
const STREAM_TYPE_AC3: u8 = 0x81;
const ES_PID: u16 = 0x0100;
const PMT_PID: u16 = 0x0064;
const PROGRAM: u16 = 1;

fn crc32_mpeg2(section: &[u8]) -> u32 {
    broadcast_common::crc32_mpeg2::compute(section)
}

fn pat_section() -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&PROGRAM.to_be_bytes());
    body.extend_from_slice(&(0xE000 | PMT_PID).to_be_bytes());
    section_bytes(0x00, PROGRAM, &body)
}

fn pmt_section(stream_type: u8) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&(0xE000 | ES_PID).to_be_bytes());
    body.extend_from_slice(&0xF000u16.to_be_bytes());
    body.push(stream_type);
    body.extend_from_slice(&(0xE000 | ES_PID).to_be_bytes());
    body.extend_from_slice(&0xF000u16.to_be_bytes());
    section_bytes(0x02, PROGRAM, &body)
}

fn section_bytes(table_id: u8, extension: u16, body: &[u8]) -> Vec<u8> {
    let section_length = 5 + body.len() + 4;
    let mut s = vec![
        table_id,
        0xB0 | ((section_length >> 8) as u8),
        section_length as u8,
    ];
    s.extend_from_slice(&extension.to_be_bytes());
    s.push(0xC1);
    s.push(0x00);
    s.push(0x00);
    s.extend_from_slice(body);
    let crc = crc32_mpeg2(&s);
    s.extend_from_slice(&crc.to_be_bytes());
    s
}

fn psi_packets(pid: u16, cc: u8, section: &[u8]) -> Vec<u8> {
    let mut payload = vec![0x00];
    payload.extend_from_slice(section);
    pes_packets(pid, cc, &payload)
}

fn ts_head_for(stream_type: u8) -> Vec<u8> {
    let mut ts = psi_packets(0x0000, 0, &pat_section());
    ts.extend_from_slice(&psi_packets(PMT_PID, 0, &pmt_section(stream_type)));
    ts
}

fn ts_head() -> Vec<u8> {
    ts_head_for(STREAM_TYPE_EAC3)
}

fn pes_packets(pid: u16, cc0: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut off = 0usize;
    let mut first = true;
    let mut cc = cc0;
    while off < payload.len() {
        let take = (payload.len() - off).min(188 - 4);
        let mut p = [0xFFu8; 188];
        p[0] = 0x47;
        p[1] = ((pid >> 8) as u8 & 0x1F) | if first { 0x40 } else { 0x00 };
        p[2] = (pid & 0xFF) as u8;
        if take < 188 - 4 {
            // The last packet: stuff the rest with an adaptation field (a
            // real multiplexer pads in the adaptation field, never in the
            // payload: ISO/IEC 13818-1 §2.4.3.6).
            let af_len = (188 - 4 - take) - 1;
            p[3] = 0x30 | (cc & 0x0F);
            p[4] = af_len as u8;
            if af_len > 0 {
                p[5] = 0x00;
                p[6..5 + af_len].fill(0xFF);
            }
            p[5 + af_len..].copy_from_slice(&payload[off..off + take]);
        } else {
            p[3] = 0x10 | (cc & 0x0F);
            p[4..4 + take].copy_from_slice(&payload[off..off + take]);
        }
        out.extend_from_slice(&p);
        off += take;
        first = false;
        cc = cc.wrapping_add(1);
    }
    out
}

// ---------------------------------------------------------------------------
// Timeline of a dropped AC-3 / E-AC-3 syncframe (#5053)
// ---------------------------------------------------------------------------

/// Real syncframes cut from the committed aligned Dolby capture: the first
/// three samples of the AC-3 (PID 0x102) or E-AC-3 (PID 0x103) track of
/// `ts/audio-pes-straddle/sintel-ac3-eac3-aligned.ts` (48 kHz, one syncframe
/// per sample, 1536 samples = 2880 ticks of the 90 kHz PES clock each).
fn real_syncframes(stream_type: u8) -> [Vec<u8>; 3] {
    let bytes = test_fixtures::read("ts/audio-pes-straddle/sintel-ac3-eac3-aligned.ts");
    let media = test_harness::collect::media_from_ts(&bytes).expect("demux the capture");
    let want = if stream_type == STREAM_TYPE_AC3 {
        "AC-3"
    } else {
        "E-AC-3"
    };
    let track = media
        .tracks
        .iter()
        .find(|t| t.spec.config.name() == want)
        .unwrap_or_else(|| panic!("the capture carries a {want} track"));
    assert_eq!(track.spec.timescale.get(), 48_000);
    let frames: Vec<Vec<u8>> = track
        .samples
        .iter()
        .take(3)
        .map(|s| s.data.to_vec())
        .collect();
    assert_eq!(frames.len(), 3, "three syncframes");
    for f in &frames {
        assert!(
            f.len() > 2 && f[0] == 0x0B && f[1] == 0x77,
            "a real syncframe starts with 0x0B77"
        );
        assert!(
            eac3_frame_crc_ok(f),
            "a real syncframe passes its CRC check"
        );
    }
    [frames[0].clone(), frames[1].clone(), frames[2].clone()]
}

/// One flipped body byte: the frame keeps its header (a whole syncframe is
/// still cut there), only its `crc2` fails.
fn flip_body_byte(frame: &mut [u8]) {
    let mid = frame.len() / 2;
    frame[mid] ^= 0x10;
}

/// The five-byte PTS field of a PES header (ISO/IEC 13818-1 §2.4.3.7,
/// Table 2-21): `0010 PTS[32..30] 1 | PTS[29..22] | PTS[21..15] 1 | PTS[14..7] |
/// PTS[6..0] 1`.
fn pts_field(pts: u64) -> [u8; 5] {
    let p = pts & 0x1_FFFF_FFFF;
    [
        0x20 | (((p >> 30) & 0x7) as u8) << 1 | 1,
        ((p >> 22) & 0xFF) as u8,
        (((p >> 15) & 0x7F) as u8) << 1 | 1,
        ((p >> 7) & 0xFF) as u8,
        ((p & 0x7F) as u8) << 1 | 1,
    ]
}

/// One bounded PES with a PTS and a PTS-only optional header carrying
/// `payload` (private stream 1: the AC-3 / E-AC-3 carriage).
fn pes_with_pts(pts: u64, payload: &[u8]) -> Vec<u8> {
    let mut pes = vec![0x00, 0x00, 0x01, 0xBD];
    let length = 3 + 5 + payload.len();
    pes.extend_from_slice(&(length as u16).to_be_bytes());
    pes.extend_from_slice(&[0x80, 0x80, 0x05]);
    pes.extend_from_slice(&pts_field(pts));
    pes.extend_from_slice(payload);
    pes
}

/// What one synthetic capture gave: the delivered samples' `(bytes, dts)`,
/// the "audio frame" `Damage` count and the `TimelineRepaired` count.
struct TimelineOutcome {
    samples: Vec<(Vec<u8>, i64)>,
    /// Damage reports whose `what` is "audio frame".
    audio_frame_drops: usize,
    /// Every `Damage` report.
    damages: usize,
    timeline_repaired: usize,
}

fn demux_timeline(ts: &[u8]) -> TimelineOutcome {
    let mut demux = StreamingTsDemux::new(test_harness::collect::ts_limits());
    for chunk in ts.chunks(4 * 1024) {
        demux.feed(chunk).expect("valid timing");
    }
    demux.finish().expect("valid timing");
    let mut out = TimelineOutcome {
        samples: Vec::new(),
        audio_frame_drops: 0,
        damages: 0,
        timeline_repaired: 0,
    };
    while let Some(event) = demux.poll_event() {
        match event {
            DemuxEvent::Sample { sample, .. } => out.samples.push((
                sample.data.to_vec(),
                sample
                    .timing
                    .and_then(|t| t.dts())
                    .expect("a timed audio sample"),
            )),
            DemuxEvent::Damage(damage) => {
                out.damages += 1;
                if damage.what() == "audio frame" {
                    out.audio_frame_drops += 1;
                }
                if damage.kind() == broadcast_core::damage::DamageKind::TimelineRepaired {
                    out.timeline_repaired += 1;
                }
            }
            _ => {}
        }
    }
    out
}

/// The 90 kHz PES clock of the test: unit A at 1 s, unit B three frame
/// durations later (1536 samples at 48 kHz = 2880 ticks of 90 kHz each).
const PTS_A: u64 = 90_000;
const FRAME_TICKS_90K: u64 = 2_880;
const PTS_B: u64 = PTS_A + 3 * FRAME_TICKS_90K;
const BASE_TRACK_TICK: i64 = 48_000;
const FRAME_TICKS: i64 = 1_536;

/// Pick the outcome rows the timeline assertions need for one codec and one
/// corruption pattern, under both the intact (normal path) and the damaged
/// (gap-caught, salvage) route.
fn assert_dropped_frame_keeps_its_slot(stream_type: u8, corrupt_first: bool) {
    let [f0, f1, f2] = real_syncframes(stream_type);
    let mut corrupt = [f0.clone(), f1.clone(), f2.clone()];
    flip_body_byte(&mut corrupt[1]);
    assert!(
        !eac3_frame_crc_ok(&corrupt[1]),
        "the middle frame fails its CRC"
    );
    if corrupt_first {
        flip_body_byte(&mut corrupt[0]);
        assert!(
            !eac3_frame_crc_ok(&corrupt[0]),
            "the first frame fails its CRC"
        );
    }
    let payload_a: Vec<u8> = [
        corrupt[0].as_slice(),
        corrupt[1].as_slice(),
        corrupt[2].as_slice(),
    ]
    .concat();
    let payload_b: Vec<u8> = [f0.as_slice(), f1.as_slice(), f2.as_slice()].concat();
    let unit_a = pes_with_pts(PTS_A, &payload_a);
    // The unit's own TS packets: PUSI on the first, continuations after. A
    // gap-caught variant follows them with a continuation whose
    // continuity_counter skips one (a continuity gap, §2.4.3.3), so the
    // assembler discards the unit and hands its bytes received so far out
    // through `pop_lost` (OnGap::HandOut): the salvage route.
    let packets_a = unit_a.len().div_ceil(188 - 4);
    assert!(packets_a >= 2, "the unit spans several TS packets");
    let mut gap_packet = [0xFFu8; 188];
    gap_packet[0] = 0x47;
    gap_packet[1] = ((ES_PID >> 8) as u8) & 0x1F;
    gap_packet[2] = (ES_PID & 0xFF) as u8;
    gap_packet[3] = 0x10 | ((packets_a as u8 + 1) & 0x0F);

    for damaged in [false, true] {
        let mut ts = ts_head_for(stream_type);
        ts.extend_from_slice(&pes_packets(ES_PID, 0, &unit_a));
        let cc_b = if damaged {
            ts.extend_from_slice(&gap_packet);
            packets_a as u8 + 2
        } else {
            packets_a as u8
        };
        ts.extend_from_slice(&pes_packets(ES_PID, cc_b, &pes_with_pts(PTS_B, &payload_b)));

        let out = demux_timeline(&ts);
        let tag =
            format!("stream_type {stream_type:#x} damaged={damaged} corrupt_first={corrupt_first}");
        let base = BASE_TRACK_TICK;
        // Unit A: the frames whose CRC passes, each at its own time.
        let mut delivered_a: Vec<(&[u8], i64)> = Vec::new();
        if !corrupt_first {
            delivered_a.push((f0.as_slice(), base));
        }
        delivered_a.push((f2.as_slice(), base + 2 * FRAME_TICKS));
        // Unit B: the next intact unit, continuing the frame-exact cursor.
        let mut delivered: Vec<(&[u8], i64)> = delivered_a.clone();
        delivered.push((f0.as_slice(), base + 3 * FRAME_TICKS));
        delivered.push((f1.as_slice(), base + 4 * FRAME_TICKS));
        delivered.push((f2.as_slice(), base + 5 * FRAME_TICKS));
        assert_eq!(
            out.samples.len(),
            delivered.len(),
            "{tag}: delivered samples"
        );
        for (i, ((bytes, dts), (want_bytes, want_dts))) in
            out.samples.iter().zip(delivered.iter()).enumerate()
        {
            assert_eq!(
                bytes.as_slice(),
                *want_bytes,
                "{tag}: sample {i} byte-exact"
            );
            assert_eq!(*dts, *want_dts, "{tag}: sample {i} dts");
        }
        // Each corrupt syncframe is reported exactly once as a Damage, and
        // the cursor covers the dropped frame: no TimelineRepaired.
        let corrupt_count = if corrupt_first { 2 } else { 1 };
        assert_eq!(
            out.audio_frame_drops, corrupt_count,
            "{tag}: each dropped syncframe is reported once"
        );
        // The only other report is the damage that made the unit damaged in
        // the first place: the continuity gap that caught it.
        assert_eq!(
            out.damages,
            corrupt_count + usize::from(damaged),
            "{tag}: no report is duplicated"
        );
        assert_eq!(
            out.timeline_repaired, 0,
            "{tag}: the dropped frame keeps its slot; no TimelineRepaired"
        );
    }
}

#[test]
fn a_dropped_ac3_syncframe_keeps_its_timeline_slot() {
    assert_dropped_frame_keeps_its_slot(STREAM_TYPE_AC3, false);
}

#[test]
fn a_dropped_eac3_syncframe_keeps_its_timeline_slot() {
    assert_dropped_frame_keeps_its_slot(STREAM_TYPE_EAC3, false);
}

#[test]
fn a_corrupt_first_ac3_syncframe_keeps_the_rest_on_their_true_times() {
    assert_dropped_frame_keeps_its_slot(STREAM_TYPE_AC3, true);
}

#[test]
fn a_corrupt_first_eac3_syncframe_keeps_the_rest_on_their_true_times() {
    assert_dropped_frame_keeps_its_slot(STREAM_TYPE_EAC3, true);
}
