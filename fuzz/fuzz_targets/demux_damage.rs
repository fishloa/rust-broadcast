#![no_main]

use std::sync::OnceLock;

use libfuzzer_sys::fuzz_target;

#[global_allocator]
static ALLOC: test_alloc::ThreadCounting = test_alloc::ThreadCounting;

// Structured damage on a real committed seed (one per non-ISOBMFF container),
// rather than arbitrary bytes: most rounds land inside a mostly-valid stream,
// which is where a best-effort demuxer's resynchronisation and bounds live.
// The assertions are the reader rule's hard floor: no panic, no hang, and a
// bounded peak allocation for the whole run.
//
// The recorded damage script is `[offset: u32][kind: u8][length: u16]`
// followed by replacement bytes; a short script still applies its first
// fields (a truncation needs only the offset).

const TS: usize = 0;
const PS: usize = 1;
const FLV: usize = 2;
const MKV: usize = 3;

const ALLOC_LIMIT: usize = 128 * 1024 * 1024;
const MAX_LEN: usize = 1 << 20;

fn seeds() -> &'static [Vec<u8>; 4] {
    static SEEDS: OnceLock<[Vec<u8>; 4]> = OnceLock::new();
    SEEDS.get_or_init(|| {
        [
            test_fixtures::read("ts/h264-aac.ts"),
            test_fixtures::read("ps/h264-ac3.ps"),
            test_fixtures::read("flv/av.flv"),
            test_fixtures::read("mkv/h264-aac.mkv"),
        ]
    })
}

fn be(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .fold(0u64, |value, byte| (value << 8) | u64::from(*byte))
}

fn mutate(seed: &[u8], script: &[u8]) -> Vec<u8> {
    let mut out = seed.to_vec();
    if script.len() < 4 {
        return out;
    }
    let at = usize::try_from(be(&script[..4])).unwrap_or(usize::MAX) % (out.len() + 1);
    let kind = script.get(4).copied().unwrap_or(0) % 5;
    let len = script.get(5..7).map_or(16, |bytes| {
        (usize::try_from(be(bytes)).unwrap_or(16) % 4096).max(1)
    });
    match kind {
        0 => out.truncate(at),
        1 => {
            let end = at.saturating_add(len).min(out.len());
            out[at..end].fill(0);
        }
        2 => {
            let end = at.saturating_add(len).min(out.len());
            let bytes = script.get(4..).unwrap_or(&[0x5A]);
            for (index, slot) in out[at..end].iter_mut().enumerate() {
                *slot = bytes[index % bytes.len()];
            }
        }
        3 => {
            let end = at.saturating_add(len).min(out.len());
            out.drain(at..end);
        }
        _ => {
            let take = len.min(script.len().saturating_sub(7));
            let bytes = script.get(7..7 + take).unwrap_or(&[]);
            out.splice(at..at, bytes.iter().copied());
        }
    }
    out.truncate(out.len().min(MAX_LEN));
    out
}

fn drive_ts(bytes: &[u8]) {
    let mut demux = transmux::StreamingTsDemux::new(
        transmux::TsDemuxLimits::for_profile(broadcast_core::Profile::Headend)
            .with_max_pes_unit_bytes(core::num::NonZeroUsize::new(1 << 20).unwrap())
            .with_max_probe_backlog_bytes(256 << 10)
            .with_max_probe_backlog_total_bytes(1 << 20)
            .with_max_unattributed_bytes(256 << 10)
            .with_max_degraded_events(1 << 20)
            .with_max_programs(512)
            .with_max_es_pids(2048)
            .with_max_pes_total_bytes(64 << 20)
            .with_damaged_units(transmux::UnitLossPolicy::Drop),
    );
    let _ = demux.feed(bytes);
    while demux.poll_event().is_some() {}
    let _ = demux.finish();
    while demux.poll_event().is_some() {}
}

fn drive_ps(bytes: &[u8]) {
    use broadcast_core::stage::Instant;
    use broadcast_core::stage::Stage;
    let mut demux = transmux::StreamingPsDemux::new(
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
    for piece in bytes.chunks(4096) {
        let _ = demux.feed(piece, Instant::ZERO);
    }
    let _ = demux.finish();
    while demux.poll().is_some() {}
}

fn drive_flv(bytes: &[u8]) {
    let mut demux = transmux::StreamingFlvDemux::new(test_harness::flv_demux_limits());
    let _ = demux.feed(bytes);
    while demux.poll_event().is_some() {}
    let _ = demux.finish();
    while demux.poll_event().is_some() {}
}

fn drive_mkv(bytes: &[u8]) {
    use broadcast_core::stage::Instant;
    use broadcast_core::stage::Stage;
    use transmux::matroska_demux::{MatroskaDemux, MatroskaDemuxConfig, MatroskaInput};
    let total = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    let mut demux = MatroskaDemux::seekable(
        MatroskaDemuxConfig::for_profile(broadcast_core::Profile::Server)
            .with_limits(
                broadcast_matroska::Limits::for_profile(broadcast_core::Profile::Headend)
                    .with_max_depth(32)
                    .with_max_element_bytes(1 << 24)
                    .with_max_children(1 << 16)
                    .with_max_master_bytes(1 << 20)
                    .with_max_tracks(256)
                    .with_max_lace_frames(256)
                    .with_max_cues(1 << 16)
                    .with_max_clusters(1 << 16)
                    .with_max_block_header_bytes(1 << 16)
                    .with_max_read_bytes(1 << 20)
                    .with_max_resync_bytes(1 << 20),
            )
            .with_max_held_bytes(16 << 20)
            .with_max_unspaced_hold_bytes(16 << 20)
            .with_total_len(Some(total)),
    );
    for _ in 0..64 {
        let demand = demux.demand();
        let broadcast_core::stage::Demand::At { offset, len } = demand else {
            break;
        };
        let start = usize::try_from(offset).unwrap_or(usize::MAX);
        let end = start.saturating_add(len).min(bytes.len());
        let slice = bytes.get(start..end).unwrap_or(&[]).to_vec();
        if demux
            .feed(
                MatroskaInput::At {
                    offset,
                    bytes: slice.into(),
                },
                Instant::ZERO,
            )
            .is_err()
        {
            break;
        }
        while demux.poll().is_some() {}
    }
    let _ = demux.finish();
    while demux.poll().is_some() {}
}

fuzz_target!(|data: (u8, &[u8])| {
    let (selector, script) = data;
    let which = usize::from(selector) % 4;
    let seed = &seeds()[which];
    let bytes = mutate(seed, script);
    let (_, snapshot) = test_alloc::ThreadCounting::measure(|| match which {
        TS => drive_ts(&bytes),
        PS => drive_ps(&bytes),
        FLV => drive_flv(&bytes),
        MKV => drive_mkv(&bytes),
        _ => {}
    });
    assert!(
        snapshot.bytes <= ALLOC_LIMIT,
        "format {which}: allocated {} bytes, over {ALLOC_LIMIT}",
        snapshot.bytes
    );
});
