//! Parse an `#EXTM3U` Media Playlist back into structured fields — the
//! symmetric inverse of [`broadcast_hls::MediaPlaylist::to_m3u8`] (RFC 8216
//! §4.3 / RFC 8216bis).
//!
//! Run with `cargo run -p broadcast-hls --example parse_playlist`.

use broadcast_hls::MediaPlaylist;
use broadcast_hls::limits::Limits;

const PLAYLIST: &str = "#EXTM3U\n\
#EXT-X-VERSION:3\n\
#EXT-X-TARGETDURATION:10\n\
#EXT-X-MEDIA-SEQUENCE:0\n\
#EXTINF:9.009,\n\
seg0.m4s\n\
#EXTINF:9.009,\n\
seg1.m4s\n\
#EXTINF:3.003,\n\
seg2.m4s\n\
#EXT-X-ENDLIST\n";

fn main() {
    let limits = Limits::for_profile(broadcast_core::Profile::Headend)
        .with_max_playlist_bytes(1 << 20)
        .with_max_segments(10_000)
        .with_max_segment_bytes(16 << 20);
    let playlist = MediaPlaylist::parse(PLAYLIST, &limits).expect("valid playlist");

    println!("version: {}", playlist.version);
    println!("target_duration: {}", playlist.target_duration);
    println!("segments: {}", playlist.segments.len());
    for seg in &playlist.segments {
        println!("  {} ({:.3}s)", seg.uri, seg.duration);
    }
    assert!(playlist.endlist);

    // Round-trip: a second parse of the rendered output equals the first.
    assert_eq!(
        MediaPlaylist::parse(&playlist.to_m3u8().unwrap(), &limits).unwrap(),
        playlist
    );
}
