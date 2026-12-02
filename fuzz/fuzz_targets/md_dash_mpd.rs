#![no_main]

use libfuzzer_sys::fuzz_target;

#[path = "../support/doctor_text.rs"]
mod doctor_text;

// Fuzz `media_doctor::check_dash_mpd` — the validator built on top of
// `broadcast_dash::Mpd::parse_with` — on arbitrary UTF-8 text. Must not panic on any
// input, however malformed or adversarial (including invalid XML, truncated
// documents, and legitimate MPDs with valid spec constructs like a first
// `<S>` without `@t`).
const LIMITS: broadcast_dash::limits::Limits = broadcast_dash::limits::Limits {
    max_bytes: 1 << 20,
    max_depth: 1 << 20,
    max_elements: 1 << 20,
    max_attribute_bytes: 1 << 20,
    max_attributes: 1 << 20,
    max_periods: 1 << 20,
    max_adaptation_sets: 1 << 20,
    max_representations: 1 << 20,
    max_timeline_entries: 1 << 20,
    max_base_urls: 1 << 20,
    max_segment_urls: 1 << 20,
};

fuzz_target!(|data: &[u8]| doctor_text::check_text(data, |text, report| {
    media_doctor::check_dash_mpd(text, report, &LIMITS)
}));
