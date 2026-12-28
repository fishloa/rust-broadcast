//! `EXT-X-MAP` before `EXT-X-KEY` (RFC 8216bis §4.4.4.4, §4.4.4.5): a key
//! applies to a Media Initialization Section only when it precedes the map.

use broadcast_hls::{
    DecimalSeconds, MapTag, MediaKey, MediaPlaylist, MediaSegment, SharedKey, SharedMap,
};

fn round_trip(input: &str) -> (MediaPlaylist, MediaPlaylist, String) {
    let first = MediaPlaylist::parse(input, &crate::support::limits()).expect("parses");
    let text = first.to_m3u8().expect("renders");
    let second = MediaPlaylist::parse(&text, &crate::support::limits()).expect("re-parses");
    (first, second, text)
}

fn pairs(text: &str) -> Vec<(String, Option<SharedKey>)> {
    MediaPlaylist::keys_at_maps(text)
        .into_iter()
        .map(|(map, key)| (map.uri, key))
        .collect()
}

const HEADER: &str =
    "#EXTM3U\n#EXT-X-VERSION:6\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:0\n";
const KEY_A: &str = "#EXT-X-KEY:METHOD=AES-128,URI=\"a.key\",IV=0x00000000000000000000000000000001";
const KEY_B: &str = "#EXT-X-KEY:METHOD=AES-128,URI=\"b.key\",IV=0x00000000000000000000000000000002";
const KEY_NONE: &str = "#EXT-X-KEY:METHOD=NONE";
const MAP_A: &str = "#EXT-X-MAP:URI=\"init-a.mp4\"";
const MAP_B: &str = "#EXT-X-MAP:URI=\"init-b.mp4\"";

#[test]
fn map_before_key_stays_before_key_and_is_unencrypted() {
    let input = format!("{HEADER}{MAP_A}\n{KEY_A}\n#EXTINF:4,\ns0.m4s\n#EXT-X-ENDLIST\n");
    let (first, second, text) = round_trip(&input);
    assert_eq!(first, second, "{text}");
    assert!(
        text.find(MAP_A).unwrap() < text.find(KEY_A).unwrap(),
        "{text}"
    );
    assert_eq!(pairs(&text), pairs(&input));
    let p = pairs(&text);
    assert_eq!(p.len(), 1);
    assert_eq!(p[0].1, None);
}

#[test]
fn key_before_map_stays_before_map() {
    let input = format!("{HEADER}{KEY_A}\n{MAP_A}\n#EXTINF:4,\ns0.m4s\n#EXT-X-ENDLIST\n");
    let (first, second, text) = round_trip(&input);
    assert_eq!(first, second, "{text}");
    assert!(
        text.find(KEY_A).unwrap() < text.find(MAP_A).unwrap(),
        "{text}"
    );
    assert_eq!(text, input);
    assert_eq!(pairs(&text), pairs(&input));
}

#[test]
fn key_change_with_a_new_map_keeps_the_map_after_the_key_then_before_the_new_key() {
    let input = format!(
        "{HEADER}{KEY_A}\n{MAP_A}\n#EXTINF:4,\ns0.m4s\n{MAP_B}\n{KEY_B}\n#EXTINF:4,\ns1.m4s\n#EXT-X-ENDLIST\n"
    );
    let (first, second, text) = round_trip(&input);
    assert_eq!(first, second, "{text}");
    assert!(
        text.find(KEY_A).unwrap() < text.find(MAP_A).unwrap(),
        "{text}"
    );
    assert!(
        text.find(MAP_B).unwrap() < text.find(KEY_B).unwrap(),
        "{text}"
    );
    assert_eq!(pairs(&text), pairs(&input));
}

#[test]
fn key_change_without_a_new_map_leaves_the_map_before_the_key() {
    let input = format!(
        "{HEADER}{MAP_A}\n{KEY_A}\n#EXTINF:4,\ns0.m4s\n{KEY_B}\n#EXTINF:4,\ns1.m4s\n#EXT-X-ENDLIST\n"
    );
    let (first, second, text) = round_trip(&input);
    assert_eq!(first, second, "{text}");
    assert_eq!(text.matches(MAP_A).count(), 1, "{text}");
    assert!(
        text.find(MAP_A).unwrap() < text.find(KEY_A).unwrap(),
        "{text}"
    );
    assert_eq!(pairs(&text), pairs(&input));
}

#[test]
fn method_none_between_maps_and_keys_keeps_its_order() {
    let input = format!(
        "{HEADER}{MAP_A}\n{KEY_A}\n#EXTINF:4,\ns0.m4s\n{KEY_NONE}\n#EXTINF:4,\ns1.m4s\n{MAP_B}\n#EXTINF:4,\ns2.m4s\n#EXT-X-ENDLIST\n"
    );
    let (first, second, text) = round_trip(&input);
    assert_eq!(first, second, "{text}");
    assert!(
        text.find(MAP_A).unwrap() < text.find(KEY_A).unwrap(),
        "{text}"
    );
    assert!(
        text.find(KEY_NONE).unwrap() < text.find(MAP_B).unwrap(),
        "{text}"
    );
    assert_eq!(pairs(&text), pairs(&input));
}

#[test]
fn several_keys_for_one_segment_stay_after_the_map() {
    const KEY_IDENTITY: &str = "#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"skd://x\",KEYFORMAT=\"identity\",KEYFORMATVERSIONS=\"1\"";
    const KEY_WIDEVINE: &str = "#EXT-X-KEY:METHOD=SAMPLE-AES-CTR,URI=\"data://widevine\",KEYFORMAT=\"urn:uuid:edef8ba9-79d6-4ace-a3c8-27dcd51d21ed\"";
    let input = format!(
        "{HEADER}{MAP_A}\n{KEY_IDENTITY}\n{KEY_WIDEVINE}\n#EXTINF:4,\ns0.m4s\n{MAP_B}\n{KEY_IDENTITY}\n{KEY_WIDEVINE}\n#EXTINF:4,\ns1.m4s\n#EXT-X-ENDLIST\n"
    );
    let (first, second, text) = round_trip(&input);
    assert_eq!(first, second, "{text}");
    assert!(
        text.find(MAP_A).unwrap() < text.find(KEY_IDENTITY).unwrap(),
        "{text}"
    );
    assert!(
        text.rfind(MAP_B).unwrap() < text.rfind(KEY_IDENTITY).unwrap(),
        "{text}"
    );
    assert_eq!(pairs(&text), pairs(&input));
}

#[test]
fn a_map_repeated_under_a_new_key_is_written_again() {
    let input = format!(
        "{HEADER}{MAP_A}\n{KEY_A}\n#EXTINF:4,\ns0.m4s\n{KEY_B}\n{MAP_A}\n#EXTINF:4,\ns1.m4s\n#EXT-X-ENDLIST\n"
    );
    let (first, second, text) = round_trip(&input);
    assert_eq!(first, second, "{text}");
    assert!(text.contains(KEY_A) && text.contains(KEY_B), "{text}");
    assert!(
        text.find(KEY_A).unwrap() < text.find(KEY_B).unwrap(),
        "{text}"
    );
    assert!(
        text.find(MAP_A).unwrap() < text.find(KEY_A).unwrap(),
        "{text}"
    );
    assert_eq!(pairs(&text)[0].1, None);
    assert_eq!(text.matches(MAP_A).count(), 2, "{text}");
    assert_eq!(pairs(&text), pairs(&input), "{text}");
}

#[test]
fn a_playlist_that_was_right_is_byte_identical() {
    for input in [
        format!("{HEADER}{KEY_A}\n{MAP_A}\n#EXTINF:4,\ns0.m4s\n#EXT-X-ENDLIST\n"),
        format!("{HEADER}{MAP_A}\n#EXTINF:4,\ns0.m4s\n#EXT-X-ENDLIST\n"),
    ] {
        let (_, _, text) = round_trip(&input);
        assert_eq!(text, input);
    }
}

#[test]
fn the_key_of_a_map_is_the_same_before_and_after() {
    let _ = MediaKey::parse("METHOD=NONE");
    let input = format!(
        "{HEADER}{MAP_A}\n{KEY_A}\n#EXTINF:4,\ns0.m4s\n{KEY_B}\n{MAP_B}\n#EXTINF:4,\ns1.m4s\n{KEY_NONE}\n#EXTINF:4,\ns2.m4s\n#EXT-X-ENDLIST\n"
    );
    let before = pairs(&input);
    let (_, _, text) = round_trip(&input);
    assert_eq!(pairs(&text), before, "{text}");
}

#[test]
fn another_tag_between_a_map_and_its_key_does_not_encrypt_the_map() {
    const DATERANGE: &str = "#EXT-X-DATERANGE:ID=\"ad-1\",START-DATE=\"2020-01-01T00:00:00.000Z\"";
    let input =
        format!("{HEADER}{MAP_A}\n{DATERANGE}\n{KEY_A}\n#EXTINF:4,\ns0.m4s\n#EXT-X-ENDLIST\n");
    let (first, second, text) = round_trip(&input);
    assert_eq!(first, second, "{text}");
    assert_eq!(pairs(&text), pairs(&input));
    assert!(
        text.find(MAP_A).unwrap() < text.find(KEY_A).unwrap(),
        "{text}"
    );
    assert_eq!(pairs(&text)[0].1, None, "{text}");
    assert!(text.contains(DATERANGE), "{text}");
}

#[test]
fn map_key_map_keeps_only_the_last_map_after_the_key() {
    let input = format!("{HEADER}{MAP_A}\n{KEY_A}\n{MAP_B}\n#EXTINF:4,\ns0.m4s\n#EXT-X-ENDLIST\n");
    let (first, second, text) = round_trip(&input);
    assert_eq!(first, second, "{text}");
    let p = pairs(&text);
    assert_eq!(p.len(), 1, "{text}");
    assert_eq!(p[0].0, "init-b.mp4", "{text}");
    assert_eq!(p[0].1, Some(head_key_a()), "{text}");
    assert_eq!(text.matches(MAP_A).count(), 0, "{text}");
    assert!(
        text.find(KEY_A).unwrap() < text.find(MAP_B).unwrap(),
        "{text}"
    );
    assert_eq!(first.segments[0].pre_tags, vec![KEY_A.to_string()]);
}

fn head_key_a() -> SharedKey {
    MediaKey::parse(KEY_A.strip_prefix("#EXT-X-KEY:").unwrap())
        .map(SharedKey::new)
        .expect("key a parses")
}

#[test]
fn key_map_key_keeps_the_map_between_the_two_keys() {
    let input = format!("{HEADER}{KEY_A}\n{MAP_A}\n{KEY_B}\n#EXTINF:4,\ns0.m4s\n#EXT-X-ENDLIST\n");
    let (first, second, text) = round_trip(&input);
    assert_eq!(first, second, "{text}");
    assert_eq!(text, input);
    assert_eq!(pairs(&text), pairs(&input));
    let p = pairs(&text);
    assert_eq!(p.len(), 1);
    assert_eq!(
        p[0].1,
        Some(
            MediaKey::parse(KEY_A.strip_prefix("#EXT-X-KEY:").unwrap())
                .map(SharedKey::new)
                .expect("key a")
        )
    );
}

#[test]
fn two_maps_before_one_segment_write_only_the_last() {
    let input = format!("{HEADER}{MAP_A}\n{MAP_B}\n#EXTINF:4,\ns0.m4s\n#EXT-X-ENDLIST\n");
    let (first, second, text) = round_trip(&input);
    assert_eq!(first, second, "{text}");
    assert_eq!(text.matches("#EXT-X-MAP").count(), 1, "{text}");
    assert!(text.contains(MAP_B), "{text}");
    assert!(!text.contains(MAP_A), "{text}");
    assert_eq!(
        first.segments[0].map.as_ref().map(|m| m.uri.as_str()),
        Some("init-b.mp4")
    );
}

#[test]
fn a_hand_built_segment_writes_its_map_after_the_keys() {
    let key = MediaKey::parse(KEY_A.strip_prefix("#EXT-X-KEY:").unwrap()).expect("key a");
    let seg = MediaSegment {
        uri: "s0.m4s".to_string(),
        duration: DecimalSeconds::new(4.0).expect("duration"),
        map: Some(SharedMap::new(MapTag {
            uri: "init-a.mp4".to_string(),
            byte_range: None,
            extra_attrs: Vec::new(),
        })),
        pre_tags: vec![KEY_A.to_string()],
        ..Default::default()
    };
    let _ = key;
    let playlist = MediaPlaylist {
        target_duration: 4,
        segments: vec![seg],
        endlist: true,
        ..Default::default()
    };
    let text = playlist.to_m3u8().expect("renders");
    assert!(
        text.find(KEY_A).unwrap() < text.find(MAP_A).unwrap(),
        "{text}"
    );
    let parsed = MediaPlaylist::parse(&text, &crate::support::limits()).expect("re-parses");
    assert_eq!(parsed.segments, playlist.segments);
    assert_eq!(
        pairs(&text)[0].1,
        Some(SharedKey::new(
            MediaKey::parse(KEY_A.strip_prefix("#EXT-X-KEY:").unwrap()).expect("key a")
        ))
    );
}

#[test]
fn replacing_the_map_after_parsing_writes_the_new_map_at_the_recorded_place() {
    let input = format!("{HEADER}{MAP_A}\n{KEY_A}\n#EXTINF:4,\ns0.m4s\n#EXT-X-ENDLIST\n");
    let mut playlist = MediaPlaylist::parse(&input, &crate::support::limits()).expect("parses");
    playlist.segments[0].map = Some(SharedMap::new(MapTag {
        uri: "init-c.mp4".to_string(),
        byte_range: None,
        extra_attrs: Vec::new(),
    }));
    let text = playlist.to_m3u8().expect("renders");
    assert!(text.contains("#EXT-X-MAP:URI=\"init-c.mp4\""), "{text}");
    assert!(!text.contains(MAP_A), "{text}");
    assert_eq!(text.matches("#EXT-X-MAP").count(), 1, "{text}");
    assert!(
        text.find(KEY_A).unwrap() < text.find("#EXT-X-MAP:URI=\"init-c.mp4\"").unwrap(),
        "{text}"
    );
}

/// Every split of a playlist whose maps and keys change renders the same text
/// as the whole.
#[test]
fn ranges_put_together_are_the_whole_playlist() {
    let text = "#EXTM3U\n#EXT-X-VERSION:6\n#EXT-X-TARGETDURATION:4\n\
        #EXT-X-MAP:URI=\"a.mp4\"\n#EXT-X-KEY:METHOD=AES-128,URI=\"k1\"\n#EXTINF:4,\n0.m4s\n\
        #EXTINF:4,\n1.m4s\n\
        #EXT-X-MAP:URI=\"a.mp4\"\n#EXTINF:4,\n2.m4s\n\
        #EXT-X-KEY:METHOD=AES-128,URI=\"k2\"\n#EXT-X-MAP:URI=\"a.mp4\"\n#EXTINF:4,\n3.m4s\n\
        #EXT-X-MAP:URI=\"b.mp4\"\n#EXT-X-KEY:METHOD=NONE\n#EXTINF:4,\n4.m4s\n";
    let playlist = MediaPlaylist::parse(text, &test_harness::limits::hls()).expect("parse");
    let len = playlist.segments.len();
    let whole = playlist.to_m3u8().expect("render");
    let body = playlist.render_segments(0..len).expect("render");
    assert!(whole.contains(&body), "{whole}\n---\n{body}");
    for at in 0..=len {
        let first = playlist.render_segments(0..at).expect("render");
        let second = playlist.render_segments(at..len).expect("render");
        assert_eq!(first + &second, body, "{at}");
    }
}
