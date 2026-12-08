//! Read the SCTE-35 `EXT-X-DATERANGE` cues of a media playlist, then build an
//! HLS Interstitial date range and render it as a tag line.
//!
//! The playlist is the committed hand-built fixture that carries a
//! `SCTE35-OUT`/`SCTE35-IN` pair, as Apple's timed-metadata guide lays them
//! out.
//!
//! Run with `cargo run -p broadcast-hls --example daterange`.

use broadcast_common::bounded::{Limit, read_file_bounded_string};
use broadcast_hls::limits::Limits;
use broadcast_hls::{
    DateRange, DecimalSeconds, INTERSTITIAL_ASSET_URI, INTERSTITIAL_CLASS, MediaPlaylist,
    ProgramDateTime, Scte35Kind,
};

const PLAYLIST_LIMIT: Limit = Limit::new("HLS media playlist", 1 << 20);

const LIMITS: Limits = Limits::for_profile(broadcast_core::Profile::Headend)
    .with_max_playlist_bytes(1 << 20)
    .with_max_segments(10_000)
    .with_max_segment_bytes(16 << 20);

const DATERANGE_PREFIX: &str = "#EXT-X-DATERANGE:";

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = test_fixtures::path("hls/handbuilt/daterange-scte35-media.m3u8");
    let text = read_file_bounded_string(&path, PLAYLIST_LIMIT)?;
    let playlist = MediaPlaylist::parse(&text, &LIMITS)?;

    for segment in &playlist.segments {
        for line in segment
            .pre_tags
            .iter()
            .filter(|t| t.starts_with(DATERANGE_PREFIX))
        {
            let range = DateRange::parse_tag_line(line)?;
            let (kind, message): (Scte35Kind, Vec<u8>) =
                range.scte35().ok_or("a date range without SCTE-35")?;
            println!(
                "before {}: {} {} ({} bytes of splice_info_section), start {:?}, planned {:?}",
                segment.uri,
                range.id(),
                kind,
                message.len(),
                range.start_text(),
                range.planned_duration()
            );
            assert_eq!(DateRange::parse_tag_line(&range.to_tag_line()?)?, range);
        }
    }

    let mut interstitial = DateRange::new("ad-break-1")?
        .with_class(INTERSTITIAL_CLASS)?
        .with_start(ProgramDateTime::parse("2026-01-01T12:00:00Z")?)
        .with_duration(DecimalSeconds::new(30.0)?);
    interstitial
        .set_quoted_client_attr(INTERSTITIAL_ASSET_URI, Some("https://ads.example/ad.m3u8"))?;
    println!("{}", interstitial.to_tag_line()?);
    Ok(())
}
