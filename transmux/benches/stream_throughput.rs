//! End-to-end throughput and allocation baseline for the streaming stages.
//!
//! Timing runs with allocation counting disarmed; one separate counted pass
//! supplies the allocation columns. Every row is a two-length pair from the
//! same content where the container permits it.

use std::hint::black_box;
use std::io::Write as _;
use std::path::PathBuf;
use std::time::{Duration, Instant as WallClock};

use broadcast_core::cenc::CencScheme;
use broadcast_core::stage::{Demand, Instant, Stage};
use core::num::NonZeroUsize;
use isobmff::reader::{Reader, ReaderConfig, Step};
use isobmff::writer::{Interleave, Layout, MovieHeader, Sink};
use test_alloc::ProcessProfile;
use test_harness::big_media::{BigFmp4Options, write_big_fmp4};
use test_harness::collect::{Collected, drive, isobmff_limits, media_from_ts};
use transmux::cenc_decrypt::{CencDecryptStage, KeyMap};
use transmux::cenc_encrypt::{CencEncryptStage, EncryptConfig, IvGen, SubsamplePolicy};
use transmux::matroska_demux::{MatroskaDemux, MatroskaDemuxConfig, MatroskaInput};
use transmux::mp4_demux::{Mp4Demux, Mp4DemuxConfig, Mp4Input};
use transmux::mux_stage::{
    InterleaveLimits, InterleaveOrder, InterleaveStage, MuxInput, MuxOutput,
};
use transmux::pipeline::Sample;
use transmux::{
    CmafMuxStage, FlvMuxStage, FragmentCut, LlHlsSegmenter, LlHlsStageOutput, MkvMuxStage,
    ProgressiveMuxStage, StreamingFlvDemux, StreamingPsDemux, StreamingTsDemux,
    StreamingTsHlsSegmenter, TsDemuxLimits, TsMuxStage,
};

#[global_allocator]
static ALLOC: ProcessProfile = ProcessProfile::new();

const CHUNK: usize = 64 * 1024;
const TS_PACKET_LEN: usize = 188;
const CMAF_TARGET: Duration = Duration::from_secs(2);
const MP4_READ_WINDOW: usize = 1024 * 1024;
const DEFAULT_RUNS: usize = 3;
const DEFAULT_MIN_SECS: f64 = 1.0;
const SHORT_BYTES: usize = 4 * 1024 * 1024;
const LONG_BYTES: usize = 32 * 1024 * 1024;
const GENERATED_SHORT_BYTES: u64 = 8 * 1024 * 1024;
const GENERATED_LONG_BYTES: u64 = 32 * 1024 * 1024;
const GENERATED_SAMPLE_BYTES: u32 = 64 * 1024;
const KEY: [u8; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
const KID: [u8; 16] = [
    16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31,
];
const PROG_SHORT_FIXTURE: &str = "video/dolby-vision/sollevante-dv-p8.1-1080p24-10s.mp4";
const PROG_LONG_FIXTURE: &str = "video/dolby-vision/iphone18promax-dv-p8.4-2160p30-7s.mp4";
const MKV_SHORT_FIXTURE: &str = "video/stream-throughput/throughput-short.webm";
const MKV_LONG_FIXTURE: &str = "video/stream-throughput/throughput-long.webm";
const FLV_FIXTURE: &str = "rtmp/enhanced/mptestsrc.flv";
const PS_FIXTURE: &str = "ps/sarswitch-h264.ps";
const AV_SHORT_FIXTURE: &str = "ts/h264-aac.ts";
const AV_LONG_FIXTURE: &str = "ts/h264-aac-40s.ts";
const TARGET_DURATION: Duration = Duration::from_secs(2);
const PART_DURATION: Duration = Duration::from_millis(500);
const HLS_WINDOW: usize = 8;
const GROUP_MS: u32 = 500;
const INTERLEAVE_SAMPLE_CAP: usize = 4096;
const INTERLEAVE_BYTE_CAP: usize = 512 * 1024 * 1024;
const CBCS_PATTERN: (u8, u8) = (1, 9);
const HLS_TIMINGS: transmux::ts_hls::TsHlsTimings =
    transmux::ts_hls::TsHlsTimings::for_profile(broadcast_core::Profile::Headend);

const CELLS: &[&str] = &[
    "read_ts",
    "read_mp4_progressive",
    "read_mp4_progressive_window",
    "read_mp4_fragmented",
    "read_matroska",
    "read_flv",
    "read_ps",
    "read_isobmff",
    "read_matroska_reader",
    "write_cmaf",
    "write_progressive",
    "write_ts",
    "write_mkv",
    "write_flv",
    "write_ts_hls",
    "write_ll_hls",
    "encrypt_cenc",
    "encrypt_cbcs",
    "decrypt_cenc",
    "decrypt_cbcs",
];

struct Args {
    only: Option<String>,
    runs: usize,
    min_secs: f64,
    out: Option<PathBuf>,
}

fn usage() -> ! {
    eprintln!(
        "usage: stream_throughput [--only <cell>] [--runs N] [--min-secs S] [--out <path.tsv>]"
    );
    eprintln!("  --only <cell>      run only one cell, <cell> from the list below");
    eprintln!("  --runs N           repeat the timed window N times, default {DEFAULT_RUNS}");
    eprintln!("  --min-secs S       measured seconds per run, default {DEFAULT_MIN_SECS}");
    eprintln!("  --out <path.tsv>   write the rows as TSV to <path.tsv>");
    eprintln!("cells: {}", CELLS.join(", "));
    std::process::exit(2);
}

fn parse_args() -> Args {
    let mut only = None;
    let mut runs = DEFAULT_RUNS;
    let mut min_secs = DEFAULT_MIN_SECS;
    let mut out = None;
    let mut it = std::env::args().skip(1);
    while let Some(flag) = it.next() {
        match flag.as_str() {
            "--only" => only = Some(it.next().unwrap_or_else(|| usage())),
            "--runs" => {
                runs = it
                    .next()
                    .unwrap_or_else(|| usage())
                    .parse()
                    .unwrap_or_else(|_| usage())
            }
            "--min-secs" => {
                min_secs = it
                    .next()
                    .unwrap_or_else(|| usage())
                    .parse()
                    .unwrap_or_else(|_| usage());
            }
            "--out" => out = Some(PathBuf::from(it.next().unwrap_or_else(|| usage()))),
            "--bench" | "--test" | "--nocapture" => {}
            _ => usage(),
        }
    }
    if let Some(cell) = &only {
        assert!(CELLS.contains(&cell.as_str()), "unknown cell {cell}");
    }
    assert!(runs > 0, "--runs must be positive");
    assert!(min_secs > 0.0, "--min-secs must be positive");
    Args {
        only,
        runs,
        min_secs,
        out,
    }
}

#[derive(Clone, Copy, Default)]
struct Work {
    samples: usize,
    output_bytes: usize,
    damage: usize,
}

fn fold_event(work: &mut Work, event: transmux::DemuxEvent) {
    match event {
        transmux::DemuxEvent::Sample { sample, .. } => {
            work.samples += 1;
            work.output_bytes += sample.data.len();
        }
        transmux::DemuxEvent::InputDegraded { .. } | transmux::DemuxEvent::DamagedSpan { .. } => {
            work.damage += 1
        }
        _ => {}
    }
}

struct RunResult {
    elapsed: f64,
    profile: test_alloc::ProfileSample,
    work: Work,
    timed_samples: usize,
    timed_damage: usize,
    iterations: usize,
}

struct Row {
    cell: &'static str,
    length: &'static str,
    fixture: String,
    input_bytes: usize,
    samples: usize,
    median_secs: f64,
    mb_per_s: Option<f64>,
    samples_per_s: f64,
    allocs_per_sample: f64,
    alloc_bytes_per_input_byte: f64,
    peak_live_bytes: usize,
    output_bytes: usize,
    damage_events: usize,
}

fn header() -> &'static str {
    "| cell | length | fixture | input_bytes | samples | median_secs | MB_per_s | samples_per_s | allocs_per_sample | alloc_bytes_per_input_byte | peak_live_bytes | output_bytes | damage_events |\n|---|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|"
}

fn rate(value: Option<f64>) -> String {
    value.map_or_else(|| "-".to_owned(), |v| format!("{v:.2}"))
}

fn markdown(row: &Row) -> String {
    format!(
        "| {} | {} | {} | {} | {} | {:.6} | {} | {:.0} | {:.2} | {:.2} | {} | {} | {} |",
        row.cell,
        row.length,
        row.fixture,
        row.input_bytes,
        row.samples,
        row.median_secs,
        rate(row.mb_per_s),
        row.samples_per_s,
        row.allocs_per_sample,
        row.alloc_bytes_per_input_byte,
        row.peak_live_bytes,
        row.output_bytes,
        row.damage_events,
    )
}

fn tsv(row: &Row) -> String {
    format!(
        "{}\t{}\t{}\t{}\t{}\t{:.6}\t{}\t{:.0}\t{:.2}\t{:.2}\t{}\t{}\t{}",
        row.cell,
        row.length,
        row.fixture,
        row.input_bytes,
        row.samples,
        row.median_secs,
        rate(row.mb_per_s),
        row.samples_per_s,
        row.allocs_per_sample,
        row.alloc_bytes_per_input_byte,
        row.peak_live_bytes,
        row.output_bytes,
        row.damage_events,
    )
}

fn measure(
    cell: &'static str,
    runs: usize,
    min_secs: f64,
    work: impl Fn() -> Work,
) -> Vec<RunResult> {
    let mut results = Vec::with_capacity(runs);
    for _ in 0..runs {
        let mut elapsed = Duration::ZERO;
        let mut iterations = 0usize;
        let mut timed_samples = 0usize;
        let mut timed_damage = 0usize;
        while elapsed.as_secs_f64() < min_secs || iterations == 0 {
            ALLOC.set_armed(false);
            let start = WallClock::now();
            let outcome = black_box(work());
            let took = start.elapsed();
            ALLOC.set_armed(true);
            timed_samples = timed_samples.saturating_add(outcome.samples);
            timed_damage = timed_damage.saturating_add(outcome.damage);
            black_box(outcome);
            elapsed = elapsed.saturating_add(took);
            iterations = iterations.saturating_add(1);
        }
        ALLOC.set_armed(true);
        let (profile, counted) = ALLOC.measure(|| black_box(work()));
        results.push(RunResult {
            elapsed: elapsed.as_secs_f64(),
            profile,
            work: counted,
            timed_samples,
            timed_damage,
            iterations,
        });
        eprintln!(
            "{cell}: timed {iterations} passes in {:.3}s",
            elapsed.as_secs_f64()
        );
    }
    results
}

fn row(
    cell: &'static str,
    length: &'static str,
    fixture: &str,
    bytes: usize,
    report_mb: bool,
    results: Vec<RunResult>,
) -> Row {
    let mut sorted = results;
    sorted.sort_by(|left, right| left.elapsed.total_cmp(&right.elapsed));
    let chosen = &sorted[sorted.len() / 2];
    let iterations = chosen.iterations.max(1);
    let total_input = bytes.saturating_mul(iterations).max(1);
    let counted_samples = chosen.work.samples.max(1);
    Row {
        cell,
        length,
        fixture: fixture.to_owned(),
        input_bytes: bytes,
        samples: chosen.work.samples,
        median_secs: chosen.elapsed,
        mb_per_s: report_mb.then(|| total_input as f64 / chosen.elapsed / 1_000_000.0),
        samples_per_s: chosen.timed_samples as f64 / chosen.elapsed,
        allocs_per_sample: chosen.profile.allocs as f64 / counted_samples as f64,
        alloc_bytes_per_input_byte: chosen.profile.bytes as f64 / bytes.max(1) as f64,
        peak_live_bytes: chosen.profile.peak,
        output_bytes: chosen.work.output_bytes,
        damage_events: chosen.timed_damage / chosen.iterations.max(1),
    }
}

fn verify(cell: &str, expected: usize, results: &[RunResult]) {
    assert!(expected > 0, "{cell}: no samples");
    for result in results {
        assert_eq!(
            result.work.samples, expected,
            "{cell}: sample count drifted"
        );
        assert_eq!(result.work.damage, 0, "{cell}: damage in counted pass");
        assert_eq!(result.timed_damage, 0, "{cell}: damage in timed passes");
    }
}

fn load(rel: &str) -> Option<Vec<u8>> {
    test_fixtures::require_bytes(rel, "stream_throughput")
}

fn repeat_to(bytes: Vec<u8>, target: usize) -> Vec<u8> {
    if bytes.len() >= target {
        return bytes[..target].to_vec();
    }
    let mut out = Vec::with_capacity(target);
    while out.len() < target {
        out.extend_from_slice(&bytes);
    }
    out.truncate(target);
    out
}

fn repeat_ts(bytes: &[u8], target: usize) -> Vec<u8> {
    let aligned = target / TS_PACKET_LEN * TS_PACKET_LEN;
    if bytes.len() >= aligned {
        return bytes[..aligned].to_vec();
    }
    let mut out = Vec::with_capacity(aligned);
    let mut offset = [0u8; 8192];
    while out.len() < aligned {
        let mut advance = [0u8; 8192];
        for packet in bytes.chunks_exact(TS_PACKET_LEN) {
            let pid = usize::from(packet[1] & 0x1f) << 8 | usize::from(packet[2]);
            let mut copy = [0u8; TS_PACKET_LEN];
            copy.copy_from_slice(packet);
            if (packet[3] >> 4) & 0x3 & 0x1 != 0 {
                copy[3] = (packet[3] & 0xf0) | ((packet[3] & 0x0f) + offset[pid]) & 0x0f;
                advance[pid] = advance[pid].wrapping_add(1);
            }
            out.extend_from_slice(&copy);
            if out.len() >= aligned {
                break;
            }
        }
        for pid in 0..offset.len() {
            offset[pid] = offset[pid].wrapping_add(advance[pid]);
        }
    }
    out
}

fn repeat_flv(bytes: &[u8], target: usize) -> Vec<u8> {
    if bytes.len() >= target {
        return bytes[..target].to_vec();
    }
    let mut out = bytes[..13].to_vec();
    let mut base = 0u32;
    while out.len() < target {
        let mut pos = 13usize;
        let mut last_ts = base;
        while pos + 11 <= bytes.len() {
            let data_size = (u32::from(bytes[pos + 1]) << 16)
                | (u32::from(bytes[pos + 2]) << 8)
                | u32::from(bytes[pos + 3]);
            let data_size = usize::try_from(data_size).expect("tag size fits");
            let end = pos + 11 + data_size + 4;
            if end > bytes.len() || out.len() + (end - 9) > target {
                break;
            }
            let stamp = (u32::from(bytes[pos + 7]) << 24)
                | (u32::from(bytes[pos + 6]) << 16)
                | (u32::from(bytes[pos + 5]) << 8)
                | u32::from(bytes[pos + 4]);
            let shifted = stamp.saturating_add(base);
            out.extend_from_slice(&bytes[pos..pos + 4]);
            out.push((shifted & 0xff) as u8);
            out.push(((shifted >> 8) & 0xff) as u8);
            out.push(((shifted >> 16) & 0xff) as u8);
            out.push(((shifted >> 24) & 0xff) as u8);
            out.extend_from_slice(&bytes[pos + 8..end]);
            last_ts = last_ts.max(shifted);
            pos = end;
        }
        if pos == 13 {
            break;
        }
        base = last_ts.saturating_add(1);
    }
    out
}

fn read_ts(bytes: &[u8]) -> Work {
    let mut demux = StreamingTsDemux::new(
        TsDemuxLimits::for_profile(broadcast_core::Profile::Headend)
            .with_max_pes_unit_bytes(std::num::NonZeroUsize::MAX),
    );
    let mut work = Work::default();
    for chunk in bytes.chunks(CHUNK) {
        demux.feed(chunk).expect("ts feed");
        while let Some(event) = demux.poll_event() {
            fold_event(&mut work, event);
        }
    }
    demux.finish().expect("ts finish");
    while let Some(event) = demux.poll_event() {
        fold_event(&mut work, event);
    }
    work
}

fn read_mp4(bytes: &[u8], read_window: Option<NonZeroUsize>) -> Work {
    let total_len = u64::try_from(bytes.len()).expect("length fits");
    let config = Mp4DemuxConfig::new(isobmff_limits())
        .with_total_len(Some(total_len))
        .with_read_window(read_window);
    let mut demux = Mp4Demux::sequential(config);
    let mut offset = 0usize;
    let mut work = Work::default();
    while offset < bytes.len() {
        let want = match demux.demand() {
            Demand::Saturated => break,
            Demand::Next { hint } => hint.max(1),
            Demand::At { len, .. } => len.max(1),
            _ => 1,
        };
        let take = want.min(CHUNK).min(bytes.len() - offset);
        demux
            .feed(Mp4Input::Next(&bytes[offset..offset + take]), Instant::ZERO)
            .expect("mp4 feed");
        offset += take;
        while let Some(event) = demux.poll() {
            fold_event(&mut work, event);
        }
    }
    demux.finish().expect("mp4 finish");
    while let Some(event) = demux.poll() {
        fold_event(&mut work, event);
    }
    work
}

fn read_matroska(bytes: &[u8]) -> Work {
    let config = MatroskaDemuxConfig::for_profile(broadcast_core::Profile::Headend)
        .with_limits(test_harness::collect::matroska_limits())
        .with_max_held_bytes(64 << 20)
        .with_max_unspaced_hold_bytes(64 << 20);
    let mut demux = MatroskaDemux::sequential(config);
    let mut work = Work::default();
    for chunk in bytes.chunks(CHUNK) {
        demux
            .feed(MatroskaInput::Next(chunk), Instant::ZERO)
            .expect("mkv feed");
        while let Some(event) = demux.poll() {
            fold_event(&mut work, event);
        }
    }
    demux
        .feed(MatroskaInput::Eof, Instant::ZERO)
        .expect("mkv eof");
    demux.finish().expect("mkv finish");
    while let Some(event) = demux.poll() {
        fold_event(&mut work, event);
    }
    work
}

fn read_flv(bytes: &[u8]) -> Work {
    let mut demux = StreamingFlvDemux::new(test_harness::collect::flv_demux_limits());
    let mut work = Work::default();
    for chunk in bytes.chunks(CHUNK) {
        demux.feed(chunk).expect("flv feed");
        while let Some(event) = demux.poll_event() {
            fold_event(&mut work, event);
        }
    }
    demux.finish().expect("flv finish");
    while let Some(event) = demux.poll_event() {
        fold_event(&mut work, event);
    }
    work
}

fn read_ps(bytes: &[u8]) -> Work {
    let mut demux = StreamingPsDemux::new(test_harness::collect::ps_limits());
    let mut work = Work::default();
    for chunk in bytes.chunks(CHUNK) {
        demux.feed(chunk, Instant::ZERO).expect("ps feed");
        while let Some(event) = demux.poll() {
            fold_event(&mut work, event);
        }
    }
    demux.finish().expect("ps finish");
    while let Some(event) = demux.poll() {
        fold_event(&mut work, event);
    }
    work
}

fn read_isobmff(bytes: &[u8]) -> Work {
    let config = ReaderConfig::new(isobmff_limits()).with_total_len(Some(bytes.len() as u64));
    let mut reader = Reader::new(config);
    let mut samples = 0usize;
    loop {
        match reader.step().expect("isobmff step") {
            Step::Need(range) => {
                let start = usize::try_from(range.offset()).unwrap_or(usize::MAX);
                let end =
                    usize::try_from(range.end().unwrap_or(range.offset())).unwrap_or(usize::MAX);
                reader
                    .supply(range.offset(), bytes.get(start..end).unwrap_or(&[]))
                    .expect("isobmff supply");
            }
            Step::Sample(_) => samples += 1,
            Step::Done => break,
            _ => {}
        }
    }
    Work {
        samples,
        output_bytes: 0,
        damage: 0,
    }
}

fn read_matroska_reader(bytes: &[u8]) -> Work {
    use broadcast_matroska::reader::{Mode, Source, Step as MkvStep};
    let mut reader = broadcast_matroska::reader::Reader::new(
        Source::ForwardOnly,
        Mode::Permissive,
        test_harness::collect::matroska_limits(),
    );
    let mut samples = 0usize;
    loop {
        match reader.step().expect("matroska step") {
            MkvStep::Need(range) => {
                let start = usize::try_from(range.offset()).unwrap_or(usize::MAX);
                let end =
                    usize::try_from(range.end().unwrap_or(range.offset())).unwrap_or(usize::MAX);
                reader
                    .supply(range.offset(), bytes.get(start..end).unwrap_or(&[]))
                    .expect("matroska supply");
            }
            MkvStep::Block(_) => samples += 1,
            MkvStep::Done => break,
            _ => {}
        }
    }
    Work {
        samples,
        output_bytes: 0,
        damage: 0,
    }
}

fn ordered_samples(media: &Collected) -> Vec<(broadcast_core::ids::TrackId, Sample)> {
    let cap = InterleaveLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_held_samples(NonZeroUsize::new(INTERLEAVE_SAMPLE_CAP).expect("nonzero"))
        .with_max_held_bytes(NonZeroUsize::new(INTERLEAVE_BYTE_CAP).expect("nonzero"));
    let mut stage = InterleaveStage::new(cap, InterleaveOrder::Arrival);
    for track in &media.tracks {
        stage
            .feed(MuxInput::Track(Box::new(track.spec.clone())), Instant::ZERO)
            .expect("track");
    }
    for track in &media.tracks {
        for sample in &track.samples {
            stage
                .feed(
                    MuxInput::Sample {
                        track: track.spec.track_id,
                        sample: sample.clone(),
                    },
                    Instant::ZERO,
                )
                .expect("interleave sample");
        }
    }
    stage.finish().expect("interleave finish");
    let mut ordered = Vec::new();
    while let Some(item) = stage.poll() {
        if let MuxInput::Sample { track, sample } = item {
            ordered.push((track, sample));
        }
    }
    ordered
}

fn drive_count<S>(
    stage: &mut S,
    media: &Collected,
    ordered: &[(broadcast_core::ids::TrackId, Sample)],
) -> Work
where
    S: for<'a> Stage<In<'a> = MuxInput, Out = MuxOutput>,
    S::Error: std::fmt::Debug,
{
    for track in &media.tracks {
        stage
            .feed(MuxInput::Track(Box::new(track.spec.clone())), Instant::ZERO)
            .expect("track");
        while stage.poll().is_some() {}
    }
    let mut samples = 0usize;
    let mut output_bytes = 0usize;
    for (track, sample) in ordered {
        stage
            .feed(
                MuxInput::Sample {
                    track: *track,
                    sample: sample.clone(),
                },
                Instant::ZERO,
            )
            .expect("mux sample");
        samples += 1;
        while let Some(item) = stage.poll() {
            output_bytes += output_len(&item);
        }
    }
    stage.finish().expect("mux finish");
    while let Some(item) = stage.poll() {
        output_bytes += output_len(&item);
    }
    Work {
        samples,
        output_bytes,
        damage: 0,
    }
}

fn output_len(item: &MuxOutput) -> usize {
    match item {
        MuxOutput::Bytes(bytes) | MuxOutput::Init(bytes) => bytes.len(),
        MuxOutput::Segment(segment) => segment.bytes.len(),
        MuxOutput::BytesAt { bytes, .. } => bytes.len(),
        MuxOutput::Text(_) | MuxOutput::Discontinuity { .. } => 0,
        _ => 0,
    }
}

fn assemble(outputs: &[MuxOutput]) -> Vec<u8> {
    let mut len = 0usize;
    for item in outputs {
        match item {
            MuxOutput::Bytes(bytes) | MuxOutput::Init(bytes) => len += bytes.len(),
            MuxOutput::Segment(segment) => len += segment.bytes.len(),
            MuxOutput::BytesAt { offset, bytes } => {
                len = len.max(usize::try_from(*offset).unwrap_or(0) + bytes.len());
            }
            _ => {}
        }
    }
    let mut out = vec![0; len];
    let mut cursor = 0usize;
    for item in outputs {
        match item {
            MuxOutput::Bytes(bytes) | MuxOutput::Init(bytes) => {
                out[cursor..cursor + bytes.len()].copy_from_slice(bytes);
                cursor += bytes.len();
            }
            MuxOutput::Segment(segment) => {
                out[cursor..cursor + segment.bytes.len()].copy_from_slice(&segment.bytes);
                cursor += segment.bytes.len();
            }
            MuxOutput::BytesAt { offset, bytes } => {
                let start = usize::try_from(*offset).unwrap_or(0);
                out[start..start + bytes.len()].copy_from_slice(bytes);
            }
            _ => {}
        }
    }
    out
}

fn package<S>(mut stage: S, media: &Collected) -> Vec<u8>
where
    S: for<'a> Stage<In<'a> = MuxInput, Out = MuxOutput>,
    S::Error: std::fmt::Debug,
{
    assemble(&drive(&mut stage, media, Instant::ZERO).expect("package"))
}

fn anchor_track(media: &Collected) -> broadcast_core::ids::TrackId {
    media
        .tracks
        .iter()
        .find(|track| track.spec.config.is_video())
        .map(|track| track.spec.track_id)
        .expect("video anchor track")
}

fn cmaf_cut(media: &Collected) -> FragmentCut {
    FragmentCut::AnchorKeyframe {
        track: anchor_track(media),
        target: CMAF_TARGET,
    }
}

fn package_cmaf(media: &Collected) -> Vec<u8> {
    package(
        CmafMuxStage::new(media.movie_timescale, cmaf_cut(media), 1, isobmff_limits()),
        media,
    )
}

fn package_progressive(media: &Collected) -> Vec<u8> {
    let plan = test_harness::collect::plan_from_media(media).expect("plan");
    let layout = Layout::new(
        true,
        Interleave::ByDuration { millis: GROUP_MS },
        Sink::Seekable,
    );
    let movie = MovieHeader::new(media.movie_timescale);
    package(
        ProgressiveMuxStage::new(plan, layout, movie, isobmff_limits()),
        media,
    )
}

fn package_ts(media: &Collected) -> Vec<u8> {
    package(
        TsMuxStage::new(
            Some(transmux::DEFAULT_PSI_INTERVAL),
            u64::MAX,
            test_harness::limits::ts_max_pcr_fill(),
        ),
        media,
    )
}

fn package_mkv(media: &Collected) -> Vec<u8> {
    package(MkvMuxStage::new(Duration::from_secs(1)), media)
}

fn package_flv(media: &Collected) -> Vec<u8> {
    package(FlvMuxStage::new(), media)
}

fn drive_ts_hls_count(
    stage: &mut StreamingTsHlsSegmenter,
    media: &Collected,
    ordered: &[(broadcast_core::ids::TrackId, Sample)],
) -> Work {
    let mut samples = 0usize;
    let mut output_bytes = 0usize;
    for (track, sample) in ordered {
        stage
            .feed(
                MuxInput::Sample {
                    track: *track,
                    sample: sample.clone(),
                },
                Instant::ZERO,
            )
            .expect("ts-hls sample");
        samples += 1;
        while let Some(item) = stage.poll() {
            output_bytes += output_len(&item);
        }
    }
    stage
        .feed(MuxInput::Flush, Instant::ZERO)
        .expect("ts-hls flush");
    stage.finish().expect("ts-hls finish");
    while let Some(item) = stage.poll() {
        output_bytes += output_len(&item);
    }
    let _ = media;
    Work {
        samples,
        output_bytes,
        damage: 0,
    }
}

fn write_ts_hls_count(
    media: &Collected,
    ordered: &[(broadcast_core::ids::TrackId, Sample)],
) -> Work {
    let specs = media.tracks.iter().map(|t| t.spec.clone()).collect();
    let mut stage = StreamingTsHlsSegmenter::new(
        specs,
        TARGET_DURATION,
        HLS_WINDOW,
        test_harness::pending_limits(),
        HLS_TIMINGS,
    )
    .expect("ts-hls stage");
    drive_ts_hls_count(&mut stage, media, ordered)
}

fn drive_ll_hls_count(
    stage: &mut LlHlsSegmenter,
    ordered: &[(broadcast_core::ids::TrackId, Sample)],
) -> Work {
    let mut output_bytes = stage.init_segment().expect("ll-hls init").len();
    let mut samples = 0usize;
    for (track, sample) in ordered {
        stage
            .feed(
                MuxInput::Sample {
                    track: *track,
                    sample: sample.clone(),
                },
                Instant::ZERO,
            )
            .expect("ll-hls sample");
        samples += 1;
        while let Some(item) = stage.poll() {
            match item {
                LlHlsStageOutput::Part(part) => output_bytes += part.bytes.len(),
                LlHlsStageOutput::Segment(segment) => output_bytes += segment.bytes.len(),
                _ => {}
            }
        }
    }
    stage
        .feed(MuxInput::Flush, Instant::ZERO)
        .expect("ll-hls flush");
    stage.finish().expect("ll-hls finish");
    while let Some(item) = stage.poll() {
        match item {
            LlHlsStageOutput::Part(part) => output_bytes += part.bytes.len(),
            LlHlsStageOutput::Segment(segment) => output_bytes += segment.bytes.len(),
            _ => {}
        }
    }
    Work {
        samples,
        output_bytes,
        damage: 0,
    }
}

fn write_ll_hls_count(
    media: &Collected,
    ordered: &[(broadcast_core::ids::TrackId, Sample)],
) -> Work {
    let specs = media.tracks.iter().map(|t| t.spec.clone()).collect();
    let mut stage = LlHlsSegmenter::with_part_target(
        specs,
        media.movie_timescale,
        TARGET_DURATION,
        PART_DURATION,
        test_harness::pending_limits(),
    )
    .expect("ll-hls stage");
    drive_ll_hls_count(&mut stage, ordered)
}

fn package_ts_hls(media: &Collected) -> Vec<u8> {
    let specs = media.tracks.iter().map(|t| t.spec.clone()).collect();
    let mut stage = StreamingTsHlsSegmenter::new(
        specs,
        TARGET_DURATION,
        HLS_WINDOW,
        test_harness::pending_limits(),
        HLS_TIMINGS,
    )
    .expect("ts-hls stage");
    let mut bytes = Vec::new();
    for track in &media.tracks {
        for sample in &track.samples {
            stage
                .feed(
                    MuxInput::Sample {
                        track: track.spec.track_id,
                        sample: sample.clone(),
                    },
                    Instant::ZERO,
                )
                .expect("sample");
            while let Some(item) = stage.poll() {
                if let MuxOutput::Segment(segment) = item {
                    bytes.extend_from_slice(&segment.bytes);
                }
            }
        }
    }
    stage.feed(MuxInput::Flush, Instant::ZERO).expect("flush");
    stage.finish().expect("finish");
    while let Some(item) = stage.poll() {
        if let MuxOutput::Segment(segment) = item {
            bytes.extend_from_slice(&segment.bytes);
        }
    }
    bytes
}

fn package_ll_hls(media: &Collected) -> Vec<u8> {
    let specs = media.tracks.iter().map(|t| t.spec.clone()).collect();
    let mut stage = LlHlsSegmenter::with_part_target(
        specs,
        media.movie_timescale,
        TARGET_DURATION,
        PART_DURATION,
        test_harness::pending_limits(),
    )
    .expect("ll-hls stage");
    let mut bytes = stage.init_segment().expect("init");
    for track in &media.tracks {
        for sample in &track.samples {
            stage
                .feed(
                    MuxInput::Sample {
                        track: track.spec.track_id,
                        sample: sample.clone(),
                    },
                    Instant::ZERO,
                )
                .expect("sample");
            while let Some(item) = stage.poll() {
                match item {
                    LlHlsStageOutput::Segment(segment) => bytes.extend_from_slice(&segment.bytes),
                    LlHlsStageOutput::Part(part) if bytes.is_empty() => {
                        bytes.extend_from_slice(&part.bytes)
                    }
                    _ => {}
                }
            }
        }
    }
    stage.feed(MuxInput::Flush, Instant::ZERO).expect("flush");
    stage.finish().expect("finish");
    while let Some(item) = stage.poll() {
        match item {
            LlHlsStageOutput::Segment(segment) => bytes.extend_from_slice(&segment.bytes),
            LlHlsStageOutput::Part(part) if bytes.is_empty() => {
                bytes.extend_from_slice(&part.bytes)
            }
            _ => {}
        }
    }
    bytes
}

fn transform_count<S>(
    mut stage: S,
    media: &Collected,
    ordered: &[(broadcast_core::ids::TrackId, Sample)],
) -> Work
where
    S: for<'a> Stage<In<'a> = MuxInput, Out = MuxInput, Error = transmux::Error>,
{
    for track in &media.tracks {
        stage
            .feed(MuxInput::Track(Box::new(track.spec.clone())), Instant::ZERO)
            .expect("track");
        while stage.poll().is_some() {}
    }
    let mut samples = 0usize;
    let mut output_bytes = 0usize;
    for (track, sample) in ordered {
        stage
            .feed(
                MuxInput::Sample {
                    track: *track,
                    sample: sample.clone(),
                },
                Instant::ZERO,
            )
            .expect("protection sample");
        samples += 1;
        while let Some(item) = stage.poll() {
            if let MuxInput::Sample { sample, .. } = item {
                output_bytes += sample.data.len();
            }
        }
    }
    stage.finish().expect("protection finish");
    while let Some(item) = stage.poll() {
        if let MuxInput::Sample { sample, .. } = item {
            output_bytes += sample.data.len();
        }
    }
    Work {
        samples,
        output_bytes,
        damage: 0,
    }
}

fn encrypt_config(scheme: CencScheme) -> EncryptConfig {
    let cfg = EncryptConfig::new(
        scheme,
        KID,
        SubsamplePolicy::Video,
        IvGen::Counter { base: 0 },
    );
    if scheme == CencScheme::Cbcs {
        cfg.with_pattern(CBCS_PATTERN)
    } else {
        cfg
    }
}

fn transform<S>(
    mut stage: S,
    media: &Collected,
    ordered: &[(broadcast_core::ids::TrackId, Sample)],
) -> Collected
where
    S: for<'a> Stage<In<'a> = MuxInput, Out = MuxInput, Error = transmux::Error>,
{
    for track in &media.tracks {
        stage
            .feed(MuxInput::Track(Box::new(track.spec.clone())), Instant::ZERO)
            .expect("track");
    }
    for (track, sample) in ordered {
        stage
            .feed(
                MuxInput::Sample {
                    track: *track,
                    sample: sample.clone(),
                },
                Instant::ZERO,
            )
            .expect("sample");
    }
    stage.finish().expect("finish");
    let mut tracks = Vec::new();
    let mut index = std::collections::BTreeMap::new();
    while let Some(item) = stage.poll() {
        match item {
            MuxInput::Track(spec) => {
                index.insert(spec.track_id, tracks.len());
                tracks.push(test_harness::collect::CollectedTrack::new(
                    *spec,
                    Vec::new(),
                ));
            }
            MuxInput::Sample { track, sample } => {
                if let Some(&at) = index.get(&track) {
                    tracks[at].samples.push(sample);
                }
            }
            _ => {}
        }
    }
    Collected::new(tracks, media.movie_timescale)
}

fn encrypt(
    media: &Collected,
    ordered: &[(broadcast_core::ids::TrackId, Sample)],
    scheme: CencScheme,
) -> Collected {
    let stage = CencEncryptStage::new(KEY, encrypt_config(scheme)).expect("encrypt stage");
    transform(stage, media, ordered)
}

fn decrypt(media: &Collected, ordered: &[(broadcast_core::ids::TrackId, Sample)]) -> Collected {
    let keys = KeyMap::new().with_key(KID, KEY);
    let stage = CencDecryptStage::new(keys, isobmff_limits().max_need_bytes());
    transform(stage, media, ordered)
}

struct Input {
    fixture: String,
    bytes: Vec<u8>,
    report_mb: bool,
}

fn generate_fmp4(target: u64, fragments: u32) -> Vec<u8> {
    let dir = test_fixtures::process::scratch_dir("stream_throughput");
    let path = dir.path().join("generated.fmp4");
    let opts = BigFmp4Options {
        target_bytes: target,
        fragment_count: fragments,
        sample_bytes: GENERATED_SAMPLE_BYTES,
        with_mfra: false,
        protect: false,
    };
    write_big_fmp4(&path, &opts);
    std::fs::read(&path).expect("read generated fmp4")
}

fn readback(cell: &str, bytes: &[u8]) -> Work {
    match cell {
        "write_cmaf" | "write_progressive" | "write_ll_hls" | "encrypt_cenc" | "encrypt_cbcs"
        | "decrypt_cenc" | "decrypt_cbcs" => read_isobmff(bytes),
        "write_ts" | "write_ts_hls" => read_ts(bytes),
        "write_mkv" => read_matroska(bytes),
        "write_flv" => read_flv(bytes),
        _ => Work {
            samples: 0,
            output_bytes: 0,
            damage: 0,
        },
    }
}

fn write_bytes(cell: &str, media: &Collected) -> Vec<u8> {
    match cell {
        "write_cmaf" => package_cmaf(media),
        "write_progressive" => package_progressive(media),
        "write_ts" => package_ts(media),
        "write_mkv" => package_mkv(media),
        "write_flv" => package_flv(media),
        "write_ts_hls" => package_ts_hls(media),
        "write_ll_hls" => package_ll_hls(media),
        _ => Vec::new(),
    }
}

fn protection_bytes(
    cell: &str,
    media: &Collected,
    ordered: &[(broadcast_core::ids::TrackId, Sample)],
) -> Vec<u8> {
    let scheme = if cell.ends_with("cenc") {
        CencScheme::Cenc
    } else {
        CencScheme::Cbcs
    };
    let protected = encrypt(media, ordered, scheme);
    let protected_order = ordered_samples(&protected);
    let transformed = if cell.starts_with("encrypt_") {
        protected
    } else {
        decrypt(&protected, &protected_order)
    };
    package_cmaf(&transformed)
}

struct Prepared {
    media: Collected,
    ordered: Vec<(broadcast_core::ids::TrackId, Sample)>,
    encrypted: std::collections::HashMap<u8, Collected>,
    encrypted_order: std::collections::HashMap<u8, Vec<(broadcast_core::ids::TrackId, Sample)>>,
}

fn run_work(cell: &str, bytes: &[u8], prepared: Option<&Prepared>) -> Work {
    match cell {
        "read_ts" => read_ts(bytes),
        "read_mp4_progressive" => read_mp4(bytes, None),
        "read_mp4_progressive_window" => read_mp4(bytes, NonZeroUsize::new(MP4_READ_WINDOW)),
        "read_mp4_fragmented" => read_mp4(bytes, None),
        "read_matroska" => read_matroska(bytes),
        "read_flv" => read_flv(bytes),
        "read_ps" => read_ps(bytes),
        "read_isobmff" => read_isobmff(bytes),
        "read_matroska_reader" => read_matroska_reader(bytes),
        _ => {
            let state = prepared.expect("prepared write source");
            let media = &state.media;
            let ordered = &state.ordered;
            match cell {
                "write_cmaf" => {
                    let mut stage = CmafMuxStage::new(
                        media.movie_timescale,
                        cmaf_cut(media),
                        1,
                        isobmff_limits(),
                    );
                    drive_count(&mut stage, media, ordered)
                }
                "write_progressive" => {
                    let plan = test_harness::collect::plan_from_media(media).expect("plan");
                    let layout = Layout::new(
                        true,
                        Interleave::ByDuration { millis: GROUP_MS },
                        Sink::Seekable,
                    );
                    let movie = MovieHeader::new(media.movie_timescale);
                    let mut stage = ProgressiveMuxStage::new(plan, layout, movie, isobmff_limits());
                    drive_count(&mut stage, media, ordered)
                }
                "write_ts" => {
                    let mut stage = TsMuxStage::new(
                        Some(transmux::DEFAULT_PSI_INTERVAL),
                        u64::MAX,
                        test_harness::limits::ts_max_pcr_fill(),
                    );
                    drive_count(&mut stage, media, ordered)
                }
                "write_mkv" => {
                    let mut stage = MkvMuxStage::new(Duration::from_secs(1));
                    drive_count(&mut stage, media, ordered)
                }
                "write_flv" => {
                    let mut stage = FlvMuxStage::new();
                    drive_count(&mut stage, media, ordered)
                }
                "write_ts_hls" => write_ts_hls_count(media, ordered),
                "write_ll_hls" => write_ll_hls_count(media, ordered),
                "encrypt_cenc" | "encrypt_cbcs" => {
                    let scheme = if cell == "encrypt_cenc" {
                        CencScheme::Cenc
                    } else {
                        CencScheme::Cbcs
                    };
                    let key = KEY;
                    let cfg = encrypt_config(scheme);
                    let stage = CencEncryptStage::new(key, cfg).expect("encrypt stage");
                    transform_count(stage, media, ordered)
                }
                "decrypt_cenc" | "decrypt_cbcs" => {
                    let scheme = if cell == "decrypt_cenc" {
                        CencScheme::Cenc
                    } else {
                        CencScheme::Cbcs
                    };
                    let key = scheme as u8;
                    let protected = state.encrypted.get(&key).expect("encrypted source");
                    let order = state.encrypted_order.get(&key).expect("encrypted order");
                    let keys = KeyMap::new().with_key(KID, KEY);
                    let stage = CencDecryptStage::new(keys, isobmff_limits().max_need_bytes());
                    transform_count(stage, protected, order)
                }
                _ => unreachable!("cell list"),
            }
        }
    }
}

fn inputs(
    cell: &str,
    length: &'static str,
    generated: &mut Option<(Vec<u8>, Vec<u8>)>,
) -> Option<Input> {
    let target = if length == "short" {
        SHORT_BYTES
    } else {
        LONG_BYTES
    };
    let (rel, bytes, report_mb) = match cell {
        "read_ts" => {
            let source = load(AV_LONG_FIXTURE)?;
            let bytes = if length == "short" {
                source
            } else {
                repeat_ts(&source, target)
            };
            (AV_LONG_FIXTURE, bytes, true)
        }
        "read_mp4_progressive" | "read_mp4_progressive_window" | "read_isobmff" => {
            let rel = if length == "short" {
                PROG_SHORT_FIXTURE
            } else {
                PROG_LONG_FIXTURE
            };
            (rel, load(rel)?, cell != "read_isobmff")
        }
        "read_mp4_fragmented" => {
            if generated.is_none() {
                *generated = Some((
                    generate_fmp4(GENERATED_SHORT_BYTES, 128),
                    generate_fmp4(GENERATED_LONG_BYTES, 512),
                ));
            }
            let pair = generated.as_ref().expect("generated fmp4");
            let bytes = if length == "short" { &pair.0 } else { &pair.1 };
            ("generated/fmp4", bytes.clone(), true)
        }
        "read_matroska" | "read_matroska_reader" => {
            let rel = if length == "short" {
                MKV_SHORT_FIXTURE
            } else {
                MKV_LONG_FIXTURE
            };
            (rel, load(rel)?, cell != "read_matroska_reader")
        }
        "read_flv" => {
            let source = load(FLV_FIXTURE)?;
            (FLV_FIXTURE, repeat_flv(&source, target), true)
        }
        "read_ps" => (PS_FIXTURE, repeat_to(load(PS_FIXTURE)?, target), true),
        _ => {
            let rel = if length == "short" {
                AV_SHORT_FIXTURE
            } else {
                AV_LONG_FIXTURE
            };
            (rel, load(rel)?, true)
        }
    };
    Some(Input {
        fixture: rel.to_owned(),
        bytes,
        report_mb,
    })
}

fn prepare(input: &Input) -> Prepared {
    let media = media_from_ts(&input.bytes).expect("write source media");
    let ordered = ordered_samples(&media);
    let mut encrypted = std::collections::HashMap::new();
    let mut encrypted_order = std::collections::HashMap::new();
    for scheme in [CencScheme::Cenc, CencScheme::Cbcs] {
        let key = scheme as u8;
        let protected = encrypt(&media, &ordered, scheme);
        encrypted_order.insert(key, ordered_samples(&protected));
        encrypted.insert(key, protected);
    }
    Prepared {
        media,
        ordered,
        encrypted,
        encrypted_order,
    }
}

fn main() {
    let args = parse_args();
    let mut rows = Vec::new();
    let mut generated = None;
    let mut cache: std::collections::HashMap<String, Prepared> = std::collections::HashMap::new();
    for &cell in CELLS {
        if args.only.as_deref().is_some_and(|only| only != cell) {
            continue;
        }
        for length in ["short", "long"] {
            let Some(input) = inputs(cell, length, &mut generated) else {
                println!("SKIPPED: {cell}/{length} fixture unavailable");
                continue;
            };
            let is_write = cell.starts_with("write_")
                || cell.starts_with("encrypt_")
                || cell.starts_with("decrypt_");
            let prepared = if is_write {
                let key = format!("{length}:{}", input.bytes.len());
                if !cache.contains_key(&key) {
                    cache.insert(key.clone(), prepare(&input));
                }
                cache.get(&key)
            } else {
                None
            };
            let read_back = prepared.map(|state| {
                let bytes = if cell.starts_with("encrypt_") || cell.starts_with("decrypt_") {
                    protection_bytes(cell, &state.media, &state.ordered)
                } else {
                    write_bytes(cell, &state.media)
                };
                let outcome = readback(cell, &bytes);
                assert_eq!(
                    outcome.samples,
                    state.ordered.len(),
                    "{cell}: emitted sample count"
                );
                assert_eq!(outcome.damage, 0, "{cell}: damage in readback");
                outcome.samples
            });
            let expected = read_back.unwrap_or_else(|| run_work(cell, &input.bytes, None).samples);
            let work = || run_work(cell, &input.bytes, prepared);
            let results = measure(cell, args.runs, args.min_secs, work);
            verify(cell, expected, &results);
            rows.push(row(
                cell,
                length,
                &input.fixture,
                input.bytes.len(),
                input.report_mb,
                results,
            ));
        }
    }
    println!("{}", header());
    for row in &rows {
        println!("{}", markdown(row));
    }
    if let Some(path) = args.out {
        let mut file = std::fs::File::create(path).expect("create TSV output");
        for row in &rows {
            writeln!(file, "{}", tsv(row)).expect("write TSV row");
        }
    }
}
