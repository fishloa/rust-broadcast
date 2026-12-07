#![no_main]

use broadcast_core::stage::Instant;
use broadcast_core::stage::Stage;
use libfuzzer_sys::fuzz_target;
use transmux::mux_stage::{MuxInput, MuxOutput};
use transmux::{DEFAULT_PSI_INTERVAL, DemuxEvent, StreamingPsDemux, TsMuxStage};

const PACK_HEADER: [u8; 14] = [
    0x00, 0x00, 0x01, 0xBA, 0x44, 0x00, 0x04, 0x00, 0x04, 0x01, 0x00, 0x00, 0x03, 0xF8,
];
const PES_HEADER: [u8; 8] = [0x80, 0x80, 0x05, 0x21, 0x00, 0x01, 0x00, 0x01];
const STAMP_SHIFT_SLOTS: usize = 4;
const REMOVE_ONE_IN: usize = 7;

/// A Program Stream of one pack per 1024-byte chunk, so `StreamingPsDemux`
/// sees whole packs whatever the fuzzer's bytes are.
fn wrapped(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + PACK_HEADER.len() * (data.len() / 1024 + 1));
    for chunk in data.chunks(1024) {
        out.extend_from_slice(&PACK_HEADER);
        out.extend_from_slice(&[0x00, 0x00, 0x01, 0xE0]);
        out.extend_from_slice(&(chunk.len() as u16).to_be_bytes());
        out.extend_from_slice(&PES_HEADER);
        out.extend_from_slice(chunk);
    }
    out
}

fuzz_target!(|data: &[u8]| {
    let stream = wrapped(data);
    let mut demux = StreamingPsDemux::new(
        transmux::PsDemuxLimits::for_profile(broadcast_core::Profile::Headend)
            .with_max_probe_bytes(64 << 10)
            .with_max_held_samples(256)
            .with_max_held_bytes(16 << 20)
            .with_max_total_held_bytes(512 << 20)
            .with_max_streams(256)
            .with_max_unit_bytes(1 << 20)
            .with_fallback_frame_duration(3600)
            .with_scanner(
                mpeg_ps::PsLimits::for_profile(broadcast_core::Profile::Headend)
                    .with_max_pes_bytes(mpeg_ps::MAX_PES_BYTES),
            ),
    );
    let mut mux = TsMuxStage::new(
        Some(DEFAULT_PSI_INTERVAL),
        u64::MAX,
        test_harness::limits::ts_max_pcr_fill(),
    );
    let shifts = [
        0_i64,
        i64::from(data.get(0).copied().unwrap_or_default()),
        i64::from(data.get(1).copied().unwrap_or_default()) * -1,
        i64::from(
            (u32::from(data.get(2).copied().unwrap_or_default()) << 8)
                | u32::from(data.get(3).copied().unwrap_or_default()),
        ) << 15,
    ];
    // A framed unit the demuxer refuses is a typed error, never a panic.
    let _ = demux.feed(&stream, Instant::ZERO);
    let mut seen = 0_usize;
    let mut announced: Vec<broadcast_core::ids::TrackId> = Vec::new();
    while let Some(event) = demux.poll() {
        let input = match event {
            DemuxEvent::TrackAdded(spec) | DemuxEvent::TrackUpdated(spec) => {
                if !announced.contains(&spec.track_id) {
                    announced.push(spec.track_id);
                }
                MuxInput::Track(Box::new(spec))
            }
            DemuxEvent::TrackRemoved { track_id, .. } => {
                announced.retain(|announced| *announced != track_id);
                MuxInput::TrackRemoved { track: track_id }
            }
            DemuxEvent::Sample {
                track_id,
                mut sample,
                ..
            } => {
                let shift = shifts[seen % STAMP_SHIFT_SLOTS];
                if let Some(timing) = sample.timing.as_mut() {
                    timing.shift(shift);
                }
                MuxInput::Sample {
                    track: track_id,
                    sample,
                }
            }
            _ => continue,
        };
        seen += 1;
        let pick = usize::from(
            data.get(seen % data.len().max(1))
                .copied()
                .unwrap_or_default(),
        );
        if announced.len() > 1 && pick % REMOVE_ONE_IN == 0 {
            let gone = announced.remove(pick % announced.len());
            let _ = mux.feed(MuxInput::TrackRemoved { track: gone }, Instant::ZERO);
        }
        if mux.feed(input, Instant::ZERO).is_err() {
            continue;
        }
        while let Some(output) = Stage::poll(&mut mux) {
            if let MuxOutput::Bytes(chunk) = output {
                assert_eq!(chunk.len() % 188, 0, "whole TS packets");
            }
        }
    }
    let _ = Stage::finish(&mut mux);
});
