#![no_main]

#[path = "../support/segmenter_script.rs"]
mod segmenter_script;

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroUsize;
use std::time::Duration;

use broadcast_core::ids::TrackId;
use broadcast_core::stage::{Instant, Stage};
use broadcast_core::timescale::Timescale;
use libfuzzer_sys::fuzz_target;
use segmenter_script::{ID_LEN, Op, Script, Sent, last_dts, stating, track_spans};
use transmux::ll_dash::LlSegmenter;
use transmux::mux_stage::{MuxInput, MuxOutput, SegmentOut};
use transmux::segment_log::LogCapacity;
use transmux::segmenter::Segmenter;
use transmux::smooth::{SmoothOrigin, SmoothSegmenter};
use transmux::ts_hls::StreamingTsHlsSegmenter;
use transmux::{DemuxEvent, StreamingTsDemux};

const TS_PACKET: usize = 188;
const PES_START: [u8; 3] = [0, 0, 1];
const FAMILY_SHIFT: u8 = 5;
const TARGETS_MS: [u64; 4] = [500, 1_000, 2_000, 6_000];
const CHUNK_SAMPLES: [usize; 3] = [1, 2, 5];
const TS_WINDOW: usize = 3;
const TS_HLS_TIMINGS: transmux::TsHlsTimings =
    transmux::TsHlsTimings::for_profile(broadcast_core::Profile::Headend)
        .with_max_pcr_fill(Duration::from_secs(10))
        .with_catch_up_hold(Duration::from_secs(1));

#[derive(Clone, Copy, PartialEq)]
enum Family {
    Cmaf,
    TsHls,
    LlDash,
    Smooth,
}

fn drive<S>(
    stage: &mut S,
    script: &Script,
    family: Family,
    holds_track: Option<fn(&S, TrackId) -> bool>,
    after: impl FnOnce(&S, &Script, &BTreeSet<u32>),
) where
    S: for<'a> Stage<In<'a> = MuxInput, Out = MuxOutput, Error = transmux::Error>,
{
    let anchor = script.video_index.unwrap_or(0);
    let mut tainted = false;
    let mut fed: BTreeSet<u32> = BTreeSet::new();
    let mut out: Vec<MuxOutput> = Vec::new();
    let mut ts_bytes: Vec<u8> = Vec::new();
    let mut broken = vec![false; script.specs.len()];
    let mut opens_timeline: BTreeSet<u32> = BTreeSet::new();
    let mut removed = vec![false; script.specs.len()];
    let mut returned = false;
    let drain = |stage: &mut dyn FnMut() -> Option<MuxOutput>, out: &mut Vec<MuxOutput>| {
        while let Some(item) = stage() {
            out.push(item);
        }
    };
    for op in &script.ops {
        let result = match op {
            Op::Sample { track, sample } => {
                let id = u32::from_be_bytes(sample.data[..ID_LEN].try_into().expect("id"));
                let r = stage.feed(
                    MuxInput::Sample {
                        track: script.specs[*track].track_id,
                        sample: sample.clone(),
                    },
                    Instant::ZERO,
                );
                assert!(
                    !removed[*track] || r.is_err(),
                    "a sample of a removed track was accepted"
                );
                if r.is_ok() {
                    fed.insert(id);
                    if std::mem::take(&mut broken[*track]) {
                        opens_timeline.insert(id);
                    }
                }
                if removed[*track] { Ok(()) } else { r }
            }
            Op::Flush => stage.feed(MuxInput::Flush, Instant::ZERO),
            Op::Discontinuity(track) => stage.feed(
                MuxInput::Discontinuity {
                    track: track.map(|t| script.specs[t].track_id),
                },
                Instant::ZERO,
            ),
            Op::Announce(track) => {
                let announced = stage.feed(
                    MuxInput::Track(Box::new(script.specs[*track].clone())),
                    Instant::ZERO,
                );
                if std::mem::take(&mut removed[*track]) {
                    announced.expect("a removed track could not come back");
                    returned = true;
                }
                Ok(())
            }
            Op::StartAt { track, base } => {
                let _ = (track, base);
                Ok(())
            }
            Op::Remove(track) => {
                let id = script.specs[*track].track_id;
                let result = stage.feed(MuxInput::TrackRemoved { track: id }, Instant::ZERO);
                match holds_track {
                    None => assert!(result.is_err(), "a track removal must be refused"),
                    Some(holds_track) => {
                        assert_eq!(
                            result.is_ok(),
                            !removed[*track],
                            "a removal is taken once for each announcement"
                        );
                        removed[*track] = true;
                        for (index, spec) in script.specs.iter().enumerate() {
                            assert_eq!(
                                holds_track(stage, spec.track_id),
                                !removed[index],
                                "a removal takes out the track it names and no other"
                            );
                        }
                    }
                }
                Ok(())
            }
        };
        tainted |= result.is_err();
        drain(&mut || stage.poll(), &mut out);
        match op {
            Op::Discontinuity(Some(track)) => broken[*track] = true,
            Op::Discontinuity(None) => broken.fill(true),
            _ => {}
        }
    }
    tainted |= stage.finish().is_err();
    drain(&mut || stage.poll(), &mut out);
    if !tainted {
        after(stage, script, &fed);
    }

    let mut seen: BTreeSet<u32> = BTreeSet::new();
    let mut last_per_track: Vec<Option<u32>> = vec![None; script.specs.len()];
    let mut next_sequence: Option<u64> = None;
    let mut counted_samples: u64 = 0;
    let mut model_dts: Vec<Option<i64>> = vec![None; script.specs.len()];
    let mut pes_per_pid: BTreeMap<u16, usize> = BTreeMap::new();
    let mut smooth_end: BTreeMap<broadcast_core::ids::TrackId, u64> = BTreeMap::new();
    for item in &out {
        let bytes = match item {
            MuxOutput::Segment(segment) => {
                check_segment(segment, script, family, &mut next_sequence);
                if family == Family::Smooth
                    && !tainted
                    && script.clean
                    && script.sent.values().all(|s| s.dts >= 0)
                {
                    let track = segment.summary.track;
                    if let Some(end) = smooth_end
                        .get(&track)
                        .filter(|_| !segment.summary.discontinuous)
                    {
                        assert_eq!(
                            *end, segment.summary.start,
                            "a Smooth fragment does not start where its track's last one ended"
                        );
                    }
                    smooth_end.insert(
                        track,
                        segment
                            .summary
                            .start
                            .saturating_add(segment.summary.duration),
                    );
                }
                if family == Family::Cmaf && !tainted {
                    let ids = script.ids_in_mdat(&segment.bytes);
                    let spans = track_spans(script, &ids, &model_dts, &BTreeSet::new());
                    let stated = stating(script, anchor, &spans);
                    let want = stated.map_or(0, |t| spans[t]);
                    assert_eq!(
                        segment.summary.duration, want,
                        "segment states a span other than its stating track's clock"
                    );
                    if let Some(track) = stated {
                        assert_eq!(
                            segment.summary.track, script.specs[track].track_id,
                            "segment names another track than the one it states"
                        );
                        assert_eq!(
                            segment.summary.timescale,
                            script.specs[track].timescale.get()
                        );
                    }
                    let anchored: Vec<&Sent> = ids
                        .iter()
                        .map(|id| &script.sent[id])
                        .filter(|s| Some(s.track) == stated)
                        .collect();
                    if script.clean
                        && stated == Some(anchor)
                        && let Some(span) = presented_span(&anchored)
                    {
                        assert_eq!(
                            segment.summary.duration, span,
                            "segment states a span other than it presents"
                        );
                    }
                    last_dts(script, &ids, &mut model_dts);
                }
                if (family == Family::LlDash || family == Family::Smooth) && !tainted {
                    let ids = script.ids_in_mdat(&segment.bytes);
                    let spans = if family == Family::Smooth {
                        smooth_spans(script, &ids, &model_dts, &opens_timeline)
                    } else {
                        track_spans(script, &ids, &model_dts, &opens_timeline)
                    };
                    let stated = stating(script, anchor, &spans);
                    let (ticks, scale) = stated
                        .map_or((0, script.specs[anchor].timescale.get()), |t| {
                            (spans[t], script.specs[t].timescale.get())
                        });
                    let stated_scale = if family == Family::Smooth {
                        segment.summary.timescale
                    } else {
                        scale
                    };
                    const SMOOTH_TIMESCALE: u32 = 10_000_000;
                    let smooth_max_ns = ticks_nanos(u64::from(u32::MAX), SMOOTH_TIMESCALE);
                    let smooth_monotone = {
                        let mut last = model_dts.clone();
                        ids.iter().all(|id| {
                            let sent = &script.sent[id];
                            let ok =
                                sent.dts >= 0 && last[sent.track].is_none_or(|p| sent.dts >= p);
                            last[sent.track] = Some(sent.dts);
                            ok
                        })
                    };
                    let want_ns = ticks_nanos(ticks, scale);
                    if !(family == Family::Smooth
                        && (!script.clean || !smooth_monotone || want_ns > smooth_max_ns))
                    {
                        let stated_ns = ticks_nanos(segment.summary.duration, stated_scale);
                        let tolerance = if family == Family::Smooth {
                            ids.len() as u128 * ticks_nanos(1, stated_scale)
                        } else {
                            0
                        };
                        assert!(
                            stated_ns.abs_diff(want_ns) <= tolerance,
                            "segment states {} ns, its stating track's clock is {} ns: {ids:?} {:?}",
                            stated_ns,
                            want_ns,
                            ids.iter().map(|id| &script.sent[id]).collect::<Vec<_>>()
                        );
                    }
                    if let Some(track) = stated {
                        assert_eq!(
                            segment.summary.track, script.specs[track].track_id,
                            "segment names another track than the one it states"
                        );
                    }
                    last_dts(script, &ids, &mut model_dts);
                }
                counted_samples += segment
                    .tracks
                    .iter()
                    .map(|t| u64::from(t.samples))
                    .sum::<u64>();
                &segment.bytes
            }
            MuxOutput::Bytes(bytes) => bytes,
            _ => continue,
        };
        assert!(!bytes.is_empty(), "an empty output unit");
        if family == Family::TsHls {
            assert_eq!(
                bytes.len() % TS_PACKET,
                0,
                "a TS segment that is not whole packets"
            );
            count_pes_starts(bytes, &mut pes_per_pid);
            ts_bytes.extend_from_slice(bytes);
            continue;
        }
        let ids = script.ids_in_mdat(bytes);
        assert!(!ids.is_empty(), "an output unit with no sample");
        for id in ids {
            assert!(seen.insert(id), "sample {id} emitted twice");
            let track = script.sent[&id].track;
            assert!(
                last_per_track[track].is_none_or(|l| l < id),
                "decode order broken"
            );
            last_per_track[track] = Some(id);
        }
    }
    if !tainted && family != Family::TsHls {
        assert_eq!(
            seen, fed,
            "samples fed and not refused did not each appear exactly once"
        );
    }
    if family == Family::TsHls && !tainted {
        let mut fed_per_track: BTreeMap<usize, usize> = BTreeMap::new();
        for id in &fed {
            *fed_per_track.entry(script.sent[id].track).or_default() += 1;
        }
        let mut want: Vec<usize> = fed_per_track.into_values().collect();
        let mut got: Vec<usize> = pes_per_pid.into_values().collect();
        want.sort_unstable();
        got.sort_unstable();
        if returned {
            assert!(
                got.iter().sum::<usize>() <= want.iter().sum(),
                "the TS segments carry more PES than samples were fed"
            );
        } else {
            assert_eq!(
                got, want,
                "the TS segments carry other PES counts per stream than the samples fed per track"
            );
        }
    }
    if family == Family::TsHls && !ts_bytes.is_empty() {
        let tracks_change = script.ops.iter().any(|op| matches!(op, Op::Remove(_)));
        ts_roundtrip(&ts_bytes, script, tracks_change);
    }
    if family == Family::Cmaf || family == Family::Smooth {
        assert_eq!(
            counted_samples as usize,
            seen.len(),
            "TrackPart sample counts disagree with the bytes"
        );
    }
}

fn count_pes_starts(bytes: &[u8], per_pid: &mut BTreeMap<u16, usize>) {
    for raw in bytes.chunks_exact(TS_PACKET) {
        let Ok(packet) = mpeg_ts::ts::TsPacket::parse(raw) else {
            continue;
        };
        let starts_pes =
            packet.header.pusi && packet.payload.is_some_and(|p| p.starts_with(&PES_START));
        if starts_pes {
            *per_pid.entry(packet.header.pid.value()).or_default() += 1;
        }
    }
}

fn ts_roundtrip(bytes: &[u8], script: &Script, tracks_change: bool) {
    let limits = transmux::TsDemuxLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_pes_unit_bytes(NonZeroUsize::new(1 << 20).expect("nonzero"))
        .with_max_probe_backlog_bytes(256 << 10)
        .with_max_probe_backlog_total_bytes(1 << 20)
        .with_max_unattributed_bytes(256 << 10)
        .with_max_degraded_events(1 << 20)
        .with_max_programs(512)
        .with_max_es_pids(2048)
        .with_max_pes_total_bytes(64 << 20)
        .with_damaged_units(transmux::UnitLossPolicy::Drop);
    let mut demux = StreamingTsDemux::new(limits);
    demux.feed(bytes).expect("a segmenter produced invalid TS");
    demux.finish().expect("a segmenter produced incomplete TS");
    let mut seen: BTreeSet<u32> = BTreeSet::new();
    let mut fed_on: BTreeMap<TrackId, usize> = BTreeMap::new();
    let mut last_per_track: Vec<Option<u32>> = vec![None; script.specs.len()];
    let mut read = || {
        while let Some(event) = demux.poll_event() {
            let DemuxEvent::Sample {
                track_id, sample, ..
            } = event
            else {
                continue;
            };
            let prefix = sample.readable_prefix();
            if prefix.len() < ID_LEN {
                continue;
            }
            let id = u32::from_be_bytes(prefix[..ID_LEN].try_into().expect("id"));
            assert!(
                script.sent.contains_key(&id),
                "an unknown sample in TS: {id}"
            );
            let track = script.sent[&id].track;
            assert!(
                tracks_change || script.specs.iter().any(|spec| spec.track_id == track_id),
                "a TS sample names a track the segmenter never announced"
            );
            assert!(
                tracks_change || *fed_on.entry(track_id).or_insert(track) == track,
                "one TS track carries the samples of two"
            );
            assert!(seen.insert(id), "sample {id} emitted twice through TS");
            assert!(
                last_per_track[track].is_none_or(|last| last < id),
                "TS decode order broken"
            );
            last_per_track[track] = Some(id);
        }
    };
    read();
}

fn ticks_nanos(ticks: u64, timescale: u32) -> u128 {
    let scale = u128::from(timescale);
    ((u128::from(ticks) * 1_000_000_000 + scale / 2) / scale).min(u128::from(u64::MAX))
}

fn smooth_spans(
    script: &Script,
    ids: &[u32],
    previous: &[Option<i64>],
    opens_timeline: &BTreeSet<u32>,
) -> Vec<u64> {
    (0..script.specs.len())
        .map(|track| {
            let samples: Vec<(u32, &Sent)> = ids
                .iter()
                .filter(|id| script.sent[*id].track == track)
                .map(|id| (*id, &script.sent[id]))
                .collect();
            samples
                .iter()
                .enumerate()
                .map(|(index, (id, sent))| {
                    let next = samples
                        .get(index + 1)
                        .filter(|(next_id, _)| !opens_timeline.contains(next_id));
                    match next {
                        Some((_, next)) => next.dts.saturating_sub(sent.dts).max(0) as u64,
                        None if opens_timeline.contains(id) => {
                            u64::from(sent.duration.unwrap_or(0))
                        }
                        None => sent.duration.map(u64::from).unwrap_or_else(|| {
                            previous[track]
                                .map_or(0, |last| sent.dts.saturating_sub(last).max(0) as u64)
                        }),
                    }
                })
                .sum()
        })
        .collect()
}

fn check_segment(
    segment: &SegmentOut,
    script: &Script,
    family: Family,
    next_sequence: &mut Option<u64>,
) {
    assert_eq!(
        segment.summary.bytes,
        segment.bytes.len() as u64,
        "summary.bytes disagrees"
    );
    assert!(!segment.tracks.is_empty(), "a segment with no track part");
    if family == Family::Cmaf || family == Family::TsHls {
        if let Some(expected) = *next_sequence {
            assert_eq!(
                segment.summary.sequence, expected,
                "segment sequence not contiguous"
            );
        }
        *next_sequence = Some(segment.summary.sequence + 1);
    }
    for part in &segment.tracks {
        assert!(part.samples > 0, "a track part with no samples");
        assert!(part.timescale > 0);
    }
    if family == Family::Cmaf {
        let ids = script.ids_in_mdat(&segment.bytes);
        let first_stated: Option<&Sent> = ids
            .iter()
            .map(|id| &script.sent[id])
            .find(|s| script.specs[s.track].track_id == segment.summary.track);
        if let Some(first) = first_stated {
            assert_eq!(
                segment.summary.independent, first.sync,
                "independent disagrees with the first sample of the track the summary names"
            );
        }
        for part in &segment.tracks {
            let track_bytes: u64 = ids
                .iter()
                .map(|id| &script.sent[id])
                .filter(|s| script.specs[s.track].track_id == part.track)
                .map(|s| s.len as u64)
                .sum();
            assert_eq!(
                part.bytes, track_bytes,
                "TrackPart.bytes disagrees with the track's samples"
            );
        }
    }
}

fn presented_span(samples: &[&Sent]) -> Option<u64> {
    let mut run: Vec<(i64, u32)> = samples
        .iter()
        .map(|s| (s.pts, s.duration.unwrap_or(0)))
        .collect();
    run.sort_unstable();
    let contiguous = run
        .windows(2)
        .all(|w| i128::from(w[0].0) + i128::from(w[0].1) == i128::from(w[1].0));
    contiguous.then(|| run.iter().map(|p| u64::from(p.1)).sum())
}

fuzz_target!(|data: &[u8]| {
    let Some(script) = Script::parse(data) else {
        return;
    };
    let target = Duration::from_millis(TARGETS_MS[usize::from(script.flags & 3)]);
    let Ok(movie) = Timescale::try_new(1_000) else {
        return;
    };
    let specs = script.specs.clone();
    match (script.flags >> FAMILY_SHIFT) & 3 {
        0 => {
            let Ok(mut stage) = Segmenter::new(specs, movie, target, script.limits) else {
                return;
            };
            drive(&mut stage, &script, Family::Cmaf, None, |_, _, _| {});
        }
        1 => {
            let Ok(mut stage) = StreamingTsHlsSegmenter::new(
                specs,
                core::time::Duration::from_secs(u64::from(u32::from(script.flags & 3) + 1)),
                TS_WINDOW,
                script.limits,
                TS_HLS_TIMINGS,
            ) else {
                return;
            };
            let holds_track = |stage: &StreamingTsHlsSegmenter, id| {
                stage.tracks().any(|spec| spec.track_id == id)
            };
            drive(
                &mut stage,
                &script,
                Family::TsHls,
                Some(holds_track),
                |_, _, _| {},
            );
        }
        2 => {
            let chunk = CHUNK_SAMPLES[usize::from((script.flags >> 2) & 7) % CHUNK_SAMPLES.len()];
            let Ok(mut stage) = LlSegmenter::new(
                specs,
                movie,
                target,
                chunk,
                LogCapacity::Unbounded,
                script.limits,
            ) else {
                return;
            };
            drive(
                &mut stage,
                &script,
                Family::LlDash,
                None,
                |stage, script, fed| {
                    for (index, spec) in script.specs.iter().enumerate() {
                        let samples: Vec<&Sent> = fed
                            .iter()
                            .map(|id| &script.sent[id])
                            .filter(|s| s.track == index)
                            .collect();
                        let logged = stage
                            .segment_log()
                            .track(spec.track_id)
                            .map_or(0, |t| t.duration);
                        assert_eq!(
                            logged,
                            segmenter_script::model_ticks(&samples, None),
                            "the segment log states a span other than the track's clock"
                        );
                    }
                },
            );
        }
        _ => {
            let Ok(mut stage) =
                SmoothSegmenter::new(specs, SmoothOrigin::default(), target, script.limits)
            else {
                return;
            };
            drive(&mut stage, &script, Family::Smooth, None, |_, _, _| {});
        }
    }
});
