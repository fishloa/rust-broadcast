//! Read a real multivariant playlist (Apple's BipBop TS stream, a committed
//! fixture): list its variants, I-frame variants and renditions, check its
//! group references, and render it back.
//!
//! Run with `cargo run -p broadcast-hls --example multivariant`.

use broadcast_common::bounded::{Limit, read_file_bounded_string};
use broadcast_hls::limits::Limits;
use broadcast_hls::{IFrameVariant, MasterPlaylist, MediaRendition, PlaylistSignature, Variant};

const PLAYLIST_LIMIT: Limit = Limit::new("HLS multivariant playlist", 1 << 20);

const LIMITS: Limits = Limits::for_profile(broadcast_core::Profile::Headend)
    .with_max_playlist_bytes(1 << 20)
    .with_max_segments(10_000)
    .with_max_segment_bytes(16 << 20);

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = test_fixtures::path("hls/real/bipbop-ts/master.m3u8");
    let text = read_file_bounded_string(&path, PLAYLIST_LIMIT)?;
    assert_eq!(
        PlaylistSignature::of(&text),
        PlaylistSignature::Multivariant
    );

    let master = MasterPlaylist::parse(&text, &LIMITS)?;
    master.variants.iter().for_each(print_variant);
    master.iframe_variants.iter().for_each(print_iframe_variant);
    master.media.iter().for_each(print_rendition);
    let dangling = master.dangling_group_references();
    println!("group references with no rendition: {dangling:?}");

    let rendered = master.to_m3u8()?;
    assert_eq!(MasterPlaylist::parse(&rendered, &LIMITS)?, master);
    println!(
        "rendered back to {} bytes; version {:?}",
        rendered.len(),
        master.computed_version()
    );
    Ok(())
}

fn print_variant(variant: &Variant) {
    println!(
        "variant {:>8} bit/s {:?} codecs {:?} audio group {:?} -> {}",
        variant.bandwidth, variant.resolution, variant.codecs, variant.audio, variant.uri
    );
}

fn print_iframe_variant(iframe: &IFrameVariant) {
    println!("i-frame {:>8} bit/s -> {}", iframe.bandwidth, iframe.uri);
}

fn print_rendition(rendition: &MediaRendition) {
    println!(
        "{} rendition {:?} in group {:?} language {:?} default {}",
        rendition.media_type,
        rendition.name,
        rendition.group_id,
        rendition.language,
        rendition.default
    );
}
