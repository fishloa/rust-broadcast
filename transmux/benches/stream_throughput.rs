//! End-to-end throughput baseline for the streaming container stages.
//!
//! Every cell drives the stage a consumer uses, over real fixtures loaded
//! through `test_fixtures`. Allocation figures come from `test_alloc`'s single
//! process-wide profile tracker.

use std::hint::black_box;
use std::io::Write as _;
use std::path::PathBuf;
use std::time::{Duration, Instant as WallClock};

use broadcast_core::cenc::CencScheme;
use broadcast_core::stage::{Instant, Stage};
use isobmff::reader::{Reader, ReaderConfig, Step};
use isobmff::writer::{Interleave, Layout, MovieHeader, Sink};
use test_alloc::ProcessProfile;
use test_harness::collect::{CollectMode, drive, isobmff_limits, media_from_mp4, media_from_ts};
use transmux::cenc_decrypt::{CencDecryptStage, KeyMap};
use transmux::cenc_encrypt::{CencEncryptStage, EncryptConfig, SubsamplePolicy};
use transmux::matroska_demux::{MatroskaDemux, MatroskaDemuxConfig, MatroskaInput};
use transmux::mux_stage::{MuxInput, MuxOutput};
use transmux::{
    CmafMuxStage, FlvMuxStage, FragmentCut, LlHlsSegmenter, LlHlsStageOutput, MkvMuxStage,
    ProgressiveMuxStage, StreamingFlvDemux, StreamingPsDemux, StreamingTsDemux,
    StreamingTsHlsSegmenter, TsMuxStage,
};

#[global_allocator]
static ALLOC: ProcessProfile = ProcessProfile::new();

const CHUNK: usize = 64 * 1024;
const DEFAULT_RUNS: usize = 5;
const DEFAULT_MIN_SECS: f64 = 1.0;
const KEY: [u8; 16] = [
    0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f,
];
const KID: [u8; 16] = [
    0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x1b, 0x1c, 0x1d, 0x1e, 0x1f,
];
const TS_FIXTURE: &str = "ts/orf1-dvbs2-raw-zenith-tv.ts";
const PROG_FIXTURE: &str = "video/dolby-vision/sollevante-dv-p8.1-1080p24-10s.mp4";
const FRAG_FIXTURE: &str = "mp4/sarswitch-avc3.mp4";
const MKV_FIXTURE: &str = "video/vp9/vp90-2-16-intra-only.webm";
const FLV_FIXTURE: &str = "rtmp/enhanced/mptestsrc.flv";
const PS_FIXTURE: &str = "ps/sarswitch-h264.ps";
const AV_FIXTURE: &str = "ts/h264-aac-40s.ts";
const TARGET_DURATION: Duration = Duration::from_secs(2);
const PART_DURATION: Duration = Duration::from_millis(500);
const HLS_WINDOW: usize = 8;
const GROUP_MS: u32 = 500;
const HLS_TIMINGS: transmux::ts_hls::TsHlsTimings =
    transmux::ts_hls::TsHlsTimings::for_profile(broadcast_core::Profile::Headend);

const CELLS: &[&str] = &[
    "read_ts",
    "read_mp4_progressive",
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
    eprintln!("  --only <cell>      run only one cell from the table below");
    eprintln!("  --runs N           repeat the measured window N times (default {DEFAULT_RUNS})");
    eprintln!("  --min-secs S       minimum measured seconds per run (default {DEFAULT_MIN_SECS})");
    eprintln!("  --out <path.tsv>   write the table rows as TSV to this path");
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
                    .unwrap_or_else(|_| usage());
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

type Prepared<'a> = (
    &'static str,
    Option<Vec<u8>>,
    Box<dyn Fn() -> Work + 'a>,
    Option<usize>,
);

struct Row {
    cell: &'static str,
    fixture: &'static str,
    input_bytes: usize,
    samples: usize,
    median_secs: f64,
    mb_per_s: f64,
    samples_per_s: f64,
    allocs_per_sample: f64,
    alloc_bytes_per_input_byte: f64,
    peak_live_bytes: usize,
    output_bytes: usize,
}

fn header() -> &'static str {
    "| cell | fixture | input_bytes | samples | median_secs | MB_per_s | samples_per_s | allocs_per_sample | alloc_bytes_per_input_byte | peak_live_bytes | output_bytes |\n|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|"
}

#[derive(Clone, Copy)]
struct Work {
    samples: usize,
    output_bytes: usize,
}

struct RunResult {
    elapsed: f64,
    profile: test_alloc::ProfileSample,
    work: Work,
    iterations: usize,
}

fn measure(
    cell: &'static str,
    runs: usize,
    min_secs: f64,
    work: impl Fn() -> Work,
) -> Vec<RunResult> {
    let mut results = Vec::with_capacity(runs);
    for _ in 0..runs {
        let mut total = Work {
            samples: 0,
            output_bytes: 0,
        };
        let mut profile = test_alloc::ProfileSample {
            allocs: 0,
            bytes: 0,
            peak: 0,
        };
        let mut elapsed = Duration::ZERO;
        let mut iterations = 0usize;
        while elapsed.as_secs_f64() < min_secs || total.samples == 0 {
            let (sample, (one, took)) = ALLOC.measure(|| {
                let start = WallClock::now();
                let outcome = black_box(work());
                (outcome, start.elapsed())
            });
            profile.allocs = profile.allocs.saturating_add(sample.allocs);
            profile.bytes = profile.bytes.saturating_add(sample.bytes);
            profile.peak = profile.peak.max(sample.peak);
            total.samples = total.samples.saturating_add(one.samples);
            total.output_bytes = total.output_bytes.saturating_add(one.output_bytes);
            elapsed = elapsed.saturating_add(took);
            iterations = iterations.saturating_add(1);
        }
        results.push(RunResult {
            elapsed: elapsed.as_secs_f64(),
            profile,
            work: total,
            iterations,
        });
        eprintln!("{cell}: measured {:.3}s", elapsed.as_secs_f64());
    }
    results
}

fn row(cell: &'static str, fixture: &'static str, bytes: usize, results: Vec<RunResult>) -> Row {
    let mut sorted = results;
    sorted.sort_by(|left, right| left.elapsed.total_cmp(&right.elapsed));
    let chosen = &sorted[sorted.len() / 2];
    let iterations = chosen.iterations.max(1);
    let total_input = bytes.saturating_mul(iterations).max(1);
    let total_samples = chosen.work.samples.max(1);
    Row {
        cell,
        fixture,
        input_bytes: bytes,
        samples: chosen.work.samples / iterations,
        median_secs: chosen.elapsed,
        mb_per_s: total_input as f64 / chosen.elapsed / 1_000_000.0,
        samples_per_s: total_samples as f64 / chosen.elapsed,
        allocs_per_sample: chosen.profile.allocs as f64 / total_samples as f64,
        alloc_bytes_per_input_byte: chosen.profile.bytes as f64 / total_input as f64,
        peak_live_bytes: chosen.profile.peak,
        output_bytes: chosen.work.output_bytes / iterations,
    }
}

fn markdown(row: &Row) -> String {
    format!(
        "| {} | {} | {} | {} | {:.6} | {:.2} | {:.0} | {:.2} | {:.2} | {} | {} |",
        row.cell,
        row.fixture,
        row.input_bytes,
        row.samples,
        row.median_secs,
        row.mb_per_s,
        row.samples_per_s,
        row.allocs_per_sample,
        row.alloc_bytes_per_input_byte,
        row.peak_live_bytes,
        row.output_bytes,
    )
}

fn tsv(row: &Row) -> String {
    format!(
        "{}\t{}\t{}\t{}\t{:.6}\t{:.2}\t{:.0}\t{:.2}\t{:.2}\t{}\t{}",
        row.cell,
        row.fixture,
        row.input_bytes,
        row.samples,
        row.median_secs,
        row.mb_per_s,
        row.samples_per_s,
        row.allocs_per_sample,
        row.alloc_bytes_per_input_byte,
        row.peak_live_bytes,
        row.output_bytes,
    )
}

fn count_events(events: &[transmux::DemuxEvent]) -> Work {
    let mut samples = 0usize;
    let mut output_bytes = 0usize;
    for event in events {
        if let transmux::DemuxEvent::Sample { sample, .. } = event {
            samples += 1;
            output_bytes += sample.data.len();
        }
    }
    Work {
        samples,
        output_bytes,
    }
}

fn read_ts(bytes: &[u8]) -> Work {
    let mut demux = StreamingTsDemux::new(test_harness::collect::ts_limits());
    let mut events = Vec::new();
    for chunk in bytes.chunks(CHUNK) {
        demux.feed(chunk).expect("feed");
        while let Some(event) = demux.poll_event() {
            events.push(event);
        }
    }
    demux.finish().expect("finish");
    while let Some(event) = demux.poll_event() {
        events.push(event);
    }
    count_events(&events)
}

fn read_mp4(bytes: &[u8], mode: CollectMode) -> Work {
    let media = media_from_mp4(bytes, mode).expect("mp4 demux");
    Work {
        samples: media.tracks.iter().map(|t| t.samples.len()).sum(),
        output_bytes: media
            .tracks
            .iter()
            .flat_map(|t| &t.samples)
            .map(|s| s.data.len())
            .sum(),
    }
}

fn read_matroska(bytes: &[u8]) -> Work {
    let config = MatroskaDemuxConfig::for_profile(broadcast_core::Profile::Headend)
        .with_limits(test_harness::collect::matroska_limits())
        .with_max_held_bytes(64 << 20)
        .with_max_unspaced_hold_bytes(64 << 20);
    let mut demux = MatroskaDemux::sequential(config);
    let mut events = Vec::new();
    for chunk in bytes.chunks(CHUNK) {
        demux
            .feed(MatroskaInput::Next(chunk), Instant::ZERO)
            .expect("feed");
        while let Some(event) = demux.poll() {
            events.push(event);
        }
    }
    demux.feed(MatroskaInput::Eof, Instant::ZERO).expect("eof");
    demux.finish().expect("finish");
    while let Some(event) = demux.poll() {
        events.push(event);
    }
    count_events(&events)
}

fn read_flv(bytes: &[u8]) -> Work {
    let mut demux = StreamingFlvDemux::new(test_harness::collect::flv_demux_limits());
    let mut events = Vec::new();
    for chunk in bytes.chunks(CHUNK) {
        demux.feed(chunk).expect("feed");
        while let Some(event) = demux.poll_event() {
            events.push(event);
        }
    }
    demux.finish().expect("finish");
    while let Some(event) = demux.poll_event() {
        events.push(event);
    }
    count_events(&events)
}

fn read_ps(bytes: &[u8]) -> Work {
    let mut demux = StreamingPsDemux::new(test_harness::collect::ps_limits());
    let mut events = Vec::new();
    for chunk in bytes.chunks(CHUNK) {
        demux.feed(chunk, Instant::ZERO).expect("feed");
        while let Some(event) = demux.poll() {
            events.push(event);
        }
    }
    demux.finish().expect("finish");
    while let Some(event) = demux.poll() {
        events.push(event);
    }
    count_events(&events)
}

fn read_isobmff(bytes: &[u8]) -> Work {
    let config = ReaderConfig::new(isobmff_limits()).with_total_len(Some(bytes.len() as u64));
    let mut reader = Reader::new(config);
    let mut samples = 0usize;
    let mut output_bytes = 0usize;
    loop {
        match reader.step().expect("step") {
            Step::Need(range) => {
                let start = usize::try_from(range.offset()).unwrap_or(usize::MAX);
                let end =
                    usize::try_from(range.end().unwrap_or(range.offset())).unwrap_or(usize::MAX);
                reader
                    .supply(range.offset(), bytes.get(start..end).unwrap_or(&[]))
                    .expect("supply");
            }
            Step::Sample(sample) => {
                samples += 1;
                output_bytes += usize::try_from(sample.size).unwrap_or(0);
            }
            Step::Done => break,
            _ => {}
        }
    }
    Work {
        samples,
        output_bytes,
    }
}

fn read_matroska_reader(bytes: &[u8]) -> Work {
    use broadcast_matroska::reader::{Mode, Source};
    let mut reader = broadcast_matroska::reader::Reader::new(
        Source::ForwardOnly,
        Mode::Permissive,
        test_harness::collect::matroska_limits(),
    );
    let mut samples = 0usize;
    let mut output_bytes = 0usize;
    loop {
        match reader.step().expect("step") {
            broadcast_matroska::reader::Step::Need(range) => {
                let start = usize::try_from(range.offset()).unwrap_or(usize::MAX);
                let end =
                    usize::try_from(range.end().unwrap_or(range.offset())).unwrap_or(usize::MAX);
                reader
                    .supply(range.offset(), bytes.get(start..end).unwrap_or(&[]))
                    .expect("supply");
            }
            broadcast_matroska::reader::Step::Block(block) => {
                samples += 1;
                output_bytes += usize::try_from(block.frame.len()).unwrap_or(0);
            }
            broadcast_matroska::reader::Step::Done => break,
            _ => {}
        }
    }
    Work {
        samples,
        output_bytes,
    }
}

fn assemble(outputs: &[MuxOutput]) -> Vec<u8> {
    let mut len = 0usize;
    for item in outputs {
        match item {
            MuxOutput::Bytes(chunk) | MuxOutput::Init(chunk) => len += chunk.len(),
            MuxOutput::Segment(segment) => len += segment.bytes.len(),
            MuxOutput::BytesAt { offset, bytes } => {
                len = len.max(usize::try_from(*offset).unwrap_or(0) + bytes.len());
            }
            MuxOutput::Text(_) | MuxOutput::Discontinuity { .. } => {}
            _ => {}
        }
    }
    let mut bytes = vec![0; len];
    let mut cursor = 0usize;
    for item in outputs {
        match item {
            MuxOutput::Bytes(chunk) | MuxOutput::Init(chunk) => {
                bytes[cursor..cursor + chunk.len()].copy_from_slice(chunk);
                cursor += chunk.len();
            }
            MuxOutput::Segment(segment) => {
                bytes[cursor..cursor + segment.bytes.len()].copy_from_slice(&segment.bytes);
                cursor += segment.bytes.len();
            }
            MuxOutput::BytesAt {
                offset,
                bytes: patch,
            } => {
                let start = usize::try_from(*offset).unwrap_or(0);
                bytes[start..start + patch.len()].copy_from_slice(patch);
            }
            MuxOutput::Text(_) | MuxOutput::Discontinuity { .. } => {}
            _ => {}
        }
    }
    bytes
}

fn write_mux<S>(mut stage: S, media: &test_harness::collect::Collected) -> Vec<u8>
where
    S: for<'a> Stage<In<'a> = MuxInput, Out = MuxOutput>,
    S::Error: std::fmt::Debug,
{
    let outputs = drive(&mut stage, media, Instant::ZERO).expect("mux stage");
    assemble(&outputs)
}

fn write_cmaf(media: &test_harness::collect::Collected) -> Vec<u8> {
    let stage = CmafMuxStage::new(
        media.movie_timescale,
        FragmentCut::OnFlush,
        1,
        isobmff_limits(),
    );
    write_mux(stage, media)
}

fn write_progressive(media: &test_harness::collect::Collected) -> Vec<u8> {
    let plan = test_harness::collect::plan_from_media(media).expect("plan progressive");
    let layout = Layout::new(
        true,
        Interleave::ByDuration { millis: GROUP_MS },
        Sink::Seekable,
    );
    let movie = MovieHeader::new(media.movie_timescale);
    let stage = ProgressiveMuxStage::new(plan, layout, movie, isobmff_limits());
    write_mux(stage, media)
}

fn write_ts(media: &test_harness::collect::Collected) -> Vec<u8> {
    let stage = TsMuxStage::new(
        Some(transmux::DEFAULT_PSI_INTERVAL),
        u64::MAX,
        test_harness::limits::ts_max_pcr_fill(),
    );
    write_mux(stage, media)
}

fn write_mkv(media: &test_harness::collect::Collected) -> Vec<u8> {
    write_mux(MkvMuxStage::new(Duration::from_secs(1)), media)
}

fn write_flv(media: &test_harness::collect::Collected) -> Vec<u8> {
    write_mux(FlvMuxStage::new(), media)
}

fn feed_samples<S, E>(stage: &mut S, media: &test_harness::collect::Collected)
where
    S: for<'a> Stage<In<'a> = MuxInput, Error = E>,
    E: std::fmt::Debug,
{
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
        }
    }
    stage.feed(MuxInput::Flush, Instant::ZERO).expect("flush");
    stage.finish().expect("finish");
}

fn write_ts_hls(media: &test_harness::collect::Collected) -> Vec<u8> {
    let specs = media.tracks.iter().map(|t| t.spec.clone()).collect();
    let mut stage = StreamingTsHlsSegmenter::new(
        specs,
        TARGET_DURATION,
        HLS_WINDOW,
        test_harness::pending_limits(),
        HLS_TIMINGS,
    )
    .expect("ts-hls segmenter");
    feed_samples(&mut stage, media);
    let mut bytes = Vec::new();
    while let Some(item) = stage.poll() {
        if let MuxOutput::Segment(segment) = item {
            bytes.extend_from_slice(&segment.bytes);
        }
    }
    bytes
}

fn write_ll_hls(media: &test_harness::collect::Collected) -> Vec<u8> {
    let specs = media.tracks.iter().map(|t| t.spec.clone()).collect();
    let mut stage = LlHlsSegmenter::with_part_target(
        specs,
        media.movie_timescale,
        TARGET_DURATION,
        PART_DURATION,
        test_harness::pending_limits(),
    )
    .expect("ll-hls segmenter");
    feed_samples(&mut stage, media);
    let init = stage.init_segment().expect("ll-hls init");
    let mut bytes = init;
    while let Some(item) = stage.poll() {
        match item {
            LlHlsStageOutput::Segment(segment) => bytes.extend_from_slice(&segment.bytes),
            LlHlsStageOutput::Part(part) if bytes.is_empty() => {
                bytes.extend_from_slice(&part.bytes);
            }
            _ => {}
        }
    }
    bytes
}

fn encrypt_config(scheme: CencScheme) -> EncryptConfig {
    let cfg = EncryptConfig::new(scheme, KID, SubsamplePolicy::Video);
    if scheme == CencScheme::Cbcs {
        cfg.with_pattern((1, 9))
    } else {
        cfg
    }
}

fn transform<S>(
    mut stage: S,
    media: &test_harness::collect::Collected,
) -> test_harness::collect::Collected
where
    S: for<'a> Stage<In<'a> = MuxInput, Out = MuxInput, Error = transmux::Error>,
{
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
                .expect("sample");
        }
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
    test_harness::collect::Collected::new(tracks, media.movie_timescale)
}

fn encrypt(
    media: &test_harness::collect::Collected,
    scheme: CencScheme,
) -> test_harness::collect::Collected {
    let stage = CencEncryptStage::new(KEY, encrypt_config(scheme)).expect("encrypt stage");
    transform(stage, media)
}

fn decrypt(media: &test_harness::collect::Collected) -> test_harness::collect::Collected {
    let keys = KeyMap::new().with_key(KID, KEY);
    let stage = CencDecryptStage::new(keys, isobmff_limits().max_need_bytes());
    transform(stage, media)
}

fn sample_count(work: &Work, iterations: usize) -> usize {
    work.samples.checked_div(iterations.max(1)).unwrap_or(0)
}

fn verify(cell: &str, results: &[RunResult], expected: usize) {
    assert!(expected > 0, "{cell}: no samples in the measured path");
    for result in results {
        let got = sample_count(&result.work, result.iterations);
        assert_eq!(
            got, expected,
            "{cell}: sample count drifted across iterations"
        );
    }
}

fn verify_readback(cell: &str, bytes: &[u8], expected: usize, reader: fn(&[u8]) -> Work) {
    let got = reader(bytes);
    assert_eq!(got.samples, expected, "{cell}: output demux sample count");
}

fn readback(cell: &str, bytes: &[u8], expected: usize) {
    match cell {
        "write_cmaf" | "write_progressive" | "write_ll_hls" | "encrypt_cenc" | "encrypt_cbcs"
        | "decrypt_cenc" | "decrypt_cbcs" => verify_readback(cell, bytes, expected, read_isobmff),
        "write_ts" | "write_ts_hls" => verify_readback(cell, bytes, expected, read_ts),
        "write_mkv" => verify_readback(cell, bytes, expected, read_matroska),
        "write_flv" => verify_readback(cell, bytes, expected, read_flv),
        _ => {}
    }
}

fn load(rel: &'static str) -> Option<Vec<u8>> {
    test_fixtures::require_bytes(rel, "stream_throughput")
}

fn main() {
    let args = parse_args();
    let mut rows = Vec::new();
    let av = load(AV_FIXTURE);
    let source = av
        .as_deref()
        .map(|bytes| media_from_ts(bytes).expect("source media"));
    let mut encrypted: std::collections::HashMap<u8, test_harness::collect::Collected> =
        std::collections::HashMap::new();
    if let Some(media) = &source {
        for scheme in [CencScheme::Cenc, CencScheme::Cbcs] {
            encrypted.insert(scheme as u8, encrypt(media, scheme));
        }
    }
    for &cell in CELLS {
        if args.only.as_deref().is_some_and(|only| only != cell) {
            continue;
        }
        let (fixture, bytes, work, expected): Prepared<'_> = match cell {
            "read_ts" => {
                let bytes = load(TS_FIXTURE);
                let b = bytes.clone().unwrap();
                let expected = Some(read_ts(&b).samples);
                (TS_FIXTURE, bytes, Box::new(move || read_ts(&b)), expected)
            }
            "read_mp4_progressive" => {
                let bytes = load(PROG_FIXTURE);
                let b = bytes.clone().unwrap();
                let expected = Some(read_mp4(&b, CollectMode::Sequential { chunk: CHUNK }).samples);
                (
                    PROG_FIXTURE,
                    bytes,
                    Box::new(move || read_mp4(&b, CollectMode::Sequential { chunk: CHUNK })),
                    expected,
                )
            }
            "read_mp4_fragmented" => {
                let bytes = load(FRAG_FIXTURE);
                let b = bytes.clone().unwrap();
                let expected = Some(read_mp4(&b, CollectMode::Sequential { chunk: CHUNK }).samples);
                (
                    FRAG_FIXTURE,
                    bytes,
                    Box::new(move || read_mp4(&b, CollectMode::Sequential { chunk: CHUNK })),
                    expected,
                )
            }
            "read_matroska" => {
                let bytes = load(MKV_FIXTURE);
                let b = bytes.clone().unwrap();
                let expected = Some(read_matroska(&b).samples);
                (
                    MKV_FIXTURE,
                    bytes,
                    Box::new(move || read_matroska(&b)),
                    expected,
                )
            }
            "read_flv" => {
                let bytes = load(FLV_FIXTURE);
                let b = bytes.clone().unwrap();
                let expected = Some(read_flv(&b).samples);
                (FLV_FIXTURE, bytes, Box::new(move || read_flv(&b)), expected)
            }
            "read_ps" => {
                let bytes = load(PS_FIXTURE);
                let b = bytes.clone().unwrap();
                let expected = Some(read_ps(&b).samples);
                (PS_FIXTURE, bytes, Box::new(move || read_ps(&b)), expected)
            }
            "read_isobmff" => {
                let bytes = load(PROG_FIXTURE);
                let b = bytes.clone().unwrap();
                let expected = Some(read_isobmff(&b).samples);
                (
                    PROG_FIXTURE,
                    bytes,
                    Box::new(move || read_isobmff(&b)),
                    expected,
                )
            }
            "read_matroska_reader" => {
                let bytes = load(MKV_FIXTURE);
                let b = bytes.clone().unwrap();
                let expected = Some(read_matroska_reader(&b).samples);
                (
                    MKV_FIXTURE,
                    bytes,
                    Box::new(move || read_matroska_reader(&b)),
                    expected,
                )
            }
            _ => {
                if let Some(media) = source.as_ref() {
                    let count = media.tracks.iter().map(|t| t.samples.len()).sum::<usize>();
                    let expected = Some(count);
                    let work: Box<dyn Fn() -> Work> = match cell {
                        "write_cmaf" => Box::new(move || Work {
                            samples: count,
                            output_bytes: write_cmaf(media).len(),
                        }),
                        "write_progressive" => Box::new(move || Work {
                            samples: count,
                            output_bytes: write_progressive(media).len(),
                        }),
                        "write_ts" => Box::new(move || Work {
                            samples: count,
                            output_bytes: write_ts(media).len(),
                        }),
                        "write_mkv" => Box::new(move || Work {
                            samples: count,
                            output_bytes: write_mkv(media).len(),
                        }),
                        "write_flv" => Box::new(move || Work {
                            samples: count,
                            output_bytes: write_flv(media).len(),
                        }),
                        "write_ts_hls" => Box::new(move || Work {
                            samples: count,
                            output_bytes: write_ts_hls(media).len(),
                        }),
                        "write_ll_hls" => Box::new(move || Work {
                            samples: count,
                            output_bytes: write_ll_hls(media).len(),
                        }),
                        "encrypt_cenc" | "encrypt_cbcs" => {
                            let scheme = if cell == "encrypt_cenc" {
                                CencScheme::Cenc
                            } else {
                                CencScheme::Cbcs
                            };
                            Box::new(move || Work {
                                samples: count,
                                output_bytes: write_cmaf(&encrypt(media, scheme)).len(),
                            })
                        }
                        "decrypt_cenc" | "decrypt_cbcs" => {
                            let scheme = if cell == "decrypt_cenc" {
                                CencScheme::Cenc
                            } else {
                                CencScheme::Cbcs
                            };
                            let protected =
                                encrypted.get(&(scheme as u8)).expect("encrypted source");
                            Box::new(move || Work {
                                samples: count,
                                output_bytes: write_cmaf(&decrypt(protected)).len(),
                            })
                        }
                        _ => unreachable!("cell list"),
                    };
                    (AV_FIXTURE, av.clone(), work, expected)
                } else {
                    (
                        AV_FIXTURE,
                        None,
                        Box::new(|| Work {
                            samples: 0,
                            output_bytes: 0,
                        }),
                        Some(0),
                    )
                }
            }
        };
        let Some(bytes) = bytes else {
            println!("SKIPPED: {cell} fixture `{fixture}` unavailable");
            continue;
        };
        let expected = expected.expect("fixture available");
        let results = measure(cell, args.runs, args.min_secs, &work);
        verify(cell, &results, expected);
        if cell.starts_with("write_")
            || cell.starts_with("encrypt_")
            || cell.starts_with("decrypt_")
        {
            let output = write_readback_bytes(
                cell,
                source.as_ref().expect("source media"),
                &encrypted,
                bytes.len(),
            );
            readback(cell, &output, expected);
        }
        rows.push(row(cell, fixture, bytes.len(), results));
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

fn write_readback_bytes(
    cell: &str,
    media: &test_harness::collect::Collected,
    encrypted: &std::collections::HashMap<u8, test_harness::collect::Collected>,
    fallback: usize,
) -> Vec<u8> {
    match cell {
        "write_cmaf" => write_cmaf(media),
        "write_progressive" => write_progressive(media),
        "write_ts" => write_ts(media),
        "write_mkv" => write_mkv(media),
        "write_flv" => write_flv(media),
        "write_ts_hls" => write_ts_hls(media),
        "write_ll_hls" => write_ll_hls(media),
        "encrypt_cenc" | "decrypt_cenc" => {
            let protected = &encrypted[&(CencScheme::Cenc as u8)];
            let transformed = if cell == "encrypt_cenc" {
                protected.clone()
            } else {
                decrypt(protected)
            };
            write_cmaf(&transformed)
        }
        "encrypt_cbcs" | "decrypt_cbcs" => {
            let protected = &encrypted[&(CencScheme::Cbcs as u8)];
            let transformed = if cell == "encrypt_cbcs" {
                protected.clone()
            } else {
                decrypt(protected)
            };
            write_cmaf(&transformed)
        }
        _ => vec![0; fallback],
    }
}
