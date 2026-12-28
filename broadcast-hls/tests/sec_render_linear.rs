use broadcast_hls::{DecimalSeconds, MediaPlaylist, MediaSegment};
use test_harness::growth::assert_linear;

const KEY_URI_PADDING: usize = 256;

fn keyed_playlist(segments: usize) -> (MediaPlaylist, String) {
    let mut playlist = MediaPlaylist {
        target_duration: 1,
        ..Default::default()
    };
    let mut expected = String::new();
    for index in 0..segments {
        let uri = format!("key-{}-{}.bin", index, "a".repeat(KEY_URI_PADDING));
        let key_line = format!("#EXT-X-KEY:METHOD=AES-128,URI=\"{uri}\"");
        playlist.segments.push(MediaSegment {
            uri: format!("s{index}.m4s"),
            duration: DecimalSeconds::new(1.0).unwrap(),
            pre_tags: vec![key_line.clone()],
            ..Default::default()
        });
        expected.push_str(&key_line);
        expected.push_str("\n#EXTINF:1,\n");
        expected.push_str(&format!("s{index}.m4s\n"));
    }
    (playlist, expected)
}

#[test]
fn media_playlist_render_validates_keys_once_per_segment() {
    let (playlist, expected) = keyed_playlist(50);
    let want = format!("{}{expected}", playlist.render_header().unwrap());
    assert_eq!(
        playlist.to_m3u8().expect("render"),
        want,
        "rendered playlist changed"
    );
}

#[test]
fn media_playlist_render_work_is_linear_in_segments() {
    assert_linear(
        "rendering n keyed segments",
        200,
        |segments| keyed_playlist(segments).0,
        |playlist| {
            playlist.to_m3u8().expect("render");
        },
    );
}

#[test]
fn rendering_a_range_is_the_same_text_and_linear_in_segments() {
    let (playlist, expected) = keyed_playlist(50);
    assert_eq!(playlist.render_segments(0..50).expect("render"), expected);
    let one_by_one: String = (20..50)
        .map(|index| playlist.render_segment(index).expect("render"))
        .collect();
    assert_eq!(
        playlist.render_segments(20..50).expect("render"),
        one_by_one
    );
    assert!(playlist.render_segments(49..51).is_err());

    assert_linear(
        "rendering the second half of n keyed segments",
        200,
        |segments| keyed_playlist(segments).0,
        |playlist| {
            let len = playlist.segments.len();
            playlist.render_segments(len / 2..len).expect("render");
        },
    );
}
