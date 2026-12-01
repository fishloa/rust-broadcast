use broadcast_hls::limits::Limits;

pub fn limits() -> Limits {
    Limits {
        max_playlist_bytes: 4 << 20,
        max_segments: 1_000_000,
        max_segment_bytes: 64 << 20,
    }
}
