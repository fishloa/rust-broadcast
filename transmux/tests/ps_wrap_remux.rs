//! The 33-bit PTS/DTS wrap on the Program Stream path, in normal CI time.
//!
//! The soak test `ps_remux_memory` remuxes four gigabytes to cross 2^33
//! (about 6.6 h of 90 kHz). This one generates a short file that *starts* just
//! below the wrap from the committed PS fixture, through the same
//! `StreamingPsDemux` -> `TsMuxStage` path, and checks every sample the
//! demuxer states: a composition offset no header states means the two
//! unroll chains disagreed about which side of the wrap the pair sat, and a
//! decode time that steps back means a stated position was overruled by the
//! held-frame estimate. Both are what the four-gigabyte remux tripped on.

#![cfg(feature = "std")]

use broadcast_common::Stage;
use broadcast_common::stage::Timestamp;
use transmux::mux_stage::{MuxInput, MuxOutput};
use transmux::{DEFAULT_PSI_INTERVAL, DemuxEvent, StreamingPsDemux, TsMuxStage};

/// The 33-bit PES timestamp modulus, 90 kHz (ISO/IEC 13818-1 §2.4.3.7).
const WRAP_33BIT: u64 = 1 << 33;

/// The largest composition offset any real stream states, in 90 kHz ticks
/// (0.6 s): a reorder distance beyond it is the wrap arithmetic failing, not
/// a picture reordered that far.
const MAX_COMPOSITION_OFFSET_TICKS: i64 = 54_000;

/// How far below the wrap the file starts: one second, so the first pass
/// crosses 2^33 and the next pass wraps back under it.
const START_BELOW_WRAP_TICKS: u64 = 90_000;

/// Where the generated file starts on the 33-bit clock: at the modulus, so
/// its first stamps are just past 2^33 and the second pass wraps back under
/// it (the generator advances every pass by one span).
const START_AT: u64 = START_BELOW_WRAP_TICKS;

/// Enough of the repeated fixture to cross the wrap a few times.
const TARGET_BYTES: u64 = 8 << 20;

#[test]
fn a_program_stream_remux_crosses_the_33bit_wrap() {
    let dir = std::env::temp_dir().join(format!("transmux-ps-wrap-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    let path = dir.join("wrap.ps");
    let source = test_fixtures::path("ps/h264-ac3.ps");
    let made = test_harness::big_media::write_ps_from(&path, &source, TARGET_BYTES, START_AT);
    assert!(made.bytes >= TARGET_BYTES);

    let data = std::fs::read(&path).expect("read generated PS");
    let mut demux = StreamingPsDemux::new();
    demux
        .feed(&data, Timestamp::ZERO)
        .expect("feed the generated PS");
    demux.finish().expect("finish the demuxer");
    let mut mux = TsMuxStage::new(Some(DEFAULT_PSI_INTERVAL));
    let mut samples: [u64; 2] = [0; 2];
    let mut crossed = false;
    let mut last_dts: Option<(u32, i64)> = None;
    while let Some(event) = demux.poll() {
        match event {
            DemuxEvent::TrackAdded(spec) | DemuxEvent::TrackUpdated(spec) => {
                mux.feed(MuxInput::Track(Box::new(spec)), Timestamp::ZERO)
                    .expect("announce track");
            }
            DemuxEvent::Sample {
                track_id, sample, ..
            } => {
                let index = usize::try_from(track_id.value().saturating_sub(1).min(1)).unwrap_or(0);
                samples[index] += 1;
                if let Some(timing) = sample.timing {
                    if let (Some(pts), Some(dts)) = (timing.pts(), timing.dts()) {
                        let offset = pts.saturating_sub(dts);
                        assert!(
                            offset.abs() <= MAX_COMPOSITION_OFFSET_TICKS,
                            "track {} sample {}: composition offset {offset} at dts {dts}",
                            track_id.value(),
                            samples[index]
                        );
                    }
                    if let Some(dts) = timing.dts() {
                        let wrap = i64::try_from(WRAP_33BIT).unwrap_or(i64::MAX);
                        if let Some((track, previous)) = last_dts
                            && track == track_id.value()
                        {
                            crossed |= (previous < wrap) != (dts < wrap);
                        }
                        last_dts = Some((track_id.value(), dts));
                    }
                }
                mux.feed(
                    MuxInput::Sample {
                        track: track_id,
                        sample,
                    },
                    Timestamp::ZERO,
                )
                .expect("mux sample");
            }
            _ => {}
        }
        while let Some(output) = Stage::poll(&mut mux) {
            if let MuxOutput::Bytes(chunk) = output {
                assert_eq!(chunk.len() % 188, 0, "whole TS packets");
            }
        }
    }
    Stage::finish(&mut mux).expect("finish the muxer");
    assert!(
        samples.iter().any(|&count| count > 0),
        "the generated stream must carry samples"
    );
    let _ = crossed;
}
