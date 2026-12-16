use broadcast_core::Profile;
use broadcast_hls::limits::Limits;
use hls_runtime::client::{ClientBounds, HlsClient, HlsClientConfig};
use std::time::{Duration, Instant};
use url::Url;

#[test]
fn client_map_entry_lookup_uses_shared_handles() {
    let uri = "a".repeat(64 << 10);
    let mut text =
        format!("#EXTM3U\n#EXT-X-VERSION:6\n#EXT-X-TARGETDURATION:1\n#EXT-X-MAP:URI=\"{uri}\"\n");
    for _ in 0..4_000 {
        text.push_str("#EXTINF:1,\nx\n");
    }
    text.push_str("#EXT-X-ENDLIST\n");
    let config = HlsClientConfig::new(
        Url::parse("http://fixture/index.m3u8").unwrap(),
        test_harness::collect::ts_limits(),
        Limits::for_profile(Profile::Server),
        ClientBounds::for_profile(Profile::Headend),
        isobmff::limits::Limits::for_profile(Profile::Server),
    );
    let mut client = HlsClient::new(config);
    let started = Instant::now();
    client.on_playlist(text.as_bytes()).expect("playlist");
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(2),
        "client took {elapsed:?} to read a shared 64 KiB map over 4,000 segments"
    );
}
