//! Hostile Program Streams against `StreamingPsDemux`'s caller-supplied
//! bounds (#4334, #4335, #4336, #4337): each input below made one buffer grow
//! with the length of the input. The stream is generated PES by PES and fed as
//! it is made, so the only memory that can grow is the demuxer's;
//! `test_alloc::ThreadCapped` aborts the run if this thread's live bytes pass
//! [`BUDGET`], and the test then asserts the peak it measured.
#![cfg(feature = "std")]

use broadcast_core::damage::DamageKind;
use broadcast_core::stage::Instant;
use broadcast_core::stage::Stage;
use mpeg_ps::PsLimits;
use test_alloc::ThreadCapped;
use transmux::{DemuxEvent, PsDemuxLimits, StreamingPsDemux};

/// The live-byte budget for one thread: ten times the largest bound below.
const BUDGET: usize = 16 << 20;

#[global_allocator]
static ALLOC: ThreadCapped<BUDGET> = ThreadCapped::new();

/// Bytes of hostile elementary stream fed in each test: four times the budget.
const HOSTILE_BYTES: usize = 64 << 20;

/// PES payload per packet, under the 16-bit `PES_packet_length`.
const PES_PAYLOAD: usize = 60_000;

const PROBE: usize = 64 << 10;
const HELD_SAMPLES: usize = 256;
const HELD_BYTES: usize = 1 << 20;
const UNIT: usize = 1 << 20;
const FALLBACK_FRAME_DURATION: u32 = 3600;

fn limits() -> PsDemuxLimits {
    PsDemuxLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_probe_bytes(PROBE)
        .with_max_held_samples(HELD_SAMPLES)
        .with_max_held_bytes(HELD_BYTES)
        .with_max_total_held_bytes(512 << 20)
        .with_max_streams(256)
        .with_max_unit_bytes(UNIT)
        .with_fallback_frame_duration(FALLBACK_FRAME_DURATION)
        .with_scanner(
            PsLimits::for_profile(broadcast_core::Profile::Headend)
                .with_max_pes_bytes(mpeg_ps::MAX_PES_BYTES),
        )
}

/// A pack header, verbatim from a real ffmpeg Program Stream.
const PACK_HEADER: [u8; 14] = [
    0x00, 0x00, 0x01, 0xBA, 0x44, 0x00, 0x04, 0x00, 0x04, 0x01, 0x43, 0x37, 0x8B, 0xF8,
];

/// A 5-byte PTS-only `PTS` field (ISO/IEC 13818-1 §2.4.3.7).
fn pts_field(pts: u64) -> [u8; 5] {
    [
        0x21 | (((pts >> 29) & 0x0E) as u8),
        (pts >> 22) as u8,
        (((pts >> 14) & 0xFE) as u8) | 1,
        (pts >> 7) as u8,
        (((pts << 1) & 0xFE) as u8) | 1,
    ]
}

/// One pack carrying one PES of `stream_id` with a PTS.
fn pack(stream_id: u8, pts: u64, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 32);
    out.extend_from_slice(&PACK_HEADER);
    out.extend_from_slice(&[0x00, 0x00, 0x01, stream_id]);
    let len = u16::try_from(payload.len() + 8).expect("PES fits");
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(&[0x80, 0x80, 0x05]);
    out.extend_from_slice(&pts_field(pts));
    out.extend_from_slice(payload);
    out
}

/// A `private_stream_1` payload of substream `0x80` with `body` after the
/// 4-byte substream header.
fn private1(frames: u8, pointer: u16, body: &[u8]) -> Vec<u8> {
    let mut out = vec![0x80, frames];
    out.extend_from_slice(&pointer.to_be_bytes());
    out.extend_from_slice(body);
    out
}

/// A 352x240 MPEG-2 `sequence_header()`.
const SEQUENCE_HEADER: [u8; 12] = [
    0x00, 0x00, 0x01, 0xB3, 0x16, 0x00, 0xF0, 0x13, 0xFF, 0xFF, 0xE0, 0x18,
];

/// One MPEG-2 I picture of `len` bytes: a `picture_start_code` and filler
/// that never forms a start code.
fn mpeg2_picture(len: usize) -> Vec<u8> {
    let mut out = vec![0x00, 0x00, 0x01, 0x00, 0x00, 0x08];
    out.resize(len, 0x11);
    out
}

/// What a run saw.
#[derive(Default)]
struct Seen {
    tracks: usize,
    samples: usize,
    dropped_tracks: usize,
    limits_reached: usize,
}

impl Seen {
    fn drain(&mut self, demux: &mut StreamingPsDemux) {
        while let Some(event) = demux.poll() {
            match event {
                DemuxEvent::TrackAdded(_) => self.tracks += 1,
                DemuxEvent::Sample { .. } => self.samples += 1,
                DemuxEvent::Damage(damage) => match damage.kind() {
                    DamageKind::TrackDropped => self.dropped_tracks += 1,
                    DamageKind::LimitReached => self.limits_reached += 1,
                    _ => {}
                },
                _ => {}
            }
        }
    }
}

/// Feed every pack `next` yields, draining as it goes, and return what was
/// seen and the peak live bytes of this thread.
fn run(next: impl FnMut() -> Option<Vec<u8>>) -> (Seen, usize) {
    run_with(limits(), next)
}

/// [`run`] under the caller's `limits`.
fn run_with(limits: PsDemuxLimits, mut next: impl FnMut() -> Option<Vec<u8>>) -> (Seen, usize) {
    let mut demux = StreamingPsDemux::new(limits);
    let mut seen = Seen::default();
    ThreadCapped::<BUDGET>::reset_peak();
    let base = ThreadCapped::<BUDGET>::live();
    while let Some(bytes) = next() {
        demux.feed(&bytes, Instant::ZERO).expect("feed");
        drop(bytes);
        seen.drain(&mut demux);
    }
    demux.finish().expect("finish");
    seen.drain(&mut demux);
    let peak = ThreadCapped::<BUDGET>::peak().saturating_sub(base);
    (seen, peak)
}

/// #4334: H.264 slices with no SPS/PPS were all held; now the stream is
/// dropped at the held-bytes bound.
#[test]
fn h264_without_parameter_sets_is_dropped_at_the_hold_bound() {
    let mut unit = vec![0x00, 0x00, 0x01, 0x65, 0x88];
    unit.resize(1_000, 0x11);
    let mut payload = Vec::new();
    while payload.len() + unit.len() <= PES_PAYLOAD {
        payload.extend_from_slice(&unit);
    }
    let mut fed = 0usize;
    let mut pts = 0u64;
    let (seen, peak) = run(|| {
        (fed < HOSTILE_BYTES).then(|| {
            fed += payload.len();
            pts += 3_600;
            pack(0xE0, pts, &payload)
        })
    });
    assert_eq!(seen.tracks, 0, "no track without parameter sets");
    assert_eq!(seen.dropped_tracks, 1, "the stream is reported dropped");
    assert!(peak < 4 * HELD_BYTES, "peak {peak} bytes");
}

/// #4335: a head substream that never configures held every video sample
/// after it; now it is dropped and the video plays.
#[test]
fn a_head_stream_that_never_configures_does_not_hold_the_video() {
    let mut first = true;
    let mut fed = 0usize;
    let mut pts = 0u64;
    let (seen, peak) = run(|| {
        if first {
            first = false;
            return Some(pack(0xBD, 0, &private1(0, 0, &[0x11; 64])));
        }
        (fed < HOSTILE_BYTES).then(|| {
            let mut es = Vec::new();
            if fed == 0 {
                es.extend_from_slice(&SEQUENCE_HEADER);
            }
            es.extend_from_slice(&mpeg2_picture(PES_PAYLOAD - SEQUENCE_HEADER.len()));
            fed += es.len();
            pts += 3_600;
            pack(0xE0, pts, &es)
        })
    });
    assert_eq!(seen.tracks, 1, "the video track is announced");
    assert_eq!(seen.dropped_tracks, 1, "the silent head stream is dropped");
    assert!(
        seen.samples > HOSTILE_BYTES / PES_PAYLOAD / 2,
        "video samples flow: {}",
        seen.samples
    );
    assert!(peak < 4 * HELD_BYTES, "peak {peak} bytes");
}

/// #4336: an MPEG-2 sequence header followed by no `picture_start_code` grew
/// the picture buffer without bound and rescanned it on every push; now the
/// open unit is dropped at the unit bound and the stream resynchronises on the
/// next picture.
#[test]
fn mpeg2_without_a_picture_start_code_is_bounded_and_resynchronises() {
    let mut fed = 0usize;
    let mut pts = 0u64;
    let mut tail = 0usize;
    let (seen, peak) = run(|| {
        pts += 3_600;
        if fed < HOSTILE_BYTES {
            let mut es = Vec::new();
            if fed == 0 {
                es.extend_from_slice(&SEQUENCE_HEADER);
            }
            es.resize(PES_PAYLOAD, 0x11);
            fed += es.len();
            return Some(pack(0xE0, pts, &es));
        }
        (tail < 8).then(|| {
            tail += 1;
            pack(0xE0, pts, &mpeg2_picture(4_000))
        })
    });
    assert!(seen.limits_reached >= 1, "the dropped unit is reported");
    assert!(seen.samples >= 7, "pictures after the drop play");
    assert!(peak < 4 * UNIT, "peak {peak} bytes");
}

/// #4337: an AC-3 substream whose syncframe never completes grew its probe
/// buffer and stamps until a syncword arrived; now it is dropped at the probe
/// bound.
#[test]
fn an_ac3_substream_without_a_syncframe_is_dropped_at_the_probe_bound() {
    let mut step = 0usize;
    let mut fed = 0usize;
    let (seen, peak) = run(|| {
        step += 1;
        match step {
            1 => Some(pack(0xBD, 0, &private1(1, 1, &[0x0B, 0x77]))),
            2 => {
                let mut junk = pack(0xBD, 0, &private1(0, 0, &[]));
                junk.extend_from_slice(&[0xFF; 64]);
                Some(junk)
            }
            _ => (fed < HOSTILE_BYTES).then(|| {
                fed += PES_PAYLOAD;
                pack(0xBD, 0, &private1(0, 0, &[0xFF; PES_PAYLOAD]))
            }),
        }
    });
    assert_eq!(seen.tracks, 0);
    assert_eq!(seen.dropped_tracks, 1, "the substream is reported dropped");
    assert!(peak < 4 * PROBE + 4 * PES_PAYLOAD, "peak {peak} bytes");
}

/// #4349: H.264 elementary-stream junk before the first start code was held by
/// the demuxer's own scan buffer and again by the splitter; now only the
/// splitter holds it.
#[test]
fn junk_before_the_first_h264_start_code_is_held_once() {
    const JUNK: usize = 6 << 20;
    const WIDE_UNIT: usize = 8 << 20;
    let wide = PsDemuxLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_probe_bytes(PROBE)
        .with_max_held_samples(HELD_SAMPLES)
        .with_max_held_bytes(HELD_BYTES)
        .with_max_total_held_bytes(512 << 20)
        .with_max_streams(256)
        .with_max_unit_bytes(WIDE_UNIT)
        .with_fallback_frame_duration(FALLBACK_FRAME_DURATION)
        .with_scanner(
            PsLimits::for_profile(broadcast_core::Profile::Headend)
                .with_max_pes_bytes(mpeg_ps::MAX_PES_BYTES),
        );
    let mut fed = 0usize;
    let mut pts = 0u64;
    let (_, peak) = run_with(wide, || {
        (fed < JUNK).then(|| {
            fed += PES_PAYLOAD;
            pts += 3_600;
            pack(0xE0, pts, &[0xAA; PES_PAYLOAD])
        })
    });
    assert!(
        peak < JUNK + JUNK / 2,
        "peak {peak} bytes for {JUNK} bytes of junk"
    );
}

/// Sixteen streams that never configure each hold under their own bound; the
/// caller's aggregate bound is what keeps them together small.
#[test]
fn many_streams_are_bounded_together_by_the_aggregate_hold() {
    const STREAMS: u8 = 16;
    const TOTAL: usize = 512 << 10;
    let mut unit = vec![0x00, 0x00, 0x01, 0x65, 0x88];
    unit.resize(1_000, 0x11);
    let mut payload = Vec::new();
    while payload.len() + unit.len() <= PES_PAYLOAD {
        payload.extend_from_slice(&unit);
    }
    let bounded = PsDemuxLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_probe_bytes(PROBE)
        .with_max_held_samples(HELD_SAMPLES)
        .with_max_held_bytes(HELD_BYTES)
        .with_max_total_held_bytes(TOTAL)
        .with_max_streams(256)
        .with_max_unit_bytes(UNIT)
        .with_fallback_frame_duration(FALLBACK_FRAME_DURATION)
        .with_scanner(
            PsLimits::for_profile(broadcast_core::Profile::Headend)
                .with_max_pes_bytes(mpeg_ps::MAX_PES_BYTES),
        );
    let mut fed = 0usize;
    let mut pts = 0u64;
    let (seen, peak) = run_with(bounded, || {
        (fed < HOSTILE_BYTES).then(|| {
            let stream =
                0xE0 + u8::try_from((fed / payload.len()) % usize::from(STREAMS)).expect("id");
            fed += payload.len();
            pts += 3_600;
            pack(stream, pts, &payload)
        })
    });
    assert_eq!(seen.tracks, 0);
    assert!(
        seen.dropped_tracks >= 1,
        "a stream is dropped at the aggregate bound"
    );
    assert!(
        peak < 4 * TOTAL,
        "peak {peak} bytes against an aggregate bound of {TOTAL}"
    );
}

/// More distinct streams than the caller allows share one skipped stream.
#[test]
fn streams_past_the_stream_limit_are_dropped_and_reported() {
    let limited = PsDemuxLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_probe_bytes(PROBE)
        .with_max_held_samples(HELD_SAMPLES)
        .with_max_held_bytes(HELD_BYTES)
        .with_max_total_held_bytes(512 << 20)
        .with_max_streams(2)
        .with_max_unit_bytes(UNIT)
        .with_fallback_frame_duration(FALLBACK_FRAME_DURATION)
        .with_scanner(
            PsLimits::for_profile(broadcast_core::Profile::Headend)
                .with_max_pes_bytes(mpeg_ps::MAX_PES_BYTES),
        );
    let mut id = 0xE0u8;
    let (seen, _) = run_with(limited, || {
        (id < 0xE8).then(|| {
            id += 1;
            pack(id - 1, 3_600, &[0xAA; 100])
        })
    });
    assert!(seen.limits_reached >= 1, "the stream limit is reported");
}
