use broadcast_core::Profile;
use broadcast_hls::limits::Limits;
use hls_runtime::client::{ClientBounds, HlsClient, HlsClientConfig};
use std::time::{Duration, Instant};
use url::Url;

/// Reads a playlist of `maps` segments, each with its own large `EXT-X-MAP`.
fn read_distinct_maps(maps: usize) -> Duration {
    let mut text = String::from("#EXTM3U\n#EXT-X-VERSION:6\n#EXT-X-TARGETDURATION:1\n");
    for index in 0..maps {
        text.push_str(&format!(
            "#EXT-X-MAP:URI=\"init-{}-{}.mp4\"\n#EXTINF:1,\ns{index}.m4s\n",
            index,
            "a".repeat(512)
        ));
    }
    text.push_str("#EXT-X-ENDLIST\n");
    let config = HlsClientConfig::new(
        Url::parse("http://fixture/index.m3u8").unwrap(),
        test_harness::collect::ts_limits(),
        Limits::for_profile(Profile::Server).with_max_playlist_bytes(64 << 20),
        ClientBounds::for_profile(Profile::Headend),
        isobmff::limits::Limits::for_profile(Profile::Server),
    );
    let mut client = HlsClient::new(config);
    let started = Instant::now();
    client.on_playlist(text.as_bytes()).expect("playlist");
    started.elapsed()
}

/// Four times the maps must cost well under the sixteenfold a quadratic read
/// would: both runs share the machine's load, so the ratio holds where a fixed
/// wall-clock bound flakes.
#[test]
fn client_map_entries_are_linear_in_distinct_maps() {
    let small = read_distinct_maps(5_000);
    let large = read_distinct_maps(20_000);
    eprintln!("distinct maps: 5000 in {small:?}, 20000 in {large:?}");
    assert!(
        large < small * 8 + Duration::from_millis(200),
        "4x the maps took {large:?} against {small:?}: not linear"
    );
    assert!(
        large < Duration::from_secs(60),
        "client took {large:?} to read 20000 distinct maps"
    );
}

#[test]
fn client_prune_keeps_distinct_maps_linear_with_byte_ranges() {
    let maps = 100_000;
    let mut text = String::from("#EXTM3U\n#EXT-X-VERSION:6\n#EXT-X-TARGETDURATION:1\n");
    for index in 0..maps {
        text.push_str(&format!(
            "#EXT-X-MAP:URI=\"{}-init-{}.mp4\"\n#EXT-X-BYTERANGE:100\n#EXTINF:1,\ns{index}.m4s\n",
            "a".repeat(32),
            index
        ));
    }
    text.push_str("#EXT-X-ENDLIST\n");
    let config = HlsClientConfig::new(
        Url::parse("http://fixture/index.m3u8").unwrap(),
        test_harness::collect::ts_limits(),
        Limits::for_profile(Profile::Server).with_max_playlist_bytes(64 << 20),
        ClientBounds::for_profile(Profile::Headend),
        isobmff::limits::Limits::for_profile(Profile::Server),
    );
    let mut client = HlsClient::new(config);
    let started = Instant::now();
    client.on_playlist(text.as_bytes()).expect("playlist");
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(30),
        "client took {elapsed:?} pruning {maps} byte-ranged maps"
    );
}
