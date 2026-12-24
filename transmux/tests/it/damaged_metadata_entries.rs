//! A malformed `camm` or `j2ki` sample entry keeps its track: the entry stays
//! opaque, as a `g719` or `av3a` one does, rather than failing the whole
//! `stsd`.

use test_harness::collect::{CollectMode, media_from_mp4};

fn shrink_first_entry(bytes: &mut [u8], code: &[u8; 4], to: u32) {
    let size_at = (0..bytes.len() - 20)
        .filter(|&i| &bytes[i..i + 4] == b"stsd")
        .map(|i| i + 12)
        .find(|&at| &bytes[at + 4..at + 8] == code)
        .expect("an stsd holding the entry");
    bytes[size_at..size_at + 4].copy_from_slice(&to.to_be_bytes());
}

#[test]
fn a_camm_entry_too_short_for_its_fields_keeps_the_track() {
    let mut bytes = test_fixtures::read("camm/camm-mapillary.mp4");
    let whole = media_from_mp4(&bytes, CollectMode::Seekable).expect("fixture");
    shrink_first_entry(&mut bytes, b"camm", 12);
    let damaged = media_from_mp4(&bytes, CollectMode::Seekable).expect("damaged entry");
    assert_eq!(damaged.tracks.len(), whole.tracks.len());
    assert_eq!(damaged.skipped.len(), whole.skipped.len());
}

#[test]
fn a_j2ki_entry_too_short_for_its_fields_keeps_the_track() {
    let mut bytes = test_fixtures::read("j2k/j2is.heif");
    let whole = media_from_mp4(&bytes, CollectMode::Seekable).expect("fixture");
    shrink_first_entry(&mut bytes, b"j2ki", 12);
    let damaged = media_from_mp4(&bytes, CollectMode::Seekable).expect("damaged entry");
    assert_eq!(damaged.tracks.len(), whole.tracks.len());
    assert_eq!(damaged.skipped.len(), whole.skipped.len());
}
