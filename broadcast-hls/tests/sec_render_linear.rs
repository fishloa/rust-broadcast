use broadcast_hls::{DecimalSeconds, MediaPlaylist, MediaSegment};
use std::time::{Duration, Instant};

#[test]
fn media_playlist_render_validates_keys_once_per_segment() {
    let segments = 3_000;
    let mut playlist = MediaPlaylist {
        target_duration: 1,
        ..Default::default()
    };
    let mut expected = String::new();
    for index in 0..segments {
        let uri = format!("key-{}-{}.bin", index, "a".repeat(256));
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
    let started = Instant::now();
    let rendered = playlist.to_m3u8().expect("render");
    let elapsed = started.elapsed();
    let want = format!("{}{expected}", playlist.render_header().unwrap());
    assert_eq!(rendered, want, "rendered playlist changed");
    assert!(
        elapsed < Duration::from_secs(2),
        "rendering {segments} segments took {elapsed:?}"
    );
}
