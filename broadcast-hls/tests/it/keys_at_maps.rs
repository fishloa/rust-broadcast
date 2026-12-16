//! `MediaPlaylist::keys_at_maps`, `MediaSegment::key_tags`,
//! `SessionKey::effective_keyformat` and `PlaylistKind::of` (issue #4233).

use broadcast_hls::{EncryptionMethod, KEYFORMAT_IDENTITY, MediaKey, MediaPlaylist, PlaylistKind};

const TYPED_TAGS: &str = "hls/handbuilt/dvr-runtime-typed-tags.m3u8";

fn uris_and_keys(input: &str) -> Vec<(String, Option<String>)> {
    MediaPlaylist::keys_at_maps(input)
        .into_iter()
        .map(|(map, key)| (map.uri, key.and_then(|k| k.uri.clone())))
        .collect()
}

#[test]
fn real_fixture_map_carries_the_key_written_before_it() {
    let input = test_fixtures::read_to_string(TYPED_TAGS);
    let maps = MediaPlaylist::keys_at_maps(&input);
    assert_eq!(maps.len(), 1, "{maps:?}");
    let (map, key) = &maps[0];
    assert_eq!(map.uri, "p4.m4s");
    assert_eq!(
        map.byte_range.map(|r| (r.length, r.offset)),
        Some((812, Some(0)))
    );
    let key = key.as_ref().expect("the key precedes the map");
    assert_eq!(key.method, EncryptionMethod::Aes128);
    assert_eq!(key.uri.as_deref(), Some("https://example.com/a.key"));
}

#[test]
fn real_fixture_segment_states_its_key_tag_verbatim() {
    let input = test_fixtures::read_to_string(TYPED_TAGS);
    let playlist = MediaPlaylist::parse(&input, &crate::support::limits()).unwrap();
    let tags: Vec<_> = playlist.segments[0].key_tags().collect();
    assert_eq!(tags.len(), 1);
    assert_eq!(
        tags[0].0,
        "#EXT-X-KEY:METHOD=AES-128,URI=\"https://example.com/a.key\""
    );
    let key = tags[0].1.as_ref().unwrap();
    assert_eq!(key.effective_keyformat(), KEYFORMAT_IDENTITY);
    assert_eq!(playlist.segments[1].key_tags().count(), 0);
}

#[test]
fn a_key_written_after_the_map_does_not_encrypt_it() {
    let input = "#EXTM3U\n#EXT-X-TARGETDURATION:4\n\
                 #EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"first\"\n\
                 #EXT-X-MAP:URI=\"init.mp4\"\n\
                 #EXT-X-KEY:METHOD=AES-128,URI=\"second\"\n\
                 #EXTINF:4.0,\ns0.m4s\n";
    let maps = MediaPlaylist::keys_at_maps(input);
    assert_eq!(maps.len(), 1);
    let key = maps[0].1.as_ref().unwrap();
    assert_eq!(key.method, EncryptionMethod::SampleAes);
    assert_eq!(key.uri.as_deref(), Some("first"));
}

#[test]
fn every_map_line_is_an_entry_even_when_it_restates_the_map() {
    let input = "#EXTM3U\n#EXT-X-TARGETDURATION:4\n\
                 #EXT-X-MAP:URI=\"a.mp4\"\n#EXTINF:4.0,\ns0.m4s\n\
                 #EXT-X-KEY:METHOD=AES-128,URI=\"k\"\n\
                 #EXT-X-MAP:URI=\"a.mp4\"\n#EXTINF:4.0,\ns1.m4s\n";
    assert_eq!(
        uris_and_keys(input),
        [
            ("a.mp4".to_string(), None),
            ("a.mp4".to_string(), Some("k".to_string())),
        ]
    );
}

#[test]
fn none_clears_and_unusable_keys_leave_the_key_in_effect() {
    let input = "#EXTM3U\n#EXT-X-TARGETDURATION:4\n\
                 #EXT-X-KEY:METHOD=AES-128,URI=\"k1\"\n\
                 #EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"skd://x\",KEYFORMAT=\"com.apple.streamingkeydelivery\"\n\
                 #EXT-X-MAP:URI=\"a.mp4\"\n#EXTINF:4.0,\ns0.m4s\n\
                 #EXT-X-KEY:METHOD=AES-128\n\
                 #EXT-X-MAP:URI=\"b.mp4\"\n#EXTINF:4.0,\ns1.m4s\n\
                 #EXT-X-KEY:METHOD=NONE\n\
                 #EXT-X-MAP:URI=\"c.mp4\"\n#EXTINF:4.0,\ns2.m4s\n";
    assert_eq!(
        uris_and_keys(input),
        [
            ("a.mp4".to_string(), Some("k1".to_string())),
            ("b.mp4".to_string(), Some("k1".to_string())),
            ("c.mp4".to_string(), None),
        ]
    );
}

#[test]
fn a_malformed_map_line_is_left_out() {
    let input = "#EXTM3U\n#EXT-X-MAP:BYTERANGE=\"1@0\"\n#EXT-X-MAP:URI=\"ok.mp4\"\n";
    assert_eq!(uris_and_keys(input), [("ok.mp4".to_string(), None)]);
}

#[test]
fn effective_keyformat_reads_the_attribute() {
    let key = MediaKey::parse(
        "METHOD=SAMPLE-AES,URI=\"skd://x\",KEYFORMAT=\"com.apple.streamingkeydelivery\"",
    )
    .unwrap();
    assert_eq!(key.effective_keyformat(), "com.apple.streamingkeydelivery");
}

#[test]
fn playlist_kind_is_multivariant_only_with_a_stream_inf_tag() {
    let master = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\nv.m3u8\n";
    assert_eq!(PlaylistKind::of(master), PlaylistKind::Multivariant);
    let media = "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXTINF:4.0,\ns.ts\n";
    assert_eq!(PlaylistKind::of(media), PlaylistKind::Media);
    assert_eq!(PlaylistKind::of(""), PlaylistKind::Media);
    assert_eq!(
        PlaylistKind::Multivariant.to_string(),
        "Multivariant Playlist"
    );
    assert_eq!(PlaylistKind::Media.name(), "Media Playlist");
}
