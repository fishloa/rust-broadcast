//! Parse a real Smooth Streaming client Manifest — ffmpeg's own
//! `smoothstreaming` muxer output, a committed fixture — into the typed model,
//! and render it back.
//!
//! Run with `cargo run -p broadcast-smooth --example parse_manifest`.

use broadcast_common::bounded::{Limit, read_file_bounded_string};
use broadcast_common::xml_chars::XmlLimits;
use broadcast_smooth::{SmoothLimits, SmoothManifest};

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

fn main() {
    let path = test_fixtures::path("smooth/av/Manifest");
    let xml = read_file_bounded_string(&path, MANIFEST_LIMIT)
        .expect("read the committed Smooth manifest fixture");

    let manifest = SmoothManifest::parse(&xml, LIMITS).expect("valid client manifest");
    println!(
        "version {}.{} timescale {} duration {:?} live {}",
        manifest.major_version,
        manifest.minor_version,
        manifest.timescale,
        manifest.duration,
        manifest.is_live
    );
    for stream in &manifest.streams {
        println!(
            "  {} stream ({} qualities, url {:?})",
            stream.stream_type.name(),
            stream.qualities.len(),
            stream.url
        );
        for quality in &stream.qualities {
            println!(
                "    {} bps {} {} bytes of CodecPrivateData",
                quality.bitrate,
                quality.four_cc,
                quality.codec_private_data.len()
            );
        }
        let chunks = stream
            .enumerate_chunks(LIMITS.max_chunk_run)
            .expect("bounded chunk timeline");
        println!("    {} fragments", chunks.len());
    }

    assert_eq!(
        SmoothManifest::parse(&manifest.to_xml().expect("render"), LIMITS).expect("re-parse"),
        manifest,
        "the model round-trips through the serializer"
    );
}
