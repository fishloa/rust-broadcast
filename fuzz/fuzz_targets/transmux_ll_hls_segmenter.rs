#![no_main]

#[path = "../support/segmenter_script.rs"]
mod segmenter_script;

use std::collections::BTreeSet;
use std::time::Duration;

use broadcast_core::stage::{Instant, Stage};
use broadcast_core::timescale::Timescale;
use libfuzzer_sys::fuzz_target;
use segmenter_script::{Op, Script, Sent, last_dts, model_ticks, stating, track_spans};
use transmux::ll_hls::{LlHlsSegmenter, LlHlsStageOutput, PART_TARGET_UNFIT, PART_TIME_REPAIRED};
use transmux::mux_stage::MuxInput;

const TARGETS_MS: [u64; 4] = [500, 1_000, 2_000, 6_000];
const PART_TARGETS_MS: [u64; 5] = [1, 100, 200, 334, 500];
const NANOS_PER_SEC: u128 = 1_000_000_000;

fn ticks_nanos(ticks: u64, timescale: u32) -> u128 {
    let ts = u128::from(timescale);
    ((u128::from(ticks) * NANOS_PER_SEC + ts / 2) / ts).min(u128::from(u64::MAX))
}

/// The longest span one sample of `track` adds among `ids`, measured as
/// [`track_spans`] measures it.
fn longest_sample(
    script: &Script,
    ids: &[u32],
    previous: &[Option<i64>],
    opens_timeline: &BTreeSet<u32>,
    track: usize,
) -> u64 {
    let mut last = previous[track];
    let mut longest = 0;
    for id in ids.iter().filter(|id| script.sent[*id].track == track) {
        let sent = &script.sent[id];
        if opens_timeline.contains(id) {
            last = None;
        }
        longest = longest.max(model_ticks(&[sent], last));
        last = Some(sent.dts);
    }
    longest
}

fn run_ids<'a>(script: &'a Script, ids: &[u32]) -> Vec<&'a Sent> {
    ids.iter().map(|id| &script.sent[id]).collect()
}

fuzz_target!(|data: &[u8]| {
    let Some(script) = Script::parse(data) else {
        return;
    };
    let target = Duration::from_millis(TARGETS_MS[usize::from(script.flags & 3)]);
    let part_target = Duration::from_millis(
        PART_TARGETS_MS[usize::from((script.flags >> 2) & 7) % PART_TARGETS_MS.len()],
    );
    let Ok(movie) = Timescale::try_new(1_000) else {
        return;
    };
    let Ok(mut stage) = LlHlsSegmenter::with_part_target(
        script.specs.clone(),
        movie,
        target,
        part_target,
        script.limits,
    ) else {
        return;
    };
    let anchor = script.video_index.unwrap_or(0);
    let anchor_scale = script.specs[anchor].timescale.get();

    let mut tainted = false;
    let mut fed: BTreeSet<u32> = BTreeSet::new();
    let mut next_id = 0u32;
    let mut out: Vec<(LlHlsStageOutput, Duration)> = Vec::new();
    let mut broken = vec![false; script.specs.len()];
    let mut opens_timeline: BTreeSet<u32> = BTreeSet::new();
    let dump = std::env::var("LLDUMP").is_ok();
    if dump {
        eprintln!("specs {:?} anchor {anchor} target {target:?} part {part_target:?} clean {}", script.specs.iter().map(|s| (s.track_id.value(), s.timescale.get(), s.config.is_video())).collect::<Vec<_>>(), script.clean);
    }
    for op in &script.ops {
        if dump {
            match op {
                Op::Sample { track, sample } => eprintln!("S t{track} dts {:?} pts {:?} dur {:?} sync {}", sample.timing.and_then(|t| t.dts()), sample.timing.and_then(|t| t.pts()), sample.timing.and_then(|t| t.duration()), sample.flags.is_sync),
                Op::Flush => eprintln!("FLUSH"),
                Op::Discontinuity(t) => eprintln!("DISC {t:?}"),
                Op::StartAt { track, base } => eprintln!("START t{track} {base}"),
                _ => eprintln!("other"),
            }
        }
        let result = match op {
            Op::Sample { track, sample } => {
                let id = u32::from_be_bytes(sample.data[..4].try_into().expect("id"));
                debug_assert_eq!(id, next_id);
                next_id += 1;
                let r = stage.feed(
                    MuxInput::Sample {
                        track: script.specs[*track].track_id,
                        sample: sample.clone(),
                    },
                    Instant::ZERO,
                );
                if r.is_ok() {
                    fed.insert(id);
                    if std::mem::take(&mut broken[*track]) {
                        opens_timeline.insert(id);
                    }
                }
                r
            }
            Op::Flush => stage.feed(MuxInput::Flush, Instant::ZERO),
            Op::Discontinuity(track) => stage.feed(
                MuxInput::Discontinuity {
                    track: track.map(|t| script.specs[t].track_id),
                },
                Instant::ZERO,
            ),
            Op::Announce(track) => {
                assert!(
                    stage
                        .feed(
                            MuxInput::Track(Box::new(script.specs[*track].clone())),
                            Instant::ZERO
                        )
                        .is_err(),
                    "a track announcement must be refused by a fixed-track stage"
                );
                continue;
            }
            Op::StartAt { track, base } => {
                let _ = stage.set_start_decode_time(script.specs[*track].track_id, *base);
                continue;
            }
            Op::Remove(track) => {
                assert!(
                    stage
                        .feed(
                            MuxInput::TrackRemoved {
                                track: script.specs[*track].track_id
                            },
                            Instant::ZERO
                        )
                        .is_err(),
                    "a track removal must be refused"
                );
                continue;
            }
        };
        if result.is_err() {
            tainted = true;
        }
        while let Some(item) = stage.poll() {
            if dump {
                match &item {
                    LlHlsStageOutput::Part(p) => eprintln!("  -> PART {}.{} {:?} ids {:?} f {:?}", p.segment_seq, p.part_index.value(), p.duration, script.ids_in_mdat(&p.bytes), p.finding.as_ref().map(|f| f.what())),
                    LlHlsStageOutput::Segment(p) => eprintln!("  -> SEG {} {:?} ids {:?}", p.segment_seq, p.duration, script.ids_in_mdat(&p.bytes)),
                    _ => {}
                }
            }
            out.push((item, stage.part_target()));
        }
        match op {
            Op::Discontinuity(Some(track)) => broken[*track] = true,
            Op::Discontinuity(None) => broken.fill(true),
            _ => {}
        }
    }
    if stage.finish().is_err() {
        tainted = true;
    }
    while let Some(item) = stage.poll() {
            if dump {
                match &item {
                    LlHlsStageOutput::Part(p) => eprintln!("  -> PART {}.{} {:?} ids {:?} f {:?}", p.segment_seq, p.part_index.value(), p.duration, script.ids_in_mdat(&p.bytes), p.finding.as_ref().map(|f| f.what())),
                    LlHlsStageOutput::Segment(p) => eprintln!("  -> SEG {} {:?} ids {:?}", p.segment_seq, p.duration, script.ids_in_mdat(&p.bytes)),
                    _ => {}
                }
            }
        out.push((item, stage.part_target()));
    }

    let mut part_dts: Vec<Option<i64>> = vec![None; script.specs.len()];
    let mut segment_dts: Vec<Option<i64>> = vec![None; script.specs.len()];
    let mut expected_segment = 1u32;
    let mut parts: Vec<(Vec<u32>, Duration, bool, bool, Vec<u8>)> = Vec::new();
    let mut segment_anchor_ticks = 0u64;
    let mut segment_repair = Duration::ZERO;
    let mut segment_leader: Option<usize> = None;
    let mut seen: BTreeSet<u32> = BTreeSet::new();
    let mut last_per_track: Vec<Option<u32>> = vec![None; script.specs.len()];
    for (item, advertised) in &out {
        match item {
            LlHlsStageOutput::Part(part) => {
                assert_eq!(
                    part.segment_seq, expected_segment,
                    "part names the wrong segment"
                );
                assert_eq!(
                    part.part_index.value(),
                    parts.len() as u32,
                    "part index not contiguous"
                );
                let ids = script.ids_in_mdat(&part.bytes);
                assert!(!ids.is_empty(), "an empty part");
                let anchor_samples: Vec<&Sent> = run_ids(&script, &ids)
                    .into_iter()
                    .filter(|s| s.track == anchor)
                    .collect();
                let spans = track_spans(&script, &ids, &part_dts, &opens_timeline);
                // A segment in which the anchor has time states the anchor's
                // span, and so does every part of it (#4970).
                segment_anchor_ticks = segment_anchor_ticks.saturating_add(spans[anchor]);
                // A segment in which the anchor has no time is led by the
                // track its first part states, in every part (#4983).
                let stated = if segment_anchor_ticks > 0 {
                    Some(anchor)
                } else if segment_leader.is_some() {
                    segment_leader
                } else {
                    segment_leader = stating(&script, anchor, &spans);
                    segment_leader
                };
                let longest = stated.map_or(0, |t| {
                    ticks_nanos(
                        longest_sample(&script, &ids, &part_dts, &opens_timeline, t),
                        script.specs[t].timescale.get(),
                    )
                });
                let repaired = part
                    .finding
                    .as_ref()
                    .is_some_and(|finding| finding.what() == PART_TIME_REPAIRED);
                if !tainted {
                    let (ticks, scale) = stated.map_or((0, anchor_scale), |t| {
                        (spans[t], script.specs[t].timescale.get())
                    });
                    if repaired {
                        // A final part whose samples add no time states one
                        // anchor frame within the target instead (#4985).
                        assert_eq!(ticks, 0, "a part with time is reported as repaired");
                        assert!(part.duration <= *advertised, "a repaired part overruns");
                        segment_repair = part.duration;
                    } else {
                        assert_eq!(
                            part.duration.as_nanos(),
                            ticks_nanos(ticks, scale),
                            "part states a span other than its stating track's clock: after {part_dts:?} {ids:?}"
                        );
                    }
                }
                last_dts(&script, &ids, &mut part_dts);
                let stated_samples: Vec<&Sent> = run_ids(&script, &ids)
                    .into_iter()
                    .filter(|s| s.track == stated.unwrap_or(anchor))
                    .collect();
                let has_sync = stated_samples.iter().any(|s| s.sync);
                if !tainted || stated == Some(anchor) && !anchor_samples.is_empty() {
                    assert_eq!(
                        part.independent, has_sync,
                        "INDEPENDENT disagrees with the stating track's sync samples"
                    );
                }
                // A clean part presents one stretch of time whenever a reorder
                // group fits the target; one longer than the target is cut
                // inside, and the part states its summed durations (#4980).
                let frame = (i64::from(anchor_scale) / segmenter_script::FRAMES_PER_SEC).max(1) as u64;
                let groups_fit = data[0] & segmenter_script::REORDER_LAYOUT_BIT == 0
                    || ticks_nanos(
                        segmenter_script::REORDER_GROUP_FRAMES as u64 * frame,
                        anchor_scale,
                    ) <= advertised.as_nanos();
                if script.clean
                    && groups_fit
                    && !tainted
                    && stated == Some(anchor)
                    && !anchor_samples.is_empty()
                {
                    let span = segmenter_script::presented_span(&anchor_samples)
                        .unwrap_or_else(|| panic!("part presents a gap: {anchor_samples:?}"));
                    assert_eq!(
                        part.duration.as_nanos(),
                        ticks_nanos(span, anchor_scale),
                        "part states {:?}, presents {span} ticks at {anchor_scale}",
                        part.duration
                    );
                }
                // Apple's validator refuses a part that states no time, for
                // any input (#4985).
                assert!(
                    !part.duration.is_zero(),
                    "part {} states DURATION=0: {ids:?}",
                    part.part_index.value()
                );
                // RFC 8216bis section 4.4.4.9: a part lasts at most the Part
                // Target Duration the playlist advertises. Where the input
                // leaves no way to meet it the segmenter says so on the part;
                // it never overruns the target silently.
                if part.duration > *advertised {
                    // The input allows the target unless one sample of the
                    // stating track outlasts it on its own; a reorder group
                    // longer than the target is cut inside (#4980).
                    assert!(
                        tainted || longest > advertised.as_nanos(),
                        "part {} lasts {:?}, over PART-TARGET {advertised:?}, though no sample of its stating track does: {ids:?}",
                        part.part_index.value(),
                        part.duration
                    );
                    assert!(
                        part.finding
                            .as_ref()
                            .is_some_and(|finding| finding.what() == PART_TARGET_UNFIT),
                        "part {} lasts {:?}, over PART-TARGET {advertised:?}, and is not reported",
                        part.part_index.value(),
                        part.duration
                    );
                }
                parts.push((
                    ids,
                    part.duration,
                    part.independent,
                    part.finding.is_some(),
                    part.bytes.clone(),
                ));
            }
            LlHlsStageOutput::Segment(segment) => {
                assert_eq!(
                    segment.segment_seq, expected_segment,
                    "segment numbers not contiguous"
                );
                assert_eq!(
                    segment.part_count as usize,
                    parts.len(),
                    "part_count disagrees"
                );
                let seg_ids = script.ids_in_mdat(&segment.bytes);
                assert!(!seg_ids.is_empty(), "an empty segment");
                assert!(
                    !parts.is_empty() || segment.duration.is_zero(),
                    "a segment that states a span lists no part"
                );
                let mut part_ids: Vec<u32> =
                    parts.iter().flat_map(|p| p.0.iter().copied()).collect();
                let mut sorted_seg = seg_ids.clone();
                part_ids.sort_unstable();
                sorted_seg.sort_unstable();
                assert!(
                    part_ids.windows(2).all(|w| w[0] != w[1]),
                    "a sample sits in two parts"
                );
                assert!(
                    part_ids
                        .iter()
                        .all(|id| sorted_seg.binary_search(id).is_ok()),
                    "a part holds a sample its segment does not"
                );
                let spans = track_spans(&script, &seg_ids, &segment_dts, &opens_timeline);
                let stated = stating(&script, anchor, &spans);
                if !tainted {
                    let (ticks, scale) = stated.map_or((0, anchor_scale), |t| {
                        (spans[t], script.specs[t].timescale.get())
                    });
                    assert_eq!(
                        segment.duration.as_nanos(),
                        ticks_nanos(ticks, scale) + segment_repair.as_nanos(),
                        "segment states a span other than its stating track's clock: after {segment_dts:?} {seg_ids:?}"
                    );
                }
                last_dts(&script, &seg_ids, &mut segment_dts);
                part_dts = segment_dts.clone();
                let sum: u128 = parts.iter().map(|p| p.1.as_nanos()).sum();
                let whole = segment.duration.as_nanos();
                let tolerance = parts.len() as u128;
                assert!(
                    whole >= u128::from(u64::MAX) || sum.abs_diff(whole) <= tolerance,
                    "parts sum to {sum} ns, segment states {whole} ns over {} parts",
                    parts.len()
                );
                for id in &seg_ids {
                    assert!(seen.insert(*id), "sample {id} emitted twice");
                    let track = script.sent[id].track;
                    assert!(
                        last_per_track[track].is_none_or(|l| l < *id),
                        "decode order broken"
                    );
                    last_per_track[track] = Some(*id);
                }
                // Section 3.2: a Parent Segment and its parts carry the same
                // samples; the segmenter serves the segment as its parts'
                // exact concatenation (#4970).
                if !parts.is_empty() {
                    let concat: Vec<u8> = parts.iter().flat_map(|p| p.4.iter().copied()).collect();
                    assert!(
                        concat == segment.bytes,
                        "segment {} is not the concatenation of its parts",
                        segment.segment_seq
                    );
                }
                parts.clear();
                segment_anchor_ticks = 0;
                segment_repair = Duration::ZERO;
                segment_leader = None;
                expected_segment += 1;
            }
            _ => {}
        }
    }
    assert!(
        tainted || parts.is_empty(),
        "parts left without a segment after finish"
    );
    if !tainted {
        assert_eq!(
            seen, fed,
            "samples fed and not refused did not each appear exactly once"
        );
    }
});
