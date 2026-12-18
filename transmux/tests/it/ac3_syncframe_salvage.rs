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
        vec![(130, 299), (131, 312), (132, 346)],
        "DeliverFlagged: head had 277/280/279"
    );
    assert_eq!(
        drop_bad, 0,
        "every delivered syncframe passes the CRC check"
    );
    assert_eq!(df_bad, 0, "every delivered syncframe passes the CRC check");
    // Before: CRC-valid delivered under DeliverFlagged 243/245/250 = 738;
    // now 299+312+346 = 957, all of them valid.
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

fn pmt_section() -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&(0xE000 | ES_PID).to_be_bytes());
    body.extend_from_slice(&0xF000u16.to_be_bytes());
    body.push(STREAM_TYPE_EAC3);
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

fn ts_head() -> Vec<u8> {
    let mut ts = psi_packets(0x0000, 0, &pat_section());
    ts.extend_from_slice(&psi_packets(PMT_PID, 0, &pmt_section()));
    ts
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
