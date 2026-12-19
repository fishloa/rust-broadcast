//! Foreign-clock PES PTS repair (#5083): real captures, an MPTS, and
//! synthetic variants built from the real capture's packets.

use broadcast_common::clock33::{
    MARKED_FIELD_LEN, PCR_EXT_MODULUS, PCR_WRAP_27MHZ, PTS_HZ, WRAP_33BIT, add_signed, pack_marked,
    pcr_forward_distance, pcr_split, signed_distance, unpack_marked,
};
use mpeg_ts::pid::Pid;
use mpeg_ts::ts::{TS_PACKET_SIZE, TsHeader, TsPacket};
use std::collections::BTreeMap;
use ts_fix::{
    ForeignPtsBounds, ForeignPtsEvent, ForeignPtsRestamp, PtsRewrite, TsFix, UnrewritableReason,
};

const RAI: &str = "ts/rai-1-teletext-foreign-pts-30s-zenith-tv.ts";
const TF1: &str = "ts/tf1-data-pid-pts0-head-2-mb-zenith-tv.ts";
const ORF1: &str = "ts/orf1-dvbs2-raw-zenith-tv.ts";
const FRANCE2: &str = "ts/france2.ts";

/// Bounds a test chooses: a PTS more than 30 s off the PCR is foreign (DVB
/// subtitles are often sent 1-3 s early), rewritten to sit 0.2 s ahead, held
/// while within 2 s of that target, an unflagged forward PCR step over 1 s is
/// a jump, and 3 consecutive out-of-drift PES confirm a new offset.
const BOUNDS: ForeignPtsBounds = ForeignPtsBounds::new(2_700_000, 18_000, 180_000, 90_000, 3);

/// The RAI 1 teletext PID and its programme PCR/video PID.
const RAI_TELETEXT: u16 = 0x259;
const RAI_PCR: u16 = 0xC9;
/// The measured RAI offset, +36111.04 s, in 90 kHz ticks.
const RAI_OFFSET_TICKS: i64 = 36_111 * PTS_HZ as i64 + 3_600;
/// Steady spacing of the capture's teletext PES: 20 ms.
const RAI_TELETEXT_SPACING: i64 = 1_800;

fn load(rel: &str) -> Vec<u8> {
    let Some(path) = test_fixtures::require(rel, "#5083") else {
        return Vec::new();
    };
    std::fs::read(&path).unwrap_or_else(|e| panic!("fixture {rel}: {e}"))
}

fn pid(p: &[u8]) -> u16 {
    (((p[1] & 0x1F) as u16) << 8) | u16::from(p[2])
}

fn pcr_of(p: &[u8]) -> Option<(u64, bool)> {
    let ts = TsPacket::parse(p).ok()?;
    let af = ts.adaptation_field()?.ok()?;
    Some((af.pcr?.as_27mhz(), af.discontinuity_indicator))
}

fn payload_start(p: &[u8]) -> Option<usize> {
    let header = TsHeader::parse(&p[..4]).ok()?;
    if !header.has_payload() {
        return None;
    }
    let mut cursor = 4;
    if header.has_adaptation() {
        cursor += 1 + usize::from(p[4]);
    }
    (cursor < p.len()).then_some(cursor)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PesTimes {
    pts: u64,
    dts: Option<u64>,
    pts_offset: usize,
    dts_offset: Option<usize>,
}

/// The PES header's PTS/DTS fields on a PUSI packet that starts a PES with
/// `PTS_DTS_flags` 10 or 11 and whose fields lie wholly inside the packet with
/// all marker bits set.
fn pes_times(p: &[u8]) -> Option<PesTimes> {
    let header = TsHeader::parse(&p[..4]).ok()?;
    if !header.pusi {
        return None;
    }
    let start = payload_start(p)?;
    let pl = &p[start..];
    if pl.len() < 9 || pl[0..3] != [0, 0, 1] {
        return None;
    }
    let flags = pl[7] & 0xC0;
    if flags != 0x80 && flags != 0xC0 {
        return None;
    }
    let pts_offset = start + 9;
    let field = |at: usize| -> Option<u64> {
        let b: [u8; MARKED_FIELD_LEN] = p.get(at..at + MARKED_FIELD_LEN)?.try_into().ok()?;
        let m = unpack_marked(&b);
        (m.markers == 7).then_some(m.timestamp)
    };
    Some(PesTimes {
        pts: field(pts_offset)?,
        dts: if flags == 0xC0 {
            Some(field(pts_offset + 5)?)
        } else {
            None
        },
        pts_offset,
        dts_offset: (flags == 0xC0).then_some(pts_offset + 5),
    })
}

/// Every PCR anchor of a stream, per PCR PID, and extrapolation between them.
#[derive(Clone)]
struct PcrRun {
    anchors: Vec<(usize, u64)>,
}

impl PcrRun {
    fn collect(data: &[u8]) -> BTreeMap<u16, PcrRun> {
        let mut runs: BTreeMap<u16, PcrRun> = BTreeMap::new();
        for (i, p) in data.chunks_exact(TS_PACKET_SIZE).enumerate() {
            if let Some((v, _)) = pcr_of(p) {
                runs.entry(pid(p))
                    .or_insert(PcrRun {
                        anchors: Vec::new(),
                    })
                    .anchors
                    .push((i, v));
            }
        }
        runs
    }

    /// The PCR at packet `at` in 90 kHz base ticks: the last anchor at or
    /// before `at`, extrapolated at the rate of the two anchors before it.
    fn pcr_90k(&self, at: usize) -> Option<u64> {
        let pos = self.anchors.partition_point(|(i, _)| *i <= at);
        if pos < 2 {
            return None;
        }
        let (p0, v0) = self.anchors[pos - 2];
        let (p1, v1) = self.anchors[pos - 1];
        let rate = u128::from(pcr_forward_distance(v0, v1));
        let span = u128::from((p1 - p0) as u64);
        let extra = u128::from((at - p1) as u64);
        let v = (u128::from(v1) + rate * extra / span) % u128::from(PCR_WRAP_27MHZ);
        Some(((v / u128::from(PCR_EXT_MODULUS)) as u64) & (WRAP_33BIT - 1))
    }
}

fn run_observe(
    data: &[u8],
    bounds: ForeignPtsBounds,
) -> (Vec<u8>, Vec<ForeignPtsEvent>, ForeignPtsRestamp) {
    let mut restamp = ForeignPtsRestamp::new(bounds);
    let mut out = data.to_vec();
    for (i, source) in data.chunks_exact(TS_PACKET_SIZE).enumerate() {
        let packet: &[u8; TS_PACKET_SIZE] = source.try_into().unwrap();
        if let Some(rewrite) = restamp.observe(packet) {
            let dest: &mut [u8; TS_PACKET_SIZE] = (&mut out
                [i * TS_PACKET_SIZE..(i + 1) * TS_PACKET_SIZE])
                .try_into()
                .unwrap();
            *dest = *packet;
            rewrite.apply(dest);
        }
    }
    (out, restamp.take_events(), restamp)
}

fn run_process(data: &[u8], bounds: ForeignPtsBounds) -> (Vec<u8>, Vec<ForeignPtsEvent>) {
    let mut restamp = ForeignPtsRestamp::new(bounds);
    let mut out = Vec::with_capacity(data.len());
    for source in data.chunks_exact(TS_PACKET_SIZE) {
        let mut packet: [u8; TS_PACKET_SIZE] = source.try_into().unwrap();
        restamp.process(&mut packet);
        out.extend_from_slice(&packet);
    }
    (out, restamp.take_events())
}

fn pes_starts(data: &[u8], want_pid: u16) -> Vec<(usize, u64)> {
    data.chunks_exact(TS_PACKET_SIZE)
        .enumerate()
        .filter(|(_, p)| pid(p) == want_pid)
        .filter_map(|(i, p)| pes_times(p).map(|t| (i, t.pts)))
        .collect()
}

fn read_pcr_field(field: &[u8; 6]) -> u64 {
    let base = (u64::from(field[0]) << 25)
        | (u64::from(field[1]) << 17)
        | (u64::from(field[2]) << 9)
        | (u64::from(field[3]) << 1)
        | u64::from(field[4] >> 7);
    let ext = u16::from((field[4] & 1) & 1) * 256 + u16::from(field[5]);
    base * PCR_EXT_MODULUS + u64::from(ext)
}

fn write_pcr_field(v: u64, field: &mut [u8]) {
    let (base, ext) = pcr_split(v);
    field[0] = (base >> 25) as u8;
    field[1] = (base >> 17) as u8;
    field[2] = (base >> 9) as u8;
    field[3] = (base >> 1) as u8;
    field[4] = (((base & 1) << 7) as u8) | 0x7E | ((ext >> 8) as u8 & 1);
    field[5] = ext as u8;
}

/// Rebuild a PES-start packet with an adaptation field that leaves exactly
/// `keep` bytes of payload, filled from the original payload's first `keep`
/// bytes.
fn squeeze_payload(packet: [u8; TS_PACKET_SIZE], keep: usize) -> [u8; TS_PACKET_SIZE] {
    let original = packet;
    let start = payload_start(&original).unwrap();
    assert!(TS_PACKET_SIZE - start > keep);
    let af_len = TS_PACKET_SIZE - 4 - 1 - keep;
    let mut rebuilt = [0u8; TS_PACKET_SIZE];
    rebuilt[..4].copy_from_slice(&original[..4]);
    rebuilt[3] = (rebuilt[3] & 0xCF) | 0x30;
    rebuilt[4] = af_len as u8;
    rebuilt[5] = 0x00;
    rebuilt[6..5 + af_len].fill(0xFF);
    let new_start = 4 + 1 + af_len;
    rebuilt[new_start..new_start + keep].copy_from_slice(&original[start..start + keep]);
    rebuilt
}

#[test]
fn rai_teletext_foreign_pts_locks_and_rewrites() {
    let input = load(RAI);
    if input.is_empty() {
        return;
    }
    let pcrs = PcrRun::collect(&input);
    let pcr_run = &pcrs[&RAI_PCR];
    let before = pes_starts(&input, RAI_TELETEXT);
    assert!(before.len() > 100, "teletext PES starts: {}", before.len());

    let (out, events) = run_process(&input, BOUNDS);

    let locked: Vec<&ForeignPtsEvent> = events
        .iter()
        .filter(|e| matches!(e, ForeignPtsEvent::Locked { .. }))
        .collect();
    assert_eq!(locked.len(), 1, "one lock expected: {events:?}");
    let ForeignPtsEvent::Locked {
        pid: lock_pid,
        offset,
        ..
    } = *locked[0]
    else {
        unreachable!()
    };
    assert_eq!(lock_pid.value(), RAI_TELETEXT);
    let error = signed_distance(
        (RAI_OFFSET_TICKS as u64) & (WRAP_33BIT - 1),
        (offset as u64) & (WRAP_33BIT - 1),
    );
    assert!(
        error.abs() <= PTS_HZ as i64 / 10,
        "offset {offset} is {:.4} s from +36111.04 s",
        error as f64 / PTS_HZ as f64
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, ForeignPtsEvent::Relearned { .. })),
        "no re-learn expected: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, ForeignPtsEvent::Unrewritable { .. })),
        "no unrewritable expected: {events:?}"
    );

    let after = pes_starts(&out, RAI_TELETEXT);
    assert_eq!(after.len(), before.len());
    let bound = BOUNDS.drift + BOUNDS.lead.abs();
    for (n, (before_item, after_item)) in before.iter().zip(after.iter()).enumerate() {
        let (at, new_pts) = *after_item;
        let old_pts = before_item.1;
        // The component's extrapolation uses the two PCRs before the packet.
        let Some(pcr) = pcr_run.pcr_90k(at.saturating_sub(1)) else {
            // The first PES start is before the second PCR anchor: it passes through.
            assert_eq!(
                new_pts, old_pts,
                "PES {n}: passed through before the PCR is known"
            );
            assert_eq!(n, 0);
            continue;
        };
        assert_ne!(
            new_pts, old_pts,
            "PES {n}: rewritten, including the locking PES at n == 1"
        );
        let residual = signed_distance(pcr, new_pts);
        assert!(
            residual.abs() <= bound,
            "PES {n}: rewritten PTS is {residual} from the extrapolated PCR"
        );
        let shifted = add_signed(new_pts, -BOUNDS.lead);
        assert!(
            signed_distance(pcr, shifted).abs() <= BOUNDS.drift,
            "PES {n}: rewritten PTS minus lead is {} from the PCR",
            signed_distance(pcr, shifted)
        );
        assert!(
            signed_distance(pcr, old_pts).abs() > BOUNDS.plausibility,
            "PES {n}: the input PTS was implausible"
        );
        if n >= 2 {
            let old_delta = signed_distance(before[n - 1].1, old_pts);
            let new_delta = signed_distance(after[n - 1].1, new_pts);
            assert_eq!(new_delta, old_delta, "inter-PES spacing changed at {n}");
            assert_eq!(
                old_delta, RAI_TELETEXT_SPACING,
                "input spacing is a steady 20 ms"
            );
        }
    }

    for (i, (a, b)) in input
        .chunks_exact(TS_PACKET_SIZE)
        .zip(out.chunks_exact(TS_PACKET_SIZE))
        .enumerate()
    {
        if pid(a) != RAI_TELETEXT {
            assert_eq!(a, b, "packet {i} off the teletext PID changed");
            continue;
        }
        let Some(times) = pes_times(a) else {
            assert_eq!(a, b, "packet {i}: non-PES teletext packet changed");
            continue;
        };
        // Reproduce the expected rewrite from the input's PTS and the locked
        // offset, and compare the whole packet: only the 5 PTS bytes differ.
        let old_marked = unpack_marked(
            &a[times.pts_offset..times.pts_offset + 5]
                .try_into()
                .unwrap(),
        );
        let new_marked = unpack_marked(
            &b[times.pts_offset..times.pts_offset + 5]
                .try_into()
                .unwrap(),
        );
        assert_eq!(
            old_marked.markers, new_marked.markers,
            "packet {i}: marker bits changed"
        );
        assert_eq!(
            old_marked.prefix, new_marked.prefix,
            "packet {i}: prefix changed"
        );
        if b == a {
            // Pass-through before the lock: only the first teletext PES, which
            // starts before two PCRs have been seen.
            assert_eq!(
                i, 27,
                "packet {i}: unchanged teletext PES after the PCR is known"
            );
            continue;
        }
        let expected_pts = add_signed(old_marked.timestamp, BOUNDS.lead - offset);
        assert_eq!(
            new_marked.timestamp, expected_pts,
            "packet {i}: PTS is not PTS - offset + lead"
        );
        assert_eq!(
            &a[..times.pts_offset],
            &b[..times.pts_offset],
            "packet {i}: bytes before the PTS changed"
        );
        assert_eq!(
            &a[times.pts_offset + 5..],
            &b[times.pts_offset + 5..],
            "packet {i}: bytes after the PTS changed"
        );
    }
}

#[test]
fn observe_matches_process_and_only_marks_teletext_pes_starts_after_lock() {
    let input = load(RAI);
    if input.is_empty() {
        return;
    }
    let (observed, observe_events, restamp) = run_observe(&input, BOUNDS);
    let (processed, process_events) = run_process(&input, BOUNDS);
    assert_eq!(observed, processed);
    assert_eq!(observe_events, process_events);
    assert!(restamp.is_locked(Pid::from_const(RAI_TELETEXT)));
    assert_eq!(restamp.locks().len(), 1);
    assert_eq!(restamp.locks()[0].0.value(), RAI_TELETEXT);
    assert!(!restamp.is_locked(Pid::from_const(RAI_PCR)));

    let mut fresh = ForeignPtsRestamp::new(BOUNDS);
    let mut marked = Vec::new();
    for (i, source) in input.chunks_exact(TS_PACKET_SIZE).enumerate() {
        let packet: &[u8; TS_PACKET_SIZE] = source.try_into().unwrap();
        if fresh.observe(packet).is_some() {
            marked.push(i);
        }
    }
    assert!(!marked.is_empty());
    for &i in &marked {
        let p = &input[i * TS_PACKET_SIZE..(i + 1) * TS_PACKET_SIZE];
        assert_eq!(pid(p), RAI_TELETEXT, "rewrite on a non-teletext packet {i}");
        assert!(
            pes_times(p).is_some(),
            "rewrite on a non-PES-start packet {i}"
        );
    }
    // The capture's first teletext PES starts at packet 27, before two PCRs
    // have been seen on the PCR PID; the second (packet 130) locks the PID and
    // is rewritten with every later teletext PES start.
    let teletext_pes: Vec<usize> = input
        .chunks_exact(TS_PACKET_SIZE)
        .enumerate()
        .filter(|(_, p)| pid(p) == RAI_TELETEXT && pes_times(p).is_some())
        .map(|(i, _)| i)
        .collect();
    assert_eq!(teletext_pes[0], 27);
    assert_eq!(
        marked,
        teletext_pes[1..],
        "the locking PES start and every later one is marked and nothing else"
    );
}

#[test]
fn lead_larger_than_drift_keeps_one_lock() {
    let input = load(RAI);
    if input.is_empty() {
        return;
    }
    // lead 1 s, drift 0.1 s: the drift bounds the error against the target
    // `PCR + lead`, so a lead larger than the drift must not re-learn.
    let wide_lead = BOUNDS
        .with_lead(PTS_HZ as i64)
        .with_drift(PTS_HZ as i64 / 10);
    let (_, events) = run_process(&input, wide_lead);
    let locked = events
        .iter()
        .filter(|e| matches!(e, ForeignPtsEvent::Locked { .. }))
        .count();
    let relearned = events
        .iter()
        .filter(|e| matches!(e, ForeignPtsEvent::Relearned { .. }))
        .count();
    assert_eq!(locked, 1, "exactly one lock expected: {events:?}");
    assert_eq!(relearned, 0, "no re-learn expected: {events:?}");
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, ForeignPtsEvent::Unrewritable { .. })),
        "{events:?}"
    );
}

/// Rewrite a teletext PES start's PTS field in `packet` through `pack_marked`.
fn set_pts(packet: &mut [u8; TS_PACKET_SIZE], new_pts: u64) {
    let times = pes_times(packet).expect("teletext PES start");
    let old: [u8; 5] = packet[times.pts_offset..times.pts_offset + 5]
        .try_into()
        .unwrap();
    let marked = unpack_marked(&old);
    let encoded = pack_marked(new_pts, marked.prefix);
    packet[times.pts_offset..times.pts_offset + 5].copy_from_slice(&encoded);
}

#[test]
fn relearn_hysteresis_ignores_one_jittered_page() {
    let input = load(RAI);
    if input.is_empty() {
        return;
    }
    let teletext_pes: Vec<usize> = input
        .chunks_exact(TS_PACKET_SIZE)
        .enumerate()
        .filter(|(_, p)| pid(p) == RAI_TELETEXT && pes_times(p).is_some())
        .map(|(i, _)| i)
        .collect();
    let with_shift = |from_index: usize, shift: i64| -> Vec<u8> {
        let mut data = input.clone();
        for &i in &teletext_pes[from_index..] {
            let p: &mut [u8; TS_PACKET_SIZE] = (&mut data
                [i * TS_PACKET_SIZE..(i + 1) * TS_PACKET_SIZE])
                .try_into()
                .unwrap();
            let pts = pes_times(p).unwrap().pts;
            set_pts(p, add_signed(pts, shift));
        }
        data
    };
    let bounds = BOUNDS.with_relearn_after(3);
    let (base_out, base_events) = run_process(&input, bounds);
    let base_starts = pes_starts(&base_out, RAI_TELETEXT);
    let base_pts_at = |at: usize| -> u64 {
        base_starts
            .iter()
            .find(|(i, _)| *i == at)
            .unwrap_or_else(|| panic!("no PES start at {at}"))
            .1
    };
    let offset: i64 = base_events
        .iter()
        .find_map(|e| match e {
            ForeignPtsEvent::Locked { offset, .. } => Some(*offset),
            _ => None,
        })
        .expect("RAI locks");

    // (a) one page moved +3 s: relearn_after = 3 -> no Relearned; the
    // jittered page and its successors are rewritten with the original offset.
    let jittered = 100usize;
    let at = teletext_pes[jittered];
    let step = 3 * PTS_HZ as i64;
    let mut one_page = input.clone();
    let p: &mut [u8; TS_PACKET_SIZE] = (&mut one_page
        [at * TS_PACKET_SIZE..(at + 1) * TS_PACKET_SIZE])
        .try_into()
        .unwrap();
    let pts = pes_times(p).unwrap().pts;
    set_pts(p, add_signed(pts, step));
    let (out, events) = run_process(&one_page, bounds);
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, ForeignPtsEvent::Relearned { .. })),
        "one jittered page must not re-learn: {events:?}"
    );
    for &i in &teletext_pes[jittered..] {
        let new_pts = pes_starts(&out, RAI_TELETEXT)
            .into_iter()
            .find(|(i2, _)| *i2 == i)
            .unwrap()
            .1;
        let input_pts = pes_times(&one_page[i * TS_PACKET_SIZE..(i + 1) * TS_PACKET_SIZE])
            .unwrap()
            .pts;
        assert_eq!(
            new_pts,
            add_signed(input_pts, BOUNDS.lead - offset),
            "PES at {i} is rewritten with the original offset"
        );
    }
    let jittered_out = pes_starts(&out, RAI_TELETEXT)
        .into_iter()
        .find(|(i2, _)| *i2 == at)
        .unwrap()
        .1;
    assert_eq!(
        signed_distance(base_pts_at(at), jittered_out),
        step,
        "the jittered page keeps its 3 s lead under the old offset"
    );

    // (b) a real step: every PES from `step` onward +5 s -> exactly one
    // Relearned after 3 out-of-drift PES, with the median of their deltas.
    let step_at = 100usize;
    let step_shift = 5 * PTS_HZ as i64;
    let stepped = with_shift(step_at, step_shift);
    let (stepped_out, stepped_events) = run_process(&stepped, bounds);
    let relearns: Vec<&ForeignPtsEvent> = stepped_events
        .iter()
        .filter(|e| matches!(e, ForeignPtsEvent::Relearned { .. }))
        .collect();
    assert_eq!(
        relearns.len(),
        1,
        "exactly one re-learn after the step: {stepped_events:?}"
    );
    let ForeignPtsEvent::Relearned { new, old, .. } = *relearns[0] else {
        unreachable!()
    };
    assert_eq!(old, offset);
    let delta = new - old;
    assert!(
        (delta - step_shift).abs() <= 2_000,
        "new offset is the stepped delta (~5 s): {delta}"
    );
    for (n, &i) in teletext_pes[step_at..].iter().enumerate() {
        let new_pts = pes_starts(&stepped_out, RAI_TELETEXT)
            .into_iter()
            .find(|(i2, _)| *i2 == i)
            .unwrap()
            .1;
        let input_pts = pes_times(&stepped[i * TS_PACKET_SIZE..(i + 1) * TS_PACKET_SIZE])
            .unwrap()
            .pts;
        // The delta measured on the confirming PES is unshifted (it is the
        // new time base), so from the confirming PES on the new offset is
        // exact.
        let offset_used = if n < 2 { old } else { new };
        assert_eq!(
            new_pts,
            add_signed(input_pts, BOUNDS.lead - offset_used),
            "stepped PES {n} is rewritten with {}",
            if n < 2 {
                "the old offset"
            } else {
                "the new offset"
            }
        );
    }
}

#[test]
fn relearn_after_40_confirms_at_40() {
    let input = load(RAI);
    if input.is_empty() {
        return;
    }
    let teletext_pes: Vec<usize> = input
        .chunks_exact(TS_PACKET_SIZE)
        .enumerate()
        .filter(|(_, p)| pid(p) == RAI_TELETEXT && pes_times(p).is_some())
        .map(|(i, _)| i)
        .collect();
    let bounds = BOUNDS.with_relearn_after(40);
    let (base_out, base_events) = run_process(&input, bounds);
    let old: i64 = base_events
        .iter()
        .find_map(|e| match e {
            ForeignPtsEvent::Locked { offset, .. } => Some(*offset),
            _ => None,
        })
        .expect("RAI locks");
    let step_at = 100usize;
    assert!(teletext_pes.len() > step_at + 50);
    let shift = 5 * PTS_HZ as i64;
    let mut stepped = input.clone();
    for &i in &teletext_pes[step_at..] {
        let p: &mut [u8; TS_PACKET_SIZE] = (&mut stepped
            [i * TS_PACKET_SIZE..(i + 1) * TS_PACKET_SIZE])
            .try_into()
            .unwrap();
        let pts = pes_times(p).unwrap().pts;
        set_pts(p, add_signed(pts, shift));
    }
    // The re-learn confirms on the 40th out-of-drift PES after the step. A
    // PES is out-of-drift when rewriting its stepped input with the old
    // offset lands more than `drift` from the locked target (`PCR + lead`,
    // which is what the unstepped base run's output equals up to its own
    // in-drift jitter). Count them up to and including the confirming PES.
    let mut restamp = ForeignPtsRestamp::new(bounds);
    let mut events = Vec::new();
    let mut confirm_pkt = None;
    for (i, p) in stepped.chunks_exact(TS_PACKET_SIZE).enumerate() {
        let mut q: [u8; TS_PACKET_SIZE] = p.try_into().unwrap();
        restamp.process(&mut q);
        events.extend(restamp.take_events());
        if events
            .iter()
            .any(|e| matches!(e, ForeignPtsEvent::Relearned { .. }))
        {
            confirm_pkt = Some(i);
            break;
        }
    }
    let confirm_pkt = confirm_pkt.expect("a re-learn after the step");
    let mut out_of_drift = 0usize;
    for &i in &teletext_pes[step_at..] {
        if i > confirm_pkt {
            break;
        }
        let input = pes_times(&stepped[i * TS_PACKET_SIZE..(i + 1) * TS_PACKET_SIZE]).unwrap();
        let Some(base) = pes_times(&base_out[i * TS_PACKET_SIZE..(i + 1) * TS_PACKET_SIZE]) else {
            continue;
        };
        let rewritten_old = add_signed(input.pts, BOUNDS.lead - old);
        if signed_distance(base.pts, rewritten_old).abs() > bounds.drift {
            out_of_drift += 1;
        }
    }
    assert_eq!(
        out_of_drift, 40,
        "the confirming PES is the 40th out-of-drift teletext PES"
    );
    let relearns: Vec<_> = events
        .iter()
        .filter(|e| matches!(e, ForeignPtsEvent::Relearned { .. }))
        .collect();
    assert_eq!(relearns.len(), 1, "{events:?}");
    let ForeignPtsEvent::Relearned { old: o, new, .. } = *relearns[0] else {
        unreachable!()
    };
    assert_eq!(o, old);
    let delta = new - old;
    assert!(
        (delta - shift).abs() <= 2_000,
        "new offset is the stepped delta: {delta}"
    );
}

#[test]
fn carried_rate_is_the_most_recent() {
    let input = load(RAI);
    if input.is_empty() {
        return;
    }
    // Synthetic RAI-shaped stream: the capture's PAT/PMT/teletext packets are
    // kept; the PCR values are replaced with anchors of our own. Two
    // discontinuities: segment 1 has rate1 ticks per packet, segment 2 (from
    // the first flag) rate2, segment 3 (from the second flag) rate3. The
    // teletext PES after the second flag, before any new PCR arrives, is
    // rewritten on the new time base extrapolated at the rate measured in
    // segment 2 (rate2), not at the oldest measured rate (rate1).
    let mut packets = input.clone();
    let pcr_positions: Vec<usize> = packets
        .chunks_exact(TS_PACKET_SIZE)
        .enumerate()
        .filter(|(_, p)| pid(p) == RAI_PCR && pcr_of(p).is_some())
        .map(|(i, _)| i)
        .collect();
    let flag1 = 40usize;
    let flag2 = 80usize;
    let rate1 = 1_000u64;
    let rate2 = 2_000u64;
    let rate3 = 3_000u64;
    let base = 500_000_000u64 * PCR_EXT_MODULUS;
    let mut value = base;
    let mut prev = pcr_positions[0];
    let mut first_value = base;
    let mut flag1_value = base;
    let mut flag2_value = base;
    for (n, &pos) in pcr_positions.iter().enumerate() {
        if n > 0 {
            let rate = if n < flag1 {
                rate1
            } else if n < flag2 {
                rate2
            } else {
                rate3
            };
            value = (value + rate * (pos - prev) as u64) % PCR_WRAP_27MHZ;
            prev = pos;
        }
        match n {
            0 => first_value = value,
            _ if n == flag1 => flag1_value = value,
            _ if n == flag2 => flag2_value = value,
            _ => {}
        }
        let p: &mut [u8; TS_PACKET_SIZE] = (&mut packets
            [pos * TS_PACKET_SIZE..(pos + 1) * TS_PACKET_SIZE])
            .try_into()
            .unwrap();
        write_pcr_field(value, &mut p[6..12]);
        if n == flag1 || n == flag2 {
            p[5] |= 0x80;
        }
    }
    // Teletext PES after flag2, before the next PCR (flag2 itself is a PCR).
    let flag2_pos = pcr_positions[flag2];
    let next_pcr_pos = pcr_positions[flag2 + 1];
    let next_pes = (flag2_pos + 1..next_pcr_pos)
        .find(|&i| {
            let p = &packets[i * TS_PACKET_SIZE..(i + 1) * TS_PACKET_SIZE];
            pid(p) == RAI_TELETEXT && pes_times(p).is_some()
        })
        .expect("a teletext PES between the two PCRs");

    // Plausibility 1 tick so the very first teletext PES after the flag2 PCR
    // locks on the new time base. The locked offset is PTS minus the PCR the
    // component extrapolated; its PCR must be the flag2 anchor plus rate2
    // times the elapsed packets (the rate measured in segment 2, carried
    // across the break), not the oldest rate1.
    let mut restamp = ForeignPtsRestamp::new(ForeignPtsBounds::new(1, 0, 1, 90_000, 3));
    let mut locked_offset = None;
    for (i, p) in packets.chunks_exact(TS_PACKET_SIZE).enumerate() {
        if i > next_pes {
            break;
        }
        let mut q: [u8; TS_PACKET_SIZE] = p.try_into().unwrap();
        restamp.process(&mut q);
        for e in restamp.take_events() {
            if let ForeignPtsEvent::Locked { pid, offset, .. } = e
                && pid.value() == RAI_TELETEXT
            {
                locked_offset = Some(offset);
            }
        }
    }
    let offset = locked_offset.expect("locks at the teletext PES after the second flag");
    let pts = pes_times(&packets[next_pes * TS_PACKET_SIZE..(next_pes + 1) * TS_PACKET_SIZE])
        .unwrap()
        .pts as i64;
    let pcr_seen = (pts - offset) as u64;
    let expected_rate2 = (flag2_value + rate2 * (next_pes - flag2_pos) as u64) % PCR_WRAP_27MHZ;
    let expected_90k = (expected_rate2 / PCR_EXT_MODULUS) as i64;
    let expected_90k_old = ((flag2_value + rate1 * (next_pes - flag2_pos) as u64) % PCR_WRAP_27MHZ
        / PCR_EXT_MODULUS) as i64;
    let diff_new = signed_distance(expected_90k as u64, pcr_seen);
    let diff_old = signed_distance(expected_90k_old as u64, pcr_seen);
    let _ = (first_value, flag1_value);
    assert!(
        diff_new.abs() < 100,
        "the PCR after the second flag is extrapolated at the most recent rate (segment 2): seen {pcr_seen}, expected {expected_90k}, diff {diff_new}, old-rate diff {diff_old}"
    );
}

#[test]
fn after_discontinuity_first_pes_uses_carried_rate() {
    let input = load(RAI);
    if input.is_empty() {
        return;
    }
    // Find the teletext PES that follows the break: set discontinuity_indicator
    // and move that single PCR +1000 s.
    let break_at = (4000..input.len() / TS_PACKET_SIZE)
        .find(|&i| {
            let p = &input[i * TS_PACKET_SIZE..(i + 1) * TS_PACKET_SIZE];
            pid(p) == RAI_PCR && pcr_of(p).is_some()
        })
        .unwrap();
    let mut patched = input.clone();
    {
        let p: &mut [u8; TS_PACKET_SIZE] = (&mut patched
            [break_at * TS_PACKET_SIZE..(break_at + 1) * TS_PACKET_SIZE])
            .try_into()
            .unwrap();
        p[5] |= 0x80;
        let field: [u8; 6] = p[6..12].try_into().unwrap();
        let shifted = (read_pcr_field(&field) + 1000 * PTS_HZ * PCR_EXT_MODULUS) % PCR_WRAP_27MHZ;
        write_pcr_field(shifted, &mut p[6..12]);
    }
    // The first teletext PES start strictly after the break; no fresh PCR lies
    // between the break packet and it (the next PCR is ~100 packets away).
    let next_pes = ((break_at + 1)..input.len() / TS_PACKET_SIZE)
        .find(|&i| {
            let p = &input[i * TS_PACKET_SIZE..(i + 1) * TS_PACKET_SIZE];
            pid(p) == RAI_TELETEXT && pes_times(p).is_some()
        })
        .unwrap();
    let next_pcr = ((break_at + 1)..input.len() / TS_PACKET_SIZE)
        .find(|&i| {
            let p = &input[i * TS_PACKET_SIZE..(i + 1) * TS_PACKET_SIZE];
            pid(p) == RAI_PCR && pcr_of(p).is_some()
        })
        .unwrap();
    assert!(
        next_pes < next_pcr,
        "the first teletext PES after the break ({next_pes}) comes before the next PCR ({next_pcr})"
    );

    let mut restamp = ForeignPtsRestamp::new(BOUNDS);
    let mut events = Vec::new();
    let mut rewritten: Option<u64> = None;
    for (i, p) in patched.chunks_exact(TS_PACKET_SIZE).enumerate() {
        if i > next_pes {
            break;
        }
        let mut packet: [u8; TS_PACKET_SIZE] = p.try_into().unwrap();
        let before = packet;
        restamp.process(&mut packet);
        events.extend(restamp.take_events());
        if i == next_pes {
            assert_ne!(
                packet, before,
                "the first teletext PES after the break is rewritten"
            );
            rewritten = Some(pes_times(&packet).unwrap().pts);
        }
    }
    let released = events
        .iter()
        .position(|e| matches!(e, ForeignPtsEvent::Released { .. }))
        .expect("the discontinuity releases the lock");
    assert!(
        matches!(events[released + 1], ForeignPtsEvent::Locked { .. }),
        "the first PES after the break locks on the new time base: {events:?}"
    );
    let new_pts = rewritten.unwrap();
    let old_pts = pes_times(&patched[next_pes * TS_PACKET_SIZE..(next_pes + 1) * TS_PACKET_SIZE])
        .unwrap()
        .pts;
    // The rewritten PTS is the foreign PTS shifted by lead minus the locked
    // offset. The offset was learned against the new PCR extrapolated at the
    // rate carried across the break, so it sits 1000 s plus one PCR's stray
    // apart from the old offset: the offset delta must be ~1000 s, not ~0 or a
    // full stream's worth.
    let offset_new = events
        .iter()
        .rev()
        .find_map(|e| match e {
            ForeignPtsEvent::Locked { offset, .. } => Some(*offset),
            _ => None,
        })
        .unwrap();
    // The lock before the break, from the same run.
    let offset_old = events
        .iter()
        .find_map(|e| match e {
            ForeignPtsEvent::Locked { offset, .. } => Some(*offset),
            _ => None,
        })
        .unwrap();
    let thousand = 1000 * PTS_HZ as i64;
    // The new offset is PTS minus the new PCR: the PCR moved +1000 s, so the
    // offset moved -1000 s (mod one wrap) and the rewritten PTS sits on the
    // new time base.
    let expected_offset = add_signed(offset_old as u64, -thousand);
    let delta = signed_distance(expected_offset, offset_new as u64);
    assert!(
        delta.abs() <= 90_000,
        "the new lock is the old offset shifted -1000 s: delta {delta}"
    );
    assert_eq!(
        new_pts,
        add_signed(old_pts, BOUNDS.lead - offset_new),
        "the first PES after the break is rewritten with the new lock"
    );
}

#[test]
fn builder_op_matches_standalone() {
    let input = load(RAI);
    if input.is_empty() {
        return;
    }
    let (standalone, _) = run_process(&input, BOUNDS);
    let mut engine = TsFix::builder()
        .restamp_foreign_pts(BOUNDS)
        .build()
        .unwrap();
    let mut via_engine = Vec::with_capacity(input.len());
    for p in input.chunks_exact(TS_PACKET_SIZE) {
        engine
            .push(p, |out| via_engine.extend_from_slice(out))
            .unwrap();
    }
    engine.finish(|out| via_engine.extend_from_slice(out));
    assert_eq!(via_engine, standalone);
}

#[test]
fn plausible_subtitle_streams_stay_untouched() {
    for rel in [FRANCE2, ORF1, TF1] {
        let input = load(rel);
        if input.is_empty() {
            continue;
        }
        let (out, events) = run_process(&input, BOUNDS);
        assert_eq!(out.len(), input.len());
        let first_diff = out
            .chunks_exact(TS_PACKET_SIZE)
            .zip(input.chunks_exact(TS_PACKET_SIZE))
            .position(|(a, b)| a != b);
        assert_eq!(
            first_diff, None,
            "{rel}: plausible stream must be byte-identical"
        );
        assert!(
            events.is_empty(),
            "{rel}: expected no events (every eligible PTS is plausible within 4 s of PCR; \
             TF1 0x96's single PTS sits 0.75 s ahead and 0x97's PES carry no PTS): {events:?}"
        );
    }
}

#[test]
fn mpts_uses_each_programmes_own_pcr() {
    let rai = load(RAI);
    let france = load(FRANCE2);
    if rai.is_empty() || france.is_empty() {
        return;
    }
    // Both captures are single-programme; their PIDs and program numbers
    // (RAI 1301 on PMT 0x65, France 2 257 on PMT 0x6E) do not collide.
    // Interleaving spans keeps both PAT/PMT cycles and both PCR timelines
    // intact, so one decoder following PAT/PMT sees a two-programme mux.
    let rai_pkts: Vec<&[u8]> = rai.chunks_exact(TS_PACKET_SIZE).collect();
    let fr_pkts: Vec<&[u8]> = france.chunks_exact(TS_PACKET_SIZE).collect();

    // The reference: single-programme RAI offset at its first teletext PES.
    let (_, single_events) = run_process(&rai, BOUNDS);
    let single_offset = single_events
        .iter()
        .find_map(|e| match e {
            ForeignPtsEvent::Locked { pid, offset, .. } if pid.value() == RAI_TELETEXT => {
                Some(*offset)
            }
            _ => None,
        })
        .expect("RAI locks in the single-programme run");
    assert!(
        signed_distance(
            (RAI_OFFSET_TICKS as u64) & (WRAP_33BIT - 1),
            (single_offset as u64) & (WRAP_33BIT - 1)
        )
        .abs()
            <= PTS_HZ as i64 / 10
    );

    let step = 400usize;
    let mut mux = Vec::with_capacity(rai.len() + france.len());
    let mut i = 0usize;
    let mut fr_i = 0usize;
    while i < rai_pkts.len() || fr_i < fr_pkts.len() {
        for _ in 0..step {
            if i < rai_pkts.len() {
                mux.extend_from_slice(rai_pkts[i]);
                i += 1;
            }
        }
        // France 2 spans its whole 8 s over RAI's 30 s, so the two PCRs race
        // at different rates and never coincide.
        let target = if rai_pkts.is_empty() {
            fr_pkts.len()
        } else {
            (i * fr_pkts.len()) / rai_pkts.len()
        };
        while fr_i < target.min(fr_pkts.len()) {
            mux.extend_from_slice(fr_pkts[fr_i]);
            fr_i += 1;
        }
    }
    assert_eq!(fr_i, fr_pkts.len());

    let (out, events) = run_process(&mux, BOUNDS);
    let locked: Vec<&ForeignPtsEvent> = events
        .iter()
        .filter(|e| matches!(e, ForeignPtsEvent::Locked { .. }))
        .collect();
    assert_eq!(
        locked.len(),
        1,
        "one lock (RAI teletext) in the mux: {events:?}"
    );
    let ForeignPtsEvent::Locked {
        pid: lock_pid,
        offset,
        ..
    } = *locked[0]
    else {
        unreachable!()
    };
    assert_eq!(lock_pid.value(), RAI_TELETEXT);
    let error = signed_distance(
        (single_offset as u64) & (WRAP_33BIT - 1),
        (offset as u64) & (WRAP_33BIT - 1),
    );
    assert!(
        error.abs() <= PTS_HZ as i64 / 10,
        "mux offset {offset} is {:.4} s from the single-programme offset {single_offset}",
        error as f64 / PTS_HZ as f64
    );

    // France 2's subtitle PIDs (0x8C, 0x8E) and everything not on 0x259 stay
    // byte-identical.
    let mut rai_changed = 0usize;
    for (a, b) in mux
        .chunks_exact(TS_PACKET_SIZE)
        .zip(out.chunks_exact(TS_PACKET_SIZE))
    {
        if a != b {
            assert_eq!(pid(a), RAI_TELETEXT, "mux packet off RAI teletext changed");
            rai_changed += 1;
        }
    }
    assert!(rai_changed > 0);
}

#[test]
fn synthetic_pcr_discontinuity_releases_and_relocks() {
    let input = load(RAI);
    if input.is_empty() {
        return;
    }
    let mut restamp = ForeignPtsRestamp::new(BOUNDS);
    let mut events = Vec::new();
    let mut flagged = false;
    let mut rewritten_after_flag = false;
    for (i, p) in input.chunks_exact(TS_PACKET_SIZE).enumerate() {
        let mut packet: [u8; TS_PACKET_SIZE] = p.try_into().unwrap();
        let is_pcr = pid(&packet) == RAI_PCR && pcr_of(&packet).is_some();
        if !flagged && i > 4000 && is_pcr {
            // The system time base moves +1000 s, signalled on the PCR PID;
            // every later PCR is shifted by the same amount so the stream
            // after the break is on one new time base.
            let af_flags = packet[5];
            packet[5] = af_flags | 0x80;
            let field: [u8; 6] = packet[6..12].try_into().unwrap();
            let shifted =
                (read_pcr_field(&field) + 1000 * PTS_HZ * PCR_EXT_MODULUS) % PCR_WRAP_27MHZ;
            write_pcr_field(shifted, &mut packet[6..12]);
            flagged = true;
        } else if flagged && is_pcr && packet[5] & 0x80 == 0 {
            let field: [u8; 6] = packet[6..12].try_into().unwrap();
            let shifted =
                (read_pcr_field(&field) + 1000 * PTS_HZ * PCR_EXT_MODULUS) % PCR_WRAP_27MHZ;
            write_pcr_field(shifted, &mut packet[6..12]);
        }
        let before = packet;
        restamp.process(&mut packet);
        if flagged && packet != before {
            assert_eq!(pid(&packet), RAI_TELETEXT);
            rewritten_after_flag = true;
        }
        events.extend(restamp.take_events());
    }
    let released: Vec<_> = events
        .iter()
        .filter(|e| matches!(e, ForeignPtsEvent::Released { .. }))
        .collect();
    assert_eq!(released.len(), 1, "{events:?}");
    let locks = events
        .iter()
        .filter(|e| matches!(e, ForeignPtsEvent::Locked { .. }))
        .count();
    assert_eq!(
        locks, 2,
        "one lock before the discontinuity, one after: {events:?}"
    );
    assert!(rewritten_after_flag);
}

#[test]
fn synthetic_unflagged_pcr_jump_relearns() {
    let input = load(RAI);
    if input.is_empty() {
        return;
    }
    let mut restamp = ForeignPtsRestamp::new(BOUNDS);
    let mut events = Vec::new();
    let mut jumped = false;
    for (i, p) in input.chunks_exact(TS_PACKET_SIZE).enumerate() {
        let mut packet: [u8; TS_PACKET_SIZE] = p.try_into().unwrap();
        let is_pcr = pid(&packet) == RAI_PCR && pcr_of(&packet).is_some();
        if !jumped && i > 4000 && is_pcr {
            jumped = true;
        }
        if jumped && is_pcr {
            let field: [u8; 6] = packet[6..12].try_into().unwrap();
            let v = (read_pcr_field(&field) + 500 * PTS_HZ * PCR_EXT_MODULUS) % PCR_WRAP_27MHZ;
            write_pcr_field(v, &mut packet[6..12]);
        }
        restamp.process(&mut packet);
        events.extend(restamp.take_events());
    }
    assert!(
        events
            .iter()
            .any(|e| matches!(e, ForeignPtsEvent::Released { .. })),
        "{events:?}"
    );
    let locks = events
        .iter()
        .filter(|e| matches!(e, ForeignPtsEvent::Locked { .. }))
        .count();
    assert_eq!(locks, 2, "{events:?}");
}

#[test]
fn synthetic_split_pts_passes_through_unrewritable() {
    let input = load(RAI);
    if input.is_empty() {
        return;
    }
    let mut restamp = ForeignPtsRestamp::new(BOUNDS);
    let mut events = Vec::new();
    let mut made_split = false;
    let mut split_packet = None;
    for p in input.chunks_exact(TS_PACKET_SIZE) {
        let mut packet: [u8; TS_PACKET_SIZE] = p.try_into().unwrap();
        // Once the PID is locked, replace the next teletext PES start: all
        // but 13 payload bytes are consumed by the adaptation field, leaving
        // the 9-byte PES header and 4 bytes of the PTS, so the PTS field is
        // not wholly inside the packet.
        if !made_split
            && restamp.is_locked(Pid::from_const(RAI_TELETEXT))
            && pid(&packet) == RAI_TELETEXT
            && pes_times(&packet).is_some()
        {
            packet = squeeze_payload(packet, 13);
            made_split = true;
            split_packet = Some(packet);
        }
        let before = packet;
        restamp.process(&mut packet);
        if let Some(original) = split_packet.take() {
            assert_eq!(
                packet, original,
                "the split PES start passes through unchanged"
            );
        }
        events.extend(restamp.take_events());
        if packet != before
            && events
                .iter()
                .all(|e| !matches!(e, ForeignPtsEvent::Locked { .. }))
        {
            assert_eq!(pid(&packet), RAI_TELETEXT, "only teletext packets change");
        }
    }
    assert!(made_split);
    let unrewritable: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            ForeignPtsEvent::Unrewritable { pid, reason, .. } => Some((pid.value(), *reason)),
            _ => None,
        })
        .collect();
    assert_eq!(
        unrewritable,
        vec![(RAI_TELETEXT, UnrewritableReason::PtsFieldSplit)],
        "{events:?}"
    );
}

#[test]
fn synthetic_wrap_and_dts_shift() {
    let input = load(RAI);
    if input.is_empty() {
        return;
    }
    let run = PcrRun::collect(&input)[&RAI_PCR].clone();
    let teletext: Vec<(usize, &[u8])> = input
        .chunks_exact(TS_PACKET_SIZE)
        .enumerate()
        .filter(|(_, p)| pid(p) == RAI_TELETEXT && pes_times(p).is_some())
        .collect();
    let (at, sample) = teletext[11];
    let pcr = run.pcr_90k(at).unwrap();

    // A teletext PES start from the real capture, its header rebuilt as
    // PTS+DTS with the PTS 100 ticks below the 33-bit wrap and the DTS 3600
    // ticks before it, so the shift wraps through zero.
    let foreign_pts = WRAP_33BIT - 100;
    let foreign_dts = foreign_pts - 3600;
    let mut rebuilt: [u8; TS_PACKET_SIZE] = sample.try_into().unwrap();
    let old_start = payload_start(&rebuilt).unwrap();
    let old = rebuilt[old_start..].to_vec();
    assert_eq!(old[0..3], [0, 0, 1]);
    assert!(TS_PACKET_SIZE - old_start > 14);
    // Leave 19 bytes of payload (183 - 164): adaptation_field_control 11,
    // adaptation_field_length 164 (flags at 5), payload at 169 holding the
    // 19-byte PES header (9 + PTS + DTS), which ends at the packet's last byte.
    let af_len = 164usize;
    let start = 4 + 1 + af_len;
    assert_eq!(TS_PACKET_SIZE - start, 19);
    rebuilt[3] = (rebuilt[3] & 0xCF) | 0x30;
    rebuilt[4] = af_len as u8;
    rebuilt[5] = 0x00;
    rebuilt[6..start].fill(0xFF);
    rebuilt[start..start + 7].copy_from_slice(&old[..7]);
    rebuilt[start + 7] = 0xC0;
    rebuilt[start + 8] = 10;
    rebuilt[start + 9..start + 14].copy_from_slice(&pack_marked(foreign_pts, 0x3));
    rebuilt[start + 14..start + 19].copy_from_slice(&pack_marked(foreign_dts, 0x1));
    let packet = rebuilt;
    let squeezed = payload_start(&packet).unwrap();
    assert_eq!(squeezed, start);
    let pts_off = start + 9;
    let dts_off = start + 14;
    assert!(dts_off + 5 <= TS_PACKET_SIZE);
    assert_eq!(pes_times(&packet).map(|t| t.pts), Some(foreign_pts));

    let mut restamp = ForeignPtsRestamp::new(BOUNDS);
    let mut events = Vec::new();
    for p in input.chunks_exact(TS_PACKET_SIZE).take(at) {
        let mut q: [u8; TS_PACKET_SIZE] = p.try_into().unwrap();
        restamp.process(&mut q);
        events.extend(restamp.take_events());
    }
    assert!(
        restamp.is_locked(Pid::from_const(RAI_TELETEXT)),
        "{events:?}"
    );
    let rewrite: PtsRewrite = restamp
        .observe(&packet)
        .unwrap_or_else(|| panic!("a locked teletext PES start is rewritten: {events:?}"));
    assert_eq!(rewrite.pts_offset(), pts_off);
    let (pos, dts_field) = rewrite
        .dts_field()
        .unwrap_or_else(|| panic!("DTS field expected, rewrite {rewrite:?}"));
    assert_eq!(pos, dts_off);
    let new_pts = unpack_marked(rewrite.pts_field()).timestamp;
    let new_dts = unpack_marked(dts_field).timestamp;

    let shift = signed_distance(foreign_pts, new_pts);
    assert_eq!(
        signed_distance(foreign_dts, new_dts),
        shift,
        "PTS and DTS shift by the same amount"
    );
    assert_eq!(
        signed_distance(new_dts, new_pts),
        3600,
        "DTS stays 3600 ticks below PTS"
    );
    assert_ne!(shift, 0);
    assert_eq!(
        signed_distance(foreign_pts, new_pts),
        shift,
        "the shift is the signed step from the foreign PTS"
    );
    assert!(
        signed_distance(pcr, foreign_pts).abs() > BOUNDS.drift,
        "the foreign PTS is far outside the drift bound before its lock"
    );
    let locked: Vec<i64> = events
        .iter()
        .filter_map(|e| match e {
            ForeignPtsEvent::Locked { pid, offset, .. } if pid.value() == RAI_TELETEXT => {
                Some(*offset)
            }
            _ => None,
        })
        .collect();
    assert_eq!(locked.len(), 1, "{events:?}");
    assert_eq!(
        shift,
        BOUNDS.lead - locked[0],
        "shift = lead - locked offset"
    );
    let pcr_target = add_signed(pcr, BOUNDS.lead);
    let _ = pcr_target;
    let expected = add_signed(foreign_pts, BOUNDS.lead - locked[0]);
    assert_eq!(
        new_pts, expected,
        "the rewritten PTS is the injected PTS shifted by lead - offset"
    );
    assert_eq!(
        add_signed(new_pts, -shift),
        foreign_pts,
        "reversing the shift restores the foreign PTS"
    );
    assert_ne!(new_dts, foreign_dts);
    // The injected PTS keeps the locked offset, so its rewritten value is
    // `lead` ahead of the PCR only for a PES whose own delta was the lock's.
    let _ = pcr;
    assert_eq!(unpack_marked(rewrite.pts_field()).prefix, 0x3);
    assert_eq!(unpack_marked(rewrite.pts_field()).markers, 7);
    assert_eq!(unpack_marked(dts_field).prefix, 0x1);
    assert_eq!(unpack_marked(dts_field).markers, 7);

    let mut applied = packet;
    rewrite.apply(&mut applied);
    let mut expected = packet;
    expected[pts_off..pts_off + 5].copy_from_slice(rewrite.pts_field());
    expected[dts_off..dts_off + 5].copy_from_slice(dts_field);
    assert_eq!(applied, expected, "apply writes only the two fields");
}
