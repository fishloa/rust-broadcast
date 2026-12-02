//! `sdp_track` over every SDP fixture in the repository
//! (`test_fixtures::sdp_track_fixtures`) against the recorded interpretation in
//! `fixtures/golden/sdp-tracks/transmux.txt`: the one reading of an `m=` section
//! every RTSP, RTP and WHIP source shares. A diff is the interpretation changing
//! and needs a reason; regenerate with `REGENERATE_SDP_TRACKS_GOLDEN=1` (refused
//! when `CI` is set).
#![cfg(feature = "std")]

use std::fmt::Write;

use transmux::rtp_sdp::sdp_track;

const GOLDEN: &str = "golden/sdp-tracks/transmux.txt";
const REGENERATE_ENV: &str = "REGENERATE_SDP_TRACKS_GOLDEN";

fn render(name: &str, sdp: &[u8]) -> String {
    let mut out = format!("== {name}\n");
    match sdp_types::Session::parse(sdp) {
        Err(error) => writeln!(out, "unparsable: {error}").expect("write to a String"),
        Ok(session) => {
            for (index, media) in crate::sdp_session::medias_of_wire(&session)
                .iter()
                .enumerate()
            {
                let track = test_fixtures::without_default_reserved_debug(&format!(
                    "{:?}",
                    sdp_track(media)
                ));
                writeln!(out, "media {index}: {track}").expect("write to a String");
            }
        }
    }
    out
}

#[test]
fn every_sdp_fixture_matches_the_recorded_interpretation() {
    let rendered: String = test_fixtures::sdp_track_fixtures()
        .iter()
        .map(|(name, body)| render(name, body))
        .collect();
    let path = test_fixtures::path(GOLDEN);
    if std::env::var(REGENERATE_ENV).ok().as_deref() == Some("1") {
        assert!(std::env::var("CI").is_err(), "refuse to regenerate in CI");
        std::fs::write(&path, &rendered).expect("write the golden");
        return;
    }
    let expected = std::fs::read_to_string(&path).expect("read the golden");
    assert_eq!(rendered, expected, "{GOLDEN} differs");
}

#[test]
fn the_golden_records_playable_and_unplayable_sections() {
    let rendered: String = test_fixtures::sdp_track_fixtures()
        .iter()
        .map(|(name, body)| render(name, body))
        .collect();
    assert!(rendered.contains(": Some(SdpTrack"), "a playable section");
    assert!(rendered.contains(": None"), "an unplayable section");
}
