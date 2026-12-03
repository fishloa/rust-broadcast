//! Convert the real CEA-608 CC1 fixture (`fixtures/captions/cea608-cc1-synthetic.txt`)
//! to a standalone WebVTT document, using `caption_convert::Cea608ToWebVtt`
//! -- a raw-`cc_data()`-bytes-in wrapper over `timed-metadata`'s
//! roll-up/pop-on/paint-on cue extraction (issue #568).
//!
//! Run with `cargo run -p caption-convert --example cc_to_webvtt`.

use broadcast_common::bounded::{Limit, read_file_bounded_string};
use caption_convert::Cea608ToWebVtt;
use cc_data::decode::Cea608Channel;

/// A whole caption fixture: a text table of caption triplets, hundreds of
/// kilobytes at most.
const CAPTION_FIXTURE_LIMIT: Limit = Limit::new("caption fixture", 4 * 1024 * 1024);

fn fixture_path() -> std::path::PathBuf {
    test_fixtures::path("captions/cea608-cc1-synthetic.txt")
}

/// Parse the fixture into `(pts_90k, cc_data_bytes)` frames, skipping
/// comment/blank lines -- the same format `timed-metadata`'s own fixture
/// test uses (see its doc comment for the fixture's provenance).
fn load_frames() -> Vec<(u64, Vec<u8>)> {
    let text = read_file_bounded_string(&fixture_path(), CAPTION_FIXTURE_LIMIT)
        .expect("read cea608-cc1-synthetic.txt fixture");
    let mut frames = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let pts: u64 = parts
            .next()
            .expect("pts field")
            .parse()
            .expect("pts is a u64");
        let hex = parts.next().expect("hex field");
        let bytes = hex::decode(hex).expect("valid hex");
        frames.push((pts, bytes));
    }
    frames
}

fn main() {
    let frames = load_frames();
    println!("loaded {} cc_data() frames from the fixture", frames.len());

    let mut conv = Cea608ToWebVtt::new(Cea608Channel::Cc1);
    for (pts, bytes) in &frames {
        conv.push_cc_data(*pts, bytes)
            .expect("valid cc_data() Table B.9 bytes");
    }
    conv.finalize(45_000);

    let vtt = conv.into_webvtt().text;
    println!("--- WebVTT ---\n{vtt}");
}
