use broadcast_hls::limits::Limits;

pub fn limits() -> Limits {
    Limits::for_profile(broadcast_core::Profile::Headend)
        .with_max_playlist_bytes(4 << 20)
        .with_max_segments(1_000_000)
        .with_max_segment_bytes(64 << 20)
}
