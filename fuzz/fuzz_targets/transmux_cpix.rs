#![no_main]

use broadcast_cpix::{Limits, Profile, parse};
use libfuzzer_sys::fuzz_target;
use test_fixtures::fuzz::MAX_INPUT;
use transmux::cpix::{TrackFacts, plan_from_keys};

const MAX_TRACKS: usize = 8;

fn facts() -> Vec<TrackFacts> {
    vec![
        TrackFacts::new(true)
            .with_pixels(2_073_600)
            .with_hdr(false)
            .with_wcg(false)
            .with_fps(30)
            .with_bitrate(4_000_000),
        TrackFacts::new(true)
            .with_pixels(8_294_400)
            .with_hdr(true)
            .with_wcg(true)
            .with_fps(60)
            .with_bitrate(20_000_000),
        TrackFacts::new(true),
        TrackFacts::new(false).with_channels(2).with_bitrate(192_000),
        TrackFacts::new(false)
            .with_channels(8)
            .with_bitrate(20_000_000),
        TrackFacts::new(false),
        TrackFacts::new(true)
            .with_pixels(1)
            .with_hdr(false)
            .with_wcg(false)
            .with_fps(1)
            .with_bitrate(1),
        TrackFacts::new(false).with_channels(1).with_bitrate(1),
    ]
}

fuzz_target!(|data: &[u8]| {
    if data.len() > MAX_INPUT {
        return;
    }
    let limits = Limits::for_profile(Profile::Embedded);
    let Ok(mut doc) = parse(data, &limits) else {
        return;
    };
    // Canonical round-trip must preserve the typed model; signatures are
    // recorded but deliberately not emitted by the writer, and legacy UUID
    // explicitIV text is canonicalised to base64.
    let xml = doc.to_xml().expect("writer must accept parsed models");
    let reparsed = parse(&xml, &limits).expect("written XML must re-parse");
    doc.clear_signatures();
    for key in doc.content_keys_mut() {
        key.explicit_iv_is_legacy_text = false;
    }
    assert_eq!(doc, reparsed, "CPIX parse -> write -> parse must be stable");

    let keys: Vec<_> = doc
        .content_keys()
        .iter()
        .filter_map(|key| {
            broadcast_cpix::DecryptedKey::new(
                key.kid,
                broadcast_cpix::KeyBytes::new(&[0x11; 16]).ok()?,
            )
            .into()
        })
        .collect();
    let facts = facts();
    let _ = plan_from_keys(&doc, &keys, &facts[..MAX_TRACKS.min(facts.len())], &limits.xml);
});
