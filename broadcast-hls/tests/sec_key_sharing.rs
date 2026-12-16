use broadcast_core::Profile;
use broadcast_hls::{MediaPlaylist, limits::Limits};
use test_alloc::{Snapshot, ThreadCounting};

#[global_allocator]
static ALLOC: ThreadCounting = ThreadCounting::new();

fn playlist(key: &str, segments: usize) -> String {
    let mut text = String::from("#EXTM3U\n#EXT-X-VERSION:6\n#EXT-X-TARGETDURATION:1\n");
    text.push_str(key);
    text.push('\n');
    for _ in 0..segments {
        text.push_str("#EXTINF:1,\nx\n");
    }
    text.push_str("#EXT-X-ENDLIST\n");
    text
}

fn allocations(document: &str) -> (usize, Snapshot) {
    let limits = Limits::for_profile(Profile::Server);
    let (keys, count) = ThreadCounting::measure(|| {
        MediaPlaylist::parse(document, &limits)
            .unwrap()
            .segment_key_results()
            .unwrap()
    });
    assert_eq!(keys.len(), 2_000);
    (document.len(), count)
}

#[test]
fn media_playlist_key_uri_is_shared_between_segments() {
    let key = format!("#EXT-X-KEY:METHOD=AES-128,URI=\"{}\"", "a".repeat(64 << 10));
    let document = playlist(&key, 2_000);
    let (input_bytes, count) = allocations(&document);
    assert!(
        count.bytes < 32 * input_bytes,
        "URI shape allocated {} bytes parsing {} bytes: {count:?}",
        count.bytes,
        input_bytes
    );
}

#[test]
fn media_playlist_key_format_error_is_shared_between_segments() {
    let key = format!(
        "#EXT-X-KEY:METHOD=AES-128,URI=\"key.bin\",KEYFORMAT=\"{}\"",
        "a".repeat(64 << 10)
    );
    let document = playlist(&key, 2_000);
    let (input_bytes, count) = allocations(&document);
    assert!(
        count.bytes < 32 * input_bytes,
        "KEYFORMAT shape allocated {} bytes parsing {} bytes: {count:?}",
        count.bytes,
        input_bytes
    );
}

#[test]
fn keys_at_maps_shares_one_key_across_map_lines() {
    let key = format!(
        "#EXT-X-KEY:METHOD=AES-128,URI=\"{}\"",
        "a".repeat(256 << 10)
    );
    let mut document = key;
    for index in 0..2_000 {
        document.push_str(&format!("\n#EXT-X-MAP:URI=\"init{index}.mp4\"\n"));
    }
    let (maps, count) = ThreadCounting::measure(|| MediaPlaylist::keys_at_maps(&document));
    assert_eq!(maps.len(), 2_000);
    assert!(
        count.bytes < 32 * document.len(),
        "keys_at_maps allocated {} bytes for {} bytes: {count:?}",
        count.bytes,
        document.len()
    );
}
