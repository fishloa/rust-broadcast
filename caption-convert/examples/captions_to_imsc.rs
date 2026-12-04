//! Write IMSC 1.1 Text from three sources and read what each conversion did
//! not carry: CEA-608 CC1 from `fixtures/captions/cea608-cc1-synthetic.txt`
//! (`into_imsc_text`, one region per caption-grid placement), WebVTT from
//! `fixtures/subtitles/cap.vtt` (`imsc_text_from_webvtt`) and SRT from
//! `fixtures/subtitles/sintel-en.srt` (`imsc_text_from_srt`). The conversion
//! matrix (which covers the caption sources) is consulted first, as a generic
//! dispatcher would.
//!
//! Run with `cargo run -p caption-convert --example captions_to_imsc`.

use broadcast_common::bounded::{Limit, read_file_bounded_string};
use caption_convert::{
    Cea608ToWebVtt, ConversionReport, Converted, ReportItem, SourceFormat, TargetFormat, check,
    imsc_text_from_srt, imsc_text_from_webvtt,
};
use cc_data::decode::Cea608Channel;

const FIXTURE_LIMIT: Limit = Limit::new("caption fixture", 4 * 1024 * 1024);

fn read(rel: &str) -> Result<String, Box<dyn std::error::Error>> {
    Ok(read_file_bounded_string(
        &test_fixtures::path(rel),
        FIXTURE_LIMIT,
    )?)
}

fn show(label: &str, converted: &Converted) {
    println!(
        "--- {label}: {} bytes of IMSC 1.1 Text ---",
        converted.text.len()
    );
    let report: &ConversionReport = &converted.report;
    if report.is_lossless() {
        println!("nothing dropped");
    }
    for item in &report.items {
        let item: &ReportItem = item;
        println!("not carried: {:?} x{}", item.feature, item.occurrences);
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    check(SourceFormat::Cea608, TargetFormat::ImscText)?;
    if let Err(refused) = check(SourceFormat::DvbBitmapSubtitle, TargetFormat::ImscText) {
        println!("DVB bitmap to IMSC Text: {refused}");
    }

    let mut cea608 = Cea608ToWebVtt::new(Cea608Channel::Cc1);
    for line in read("captions/cea608-cc1-synthetic.txt")?
        .lines()
        .map(str::trim)
    {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let pts: u64 = parts.next().ok_or("pts field")?.parse()?;
        cea608.push_cc_data(pts, &hex::decode(parts.next().ok_or("hex field")?)?)?;
    }
    cea608.finalize(45_000);
    let from_608 = cea608.into_imsc_text("en")?;
    show("CEA-608", &from_608);
    println!("{}", from_608.text);

    show(
        "WebVTT",
        &imsc_text_from_webvtt(&read("subtitles/cap.vtt")?, "en")?,
    );
    show(
        "SRT",
        &imsc_text_from_srt(&read("subtitles/sintel-en.srt")?, "en")?,
    );
    Ok(())
}
