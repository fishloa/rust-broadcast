#![no_main]

use std::collections::BTreeMap;
use std::num::NonZeroUsize;

use broadcast_core::ids::TrackId;
use broadcast_core::stage::{Instant, Stage};
use broadcast_core::timescale::Timescale;
use libfuzzer_sys::fuzz_target;
use transmux::mux_stage::{InterleaveLimits, InterleaveOrder, InterleaveStage, MuxInput};
use transmux::{CodecConfig, Sample, TrackSpec};

const TRACKS: u32 = 3;
const TIMESCALES: [u32; 4] = [1, 1_000, 44_100, 90_000];
const ID_LEN: usize = 4;

struct Cursor<'a>(&'a [u8]);

impl Cursor<'_> {
    fn byte(&mut self) -> Option<u8> {
        let (first, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(*first)
    }
}

fn spec(track: u32, timescale: u32) -> TrackSpec {
    let record = isobmff::AVCDecoderConfigurationRecord {
        configuration_version: 1,
        profile_indication: 0,
        profile_compatibility: 0,
        level_indication: 0,
        length_size_minus_one: 3,
        sps: Vec::new(),
        pps: Vec::new(),
        chroma_format: None,
        bit_depth_luma_minus8: None,
        bit_depth_chroma_minus8: None,
        sps_ext: Vec::new(),
    };
    TrackSpec::new(
        TrackId::new(track),
        Timescale::try_new(timescale).expect("nonzero"),
        CodecConfig::Avc {
            config: isobmff::AVCConfigurationBox::new(record),
            width: 0,
            height: 0,
        },
    )
}

struct Run {
    stage: InterleaveStage,
    limits: InterleaveLimits,
    arrival: bool,
    sent: BTreeMap<u32, u32>,
    out: Vec<(u32, u32)>,
}

impl Run {
    fn drain(&mut self) {
        while let Some(output) = self.stage.poll() {
            if let MuxInput::Sample { track, sample } = output {
                let id = u32::from_be_bytes(sample.data[..ID_LEN].try_into().expect("id prefix"));
                self.out.push((track.value(), id));
            }
        }
    }

    fn feed(&mut self, input: MuxInput) -> bool {
        let fed = self.stage.feed(input, Instant::ZERO).is_ok();
        self.drain();
        assert!(self.stage.held_samples() <= self.limits.max_held_samples.get());
        assert!(self.stage.held_bytes() <= self.limits.max_held_bytes.get());
        fed
    }

    fn assert_drained(&self) {
        assert_eq!(self.stage.held_samples(), 0);
        assert_eq!(self.stage.held_bytes(), 0);
    }
}

fuzz_target!(|data: &[u8]| {
    let mut cursor = Cursor(data);
    let (Some(samples_cap), Some(bytes_cap), Some(order)) =
        (cursor.byte(), cursor.byte(), cursor.byte())
    else {
        return;
    };
    let limits = InterleaveLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_held_samples(
            NonZeroUsize::new(usize::from(samples_cap % 8) + 1).expect("non-zero"),
        )
        .with_max_held_bytes(NonZeroUsize::new(usize::from(bytes_cap) + 1).expect("non-zero"));
    let arrival = order & 1 == 0;
    let mut run = Run {
        stage: InterleaveStage::new(
            limits,
            if arrival {
                InterleaveOrder::Arrival
            } else {
                InterleaveOrder::SortedWithinTrack
            },
        ),
        limits,
        arrival,
        sent: BTreeMap::new(),
        out: Vec::new(),
    };

    for track in 1..=TRACKS {
        let Some(scale) = cursor.byte() else {
            return;
        };
        let timescale = TIMESCALES[usize::from(scale) % TIMESCALES.len()];
        run.feed(MuxInput::Track(Box::new(spec(track, timescale))));
    }

    let mut next_id = 0u32;
    while let (Some(op), Some(arg), Some(dts), Some(size)) =
        (cursor.byte(), cursor.byte(), cursor.byte(), cursor.byte())
    {
        match op % 8 {
            0 => {
                run.feed(MuxInput::Flush);
                run.assert_drained();
            }
            1 => {
                let track = (arg % 2 == 0).then(|| TrackId::new(u32::from(arg) % TRACKS + 1));
                run.feed(MuxInput::Discontinuity { track });
            }
            _ => {
                let track = u32::from(arg) % TRACKS + 1;
                let mut bytes = next_id.to_be_bytes().to_vec();
                bytes.resize(ID_LEN + usize::from(size), 0);
                let (dts, pts) = if op % 8 == 2 {
                    (None, None)
                } else {
                    let dts = i64::from(dts) * i64::from(op) - 1_000;
                    (Some(dts), Some(dts))
                };
                let Ok(sample) = Sample::new(bytes, dts, pts, Some(1), true) else {
                    continue;
                };
                if run.feed(MuxInput::Sample {
                    track: TrackId::new(track),
                    sample,
                }) {
                    run.sent.insert(next_id, track);
                }
                next_id += 1;
            }
        }
    }

    run.feed(MuxInput::Flush);
    run.assert_drained();
    run.stage.finish().expect("finish");
    run.drain();
    run.assert_drained();

    let mut seen: Vec<u32> = run.out.iter().map(|(_, id)| *id).collect();
    seen.sort_unstable();
    let expected: Vec<u32> = run.sent.keys().copied().collect();
    assert_eq!(seen, expected, "output is not a permutation of the input");
    for (track, id) in &run.out {
        assert_eq!(run.sent[id], *track, "sample {id} changed track");
    }
    if run.arrival {
        for track in 1..=TRACKS {
            let ids: Vec<u32> = run
                .out
                .iter()
                .filter(|(t, _)| *t == track)
                .map(|(_, id)| *id)
                .collect();
            assert!(ids.is_sorted(), "track {track} left arrival order");
        }
    }
});
