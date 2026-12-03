#![no_main]

#[path = "../support/segmenter_script.rs"]
mod segmenter_script;

use std::collections::BTreeSet;
use std::time::Duration;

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

const TS_PACKET: usize = 188;
const FAMILY_SHIFT: u8 = 5;
const TARGETS_MS: [u64; 4] = [500, 1_000, 2_000, 6_000];
const CHUNK_SAMPLES: [usize; 3] = [1, 2, 5];
const TS_WINDOW: usize = 3;
const TS_HLS_TIMINGS: transmux::TsHlsTimings = transmux::TsHlsTimings {
    max_pcr_fill: Duration::from_secs(10),
    catch_up_hold: Duration::from_secs(1),
};

#[derive(Clone, Copy, PartialEq)]
enum Family {
    Cmaf,
    TsHls,
    LlDash,
    Smooth,
}

fn drive(
    stage: &mut impl for<'a> Stage<In<'a> = MuxInput, Out = MuxOutput, Error = transmux::Error>,
    script: &Script,
    family: Family,
) {
    let anchor = script.video_index.unwrap_or(0);
    let mut tainted = false;
    let mut fed: BTreeSet<u32> = BTreeSet::new();
    let mut out: Vec<MuxOutput> = Vec::new();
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
                if r.is_ok() {
                    fed.insert(id);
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
                let _ = stage.feed(
                    MuxInput::Track(Box::new(script.specs[*track].clone())),
                    Instant::ZERO,
                );
                Ok(())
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
                Ok(())
            }
        };
        tainted |= result.is_err();
        drain(&mut || stage.poll(), &mut out);
    }
    tainted |= stage.finish().is_err();
    drain(&mut || stage.poll(), &mut out);

    let mut seen: BTreeSet<u32> = BTreeSet::new();
    let mut last_per_track: Vec<Option<u32>> = vec![None; script.specs.len()];
    let mut next_sequence: Option<u64> = None;
    let mut counted_samples: u64 = 0;
    let mut model_dts: Vec<Option<i64>> = vec![None; script.specs.len()];
    for item in &out {
        let bytes = match item {
            MuxOutput::Segment(segment) => {
                check_segment(segment, script, family, &mut next_sequence);
                if family == Family::Cmaf && !tainted {
                    let ids = script.ids_in_mdat(&segment.bytes);
                    let spans = track_spans(script, &ids, &model_dts);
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
                        && let Some(span) = segmenter_script::presented_span(&anchored)
                    {
                        assert_eq!(
                            segment.summary.duration, span,
                            "segment states a span other than it presents"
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
    if family == Family::Cmaf || family == Family::Smooth {
        assert_eq!(
            counted_samples as usize,
            seen.len(),
            "TrackPart sample counts disagree with the bytes"
        );
    }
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
            drive(&mut stage, &script, Family::Cmaf);
        }
        1 => {
            let Ok(mut stage) = StreamingTsHlsSegmenter::new(
                specs,
                u32::from(script.flags & 3) + 1,
                TS_WINDOW,
                script.limits,
                TS_HLS_TIMINGS,
            ) else {
                return;
            };
            drive(&mut stage, &script, Family::TsHls);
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
            drive(&mut stage, &script, Family::LlDash);
        }
        _ => {
            let Ok(mut stage) =
                SmoothSegmenter::new(specs, SmoothOrigin::default(), target, script.limits)
            else {
                return;
            };
            drive(&mut stage, &script, Family::Smooth);
        }
    }
});
