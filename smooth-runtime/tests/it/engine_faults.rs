use broadcast_net::backoff::{BackoffSteps, RetrySchedule, mix_seed};
use smooth_runtime::{Dropped, ManifestFault, Output, SmoothClientConfig, SmoothError};

use crate::common::{Host, Reply, default_backoff, fixture, is_ended, is_fatal};

const FIRST_VIDEO: &str = "QualityLevels(64528)/Fragments(video=0)";

fn av_host(config: SmoothClientConfig) -> Host {
    paced_av_host(config, &default_backoff(), 0)
}

fn paced_av_host(config: SmoothClientConfig, backoff: &BackoffSteps, seed: u64) -> Host {
    let mut host = Host::paced(config, backoff, seed);
    host.serve_dir("av");
    host
}

#[test]
fn a_transient_fragment_failure_is_retried_and_playback_completes() {
    let good = fixture(&format!("av/{FIRST_VIDEO}"));
    let mut host = av_host(SmoothClientConfig::new(
        "http://localhost/Manifest",
        core::num::NonZeroUsize::MAX,
        test_harness::isobmff_limits(),
        test_harness::limits::smooth_tuning(),
    ));
    host.route(
        FIRST_VIDEO,
        vec![Reply::Transport, Reply::Status(503), Reply::Body(good)],
    );
    host.run_until(|o| o.iter().any(is_ended));
    assert_eq!(host.count_requests(FIRST_VIDEO), 3);
    assert!(host.has(is_ended));
}

#[test]
fn retries_wait_out_the_configured_backoff() {
    let good = fixture(&format!("av/{FIRST_VIDEO}"));
    let mut host = paced_av_host(
        SmoothClientConfig::new(
            "http://localhost/Manifest",
            core::num::NonZeroUsize::MAX,
            test_harness::isobmff_limits(),
            test_harness::limits::smooth_tuning(),
        ),
        &steps(&[1_000], 1_000),
        0,
    );
    host.route(FIRST_VIDEO, vec![Reply::Transport, Reply::Body(good)]);
    host.run_until(|o| o.iter().any(is_ended));
    let times = host.times_of(FIRST_VIDEO);
    assert_eq!(times.len(), 2);
    assert_eq!(times[1] - times[0], 1_000_000);
}

const STEPS_MS: [u64; 3] = [2_000, 4_000, 8_000];
const CAP_MS: u64 = 10_000;

/// A step table in milliseconds, then its cap, as the config's one backoff value.
fn steps(steps_ms: &[u64], cap_ms: u64) -> broadcast_net::backoff::BackoffSteps {
    broadcast_net::backoff::BackoffSteps {
        steps: steps_ms
            .iter()
            .map(|ms| std::time::Duration::from_millis(*ms))
            .collect(),
        cap: std::time::Duration::from_millis(cap_ms),
    }
}

/// The waits between the attempts of a fragment that fails `failures` times before it is served.
fn retry_waits_us(seed: u64, failures: usize) -> Vec<u64> {
    let good = fixture(&format!("av/{FIRST_VIDEO}"));
    let mut host = paced_av_host(
        SmoothClientConfig::new(
            "http://localhost/Manifest",
            core::num::NonZeroUsize::MAX,
            test_harness::isobmff_limits(),
            test_harness::limits::smooth_tuning(),
        ),
        &steps(&STEPS_MS, CAP_MS),
        seed,
    );
    let mut replies = vec![Reply::Transport; failures];
    replies.push(Reply::Body(good));
    host.route(FIRST_VIDEO, replies);
    host.run_until(|o| o.iter().any(is_ended));
    let times = host.times_of(FIRST_VIDEO);
    assert_eq!(times.len(), failures + 1);
    times.windows(2).map(|pair| pair[1] - pair[0]).collect()
}

/// Smooth's retries are the shared `RetrySchedule`: the first failure waits exactly its step, each
/// later one the step times the next jitter term of the seed, and two clients with different seeds
/// do not retry in lockstep.
#[test]
fn retries_follow_the_shared_retry_schedule() {
    let steps: Vec<std::time::Duration> = STEPS_MS
        .iter()
        .map(|ms| std::time::Duration::from_millis(*ms))
        .collect();
    let seed = 7;
    let waits = retry_waits_us(seed, 3);

    let schedule = RetrySchedule::from_steps(
        &steps,
        std::time::Duration::from_millis(CAP_MS),
        mix_seed(seed),
    )
    .unwrap();
    let expected: Vec<u64> = (0..3)
        .map(|attempt| u64::try_from(schedule.delay_for_attempt(attempt).as_micros()).unwrap())
        .collect();
    assert_eq!(
        waits, expected,
        "the waits are the schedule's delays in order"
    );
    assert_eq!(
        waits[0], 2_000_000,
        "the first retry waits exactly its step"
    );
    for (wait, step_ms) in waits.iter().zip(STEPS_MS).skip(1) {
        let step_us = step_ms * 1_000;
        assert!(
            *wait >= step_us * 5 / 6 && *wait <= step_us,
            "{wait} us is outside the jitter band of the {step_ms} ms step"
        );
    }

    let other = retry_waits_us(seed + 1, 3);
    assert_eq!(other[0], waits[0]);
    assert_ne!(other[1..], waits[1..], "different seeds retry apart");
}

#[test]
fn a_fragment_retry_waits_out_the_server_retry_after_over_the_backoff() {
    let good = fixture(&format!("av/{FIRST_VIDEO}"));
    let mut host = paced_av_host(
        SmoothClientConfig::new(
            "http://localhost/Manifest",
            core::num::NonZeroUsize::MAX,
            test_harness::isobmff_limits(),
            test_harness::limits::smooth_tuning(),
        ),
        &steps(&[1_000], 1_000),
        0,
    );
    host.route(
        FIRST_VIDEO,
        vec![Reply::Throttled(503, 2_000_000), Reply::Body(good)],
    );
    host.run_until(|o| o.iter().any(is_ended));
    let times = host.times_of(FIRST_VIDEO);
    assert_eq!(times.len(), 2);
    assert_eq!(times[1] - times[0], 2_000_000);
}

#[test]
fn a_manifest_retry_waits_out_the_server_retry_after_over_the_backoff() {
    let mut host = paced_av_host(
        SmoothClientConfig::new(
            "http://localhost/Manifest",
            core::num::NonZeroUsize::MAX,
            test_harness::isobmff_limits(),
            test_harness::limits::smooth_tuning(),
        ),
        &steps(&[1_000], 1_000),
        0,
    );
    host.route(
        "Manifest",
        vec![
            Reply::Throttled(429, 3_000_000),
            Reply::Body(fixture("av/Manifest")),
        ],
    );
    host.run_until(|o| o.iter().any(is_ended));
    let times = host.times_of("Manifest");
    assert_eq!(times.len(), 2);
    assert_eq!(times[1] - times[0], 3_000_000);
}

#[test]
fn a_static_fragment_that_never_succeeds_is_fatal_after_the_configured_count() {
    let mut host = av_host(
        SmoothClientConfig::new(
            "http://localhost/Manifest",
            core::num::NonZeroUsize::MAX,
            test_harness::isobmff_limits(),
            test_harness::limits::smooth_tuning(),
        )
        .with_max_fragment_failures(3),
    );
    host.route(FIRST_VIDEO, vec![Reply::Status(500)]);
    host.run_until(|o| o.iter().any(is_fatal));
    assert_eq!(host.count_requests(FIRST_VIDEO), 3);
    assert!(host.has(|o| matches!(
        o,
        Output::Fatal(SmoothError::Fragment {
            status: Some(http::StatusCode::INTERNAL_SERVER_ERROR),
            ..
        })
    )));
}

#[test]
fn a_first_manifest_404_reports_not_found_and_retries() {
    let mut host = av_host(SmoothClientConfig::new(
        "http://localhost/Manifest",
        core::num::NonZeroUsize::MAX,
        test_harness::isobmff_limits(),
        test_harness::limits::smooth_tuning(),
    ));
    host.route(
        "Manifest",
        vec![Reply::Status(404), Reply::Body(fixture("av/Manifest"))],
    );
    host.run_until(|o| o.iter().any(is_ended));
    assert!(host.has(|o| matches!(o, Output::ManifestNotFound)));
    assert!(host.has(|o| matches!(o, Output::Dropped(Dropped::Manifest(ManifestFault::Fetch)))));
    assert!(host.has(is_ended));
}

#[test]
fn a_manifest_that_never_parses_is_fatal_after_the_configured_count() {
    let mut host = Host::new(
        SmoothClientConfig::new(
            "http://localhost/Manifest",
            core::num::NonZeroUsize::MAX,
            test_harness::isobmff_limits(),
            test_harness::limits::smooth_tuning(),
        )
        .with_max_manifest_failures(2),
    );
    host.route("Manifest", vec![Reply::Body(b"not xml".to_vec())]);
    host.run();
    assert_eq!(host.count_requests("Manifest"), 2);
    assert!(host.has(|o| matches!(
        o,
        Output::Fatal(SmoothError::Manifest(ManifestFault::Parse))
    )));
}

#[test]
fn a_manifest_that_is_not_utf8_is_a_typed_fault() {
    let mut host = Host::new(
        SmoothClientConfig::new(
            "http://localhost/Manifest",
            core::num::NonZeroUsize::MAX,
            test_harness::isobmff_limits(),
            test_harness::limits::smooth_tuning(),
        )
        .with_max_manifest_failures(1),
    );
    host.route("Manifest", vec![Reply::Body(vec![0xff, 0xfe, 0xfd])]);
    host.run();
    assert!(host.has(|o| matches!(o, Output::Fatal(SmoothError::Manifest(ManifestFault::Utf8)))));
}

#[test]
fn a_manifest_without_a_video_or_audio_stream_is_fatal() {
    let mut host = Host::new(SmoothClientConfig::new(
        "http://localhost/Manifest",
        core::num::NonZeroUsize::MAX,
        test_harness::isobmff_limits(),
        test_harness::limits::smooth_tuning(),
    ));
    host.route(
        "Manifest",
        vec![Reply::Body(
            b"<SmoothStreamingMedia MajorVersion=\"2\" MinorVersion=\"0\" Duration=\"0\"></SmoothStreamingMedia>"
                .to_vec(),
        )],
    );
    host.run();
    assert!(host.has(|o| matches!(o, Output::Fatal(SmoothError::NoUsableStream))));
}

#[test]
fn a_truncated_fragment_is_a_retried_failure_not_silent_loss() {
    let good = fixture(&format!("av/{FIRST_VIDEO}"));
    let mut host = av_host(SmoothClientConfig::new(
        "http://localhost/Manifest",
        core::num::NonZeroUsize::MAX,
        test_harness::isobmff_limits(),
        test_harness::limits::smooth_tuning(),
    ));
    host.route(
        FIRST_VIDEO,
        vec![Reply::Body(good[..20].to_vec()), Reply::Body(good)],
    );
    host.run_until(|o| o.iter().any(is_ended));
    assert_eq!(host.count_requests(FIRST_VIDEO), 2);
    assert!(host.has(is_ended));
}

#[test]
fn a_selector_picks_the_requested_video_quality() {
    use smooth_runtime::QualitySelector;
    let text = String::from_utf8(fixture("av/Manifest")).expect("utf8").replace(
        "</StreamIndex>\n<StreamIndex Type=\"audio\"",
        "<QualityLevel Index=\"1\" Bitrate=\"10000\" FourCC=\"H264\" MaxWidth=\"160\" MaxHeight=\"120\" CodecPrivateData=\"00000001674d400bd902847e5c0440000003004000000c83c50a920000000168ebccb2\" />\n</StreamIndex>\n<StreamIndex Type=\"audio\"",
    );
    let mut host = Host::new(
        SmoothClientConfig::new(
            "http://localhost/Manifest",
            core::num::NonZeroUsize::MAX,
            test_harness::isobmff_limits(),
            test_harness::limits::smooth_tuning(),
        )
        .with_video_quality(QualitySelector::new(|q| {
            q.iter()
                .enumerate()
                .min_by_key(|(_, i)| i.bitrate)
                .map_or(0, |(n, _)| n)
        })),
    );
    host.serve_dir("av");
    host.route("Manifest", vec![Reply::Body(text.into_bytes())]);
    host.run_until(|o| o.iter().any(|o| matches!(o, Output::Tracks(_))));
    assert!(
        host.requested
            .iter()
            .any(|u| u.contains("QualityLevels(10000)/Fragments(video=0)"))
    );
}

const TFXD_TIME_RANGE: std::ops::Range<usize> = 304..312;

#[test]
fn a_tfxd_time_beyond_i64_drops_the_fragment_without_panicking() {
    let mut hostile = fixture(&format!("av/{FIRST_VIDEO}"));
    hostile[TFXD_TIME_RANGE].fill(0xFF);
    let mut host = av_host(SmoothClientConfig::new(
        "http://localhost/Manifest",
        core::num::NonZeroUsize::MAX,
        test_harness::isobmff_limits(),
        test_harness::limits::smooth_tuning(),
    ));
    host.route(FIRST_VIDEO, vec![Reply::Body(hostile)]);
    host.run_until(|o| o.iter().any(is_ended));
    assert!(host.has(|o| matches!(o, Output::Dropped(Dropped::Fragment { status: None, .. }))));
    assert!(host.has(is_ended));
}

const SECOND_VIDEO: &str = "QualityLevels(64528)/Fragments(video=10000000)";
const THIRD_VIDEO: &str = "QualityLevels(64528)/Fragments(video=20000000)";
/// The av fixture fragments' `sample_count` field (the same offset in all
/// three): a value past the fragment's sample table makes the demuxer report
/// the `moof` as malformed.
const SAMPLE_COUNT: std::ops::Range<usize> = 64..68;
/// The decode-time window the second video fragment covers, in the track's
/// 10 MHz timescale.
const SECOND_FRAGMENT_DTS: std::ops::Range<i64> = 10_000_000..20_000_000;
/// Byte offset of the damaged fragment's `moof`, where the reader locates the
/// fault it reports.
const DAMAGED_FRAGMENT_OFFSET: u64 = 8725;

fn video_dts(host: &Host) -> Vec<i64> {
    host.samples()
        .iter()
        .filter(|(track, _)| track.value() == 1)
        .filter_map(|(_, sample)| sample.timing.and_then(|t| t.dts()))
        .collect()
}

#[test]
fn a_damaged_fragment_is_dropped_and_the_next_one_still_demuxes() {
    let mut clean = av_host(SmoothClientConfig::new(
        "http://localhost/Manifest",
        core::num::NonZeroUsize::MAX,
        test_harness::isobmff_limits(),
        test_harness::limits::smooth_tuning(),
    ));
    clean.run_until(|o| o.iter().any(is_ended));
    let expected: Vec<i64> = video_dts(&clean)
        .into_iter()
        .filter(|dts| !SECOND_FRAGMENT_DTS.contains(dts))
        .collect();
    assert!(!expected.is_empty());

    let mut damaged = fixture(&format!("av/{SECOND_VIDEO}"));
    damaged[SAMPLE_COUNT].copy_from_slice(&0x00ff_ffffu32.to_be_bytes());
    let mut host = av_host(SmoothClientConfig::new(
        "http://localhost/Manifest",
        core::num::NonZeroUsize::MAX,
        test_harness::isobmff_limits(),
        test_harness::limits::smooth_tuning(),
    ));
    host.route(SECOND_VIDEO, vec![Reply::Body(damaged)]);
    host.run_until(|o| o.iter().any(is_ended));

    assert!(host.has(|o| matches!(o, Output::Dropped(Dropped::Fragment { status: None, .. }))));
    assert!(host.has(is_ended), "playback continued past the damage");
    assert_eq!(host.count_requests(THIRD_VIDEO), 1);
    assert_eq!(video_dts(&host), expected);

    // The player is told what it lost: one damage report for the damaged
    // fragment, in order with the samples that continue past it.
    let reports: Vec<&broadcast_core::damage::Damage> = host
        .outputs()
        .iter()
        .filter_map(|o| match o {
            Output::Damage(damage) => Some(damage),
            _ => None,
        })
        .collect();
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(
        reports[0].kind(),
        broadcast_core::damage::DamageKind::Resynchronised
    );
    assert_eq!(
        reports[0].severity(),
        broadcast_core::damage::Severity::Degraded
    );
    assert_eq!(reports[0].what(), "malformed-fragment");
    assert_eq!(reports[0].fourcc(), Some(*b"moof"));
    assert_eq!(
        reports[0]
            .location()
            .byte_range()
            .map(|range| range.offset()),
        Some(DAMAGED_FRAGMENT_OFFSET)
    );

    // ... and it comes before the first sample of the fragment after it.
    let order = host.outputs();
    let report_at = order
        .iter()
        .position(|o| matches!(o, Output::Damage(_)))
        .expect("the damaged fragment is reported");
    let after_at = order
        .iter()
        .skip(report_at)
        .position(|o| {
            matches!(
                o,
                Output::Sample { sample, .. }
                    if sample.timing.and_then(|t| t.dts()).is_some_and(|dts| dts >= SECOND_FRAGMENT_DTS.end)
            )
        })
        .map(|offset| report_at.saturating_add(offset))
        .expect("the fragment after the damaged one is emitted");
    assert!(
        report_at < after_at,
        "the report precedes the samples after the gap ({report_at} < {after_at})"
    );
}

/// The same damage, with `Fail`: the session stops there with the report.
#[test]
fn the_fail_policy_ends_the_damaged_fragment_session_with_the_same_report() {
    let mut damaged = fixture(&format!("av/{SECOND_VIDEO}"));
    damaged[SAMPLE_COUNT].copy_from_slice(&0x00ff_ffffu32.to_be_bytes());
    let config = SmoothClientConfig::new(
        "http://localhost/Manifest",
        core::num::NonZeroUsize::MAX,
        test_harness::isobmff_limits(),
        test_harness::limits::smooth_tuning(),
    )
    .with_damage_policy(
        broadcast_core::damage::DamagePolicy::default()
            .fail_on(broadcast_core::damage::Severity::Degraded),
    );
    let mut host = av_host(config);
    host.route(SECOND_VIDEO, vec![Reply::Body(damaged)]);
    host.run_until(|o| o.iter().any(is_fatal));
    let fatal = host
        .outputs()
        .iter()
        .find_map(|o| match o {
            Output::Fatal(SmoothError::Damage(error)) => Some(error.damage().clone()),
            _ => None,
        })
        .expect("the policy stop carries the report");
    assert_eq!(
        fatal.kind(),
        broadcast_core::damage::DamageKind::Resynchronised
    );
    assert!(
        !host.has(|o| matches!(o, Output::Damage(_))),
        "a refused report is not published too"
    );
}

fn av_manifest_with_audio_chunks(chunks: &str) -> Vec<u8> {
    String::from_utf8(fixture("av/Manifest"))
        .expect("utf8")
        .replace(
            "<c n=\"0\" d=\"10214580\" />\n<c n=\"1\" d=\"9984581\" />\n<c n=\"2\" d=\"10216780\" />",
            chunks,
        )
        .into_bytes()
}

#[test]
fn a_stream_whose_timeline_cannot_be_enumerated_ends_the_session_with_a_typed_cause() {
    let mut host = av_host(SmoothClientConfig::new(
        "http://localhost/Manifest",
        core::num::NonZeroUsize::MAX,
        test_harness::isobmff_limits(),
        test_harness::limits::smooth_tuning(),
    ));
    host.route(
        "Manifest",
        vec![Reply::Body(av_manifest_with_audio_chunks("<c n=\"0\" />"))],
    );
    host.run_until(|o| o.iter().any(|o| is_fatal(o) || is_ended(o)));
    assert!(host.has(|o| matches!(o, Output::Fatal(SmoothError::Timeline { .. }))));
}

#[test]
fn a_zero_timescale_is_never_delivered() {
    let zero = String::from_utf8(fixture("av/Manifest"))
        .expect("utf8")
        .replace(
            "<SmoothStreamingMedia ",
            "<SmoothStreamingMedia TimeScale=\"0\" ",
        );
    let mut host = av_host(SmoothClientConfig::new(
        "http://localhost/Manifest",
        core::num::NonZeroUsize::MAX,
        test_harness::isobmff_limits(),
        test_harness::limits::smooth_tuning(),
    ));
    host.route("Manifest", vec![Reply::Body(zero.into_bytes())]);
    host.run_until(|o| o.iter().any(|o| is_fatal(o) || is_ended(o)));
    assert!(!host.has(|o| matches!(o, Output::Tracks(_))));
    assert!(host.has(|o| matches!(
        o,
        Output::Fatal(SmoothError::Manifest(ManifestFault::Parse))
    )));
}

#[test]
fn a_manifest_body_one_byte_past_the_cap_is_a_too_large_fault() {
    let body = fixture("av/Manifest");
    let mut refused = av_host(
        SmoothClientConfig::new(
            "http://localhost/Manifest",
            core::num::NonZeroUsize::MAX,
            test_harness::isobmff_limits(),
            test_harness::limits::smooth_tuning(),
        )
        .with_manifest(broadcast_smooth::SmoothLimits {
            xml: broadcast_common::xml_chars::XmlLimits {
                max_bytes: body.len() - 1,
                ..test_harness::limits::smooth_limits().xml
            },
            ..test_harness::limits::smooth_limits()
        })
        .with_max_manifest_failures(1),
    );
    refused.route("Manifest", vec![Reply::Body(body.clone())]);
    refused.run_until(|o| o.iter().any(is_fatal));
    assert!(refused.has(|o| matches!(
        o,
        Output::Fatal(SmoothError::Manifest(ManifestFault::TooLarge))
    )));
    assert_eq!(refused.count_requests(FIRST_VIDEO), 0, "nothing is fetched");

    let mut accepted = av_host(
        SmoothClientConfig::new(
            "http://localhost/Manifest",
            core::num::NonZeroUsize::MAX,
            test_harness::isobmff_limits(),
            test_harness::limits::smooth_tuning(),
        )
        .with_manifest(broadcast_smooth::SmoothLimits {
            xml: broadcast_common::xml_chars::XmlLimits {
                max_bytes: body.len(),
                ..test_harness::limits::smooth_limits().xml
            },
            ..test_harness::limits::smooth_limits()
        }),
    );
    accepted.route("Manifest", vec![Reply::Body(body)]);
    accepted.run_until(|o| o.iter().any(is_ended));
    assert!(accepted.has(is_ended), "a manifest at the cap is accepted");
}

#[test]
fn a_fragment_body_at_the_cap_is_accepted() {
    let cap = fixture("av/QualityLevels(98429)/Fragments(audio=0)").len();
    let mut host = av_host(
        SmoothClientConfig::new(
            "http://localhost/Manifest",
            core::num::NonZeroUsize::MAX,
            test_harness::isobmff_limits(),
            test_harness::limits::smooth_tuning(),
        )
        .with_max_fragment_bytes(cap),
    );
    host.run_until(|o| o.iter().any(is_ended));
    assert!(host.has(is_ended));
}

#[test]
fn a_fragment_body_one_byte_past_the_cap_ends_the_session() {
    let cap = fixture("av/QualityLevels(98429)/Fragments(audio=0)").len() - 1;
    let mut host = av_host(
        SmoothClientConfig::new(
            "http://localhost/Manifest",
            core::num::NonZeroUsize::MAX,
            test_harness::isobmff_limits(),
            test_harness::limits::smooth_tuning(),
        )
        .with_max_fragment_bytes(cap),
    );
    host.run_until(|o| o.iter().any(is_fatal));
    assert!(host.has(|o| matches!(
        o,
        Output::Fatal(SmoothError::FragmentTooLarge { stream, .. }) if stream.get() == 1
    )));
    assert!(
        host.samples().iter().all(|(track, _)| track.value() != 2),
        "the refused fragment produces no samples"
    );
}

// ── The drop reports of this session ───────────────────────────────────

fn reports(host: &Host) -> Vec<broadcast_core::damage::Damage> {
    host.outputs()
        .iter()
        .filter_map(|o| match o {
            Output::Damage(damage) => Some(damage.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_manifest_that_fails_to_fetch_is_reported_and_retried() {
    let mut host = av_host(SmoothClientConfig::new(
        "http://localhost/Manifest",
        core::num::NonZeroUsize::MAX,
        test_harness::isobmff_limits(),
        test_harness::limits::smooth_tuning(),
    ));
    host.route(
        "Manifest",
        vec![Reply::Status(503), Reply::Body(fixture("av/Manifest"))],
    );
    host.run_until(|o| o.iter().any(is_ended));
    let reported = reports(&host);
    assert_eq!(reported.len(), 1, "{reported:?}");
    assert_eq!(
        reported[0].kind(),
        broadcast_core::damage::DamageKind::MetadataSkipped
    );
    assert_eq!(reported[0].what(), "Smooth manifest");
    assert!(host.has(is_ended), "the retry still plays the session");
}

#[test]
fn a_stream_with_no_quality_level_is_reported_as_a_lost_track() {
    // A manifest naming a stream with no QualityLevel cannot be played from
    // that stream, so it is lost — reported before the session's own answer.
    let manifest = String::from_utf8(fixture("av/Manifest")).expect("utf8");
    let broken = manifest
        .replace("<QualityLevel", "<Unknown")
        .replace("</QualityLevel>", "</Unknown>");
    let mut host = Host::new(SmoothClientConfig::new(
        "http://localhost/Manifest",
        core::num::NonZeroUsize::MAX,
        test_harness::isobmff_limits(),
        test_harness::limits::smooth_tuning(),
    ));
    host.route("Manifest", vec![Reply::Body(broken.into_bytes())]);
    host.run();
    let reported = reports(&host);
    assert!(
        reported.iter().any(|damage| {
            damage.kind() == broadcast_core::damage::DamageKind::TrackDropped
                && damage.what() == "Smooth stream (no quality level)"
        }),
        "{reported:?}"
    );
}
