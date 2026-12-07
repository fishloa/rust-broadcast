//! Play a static MPD from the file system with `DashClient` and print what a
//! host would receive: the selection, the tracks, per-track sample counts and
//! durations, Period changes and discontinuities.
//!
//! The "network" is a synthetic `http://fixtures.invalid/` origin backed by the
//! MPD's directory and read with `std::fs` (byte ranges honoured), so the
//! example runs against any fixture directory with no server.
//!
//! # Usage
//!
//! ```bash
//! cargo run -p dash-runtime --example play_static
//! cargo run -p dash-runtime --example play_static -- --mpd fixtures/dash/multiperiod-restart/multiperiod.mpd
//! cargo run -p dash-runtime --example play_static -- --mpd fixtures/dash/ondemand-sidx/ondemand.mpd --window 2
//! ```

mod support;

use std::collections::{BTreeMap, VecDeque};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use broadcast_common::bounded::{Limit, read_bounded, read_file_bounded};
use broadcast_core::stage::Instant;
use broadcast_net::failures::Failure;
use dash_runtime::client::{Action, DashClient, Error, FailureClass, Output, ResourceId};
use percent_encoding::{NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use url::Url;

/// The test's microsecond clock as the client's `now`.
fn now(us: u64) -> Instant {
    Instant::from_micros(us)
}

const DEFAULT_MPD: &str = "../fixtures/dash/timeline-gpac/timeline.mpd";
const ORIGIN: &str = "http://fixtures.invalid";

/// A whole MPD, bounded by the ceiling the MPD parser itself accepts.
const MPD_LIMIT: Limit = Limit::new("MPD", support::MPD_BYTES);

/// One media segment or its initialisation segment. The manifest is the real
/// bound; this ceiling only stops a runaway read of an origin that lies.
const SEGMENT_LIMIT: Limit = Limit::new("DASH media segment", 64 << 20);

fn origin_path(root: &Path, url: &str) -> Option<PathBuf> {
    let url = Url::parse(url).ok()?;
    if url.scheme() != "http" || url.host_str() != Some("fixtures.invalid") {
        return None;
    }
    let mut path = root.to_path_buf();
    for segment in url.path_segments()? {
        let segment = percent_decode_str(segment).decode_utf8().ok()?;
        if segment.is_empty() || segment == "." || segment == ".." || segment.contains(['/', '\\'])
        {
            return None;
        }
        path.push(&*segment);
    }
    Some(path)
}

const MAX_STEPS: usize = 100_000;

struct Args {
    mpd: PathBuf,
    window: usize,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        mpd: PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(DEFAULT_MPD),
        window: support::pull_limits().max_inflight_segments,
    };
    let mut it = std::env::args().skip(1);
    while let Some(flag) = it.next() {
        match flag.as_str() {
            "--mpd" => args.mpd = it.next().ok_or("--mpd needs a path")?.into(),
            "--window" => {
                args.window = it
                    .next()
                    .ok_or("--window needs a number")?
                    .parse()
                    .map_err(|e| format!("--window: {e}"))?;
            }
            other => {
                return Err(format!(
                    "unknown argument {other} (use --mpd PATH, --window N)"
                ));
            }
        }
    }
    Ok(args)
}

fn read_mpd(root: &Path, url: &str) -> Result<Vec<u8>, Failure> {
    let path = origin_path(root, url).ok_or(Failure::Status(404))?;
    read_file_bounded(&path, MPD_LIMIT).map_err(|_| Failure::Status(404))
}

fn read(root: &Path, url: &str, range: Option<(u64, u64)>) -> Result<Vec<u8>, Failure> {
    let path = origin_path(root, url).ok_or(Failure::Status(404))?;
    match range {
        None => read_file_bounded(&path, SEGMENT_LIMIT).map_err(|_| Failure::Status(404)),
        Some((offset, len)) => {
            let mut file = std::fs::File::open(&path).map_err(|_| Failure::Status(404))?;
            file.seek(SeekFrom::Start(offset))
                .map_err(|_| Failure::Status(416))?;
            let limit = Limit::new("DASH media segment", len);
            read_bounded(file.by_ref().take(len), limit).map_err(|_| Failure::Status(416))
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = parse_args()?;
    let path = std::fs::canonicalize(&args.mpd)?;
    let root = path
        .parent()
        .ok_or("MPD path has no directory")?
        .to_path_buf();
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("MPD file name is not UTF-8")?;
    let url = format!("{ORIGIN}/{}", utf8_percent_encode(name, NON_ALPHANUMERIC));
    let mut config = support::pull_limits();
    config.max_inflight_segments = args.window;
    config.validate()?;
    let mut client = DashClient::new(dash_runtime::client::DashClientConfig::new(
        Url::parse(&url).expect("URL"),
        support::dash_config(),
        (config).with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
    ));

    let mut pending: VecDeque<Action> = VecDeque::new();
    let mut samples: BTreeMap<u32, (usize, f64)> = BTreeMap::new();
    let mut discontinuities = 0usize;
    let mut now_us = 0u64;

    for _ in 0..MAX_STEPS {
        while let Some(action) = client.poll(now(now_us)) {
            pending.push_back(action);
        }
        while let Some(output) = client.next_output() {
            match output {
                Output::Manifest(m) => println!(
                    "period {}: {} video variant(s), {} audio set(s)",
                    m.period,
                    m.variants.len(),
                    m.audio.len()
                ),
                Output::PeriodChanged {
                    index,
                    id,
                    start,
                    continuous,
                } => println!(
                    "  Period {index} ({}) starts at {:.3}s, continuous: {continuous}",
                    id.as_deref().unwrap_or("-"),
                    start.as_secs_f64()
                ),
                Output::Tracks(tracks) => {
                    for t in &tracks {
                        println!("  track {} timescale {}", t.track_id, t.timescale.get());
                    }
                }
                Output::Samples {
                    track_id,
                    samples: s,
                } => {
                    let e = samples.entry(track_id.value()).or_default();
                    e.0 += s.len();
                    e.1 += s
                        .iter()
                        .map(|x| f64::from(x.timing.and_then(|t| t.duration()).unwrap_or(0)))
                        .sum::<f64>();
                }
                Output::Discontinuity => discontinuities += 1,
                Output::TrackDropped {
                    period, set, cause, ..
                } => println!("  dropped set {set} of period {period}: {cause}"),
                Output::Fatal(kind) => return Err(format!("fatal: {kind}").into()),
                Output::EndOfStream => {
                    println!("end of stream, {discontinuities} discontinuity marker(s)");
                    for (id, (count, ticks)) in &samples {
                        println!("  track {id}: {count} samples, {ticks} ticks");
                    }
                    return Ok(());
                }
                _ => {}
            }
        }
        let Some(action) = pending.pop_front() else {
            break;
        };
        now_us += 1_000;
        let outcome: Result<(), Error> = match action.id() {
            None => match read_mpd(&root, action.url().as_str()) {
                Ok(body) => client.on_mpd(&body, now(now_us)),
                Err(_) => return Err("the MPD could not be read".into()),
            },
            Some(id) => match read(
                &root,
                action.url().as_str(),
                action.byte_range().map(|s| (s.offset(), s.len())),
            ) {
                Ok(body) => match id {
                    ResourceId::Init { .. } => client.on_init(id, &body, now(now_us)),
                    ResourceId::Index { .. } => client.on_index(id, &body, now(now_us)),
                    _ => client.on_segment(id, &body, now(now_us)),
                },
                Err(failure) => {
                    if let FailureClass::Retry { .. } =
                        client.on_failure(id, failure, now(now_us))?
                    {
                        client.retry(id, now(now_us));
                    }
                    Ok(())
                }
            },
        };
        if let Err(Error::Rejected { id, class, .. }) = &outcome
            && let FailureClass::Retry { .. } = class
        {
            client.retry(*id, now(now_us));
        } else {
            outcome?;
        }
    }
    Err("the presentation did not finish".into())
}
