#![no_main]

use libfuzzer_sys::fuzz_target;

#[path = "../support/doctor_text.rs"]
mod doctor_text;

// Fuzz `media_doctor::check_hls_playlist` — the validator built on top of
// `broadcast_hls::MediaPlaylist::parse` / `MasterPlaylist::parse` — on
// arbitrary UTF-8 text. Must not panic on any input, however malformed or
// adversarial.
const LIMITS: broadcast_hls::limits::Limits =
    broadcast_hls::limits::Limits::for_profile(broadcast_core::Profile::Headend)
        .with_max_playlist_bytes(1 << 20)
        .with_max_segments(1 << 20)
        .with_max_segment_bytes(usize::MAX);

fuzz_target!(|data: &[u8]| doctor_text::check_text(data, |text, report| {
    media_doctor::check_hls_playlist(text, report, &LIMITS)
}));
