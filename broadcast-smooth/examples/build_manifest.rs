//! Build a live/DVR client Manifest from the typed model — including the
//! `IsLive`/`DVRWindowLength`/`LookAheadFragmentCount` attributes and a
//! `Protection`/`ProtectionHeader` — and render it.
//!
//! Run with `cargo run -p broadcast-smooth --example build_manifest`.

use broadcast_common::bounded::{Limit, read_file_bounded_string};
use broadcast_common::xml_chars::XmlLimits;
use broadcast_smooth::{C, SmoothLimits, SmoothManifest, StreamIndex, StreamType};

const MAX_MANIFEST_BYTES: usize = 4 << 20;

const MANIFEST_LIMIT: Limit = Limit::new("Smooth manifest", MAX_MANIFEST_BYTES as u64);

const MAX_CODEC_PRIVATE_DATA_HEX_LEN: usize = 65_536;

const LIMITS: SmoothLimits = SmoothLimits::for_profile(broadcast_core::Profile::Headend)
    .with_xml(
        XmlLimits::for_profile(broadcast_core::Profile::Headend)
            .with_max_bytes(MAX_MANIFEST_BYTES)
            .with_max_depth(32)
            .with_max_elements(100_000)
            .with_max_attribute_bytes(2 * MAX_CODEC_PRIVATE_DATA_HEX_LEN)
            .with_max_attributes(256),
    )
    .with_max_chunk_run(100_000)
    .with_max_codec_private_data_hex_len(MAX_CODEC_PRIVATE_DATA_HEX_LEN);

/// One 2 s fragment at the 10 MHz manifest time scale.
const LIVE_FRAGMENT_TICKS: u64 = 2 * 10_000_000;
/// A 120 s DVR window.
const DVR_WINDOW_TICKS: u64 = 120 * 10_000_000;
/// Fragments the server announces ahead of the live edge.
const LOOK_AHEAD_FRAGMENTS: u32 = 2;

fn main() {
    let path = test_fixtures::path("smooth/av/Manifest");
    let vetted = SmoothManifest::parse(
        &read_file_bounded_string(&path, MANIFEST_LIMIT).expect("read the fixture"),
        LIMITS,
    )
    .expect("valid client manifest");
    let video = vetted.streams[0].qualities[0].clone();
    let protection_header: String = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "AAABAwBXAFcAVwAB//8A4wAA".to_string());

    let manifest = SmoothManifest::new(vec![
        StreamIndex::new(
            StreamType::Video,
            "QualityLevels({bitrate})/Fragments(video={start time})",
            vec![video],
        )
        .with_subtype("")
        .with_counts(6, 1)
        .with_chunks(
            (0..6u32)
                .map(|i| {
                    let chunk = C::new(LIVE_FRAGMENT_TICKS).numbered(i);
                    if i == 0 { chunk.at(0) } else { chunk }
                })
                .collect(),
        ),
    ])
    .with_duration(6 * LIVE_FRAGMENT_TICKS)
    .live(DVR_WINDOW_TICKS, LOOK_AHEAD_FRAGMENTS)
    .with_protection(protection_header);

    let xml = manifest.to_xml().expect("render");
    print!("{xml}");
    assert_eq!(
        SmoothManifest::parse(&xml, LIMITS).expect("re-parse"),
        manifest,
        "the model round-trips through the serializer"
    );
}
