use broadcast_core::Profile;
use broadcast_hls::limits::Limits;
use hls_runtime::client::{ClientBounds, HlsClient, HlsClientConfig};
use test_harness::growth::assert_linear;
use url::Url;

const MAP_URI_PADDING: usize = 512;
const PLAYLIST_BYTES: usize = 64 << 20;
const RANGED_MAP_PADDING: usize = 32;
const RANGE_BYTES: usize = 100;

fn client() -> HlsClient {
    let config = HlsClientConfig::new(
        Url::parse("http://fixture/index.m3u8").unwrap(),
        test_harness::collect::ts_limits(),
        Limits::for_profile(Profile::Server).with_max_playlist_bytes(PLAYLIST_BYTES),
        ClientBounds::for_profile(Profile::Headend),
        isobmff::limits::Limits::for_profile(Profile::Server),
    );
    HlsClient::new(config)
}

fn read(client: &mut HlsClient, text: &str) {
    client.on_playlist(text.as_bytes()).expect("playlist");
}

#[test]
fn client_map_entries_are_linear_in_distinct_maps() {
    assert_linear(
        "a playlist of n segments, each with its own large EXT-X-MAP",
        200,
        |maps| {
            let mut text = String::from("#EXTM3U\n#EXT-X-VERSION:6\n#EXT-X-TARGETDURATION:1\n");
            for index in 0..maps {
                text.push_str(&format!(
                    "#EXT-X-MAP:URI=\"init-{}-{}.mp4\"\n#EXTINF:1,\ns{index}.m4s\n",
                    index,
                    "a".repeat(MAP_URI_PADDING)
                ));
            }
            text.push_str("#EXT-X-ENDLIST\n");
            (client(), text)
        },
        |(mut client, text)| read(&mut client, &text),
    );
}

#[test]
fn client_prune_keeps_distinct_maps_linear_with_byte_ranges() {
    assert_linear(
        "pruning n byte-ranged distinct maps",
        500,
        |maps| {
            let mut text = String::from("#EXTM3U\n#EXT-X-VERSION:6\n#EXT-X-TARGETDURATION:1\n");
            for index in 0..maps {
                text.push_str(&format!(
                    "#EXT-X-MAP:URI=\"{}-init-{}.mp4\"\n#EXT-X-BYTERANGE:{RANGE_BYTES}\n#EXTINF:1,\ns{index}.m4s\n",
                    "a".repeat(RANGED_MAP_PADDING),
                    index
                ));
            }
            text.push_str("#EXT-X-ENDLIST\n");
            (client(), text)
        },
        |(mut client, text)| read(&mut client, &text),
    );
}
