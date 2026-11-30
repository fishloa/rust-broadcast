//! Cut one audio elementary stream into frames with the shared sync walk.
//!
//! Usage: `cargo run -p broadcast-bitstream --example split_audio_frames -- <framing> <file>`
//! where `<framing>` is `adts` or `ac3`; e.g.
//! `fixtures/audio/aac.adts` with `adts`, which is also what it reads with no arguments.

use std::env;
use std::fs::File;
use std::io::Read;

use broadcast_bitstream::frame::{Ac3Sync, AdtsSync, FrameSync, adts_frame_payload};
use broadcast_bitstream::{Findings, split_frames_with_tail};

const DEFAULT_FRAMING: &str = "adts";
const DEFAULT_FILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../fixtures/audio/aac.adts");

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let framing = args.next().unwrap_or_else(|| DEFAULT_FRAMING.to_owned());
    let path = args.next().unwrap_or_else(|| DEFAULT_FILE.to_owned());
    let mut file = File::open(&path)?;
    let len = usize::try_from(file.metadata()?.len())?;
    let mut data = vec![0u8; len];
    file.read_exact(&mut data)?;

    match framing.as_str() {
        "adts" => {
            report::<AdtsSync>(&data, |hdr, frame| {
                format!(
                    "{} payload bytes",
                    adts_frame_payload(hdr, frame).map_or(0, |payload| payload.len())
                )
            });
        }
        "ac3" => {
            report::<Ac3Sync>(&data, |_, frame| format!("{} bytes", frame.len()));
        }
        other => return Err(format!("unknown framing {other:?}").into()),
    }
    Ok(())
}

/// Walk `data` as `F` frames, printing the first few and the totals.
fn report<F: FrameSync>(data: &[u8], describe: impl Fn(&F::Hdr, &[u8]) -> String) {
    let mut findings = Findings::new();
    let split = split_frames_with_tail::<F>(data, &mut findings);
    for (i, (start, frame, hdr)) in split.frames().iter().enumerate().take(SHOWN) {
        println!(
            "frame {i} at {start}: {} bytes, {}",
            frame.len(),
            describe(hdr, frame)
        );
    }
    println!(
        "{} frames, tail {} bytes, {} findings",
        split.frames().len(),
        split.tail_start(),
        findings.len()
    );
}

/// Frames printed in full before the totals.
const SHOWN: usize = 5;
