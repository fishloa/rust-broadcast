//! Cross-reload HLS rules, exercised by sliding the RFC §9.2 live Media
//! Playlist into successive windows and introducing one violation per test.
//!
//! Oracle: Apple's `mediastreamvalidator` needs a served live playlist that
//! actually changes between reloads; `test_fixtures::process::msv` replays one
//! static playlist per run and cannot serve successive windows. These rules
//! are therefore checked against RFC 8216bis §6.2.1/§6.2.2 alone, with no
//! claimed tool agreement.

use std::time::Duration;

use broadcast_hls::{MediaPlaylist, MediaSequence, PlaylistType};
use media_doctor::{HlsReloadLimits, HlsReloadState};

fn limits() -> HlsReloadLimits {
    HlsReloadLimits::for_profile(broadcast_core::Profile::Embedded)
}

fn fixture(rel: &str) -> String {
    let path = test_fixtures::require(rel, "hls_reload")
        .unwrap_or_else(|| panic!("missing fixture {rel}"));
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {rel}: {e}"))
}

/// `fixtures/<rel>` or `private/fixtures/<rel>`, `None` (after a loud skip
/// line) when only the private tier holds it and that tier is unavailable.
fn private_fixture(rel: &str) -> Option<String> {
    test_fixtures::require(rel, "hls_reload")
        .map(|path| std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {rel}: {e}")))
}

fn parse(text: &str) -> MediaPlaylist {
    MediaPlaylist::parse(text, &test_harness::limits::hls())
        .unwrap_or_else(|e| panic!("parse fixture text: {e}"))
}

/// EXT-X-PLAYLIST-TYPE belongs after the #EXTM3U header.
fn with_type(text: &str, kind: &str) -> String {
    text.replacen(
        "#EXTM3U\n",
        &format!("#EXTM3U\n#EXT-X-PLAYLIST-TYPE:{kind}\n"),
        1,
    )
}

fn base() -> Option<MediaPlaylist> {
    private_fixture("hls/spec/9.2-live-media-playlist-https.m3u8").map(|text| parse(&text))
}

fn two_windows() -> Option<(MediaPlaylist, MediaPlaylist)> {
    let first = base()?;
    let mut second = first.clone();
    second.msn = MediaSequence::new(first.msn.value() + 1);
    second.segments = first.segments[1..].to_vec();
    Some((first, second))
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

/// A delta update with `skipped` present-but-unchanged segments before the
/// listed window, optionally slid by `slide` since the full playlist.
fn synthetic_delta(full: &MediaPlaylist, skipped: u64, slide: u64) -> MediaPlaylist {
    let mut delta = full.clone();
    delta.msn = MediaSequence::new(full.msn.value() + slide);
    delta.segments = full.segments[skipped as usize + slide as usize..].to_vec();
    let mut skip = parse(&delta_text(&with_can_skip(&ll_hls_text()), 1))
        .skip
        .expect("parsed SKIP");
    skip.skipped_segments = skipped;
    delta.skip = Some(skip);
    delta
}

fn rule_ids(findings: &[media_doctor::Finding]) -> Vec<String> {
    findings.iter().map(|f| f.rule_id.clone()).collect()
}

#[test]
fn unedited_sliding_windows_have_no_findings() {
    let Some((first, second)) = two_windows() else {
        return;
    };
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
    let Some((first, second)) = two_windows() else {
        return;
    };
    let mut bad = second.clone();
    bad.msn = MediaSequence::new(first.msn.value() - 1);
    assert!(rules(&first, &bad).contains(&"hls-reload-media-sequence".to_string()));
}

#[test]
fn decreasing_discontinuity_sequence_is_flagged() {
    let Some((mut first, mut second)) = two_windows() else {
        return;
    };
    first.discontinuity_sequence = 1;
    second.discontinuity_sequence = 0;
    assert!(rules(&first, &second).contains(&"hls-reload-discontinuity-sequence".to_string()));
}

#[test]
fn discontinuity_sequence_increase_without_a_leaving_tag_is_flagged() {
    let Some((first, mut second)) = two_windows() else {
        return;
    };
    second.discontinuity_sequence = first.discontinuity_sequence + 1;
    assert!(rules(&first, &second).contains(&"hls-reload-discontinuity-sequence".to_string()));
}

#[test]
fn discontinuity_sequence_tracks_a_leaving_discontinuity() {
    let Some((mut first, mut second)) = two_windows() else {
        return;
    };
    first.segments[0].discontinuous = true;
    second.discontinuity_sequence = first.discontinuity_sequence + 1;
    let mut state = HlsReloadState::new(limits());
    let _ = state.observe(&first);
    let f = state.observe(&second);
    assert!(
        f.is_empty(),
        "a discontinuity tag leaving the window may increase DSN"
    );
}

#[test]
fn changed_segment_identity_is_flagged() {
    let Some((first, second)) = two_windows() else {
        return;
    };
    let mut bad = second.clone();
    bad.segments.first_mut().expect("segment").uri = "changed.ts".into();
    let findings = rules(&first, &bad);
    assert!(findings.contains(&"hls-reload-segment-immutable".to_string()));
    assert!(!findings.contains(&"hls-reload-msn-removal-count".to_string()));
}

#[test]
fn changed_target_duration_is_flagged() {
    let Some((first, mut second)) = two_windows() else {
        return;
    };
    second.target_duration = first.target_duration + 1;
    assert!(rules(&first, &second).contains(&"hls-reload-target-duration".to_string()));
}

#[test]
fn removal_out_of_order_is_flagged() {
    let Some((first, second)) = two_windows() else {
        return;
    };
    let mut bad = second.clone();
    bad.msn = first.msn;
    assert!(rules(&first, &bad).contains(&"hls-reload-removal-order".to_string()));
}

#[test]
fn endlist_removal_is_flagged() {
    let Some((first, mut second)) = two_windows() else {
        return;
    };
    let mut first = first;
    first.endlist = true;
    second.endlist = false;
    assert!(rules(&first, &second).contains(&"hls-reload-endlist-stable".to_string()));
}

#[test]
fn event_playlist_may_only_append() {
    let Some((first, second)) = two_windows() else {
        return;
    };
    let mut first = first;
    first.playlist_type = Some(PlaylistType::Event);
    let mut second = second;
    second.playlist_type = Some(PlaylistType::Event);
    assert!(rules(&first, &second).contains(&"hls-reload-event-append-only".to_string()));
}

#[test]
fn vod_playlist_may_not_change() {
    let Some((first, second)) = two_windows() else {
        return;
    };
    let mut first = first;
    first.playlist_type = Some(PlaylistType::Vod);
    let mut second = second;
    second.playlist_type = Some(PlaylistType::Vod);
    assert!(rules(&first, &second).contains(&"hls-reload-vod-immutable".to_string()));
}

#[cfg(feature = "metrics")]
#[test]
fn watch_state_reports_reload_findings_through_the_metrics_snapshot() {
    let Some((first, second)) = two_windows() else {
        return;
    };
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
    assert!(
        snapshot
            .hls_reload_rule_findings
            .contains(&("hls-reload-target-duration".to_string(), 1))
    );
    let text = media_doctor::render_metrics(&state);
    assert!(
        text.contains(
            "media_doctor_hls_reload_findings_total{rule_id=\"hls-reload-target-duration\"} 1"
        ),
        "{text}"
    );
}

#[test]
fn caller_tracking_limit_is_reported() {
    let Some((first, second)) = two_windows() else {
        return;
    };
    let small = limits().with_max_tracked_segments(1);
    let mut state = HlsReloadState::new(small);
    let _ = state.observe(&first);
    let findings = state.observe(&second);
    assert!(
        findings.iter().any(|f| f.rule_id == "hls-reload-limit"),
        "the caller's tracking bound must be reported: {findings:?}"
    );
}

#[test]
fn carried_plus_listed_window_over_cap_is_reported_without_false_findings() {
    // Listed segments stay within the cap, but carried skipped entries make
    // the full logical window larger. The cap must still be reported, and
    // untracked carried entries must not invent immutable/removal findings.
    let mut full = parse(&with_can_skip(&ll_hls_text()));
    let original = full.segments.clone();
    for i in 0..4 {
        let mut segment = original[i % original.len()].clone();
        segment.uri = format!("carry-cap-{i}.ts");
        segment.discontinuous = false;
        full.segments.push(segment);
    }
    let cap = 3;
    let small = limits().with_max_tracked_segments(cap);
    let mut state = HlsReloadState::new(small);
    let _ = state.observe(&full);

    // skip=2, listed=3 => logical window 5 > cap 3; listed alone == cap.
    let mut delta = synthetic_delta(&full, 2, 0);
    delta.msn = MediaSequence::new(full.msn.value());
    delta.segments = full.segments[2..5].to_vec();
    let findings = state.observe(&delta);
    assert_eq!(
        rule_ids(&findings),
        vec!["hls-reload-limit".to_string()],
        "cap breach from carry+listed must be the only finding: {findings:?}"
    );

    // A following legal slide over the same shape stays silent about
    // untracked entries while still reporting the bound.
    let mut next = delta.clone();
    next.msn = MediaSequence::new(delta.msn.value() + 1);
    next.segments = full.segments[3..6].to_vec();
    let findings = state.observe(&next);
    assert!(
        !findings
            .iter()
            .any(|f| f.rule_id == "hls-reload-segment-immutable"
                || f.rule_id == "hls-reload-removal-order"),
        "untracked carried entries must not produce false findings: {findings:?}"
    );
    assert!(
        findings.iter().any(|f| f.rule_id == "hls-reload-limit"),
        "the logical window is still over the cap: {findings:?}"
    );
}

// ---------------------------------------------------------------------------
// Playlist Delta Updates (EXT-X-SKIP, RFC 8216bis §4.4.5.2)
// ---------------------------------------------------------------------------

/// The committed low-latency playlist (derived from the RFC §9.11 example)
/// is edited in TEXT: add CAN-SKIP-UNTIL, drop the first two segments and
/// replace them with a real EXT-X-SKIP delta. No fixture file is created.
fn ll_hls_text() -> String {
    fixture("hls/handbuilt/low-latency-parts-preload-report.m3u8")
}

fn with_can_skip(text: &str) -> String {
    text.replace(
        "#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,PART-HOLD-BACK=3.0",
        "#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,CAN-SKIP-UNTIL=24.0,PART-HOLD-BACK=3.0",
    )
}

/// Build a delta from the committed playlist text by removing the first
/// `skipped` complete `#EXTINF`/URI pairs and inserting `EXT-X-SKIP`.
fn delta_text(full: &str, skipped: usize) -> String {
    let mut out = Vec::new();
    let mut dropping = 0usize;
    let lines: Vec<&str> = full.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        if line.starts_with("#EXTINF:") && dropping < skipped {
            // EXTINF plus its following URI line are one segment.
            i += 2;
            dropping += 1;
            continue;
        }
        out.push(line.to_string());
        if line.starts_with("#EXT-X-PART-INF:") {
            out.push(format!("#EXT-X-SKIP:SKIPPED-SEGMENTS={skipped}"));
        }
        i += 1;
    }
    out.join("\n") + "\n"
}

#[test]
fn skip_delta_numbers_segments_after_the_skipped_window() {
    let full = with_can_skip(&ll_hls_text());
    let delta = delta_text(&full, 2);
    assert!(delta.contains("CAN-SKIP-UNTIL=24.0"));
    assert!(delta.contains("#EXT-X-SKIP:SKIPPED-SEGMENTS=2"));
    assert!(!delta.contains("fileSequence268.mp4"));
    let full = parse(&full);
    let delta = parse(&delta);
    assert_eq!(delta.skip.as_ref().unwrap().skipped_segments, 2);
    // First listed segment is MSN + SKIPPED-SEGMENTS, not plain MSN.
    assert_eq!(full.msn.value(), 268);
    assert_eq!(delta.msn.value(), 268);
    assert_eq!(delta.segments[0].uri, "fileSequence270.mp4");
    let mut state = HlsReloadState::new(limits());
    let _ = state.observe(&full);
    let findings = state.observe(&delta);
    assert!(
        findings.is_empty(),
        "a legal CAN-SKIP-UNTIL delta must not invent findings: {findings:?}"
    );
}

#[test]
fn consecutive_deltas_keep_the_full_logical_window() {
    let full = with_can_skip(&ll_hls_text());
    let full = parse(&full);
    let first = synthetic_delta(&full, 1, 0);
    let second = synthetic_delta(&full, 2, 0);
    let third = synthetic_delta(&full, 2, 1); // legal slide by one
    let mut state = HlsReloadState::new(limits());
    assert!(state.observe(&full).is_empty());
    assert!(state.observe(&first).is_empty(), "delta 1");
    assert!(state.observe(&second).is_empty(), "delta 2");
    let findings: Vec<_> = state
        .observe(&third)
        .into_iter()
        .map(|f| f.rule_id)
        .collect();
    assert!(
        findings.is_empty(),
        "full, delta, delta, delta with a legal slide is a steady state: {findings:?}"
    );
}

/// Four consecutive deltas advancing MSN by 1, 2, 1, 2. The segment at
/// MSN 273 carries a discontinuity and leaves the window during the run.
fn four_deltas_with_leaving_discontinuity() -> (MediaPlaylist, Vec<MediaPlaylist>) {
    let mut full = parse(&with_can_skip(&ll_hls_text()));
    let original = full.segments.clone();
    assert!(
        original.iter().any(|s| s.discontinuous),
        "the base playlist must contain a discontinuity"
    );
    for i in 0..20 {
        let mut segment = original[i % original.len()].clone();
        segment.uri = format!("extra-{i}.ts");
        segment.discontinuous = false;
        full.segments.push(segment);
    }
    full.discontinuity_sequence = 0;
    let steps: [(u64, u64, u64); 4] = [(1, 1, 0), (2, 1, 0), (1, 2, 0), (2, 2, 1)];
    let mut dsn = full.discontinuity_sequence;
    let mut slide_total = 0;
    let deltas = steps
        .iter()
        .map(|&(slide, skipped, dsn_rise)| {
            slide_total += slide;
            let mut delta = synthetic_delta(&full, skipped, slide_total);
            dsn += dsn_rise;
            delta.discontinuity_sequence = dsn;
            delta
        })
        .collect();
    (full, deltas)
}

#[test]
fn four_mixed_deltas_with_leaving_discontinuity_are_clean() {
    let (full, deltas) = four_deltas_with_leaving_discontinuity();
    let mut state = HlsReloadState::new(limits());
    assert!(state.observe(&full).is_empty());
    for (index, delta) in deltas.iter().enumerate() {
        let findings = state.observe(delta);
        assert!(
            findings.is_empty(),
            "delta {} must be clean: {:?}",
            index + 1,
            findings
        );
    }
    assert_eq!(state.reloads(), 5);
}

#[test]
fn violation_in_fourth_mixed_delta_is_found() {
    let (full, mut deltas) = four_deltas_with_leaving_discontinuity();
    let fourth = deltas.last_mut().expect("fourth delta");
    fourth.segments.first_mut().expect("segment").uri = "changed-in-fourth-delta.ts".into();
    let mut state = HlsReloadState::new(limits());
    let _ = state.observe(&full);
    for delta in &deltas[..3] {
        assert!(state.observe(delta).is_empty());
    }
    let findings = state.observe(&deltas[3]);
    assert_eq!(
        rule_ids(&findings),
        vec!["hls-reload-segment-immutable".to_string()],
        "the fourth delta's mutation must be found: {findings:?}"
    );
    assert!(
        findings.iter().all(|f| matches!(
            f.location.stream,
            media_doctor::StreamLocator::HlsMediaSequence(_)
        )),
        "segment findings must name their media sequence number: {findings:?}"
    );
}

#[test]
fn long_delta_run_stays_clean_and_reports_only_the_tracking_bound() {
    let mut full = parse(&with_can_skip(&ll_hls_text()));
    let original = full.segments.clone();
    for i in 0..20 {
        let mut segment = original[i % original.len()].clone();
        segment.uri = format!("long-run-{i}.ts");
        segment.discontinuous = false;
        full.segments.push(segment);
    }
    assert!(full.segments.iter().any(|s| s.discontinuous));
    let cap = 4;
    let small = limits().with_max_tracked_segments(cap);
    let mut state = HlsReloadState::new(small);
    let _ = state.observe(&full);
    let mut slide_total = 0;
    for step in 1..=12 {
        slide_total += 1 + (step % 2) as u64;
        let skipped = if step == 1 { 0 } else { 2 };
        let mut delta = synthetic_delta(&full, skipped, slide_total);
        delta.discontinuity_sequence = full.discontinuity_sequence + u64::from(slide_total >= 6);
        let findings = state.observe(&delta);
        assert_eq!(
            rule_ids(&findings),
            vec!["hls-reload-limit".to_string()],
            "delta {step} must report only the caller's bound: {findings:?}"
        );
    }
}

#[test]
fn violation_in_third_consecutive_delta_is_found() {
    let full = parse(&with_can_skip(&ll_hls_text()));
    let first = synthetic_delta(&full, 1, 0);
    let second = synthetic_delta(&full, 2, 0);
    let mut third = synthetic_delta(&full, 2, 1);
    third.segments[0].uri = "changed-in-third-delta.ts".into();
    let mut state = HlsReloadState::new(limits());
    let _ = state.observe(&full);
    let _ = state.observe(&first);
    let _ = state.observe(&second);
    let findings = state.observe(&third);
    assert!(
        findings
            .iter()
            .any(|f| f.rule_id == "hls-reload-segment-immutable"),
        "the third delta's mutation must still be found: {findings:?}"
    );
    assert!(
        findings.iter().all(|f| matches!(
            f.location.stream,
            media_doctor::StreamLocator::HlsMediaSequence(_)
        )),
        "segment findings must name their media sequence number: {findings:?}"
    );
}

#[test]
fn violation_in_the_delta_is_found() {
    let full = with_can_skip(&ll_hls_text());
    let delta = delta_text(&full, 2).replace("midRoll273.mp4", "changed.mp4");
    let full = parse(&full);
    let delta = parse(&delta);
    let mut state = HlsReloadState::new(limits());
    let _ = state.observe(&full);
    let findings = state.observe(&delta);
    assert!(
        findings
            .iter()
            .any(|f| f.rule_id == "hls-reload-segment-immutable"),
        "a changed segment in a delta must be found: {findings:?}"
    );
    assert!(
        findings.iter().all(|f| f.location.packet < 1_000_000),
        "segment findings must not cast a media sequence number into a line: {findings:?}"
    );
    assert!(
        findings.iter().all(|f| matches!(
            f.location.stream,
            media_doctor::StreamLocator::HlsMediaSequence(_)
        )),
        "segment findings must name their media sequence number: {findings:?}"
    );
}

#[test]
fn delta_violation_uses_the_skipped_media_sequence_base() {
    let full = with_can_skip(&ll_hls_text());
    let delta = delta_text(&full, 2)
        .replace("fileSequence270.mp4", "fileSequence268.mp4")
        .replace("fileSequence271.mp4", "fileSequence269.mp4");
    let full = parse(&full);
    let delta = parse(&delta);
    let mut state = HlsReloadState::new(limits());
    let _ = state.observe(&full);
    let findings = state.observe(&delta);
    assert_eq!(
        findings.len(),
        2,
        "only the two edited delta segments may be flagged: {findings:?}"
    );
    assert!(
        findings
            .iter()
            .all(|f| f.rule_id == "hls-reload-segment-immutable"),
        "the second delta segment is media sequence 271, not 269: {findings:?}"
    );
}

// ---------------------------------------------------------------------------
// Bounds
// ---------------------------------------------------------------------------

#[test]
fn tracking_bound_caps_the_stored_window() {
    let Some((first, second)) = two_windows() else {
        return;
    };
    let small = limits().with_max_tracked_segments(1);
    let mut state = HlsReloadState::new(small);
    let _ = state.observe(&first);
    let _ = state.observe(&second);
    // The next reload must compare against ONE stored segment, not the
    // playlist's full window; a missing bound would report no limit here.
    let third = second.clone();
    let findings = state.observe(&third);
    assert!(findings.iter().any(|f| f.rule_id == "hls-reload-limit"));
}

#[test]
fn zero_finding_cap_still_reports_truncation() {
    let Some((first, second)) = two_windows() else {
        return;
    };
    let mut bad = second.clone();
    bad.target_duration = first.target_duration + 1;
    let state = HlsReloadState::new(limits().with_max_findings_per_reload(0));
    let mut state = state;
    let _ = state.observe(&first);
    let findings = state.observe(&bad);
    assert_eq!(findings.len(), 1, "{findings:?}");
    assert_eq!(findings[0].rule_id, "hls-reload-truncated");
}

#[test]
fn capped_window_does_not_compare_against_never_tracked_segments() {
    let Some(mut full) = base() else { return };
    let original = full.segments.clone();
    for i in 1..5 {
        let mut segment = original[i % original.len()].clone();
        segment.uri = format!("extra-{i}.ts");
        full.segments.push(segment);
    }
    let mut capped = full.clone();
    capped.msn = MediaSequence::new(full.msn.value() + 2);
    capped.segments = full.segments[2..].to_vec();
    let small = limits().with_max_tracked_segments(1);
    let mut state = HlsReloadState::new(small);
    let _ = state.observe(&full);
    let _ = state.observe(&capped);
    let mut next = capped.clone();
    next.msn = MediaSequence::new(capped.msn.value() + 1);
    next.segments = capped.segments[1..].to_vec();
    let findings = state.observe(&next);
    assert!(
        !findings
            .iter()
            .any(|f| f.rule_id == "hls-reload-segment-immutable"
                || f.rule_id == "hls-reload-removal-order"),
        "segments beyond the cap were never tracked: {findings:?}"
    );
    assert!(findings.iter().any(|f| f.rule_id == "hls-reload-limit"));
}

#[test]
fn truncation_reserves_the_last_slot_and_keeps_the_limit_finding() {
    // A cap of two leaves one real finding and the truncation finding; the
    // limit finding is added after the others and must never be dropped.
    let small = limits()
        .with_max_findings_per_reload(2)
        .with_max_tracked_segments(1);
    let Some((first, second)) = two_windows() else {
        return;
    };
    let mut state = HlsReloadState::new(small);
    let _ = state.observe(&first);
    let mut bad = second.clone();
    bad.target_duration = first.target_duration + 1;
    bad.discontinuity_sequence = first.discontinuity_sequence + 1;
    let findings = state.observe(&bad);
    assert_eq!(findings.len(), 2, "{findings:?}");
    assert!(
        findings.iter().any(|f| f.rule_id == "hls-reload-truncated"),
        "{findings:?}"
    );
    assert!(
        findings.iter().any(|f| f.rule_id == "hls-reload-limit"),
        "the limit finding must survive truncation: {findings:?}"
    );
    assert!(
        findings
            .iter()
            .find(|f| f.rule_id == "hls-reload-truncated")
            .unwrap()
            .message
            .chars()
            .any(|c| c.is_ascii_digit()),
        "the truncation finding must state how many findings were dropped"
    );
}

// ---------------------------------------------------------------------------
// DSN and MSN rules
// ---------------------------------------------------------------------------

#[test]
fn legal_dsn_jump_without_window_overlap_is_not_flagged() {
    // A missed reload advanced MSN beyond the whole previous window. The DSN
    // jump is legal because the discontinuity tags left with that window.
    let Some((first, _second)) = two_windows() else {
        return;
    };
    let mut later = first.clone();
    later.msn = MediaSequence::new(first.msn.value() + first.segments.len() as u64);
    later.segments.clear();
    later.discontinuity_sequence = first.discontinuity_sequence + 2;
    let findings = rules(&first, &later);
    assert!(
        !findings.contains(&"hls-reload-discontinuity-sequence".to_string()),
        "{findings:?}"
    );
}

#[test]
fn dsn_rise_with_overlap_without_a_leaving_tag_is_flagged() {
    let Some((first, second)) = two_windows() else {
        return;
    };
    let mut bad = second.clone();
    bad.discontinuity_sequence = first.discontinuity_sequence + 1;
    let findings = rules(&first, &bad);
    assert!(findings.contains(&"hls-reload-discontinuity-sequence".to_string()));
}

#[test]
fn msn_decrease_does_not_add_a_dsn_side_effect() {
    let Some((first, second)) = two_windows() else {
        return;
    };
    let mut bad = second.clone();
    bad.msn = MediaSequence::new(first.msn.value() - 1);
    let findings = rules(&first, &bad);
    assert!(findings.contains(&"hls-reload-media-sequence".to_string()));
    assert!(
        !findings.contains(&"hls-reload-discontinuity-sequence".to_string()),
        "MSN decrease is covered by its own rule: {findings:?}"
    );
}

#[test]
fn discontinuity_tag_removed_from_start_with_unchanged_dsn_is_flagged() {
    let Some((mut first, second)) = two_windows() else {
        return;
    };
    first.segments[0].discontinuous = true;
    // DSN stays unchanged despite the tagged segment leaving the window.
    assert_eq!(first.discontinuity_sequence, second.discontinuity_sequence);
    let findings = rules(&first, &second);
    assert!(
        findings.contains(&"hls-reload-discontinuity-sequence".to_string()),
        "a leaving discontinuity tag must raise DSN: {findings:?}"
    );
}

#[test]
fn skipped_but_present_discontinuity_is_not_a_removal() {
    let full = parse(&with_can_skip(&ll_hls_text()));
    let mut base = full.clone();
    base.segments[0].discontinuous = true;
    let delta = synthetic_delta(&base, 1, 0);
    let findings = rules(&base, &delta);
    assert!(
        !findings.contains(&"hls-reload-discontinuity-sequence".to_string()),
        "the skipped segment is present in the logical window: {findings:?}"
    );
}

#[test]
fn disjoint_windows_only_judge_msn_monotonicity() {
    let Some((first, _second)) = two_windows() else {
        return;
    };
    let mut later = first.clone();
    later.msn = MediaSequence::new(first.msn.value() + 100);
    later.segments = first.segments.iter().skip(100).cloned().collect();
    let findings = rules(&first, &later);
    assert!(
        !findings.contains(&"hls-reload-msn-removal-count".to_string()),
        "a missed reload has unknown removals: {findings:?}"
    );
}

#[test]
fn msn_must_rise_by_the_number_of_segments_removed() {
    // The previous document is a delta: its first listed segment is at
    // 268 + 2. The next document moves MSN by one although no segment
    // numbered below the new MSN left the window, violating [6.2.2-M2].
    let full = with_can_skip(&ll_hls_text());
    let prev = parse(&delta_text(&full, 2));
    let mut current = parse(&full);
    current.msn = MediaSequence::new(prev.msn.value() + 1);
    current.segments = parse(&full).segments[1..].to_vec();
    let findings = rules(&prev, &current);
    assert!(
        findings.contains(&"hls-reload-msn-removal-count".to_string()),
        "{findings:?}"
    );
}

// ---------------------------------------------------------------------------
// ENDLIST and playlist type stability
// ---------------------------------------------------------------------------

#[test]
fn appended_segment_after_endlist_is_flagged_even_without_a_type() {
    let Some(text) = private_fixture("hls/spec/9.2-live-media-playlist-https.m3u8") else {
        return;
    };
    let closed = format!("{text}#EXT-X-ENDLIST\n");
    let changed = format!("{text}#EXTINF:8.0,\nafter-endlist.ts\n#EXT-X-ENDLIST\n");
    let first = parse(&closed);
    let second = parse(&changed);
    let findings = rules(&first, &second);
    assert!(
        findings.contains(&"hls-reload-after-endlist-immutable".to_string()),
        "{findings:?}"
    );
}

#[test]
fn changed_segment_after_endlist_is_flagged_for_event_playlist() {
    let text = with_can_skip(&ll_hls_text());
    let first = parse(&format!("{}\n#EXT-X-ENDLIST\n", with_type(&text, "EVENT")));
    let second = parse(&format!(
        "{}\n#EXT-X-ENDLIST\n",
        with_type(&text, "EVENT").replace("midRoll273.mp4", "changed.mp4")
    ));
    let findings = rules(&first, &second);
    assert!(
        findings.contains(&"hls-reload-after-endlist-immutable".to_string()),
        "ENDLIST immutability must outrank the type rule: {findings:?}"
    );
}

#[test]
fn endlist_findings_cite_the_endlist_clause() {
    let Some((first, second)) = two_windows() else {
        return;
    };
    let mut first = first;
    first.endlist = true;
    let mut state = HlsReloadState::new(limits());
    let _ = state.observe(&first);
    let findings = state.observe(&second);
    let finding = findings
        .iter()
        .find(|f| f.rule_id == "hls-reload-endlist-stable")
        .expect("ENDLIST finding");
    assert!(finding.message.contains("§6.2.1 [6.2.1-M10]"));
    assert!(!finding.message.contains("[6.2.2-M12]"));
}

#[test]
fn playlist_type_may_neither_appear_nor_disappear() {
    let Some(text) = private_fixture("hls/spec/9.2-live-media-playlist-https.m3u8") else {
        return;
    };
    let untyped = parse(&text);
    let event = parse(&with_type(&text, "EVENT"));
    assert!(rules(&untyped, &event).contains(&"hls-reload-playlist-type".to_string()));
    assert!(rules(&event, &untyped).contains(&"hls-reload-playlist-type".to_string()));
}

#[test]
fn event_playlist_may_append_without_findings() {
    let text = with_can_skip(&ll_hls_text());
    let first = parse(&with_type(&text, "EVENT"));
    let second = parse(&format!(
        "{}#EXTINF:4.0,\nappended.m4s\n",
        with_type(&text, "EVENT")
    ));
    let findings = rules(&first, &second);
    assert!(
        findings.is_empty(),
        "EVENT playlists may append segments: {findings:?}"
    );
}

#[test]
fn event_playlist_slide_plus_append_is_a_violation() {
    let Some((first, second)) = two_windows() else {
        return;
    };
    let mut first = first;
    first.playlist_type = Some(PlaylistType::Event);
    let mut current = second;
    current.playlist_type = Some(PlaylistType::Event);
    let mut appended = current.clone();
    appended.segments.push(current.segments[0].clone());
    let findings = rules(&first, &appended);
    assert!(
        findings.contains(&"hls-reload-event-append-only".to_string()),
        "EVENT may append but never remove from the start: {findings:?}"
    );
}

#[test]
fn vod_playlist_may_not_change_but_an_unchanged_reload_is_clean() {
    let Some(text) = private_fixture("hls/spec/9.2-live-media-playlist-https.m3u8") else {
        return;
    };
    let first = parse(&format!("{}#EXT-X-ENDLIST\n", with_type(&text, "VOD")));
    let second = first.clone();
    assert!(rules(&first, &second).is_empty());
}

// ---------------------------------------------------------------------------
// Watch pacing and reporting
// ---------------------------------------------------------------------------

#[cfg(feature = "metrics")]
#[test]
fn watch_reloads_are_paced_by_the_ingest_clock() {
    use std::path::Path;

    let scratch = test_fixtures::scratch::scratch_dir("hls-reload-pacing");
    let path = scratch.path().join("playlist.m3u8");
    let Some(text) = private_fixture("hls/spec/9.2-live-media-playlist-https.m3u8") else {
        return;
    };
    std::fs::write(&path, &text).expect("write initial playlist");
    let interval = Duration::from_secs(10);
    let watch_limits = media_doctor::WatchLimits::for_profile(broadcast_core::Profile::Embedded)
        .with_hls_reload(limits().with_reload_interval(interval))
        .with_report_cap(8);
    let mut state = media_doctor::WatchState::new(watch_limits);
    let packet = [0u8; 188];
    let mut clock = Duration::ZERO;
    let mut reads = 0u64;
    // Ten datagrams a second for 35 seconds. The file changes at 15 s (a
    // target-duration edit) and at 25 s, but a reload must happen only on
    // the interval boundary, never more than once per interval.
    for tick in 0..350 {
        state.feed_datagram(&packet, clock);
        if tick == 150 || tick == 250 {
            std::fs::write(
                &path,
                text.replace(
                    "#EXT-X-TARGETDURATION:8\n",
                    if tick == 150 {
                        "#EXT-X-TARGETDURATION:9\n"
                    } else {
                        "#EXT-X-TARGETDURATION:10\n"
                    },
                ),
            )
            .expect("edit playlist text");
        }
        if state.hls_reload_due(clock) {
            let current = parse(&std::fs::read_to_string(Path::new(&path)).expect("read playlist"));
            let f = state.observe_hls_reload_at(&current, clock);
            let _ = f;
            reads += 1;
        }
        clock += Duration::from_millis(100);
    }
    assert_eq!(state.snapshot().datagrams, 350);
    assert_eq!(state.snapshot().hls_reload_reloads, reads);
    assert!(
        reads <= 4,
        "one reload per interval, not one per datagram: {reads}"
    );
    assert_eq!(reads, 4, "clock 0/10/20/30 should each reload once");
    assert!(state.snapshot().hls_reload_findings > 0);
    let report = state.report();
    assert!(!report.is_empty());
    assert!(
        report
            .findings()
            .iter()
            .any(|f| f.rule_id == "hls-reload-target-duration"),
        "findings must land in the bounded Report: {:?}",
        report.findings()
    );
    let metrics = media_doctor::render_metrics(&state);
    assert!(
        metrics.contains(
            "media_doctor_hls_reload_findings_total{rule_id=\"hls-reload-target-duration\"}"
        ),
        "{metrics}"
    );
}

#[test]
fn zero_reload_interval_disables_reloads() {
    let disabled = limits().with_reload_interval(Duration::ZERO);
    assert_eq!(disabled.reload_interval, None);

    #[cfg(feature = "metrics")]
    {
        let watch_limits =
            media_doctor::WatchLimits::for_profile(broadcast_core::Profile::Embedded)
                .with_hls_reload(disabled)
                .with_report_cap(8);
        let mut state = media_doctor::WatchState::new(watch_limits);
        let packet = [0u8; 188];
        let Some((first, _second)) = two_windows() else {
            return;
        };
        let _ = state.observe_hls_reload_at(&first, Duration::ZERO);
        for tick in 1..10 {
            let clock = Duration::from_secs(tick);
            state.feed_datagram(&packet, clock);
            assert!(
                !state.hls_reload_due(clock),
                "a zero interval must disable every reload"
            );
        }
        assert_eq!(state.snapshot().hls_reload_reloads, 1);
    }
}
