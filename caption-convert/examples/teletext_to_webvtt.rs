//! Convert an EBU Teletext subtitle page (magazine 8, page 0x88) to WebVTT
//! and SRT with `caption_convert::TeletextToWebVtt`, from the 44-byte
//! teletext data fields of `fixtures/subtitles/teletext-subtitle-synthetic.txt`
//! (one `pts_90k hex` line per field).
//!
//! Run with `cargo run -p caption-convert --example teletext_to_webvtt`.

use broadcast_common::bounded::{Limit, read_file_bounded_string};
use caption_convert::TeletextToWebVtt;

const TELETEXT_FIXTURE_LIMIT: Limit = Limit::new("teletext fixture", 4 * 1024 * 1024);

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = test_fixtures::path("subtitles/teletext-subtitle-synthetic.txt");
    let text = read_file_bounded_string(&path, TELETEXT_FIXTURE_LIMIT)?;

    let mut webvtt = TeletextToWebVtt::new(8, 0x88);
    let mut srt = TeletextToWebVtt::new(8, 0x88);
    let mut last_pts = 0;
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let pts: u64 = parts.next().ok_or("pts field")?.parse()?;
        let field = hex::decode(parts.next().ok_or("hex field")?)?;
        webvtt.push_wire_fields(pts, &[&field])?;
        srt.push_wire_fields(pts, &[&field])?;
        last_pts = pts;
    }
    webvtt.finalize(last_pts + 90_000);
    srt.finalize(last_pts + 90_000);

    let vtt = webvtt.into_webvtt();
    println!("--- WebVTT ---\n{}", vtt.text);
    for item in &vtt.report.items {
        println!("not carried: {:?} x{}", item.feature, item.occurrences);
    }
    println!("--- SRT ---\n{}", srt.into_srt().text);
    Ok(())
}
