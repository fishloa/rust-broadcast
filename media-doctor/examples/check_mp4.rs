//! `check_mp4` — check an MP4's codec signalling with
//! `media_doctor::check_mp4_file`.
//!
//! The file is streamed through `transmux`'s `Mp4Demux` in strict mode, one
//! bounded read at a time: the sample entries' `avcC`/`hvcC` against the
//! in-band parameter sets, and the sample-entry dimensions against the SPS.
//! Defaults to the committed fragmented `fixtures/mp4/cmaf/av-frag.mp4`; pass a
//! path to check your own file:
//!
//! ```text
//! cargo run -p media-doctor --example check_mp4 [file.mp4]
//! ```

use std::fs::File;

use media_doctor::{Report, check_mp4_file};

const FINDING_CAP: usize = 100;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = match std::env::args_os().nth(1) {
        Some(path) => std::path::PathBuf::from(path),
        None => test_fixtures::path("mp4/cmaf/av-frag.mp4"),
    };
    let mut file = File::open(&path)?;
    let len = file.metadata()?.len();
    let limits = isobmff::Limits::for_profile(broadcast_core::Profile::Headend)
        .with_max_depth(16)
        .with_max_moov_bytes(16 << 20)
        .with_max_samples_per_track(1 << 24)
        .with_max_sample_bytes(64 << 20)
        .with_max_fragment_bytes(64 << 20)
        .with_max_metadata_item_bytes(1 << 20)
        .with_max_items(1 << 12)
        .with_max_properties(1 << 12)
        .with_max_references(1 << 12)
        .with_max_fragment_samples(1 << 20)
        .with_max_item_ranges(1 << 12)
        .with_max_zero_width_trun_samples(1 << 16)
        .with_max_remembered_indexes(16)
        .with_max_carried_box_bytes(0)
        .with_max_resync_scan_bytes(1 << 20)
        .with_max_mdat_ranges_per_fragment(1 << 10)
        .with_max_top_level_boxes(1 << 16);
    let mut report = Report::with_cap(FINDING_CAP);
    check_mp4_file(
        &mut file,
        len,
        &mut report,
        limits,
        &broadcast_bitstream::vp9::Vp9Limits::for_profile(broadcast_core::Profile::Headend),
    )?;
    println!(
        "{}: {} bytes, {} finding(s)",
        path.display(),
        len,
        report.findings().len()
    );
    for finding in report.findings() {
        println!(
            "  [{}] {}: {}",
            finding.severity.name(),
            finding.rule_id,
            finding.message
        );
    }
    Ok(())
}
