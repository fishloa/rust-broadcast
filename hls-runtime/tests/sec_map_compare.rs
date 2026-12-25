use broadcast_core::Profile;
use broadcast_hls::limits::Limits;
use hls_runtime::client::{ClientBounds, HlsClient, HlsClientConfig};
use test_harness::growth::assert_linear;
use url::Url;

const URI_BYTES_PER_UNIT: usize = 1024;
const MAP_URI_BYTES_PER_UNIT: usize = 512;
const MAPS: usize = 4;

fn warmed_client() -> HlsClient {
    let config = HlsClientConfig::new(
        Url::parse("http://fixture/index.m3u8").unwrap(),
        test_harness::collect::ts_limits(),
        Limits::for_profile(Profile::Server),
        ClientBounds::for_profile(Profile::Headend),
        isobmff::limits::Limits::for_profile(Profile::Server),
    );
    let mut client = HlsClient::new(config);
    client
        .on_playlist(b"#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-ENDLIST\n")
        .expect("warmup playlist");
    client
}

#[test]
fn client_map_entry_lookup_uses_shared_handles() {
    assert_linear(
        "one shared map over n segments, map size and segments growing together",
        256,
        |size| {
            let uri = "a".repeat(size * URI_BYTES_PER_UNIT);
            let mut text = format!(
                "#EXTM3U\n#EXT-X-VERSION:6\n#EXT-X-TARGETDURATION:1\n#EXT-X-MAP:URI=\"{uri}\"\n"
            );
            for _ in 0..size {
                text.push_str("#EXTINF:1,\nx\n");
            }
            text.push_str("#EXT-X-ENDLIST\n");
            (warmed_client(), text)
        },
        |(mut client, text)| {
            client.on_playlist(text.as_bytes()).expect("playlist");
        },
    );
}

#[test]
fn client_compares_distinct_large_maps_once() {
    assert_linear(
        "four distinct large maps over n segments, map size and segments growing together",
        256,
        |size| {
            let mut text = String::from("#EXTM3U\n#EXT-X-VERSION:6\n#EXT-X-TARGETDURATION:1\n");
            for index in 0..MAPS {
                let mut uri = "a".repeat(size * MAP_URI_BYTES_PER_UNIT - 1);
                uri.push(char::from(b'b' + u8::try_from(index).expect("map count")));
                text.push_str(&format!("#EXT-X-MAP:URI=\"{uri}\"\n"));
                for segment in 0..size / MAPS {
                    text.push_str(&format!("#EXTINF:1,\ns{index}-{segment}.m4s\n"));
                }
            }
            text.push_str("#EXT-X-ENDLIST\n");
            (warmed_client(), text)
        },
        |(mut client, text)| {
            client.on_playlist(text.as_bytes()).expect("playlist");
        },
    );
}
