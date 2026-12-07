//! Seek a Matroska or WebM file to the middle of its first track and print
//! the Block the walk resumes on.
//!
//! ```text
//! cargo run -p broadcast-matroska --example seek -- fixtures/mkv/vp9-opus.webm
//! ```
//!
//! The first walk reads the file through once to learn the tracks and the last
//! Block timestamp; the seek then uses the Cues when the file has them and the
//! Cluster index the walk recorded when it does not.

use std::fs::File;
use std::process::ExitCode;

use broadcast_matroska::Limits;
use broadcast_matroska::driver::{DriverStep, FileReader};
use broadcast_matroska::reader::{Mode, SeekOutcome};

/// The caps this example reads under: its own choice, not a library default.
fn limits() -> Limits {
    Limits::for_profile(broadcast_core::Profile::Headend)
        .with_max_depth(32)
        .with_max_element_bytes(256 << 20)
        .with_max_children(1_000_000)
        .with_max_master_bytes(16 << 20)
        .with_max_tracks(256)
        .with_max_lace_frames(256)
        .with_max_cues(1_000_000)
        .with_max_clusters(1_000_000)
        .with_max_block_header_bytes(64 << 10)
        .with_max_read_bytes(1 << 20)
        .with_max_resync_bytes(1 << 20)
}

fn main() -> ExitCode {
    let Some(path) = std::env::args().nth(1) else {
        eprintln!("usage: seek <file.mkv|file.webm>");
        return ExitCode::FAILURE;
    };
    match run(&path) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("seek: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run(path: &str) -> Result<(), Box<dyn std::error::Error>> {
    let mut driver = FileReader::new(File::open(path)?, Mode::Strict, limits())?;
    let mut track = None;
    let mut last_timestamp = 0i64;
    loop {
        match driver.step()? {
            DriverStep::Tracks { tracks, .. } => {
                track = tracks.first().map(|info| info.track_number());
            }
            DriverStep::Block(block) if Some(block.track) == track => {
                last_timestamp = last_timestamp.max(block.timestamp);
            }
            DriverStep::Done => break,
            _ => {}
        }
    }
    let track = track.ok_or("the file has no tracks")?;
    let target = last_timestamp / 2;

    let outcome: SeekOutcome = driver.seek_to(track, target)?;
    println!(
        "seek track {track} to tick {target}: cluster at byte {} (tick {}) found by {}",
        outcome.offset, outcome.timestamp, outcome.method
    );
    loop {
        match driver.step()? {
            DriverStep::Block(block) if block.track == track => {
                println!(
                    "resumed on block tick={} keyframe={} bytes={}",
                    block.timestamp,
                    block.keyframe,
                    block.frame.len()
                );
                return Ok(());
            }
            DriverStep::Done => return Err("no block of the track after the seek".into()),
            _ => {}
        }
    }
}
