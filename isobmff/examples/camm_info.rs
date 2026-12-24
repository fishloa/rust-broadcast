//! Print every packet of a file's CAMM (camera motion metadata) track.
//!
//! ```bash
//! cargo run -p isobmff --example camm_info -- fixtures/camm/camm-mapillary.mp4
//! ```

mod support;

use std::fs::File;

use broadcast_core::Parse;
use isobmff::ReaderConfig;
use isobmff::camm::CammSample;
use isobmff::driver::{DriverStep, FileReader};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let Some(path) = std::env::args().nth(1) else {
        eprintln!("usage: camm_info <FILE>");
        std::process::exit(2);
    };
    let mut reader = FileReader::new(File::open(&path)?, ReaderConfig::new(support::limits()))?;
    let mut camm_tracks = Vec::new();
    let mut samples = Vec::new();
    loop {
        match reader.step()? {
            DriverStep::Tracks(tracks) => {
                for track in tracks {
                    if track.entries.iter().any(|e| e.fourcc == *b"camm") {
                        camm_tracks.push((track.track_id, track.timescale.get()));
                    }
                }
            }
            DriverStep::Sample(sample) => samples.push(sample),
            DriverStep::Done => break,
            _ => {}
        }
    }
    let mut data = Vec::new();
    for sample in &samples {
        let Some((_, timescale)) = camm_tracks.iter().find(|(id, _)| *id == sample.track) else {
            continue;
        };
        reader.read_sample(sample, &mut data)?;
        let parsed = CammSample::parse(&data)?;
        println!(
            "{:8.3} s type {} {}: {:?}",
            sample.decode_time as f64 / f64::from(*timescale),
            parsed.packet().packet_type(),
            parsed.packet(),
            parsed.packet()
        );
    }
    Ok(())
}
