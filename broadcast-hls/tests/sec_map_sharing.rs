use broadcast_core::Profile;
use broadcast_hls::{MediaPlaylist, limits::Limits};
use test_alloc::{Snapshot, ThreadCounting};

#[global_allocator]
static ALLOC: ThreadCounting = ThreadCounting::new();

fn playlist(uri_len: usize, segments: usize) -> String {
    let mut text =
        String::from("#EXTM3U\n#EXT-X-VERSION:6\n#EXT-X-TARGETDURATION:1\n#EXT-X-MAP:URI=\"");
    text.push_str(&"a".repeat(uri_len));
    text.push_str("\"\n");
    for _ in 0..segments {
        text.push_str("#EXTINF:1,\nx\n");
    }
    text.push_str("#EXT-X-ENDLIST\n");
    text
}

fn allocations(uri_len: usize, segments: usize) -> (usize, Snapshot) {
    let document = playlist(uri_len, segments);
    let limits = Limits::for_profile(Profile::Server);
    let (parsed, count) =
        ThreadCounting::measure(|| MediaPlaylist::parse(&document, &limits).expect("parse"));
    assert_eq!(parsed.segments.len(), segments);
    (document.len(), count)
}

#[test]
fn media_playlist_map_is_shared_between_segments() {
    let (input_bytes, count) = allocations(256 << 10, 500);
    assert!(
        count.bytes < 8 * input_bytes,
        "allocated {} bytes parsing {} bytes: {count:?}",
        count.bytes,
        input_bytes,
    );
}
