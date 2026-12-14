//! Cross-reload HLS rules, exercised by sliding the RFC §9.2 live Media
//! Playlist into successive windows and introducing one violation per test.
//!
//! Oracle: Apple's `mediastreamvalidator` needs a served live playlist that
//! actually changes between reloads; `test_fixtures::process::msv` replays one
//! static playlist per run and cannot serve successive windows. These rules
//! are therefore checked against RFC 8216bis §6.2.1/§6.2.2 alone, with no
//! claimed tool agreement.

use broadcast_hls::{MediaPlaylist, MediaSequence, PlaylistType};
use media_doctor::{HlsReloadLimits, HlsReloadState};

fn limits() -> HlsReloadLimits {
    HlsReloadLimits::for_profile(broadcast_core::Profile::Embedded)
}

fn base() -> MediaPlaylist {
    let path = test_fixtures::require("hls/spec/9.2-live-media-playlist-https.m3u8", "hls_reload")
        .unwrap_or_else(|| panic!("missing live Media fixture"));
    let text = std::fs::read_to_string(path).expect("read live Media fixture");
    MediaPlaylist::parse(&text, &test_harness::limits::hls()).expect("parse live Media fixture")
}

fn two_windows() -> (MediaPlaylist, MediaPlaylist) {
    let first = base();
    let mut second = first.clone();
    second.msn = MediaSequence::new(first.msn.value() + 1);
    second.segments = first.segments[1..].to_vec();
    (first, second)
}

fn rules(first: &MediaPlaylist, second: &MediaPlaylist) -> Vec<String> {
    let mut state = HlsReloadState::new(limits());
    let _ = state.observe(first);
    state
        .observe(second)
        .into_iter()
        .map(|finding| finding.rule_id)
        .collect()
}

#[test]
fn unedited_sliding_windows_have_no_findings() {
    let (first, second) = two_windows();
    let mut state = HlsReloadState::new(limits());
    assert!(state.observe(&first).is_empty());
    assert!(
        state.observe(&second).is_empty(),
        "the RFC's own sliding window must be clean"
    );
    assert_eq!(state.reloads(), 2);
}

#[test]
fn decreasing_media_sequence_is_flagged() {
    let (first, second) = two_windows();
    let mut bad = second.clone();
    bad.msn = MediaSequence::new(first.msn.value() - 1);
    assert!(rules(&first, &bad).contains(&"hls-reload-media-sequence".to_string()));
}

#[test]
fn decreasing_discontinuity_sequence_is_flagged() {
    let (mut first, mut second) = two_windows();
    first.discontinuity_sequence = 1;
    second.discontinuity_sequence = 0;
    assert!(rules(&first, &second).contains(&"hls-reload-discontinuity-sequence".to_string()));
}

#[test]
fn discontinuity_sequence_increase_without_a_leaving_tag_is_flagged() {
    let (first, mut second) = two_windows();
    second.discontinuity_sequence = first.discontinuity_sequence + 1;
    assert!(rules(&first, &second).contains(&"hls-reload-discontinuity-sequence".to_string()));
}

#[test]
fn discontinuity_sequence_tracks_a_leaving_discontinuity() {
    let (mut first, mut second) = two_windows();
    first.segments[0].discontinuous = true;
    second.discontinuity_sequence = first.discontinuity_sequence + 1;
    let mut state = HlsReloadState::new(limits());
    let _ = state.observe(&first);
    assert!(
        state.observe(&second).is_empty(),
        "a discontinuity tag leaving the window may increase DSN"
    );
}

#[test]
fn changed_segment_identity_is_flagged() {
    let (first, second) = two_windows();
    let mut bad = second.clone();
    bad.segments.first_mut().expect("segment").uri = "changed.ts".into();
    assert!(rules(&first, &bad).contains(&"hls-reload-segment-immutable".to_string()));
}

#[test]
fn changed_target_duration_is_flagged() {
    let (first, mut second) = two_windows();
    second.target_duration = first.target_duration + 1;
    assert!(rules(&first, &second).contains(&"hls-reload-target-duration".to_string()));
}

#[test]
fn removal_out_of_order_is_flagged() {
    let (first, second) = two_windows();
    let mut bad = second.clone();
    bad.msn = first.msn;
    assert!(rules(&first, &bad).contains(&"hls-reload-removal-order".to_string()));
}

#[test]
fn endlist_removal_is_flagged() {
    let (first, mut second) = two_windows();
    let mut first = first;
    first.endlist = true;
    second.endlist = false;
    assert!(rules(&first, &second).contains(&"hls-reload-endlist-stable".to_string()));
}

#[test]
fn event_playlist_may_only_append() {
    let (first, second) = two_windows();
    let mut first = first;
    first.playlist_type = Some(PlaylistType::Event);
    let mut second = second;
    second.playlist_type = Some(PlaylistType::Event);
    assert!(rules(&first, &second).contains(&"hls-reload-event-append-only".to_string()));
}

#[test]
fn vod_playlist_may_not_change() {
    let (first, second) = two_windows();
    let mut first = first;
    first.playlist_type = Some(PlaylistType::Vod);
    let mut second = second;
    second.playlist_type = Some(PlaylistType::Vod);
    assert!(rules(&first, &second).contains(&"hls-reload-vod-immutable".to_string()));
}

#[cfg(feature = "metrics")]
#[test]
fn watch_state_reports_reload_findings_through_the_metrics_snapshot() {
    let (first, second) = two_windows();
    let mut bad = second.clone();
    bad.target_duration = first.target_duration + 1;
    let limits = media_doctor::WatchLimits::for_profile(broadcast_core::Profile::Embedded);
    let mut state = media_doctor::WatchState::new(limits);
    let _ = state.observe_hls_reload(&first);
    let findings = state.observe_hls_reload(&bad);
    assert!(
        findings
            .iter()
            .any(|f| f.rule_id == "hls-reload-target-duration")
    );
    let snapshot = state.snapshot();
    assert_eq!(snapshot.hls_reload_reloads, 2);
    assert_eq!(snapshot.hls_reload_findings, 1);
    let text = media_doctor::render_metrics(&state);
    assert!(
        text.contains("media_doctor_hls_reload_findings_total 1"),
        "{text}"
    );
}

#[test]
fn caller_tracking_limit_is_reported() {
    let (first, second) = two_windows();
    let small = limits().with_max_tracked_segments(1);
    let mut state = HlsReloadState::new(small);
    let _ = state.observe(&first);
    let findings = state.observe(&second);
    assert!(
        findings.iter().any(|f| f.rule_id == "hls-reload-limit"),
        "the caller's tracking bound must be reported: {findings:?}"
    );
}
