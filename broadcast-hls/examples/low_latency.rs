//! Read a Low-Latency HLS media playlist: the server-control and part
//! settings, each segment's parts, the open segment at the live edge, the
//! preload hint and the rendition reports (RFC 8216bis §4.4.3.7 to §4.4.5.4).
//!
//! The playlist is the committed hand-built fixture shaped on the draft's §9
//! low-latency example.
//!
//! Run with `cargo run -p broadcast-hls --example low_latency`.

use broadcast_common::bounded::{Limit, read_file_bounded_string};
use broadcast_hls::MediaPlaylist;
use broadcast_hls::limits::Limits;

const PLAYLIST_LIMIT: Limit = Limit::new("HLS media playlist", 1 << 20);

const LIMITS: Limits = Limits {
    max_playlist_bytes: 1 << 20,
    max_segments: 10_000,
    max_segment_bytes: 16 << 20,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = test_fixtures::path("hls/handbuilt/low-latency-parts-preload-report.m3u8");
    let text = read_file_bounded_string(&path, PLAYLIST_LIMIT)?;
    let playlist = MediaPlaylist::parse(&text, &LIMITS)?;

    let low_latency = playlist
        .low_latency
        .as_ref()
        .ok_or("the playlist declares no Low-Latency settings")?;
    println!(
        "first media sequence {}, part target {:?}, part hold back {:?}",
        playlist.msn, low_latency.part_target, low_latency.part_hold_back
    );
    for (offset, segment) in playlist.segments.iter().enumerate() {
        println!(
            "segment +{offset} {} ({}s, {} parts{})",
            segment.uri,
            segment.duration,
            segment.parts.len(),
            if segment.discontinuous {
                ", discontinuity"
            } else {
                ""
            }
        );
    }
    if let Some(open) = &playlist.open_segment {
        for part in &open.parts {
            println!(
                "open segment part {} ({}s, independent {})",
                part.uri, part.duration, part.independent
            );
        }
    }
    println!(
        "preload hint {:?} ({})",
        low_latency.preload_hint_part, low_latency.preload_hint_type
    );
    for report in &playlist.rendition_reports {
        println!(
            "rendition report {} last msn {} last part {:?}",
            report.uri, report.last_msn, report.last_part
        );
    }

    let rendered = playlist.to_m3u8()?;
    assert_eq!(MediaPlaylist::parse(&rendered, &LIMITS)?, playlist);
    Ok(())
}
