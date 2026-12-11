//! The error surface of a DASH `Session`: every `ErrorKind` the DASH source can emit is reachable
//! from a real or a minimally edited real input, is reported once until a success resets it, and
//! ends the session only when it is fatal.

use crate::support::dash_common;
use crate::support::dash_sim;
use crate::support::fmp4_split;

use std::time::Duration;

use broadcast_client::{BufferEvent, Config, Error, ErrorKind, Event, Status};
use broadcast_core::ids::TrackId;
use broadcast_core::stage::Instant;
use dash_common::loopback::Origin;
use dash_common::synth::{Addressing, MPD_URL, Synth};
use dash_common::world::{MICROS, World};
use dash_sim::{Answer, Backend, DashSim, Logged, SEC, StaticBackend, WorldBackend};

/// The harness's microsecond clock as the session's `now`.
fn ts(us: u64) -> Instant {
    Instant::from_micros(us)
}

const HOST: &str = "http://dash.test";
const MANIFEST: &str = "manifest.mpd";
const AST_US: i64 = 1_700_000_000 * MICROS;

fn url_of(rel: &str) -> String {
    format!("{HOST}/{rel}")
}

fn text_sim(rel: &str, text: String, config: Config) -> DashSim {
    let url = url_of(rel);
    let origin = Origin::new().doc(&url, text.into_bytes());
    DashSim::new(
        &url,
        config,
        World::new(AST_US),
        Box::new(StaticBackend(origin)),
    )
}

fn manifest_text() -> String {
    test_fixtures::read_to_string(&format!("dash/{MANIFEST}"))
}

fn finished(mut sim: DashSim) -> DashSim {
    sim.run_to_terminal(900 * SEC);
    sim
}

fn kinds(sim: &DashSim) -> Vec<(ErrorKind, bool)> {
    sim.errors()
}

fn is_mpd(l: &Logged) -> bool {
    l.is_mpd()
}

fn serve_mpd_with(sim: &mut DashSim, body: &'static [u8]) {
    sim.fault = Some(Box::new(move |req: &Logged, _| {
        is_mpd(req).then(|| Answer::ok(body.to_vec()))
    }));
}

#[test]
fn an_mpd_that_is_not_xml_is_a_parse_error_reported_once_and_fatal_at_the_key_failure_limit() {
    let mut config = test_harness::client::config();
    config.max_key_failures = 3;
    let mut sim = DashSim::static_origin(&url_of(MANIFEST), config);
    serve_mpd_with(&mut sim, b"<html><body>captive portal</body></html>");
    let sim = finished(sim);
    assert_eq!(
        kinds(&sim),
        vec![
            (ErrorKind::MpdParse { reason: "not_mpd" }, false),
            (ErrorKind::MpdParse { reason: "not_mpd" }, true),
        ]
    );
    assert_eq!(sim.log.iter().filter(|l| l.is_mpd()).count(), 3);
    let gaps: Vec<u64> = sim
        .log
        .windows(2)
        .map(|w| (w[1].send_elapsed_us - w[0].send_elapsed_us) / SEC)
        .collect();
    assert_eq!(gaps[0], 2, "the first backoff step, exactly");
    assert!(
        (3..=4).contains(&gaps[1]),
        "the second step is 4 s, jittered below it: {gaps:?}"
    );
    assert_eq!(sim.count(|e| matches!(e, Event::Sample { .. })), 0);
}

#[test]
fn each_mpd_parse_failure_names_its_reason() {
    let cases: [(&'static [u8], &str); 3] = [
        (b"<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\"", "xml"),
        (&[0xff, 0xfe, 0x00, 0x80], "invalid_utf8"),
        (b"<Other/>", "not_mpd"),
    ];
    for (body, reason) in cases {
        let mut config = test_harness::client::config();
        config.max_key_failures = 1;
        let mut sim = DashSim::static_origin(&url_of(MANIFEST), config);
        serve_mpd_with(&mut sim, body);
        let sim = finished(sim);
        assert_eq!(
            sim.fatal(),
            Some(ErrorKind::MpdParse { reason }),
            "{reason}"
        );
    }
}

#[test]
fn a_list_presentation_without_linked_periods_fetches_nothing() {
    let text = manifest_text().replacen("type=\"static\"", "type=\"list\"", 1);
    let sim = finished(text_sim(MANIFEST, text, test_harness::client::config()));
    assert!(
        kinds(&sim).is_empty(),
        "no typed fatal for an empty list MPD"
    );
    assert!(!sim.log.is_empty());
}

#[test]
fn an_mpd_nothing_can_play_is_fatal_mpd_invalid() {
    let no_period = "<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"static\" mediaPresentationDuration=\"PT3S\"></MPD>";
    let sim = finished(text_sim(
        MANIFEST,
        no_period.to_owned(),
        test_harness::client::config(),
    ));
    assert_eq!(
        kinds(&sim),
        vec![(
            ErrorKind::MpdInvalid {
                reason: "no_period"
            },
            true
        )]
    );
    let dynamic_without_ast = manifest_text().replacen("type=\"static\"", "type=\"dynamic\"", 1);
    let sim = finished(text_sim(
        MANIFEST,
        dynamic_without_ast,
        test_harness::client::config(),
    ));
    assert_eq!(
        sim.fatal(),
        Some(ErrorKind::MpdInvalid {
            reason: "missing_availability_start_time"
        })
    );
}

#[test]
fn cross_origin_urls_off_refuses_a_base_url_on_another_origin() {
    let text = manifest_text().replacen(
        "<Period",
        "<BaseURL>http://cdn.test/media/</BaseURL><Period",
        1,
    );
    let mut config = test_harness::client::config();
    config.dash.cross_origin_urls = false;
    let sim = finished(text_sim(MANIFEST, text.clone(), config));
    assert_eq!(
        kinds(&sim),
        vec![
            (
                ErrorKind::UnsupportedAddressing {
                    reason: "cross_origin"
                },
                false
            ),
            (
                ErrorKind::MpdInvalid {
                    reason: "no_playable_representation"
                },
                true
            ),
        ],
        "reported once for both sets, then nothing is left to play"
    );
    assert!(
        sim.log.iter().all(|l| !l.url.contains("cdn.test")),
        "no request ever reaches the foreign origin"
    );
    let sim = finished(text_sim(MANIFEST, text, test_harness::client::config()));
    assert!(
        sim.log.iter().any(|l| l.url.contains("cdn.test")),
        "with the default the MPD may name a CDN"
    );
}

#[test]
fn unsupported_features_are_reported_once_each_and_playback_goes_on() {
    let text = manifest_text()
        .replacen(
            "<Period id=\"0\" start=\"PT0.0S\">",
            "<Period id=\"0\" start=\"PT0.0S\"><EventStream schemeIdUri=\"urn:x:events\"/><Preselection id=\"pre\" preselectionComponents=\"0 1\"/>",
            1,
        )
        .replacen(
            "<ProgramInformation>",
            "<PatchLocation ttl=\"60\">patch.mpp</PatchLocation><ProgramInformation>",
            1,
        );
    let sim = finished(text_sim(MANIFEST, text, test_harness::client::config()));
    assert!(sim.ended(), "{:?}", kinds(&sim));
    let features: Vec<&str> = kinds(&sim)
        .iter()
        .filter_map(|(k, fatal)| match k {
            ErrorKind::UnsupportedFeature { feature } if !fatal => Some(*feature),
            _ => None,
        })
        .collect();
    let mut sorted = features.clone();
    sorted.sort_unstable();
    assert_eq!(sorted, ["event_stream", "mpd_patch", "preselection"]);
    assert!(kinds(&sim).iter().all(|(_, fatal)| !fatal));
}

#[test]
fn a_low_latency_live_mpd_plays_at_segment_granularity_with_one_notice() {
    let ll = |at: i64| {
        let mut base = Synth::new(AST_US, Addressing::Number)
            .with_utc("http-xsdate", "http://utc.test/xsdate");
        let mpd = base.mpd_at(at);
        mpd.replacen(
            "<SegmentTemplate ",
            "<SegmentTemplate availabilityTimeOffset=\"1.5\" availabilityTimeComplete=\"false\" ",
            2,
        )
    };
    let mut synth =
        Synth::new(AST_US, Addressing::Number).with_utc("http-xsdate", "http://utc.test/xsdate");
    synth.mpd_override = Some(Box::new(move |at| Some(ll(at))));
    let mut sim = DashSim::new(
        MPD_URL,
        test_harness::client::config(),
        World::new(AST_US + 41 * MICROS + 120_000),
        Box::new(WorldBackend(synth)),
    );
    sim.run_for(30 * SEC);
    let low: Vec<_> = kinds(&sim)
        .into_iter()
        .filter(|(k, _)| {
            *k == ErrorKind::UnsupportedFeature {
                feature: "low_latency",
            }
        })
        .collect();
    assert_eq!(low.len(), 1, "{:?}", kinds(&sim));
    assert!(sim.count(|e| matches!(e, Event::Sample { .. })) > 0);
    assert!(sim.fatal().is_none());
}

#[test]
fn protected_content_is_reported_and_all_protected_content_is_fatal_unsupported_encryption() {
    let protection =
        "<ContentProtection schemeIdUri=\"urn:mpeg:dash:mp4protection:2011\" value=\"cenc\"/>";
    let both = manifest_text().replace("<Representation", &format!("{protection}<Representation"));
    let sim = finished(text_sim(MANIFEST, both, test_harness::client::config()));
    let method = "content_protection".to_owned();
    assert_eq!(
        kinds(&sim),
        vec![
            (
                ErrorKind::UnsupportedEncryption {
                    method: method.clone()
                },
                false
            ),
            (
                ErrorKind::UnsupportedEncryption {
                    method: method.clone()
                },
                true
            ),
        ]
    );
    let video_only = manifest_text().replacen(
        "<Representation",
        &format!("{protection}<Representation"),
        1,
    );
    let sim = finished(text_sim(
        MANIFEST,
        video_only,
        test_harness::client::config(),
    ));
    assert!(sim.ended(), "the clear audio plays: {:?}", kinds(&sim));
    assert_eq!(
        kinds(&sim),
        vec![(ErrorKind::UnsupportedEncryption { method }, false)]
    );
    let tracks: Vec<usize> = sim
        .events
        .iter()
        .filter_map(|e| match e {
            Event::Tracks(t) => Some(t.len()),
            _ => None,
        })
        .collect();
    assert_eq!(tracks, [1]);
}

#[test]
fn a_subtitle_set_is_dropped_once_with_a_track_dropped_error() {
    let text = manifest_text().replacen(
        "</Period>",
        "<AdaptationSet id=\"5\" contentType=\"text\" mimeType=\"application/mp4\" codecs=\"stpp\" lang=\"en\"><Representation id=\"t\" bandwidth=\"1000\"><SegmentTemplate timescale=\"1000\" duration=\"1000\" initialization=\"t-init.m4s\" media=\"t-$Number$.m4s\"/></Representation></AdaptationSet></Period>",
        1,
    );
    let sim = finished(text_sim(MANIFEST, text, test_harness::client::config()));
    assert!(sim.ended());
    assert_eq!(
        kinds(&sim),
        vec![(
            ErrorKind::TrackDropped {
                track_id: TrackId::new(0),
                stream_type: None,
                fourcc: None
            },
            false
        )]
    );
}

fn progressive() -> Vec<u8> {
    test_fixtures::read("mp4/progressive/av-prog.mp4")
}

#[test]
fn a_progressive_mp4_served_as_a_segment_is_a_fatal_unsupported_container() {
    let mut sim = DashSim::static_origin(&url_of(MANIFEST), test_harness::client::config());
    sim.fault = Some(Box::new(|req: &Logged, _| {
        req.url
            .ends_with("chunk-stream0-00001.m4s")
            .then(|| Answer::ok(progressive()))
    }));
    let sim = finished(sim);
    assert_eq!(
        sim.fatal(),
        Some(ErrorKind::UnsupportedContainer {
            reason: "non_fragmented_mp4"
        })
    );
    assert!(!sim.ended());
}

#[test]
fn a_vod_segment_that_keeps_failing_is_fatal_after_the_configured_count_with_backoff() {
    let mut config = test_harness::client::config();
    config.max_segment_failures = 3;
    let mut sim = DashSim::static_origin(&url_of(MANIFEST), config);
    sim.fault = Some(Box::new(|req: &Logged, _| {
        req.url
            .ends_with("chunk-stream0-00002.m4s")
            .then(|| Answer::status(404))
    }));
    let sim = finished(sim);
    assert_eq!(
        sim.fatal(),
        Some(ErrorKind::SegmentFetchFailed {
            status: Some(crate::support::status(404))
        })
    );
    let at: Vec<u64> = sim
        .requests_to("chunk-stream0-00002")
        .iter()
        .map(|l| l.send_elapsed_us)
        .collect();
    assert_eq!(at.len(), 3);
    let gaps = [(at[1] - at[0]) / SEC, (at[2] - at[1]) / SEC];
    assert_eq!(gaps[0], 2, "the first step of the shared backoff, exactly");
    assert!(
        (3..=4).contains(&gaps[1]),
        "the shared 4 s step, jittered below it: {gaps:?}"
    );
    assert!(!sim.ended());
    let after = sim.log.len();
    let mut sim = sim;
    sim.run_for(60 * SEC);
    assert_eq!(sim.log.len(), after, "silent after a fatal error");
}

#[test]
fn a_live_segment_that_keeps_failing_is_skipped_with_one_error_and_a_discontinuity() {
    let mut config = test_harness::client::config();
    config.max_segment_failures = 2;
    config.backoff = broadcast_net::backoff::BackoffSteps {
        steps: vec![std::time::Duration::from_millis(100)],
        cap: std::time::Duration::from_millis(100),
    };
    let synth =
        Synth::new(AST_US, Addressing::Number).with_utc("http-xsdate", "http://utc.test/xsdate");
    let geo = synth.geo();
    let mut sim = DashSim::new(
        MPD_URL,
        config,
        World::new(AST_US + 41 * MICROS + 120_000),
        Box::new(WorldBackend(synth)),
    );
    let mut victim: Option<String> = None;
    sim.fault = Some(Box::new(move |req: &Logged, _| {
        if req.url.contains("/V/") && req.url.ends_with(".m4s") && !req.url.contains("init") {
            let v = victim.get_or_insert_with(|| req.url.clone());
            if *v == req.url {
                return Some(Answer::status(500));
            }
        }
        None
    }));
    sim.run_for(30 * SEC);
    assert!(sim.fatal().is_none(), "{:?}", kinds(&sim));
    let skipped = kinds(&sim)
        .into_iter()
        .filter(|(k, _)| {
            *k == ErrorKind::SegmentFetchFailed {
                status: Some(crate::support::status(500)),
            }
        })
        .count();
    assert_eq!(skipped, 1);
    let order: Vec<&str> = sim
        .events
        .iter()
        .filter_map(|e| match e {
            Event::Error { kind, .. } if kind.name() == "segment_fetch_failed" => Some("error"),
            Event::Discontinuity => Some("discontinuity"),
            _ => None,
        })
        .collect();
    assert_eq!(&order[..2], ["error", "discontinuity"], "{order:?}");
    let _ = geo;
}

#[test]
fn an_init_that_keeps_failing_is_fatal_init_fetch_failed_and_retry_after_is_honoured() {
    let mut config = test_harness::client::config();
    config.max_key_failures = 3;
    let mut sim = DashSim::static_origin(&url_of(MANIFEST), config);
    sim.fault = Some(Box::new(|req: &Logged, _| {
        req.url
            .ends_with("init-stream0.m4s")
            .then(|| Answer::status_with(503, crate::support::headers(&[("Retry-After", "7")])))
    }));
    let sim = finished(sim);
    assert_eq!(
        sim.fatal(),
        Some(ErrorKind::InitFetchFailed {
            status: Some(crate::support::status(503))
        })
    );
    let at: Vec<u64> = sim
        .requests_to("init-stream0")
        .iter()
        .map(|l| l.send_elapsed_us)
        .collect();
    assert_eq!(at.len(), 3);
    assert_eq!(
        (at[1] - at[0]) / SEC,
        7,
        "Retry-After 7 s beats the 2 s step"
    );
    assert_eq!((at[2] - at[1]) / SEC, 7);
}

#[test]
fn an_undecodable_init_is_init_decode_failed_then_fatal_at_the_limit() {
    let mut config = test_harness::client::config();
    config.max_key_failures = 3;
    let mut sim = DashSim::static_origin(&url_of(MANIFEST), config);
    sim.fault = Some(Box::new(|req: &Logged, _| {
        req.url
            .ends_with("init-stream0.m4s")
            .then(|| Answer::ok(vec![0u8; 400]))
    }));
    let sim = finished(sim);
    assert_eq!(
        kinds(&sim),
        vec![
            (ErrorKind::InitDecodeFailed, false),
            (ErrorKind::InitDecodeFailed, true)
        ]
    );
}

#[test]
fn an_oversize_segment_body_is_reported_once_and_counted_as_a_failure() {
    let mut config = test_harness::client::config();
    config.max_segment_bytes = 5_000;
    config.max_segment_failures = 2;
    let sim = finished(DashSim::static_origin(&url_of(MANIFEST), config));
    let names: Vec<ErrorKind> = kinds(&sim).into_iter().map(|(k, _)| k).collect();
    assert_eq!(
        names
            .iter()
            .filter(|k| **k
                == ErrorKind::BodyTooLarge {
                    field: "max_segment_bytes"
                })
            .count(),
        1
    );
    assert!(matches!(
        sim.fatal(),
        Some(ErrorKind::SegmentFetchFailed { status: None })
    ));
}

#[test]
fn an_oversize_mpd_is_reported_once_and_retried_forever_with_backoff() {
    let mut config = test_harness::client::config();
    config.max_manifest_bytes = 100;
    let mut sim = DashSim::static_origin(&url_of(MANIFEST), config);
    sim.run_for(300 * SEC);
    assert!(sim.fatal().is_none());
    assert_eq!(
        kinds(&sim),
        vec![(
            ErrorKind::BodyTooLarge {
                field: "max_manifest_bytes"
            },
            false
        )]
    );
    let n = sim.log.iter().filter(|l| l.is_mpd()).count();
    assert!(
        n > 10 && n < 60,
        "bounded retry rate: {n} requests in 300 s"
    );
}

#[test]
fn errors_are_reported_again_after_a_success_resets_them() {
    let mut config = test_harness::client::config();
    config.max_segment_failures = 2;
    config.backoff = broadcast_net::backoff::BackoffSteps {
        steps: vec![std::time::Duration::from_millis(50)],
        cap: std::time::Duration::from_millis(50),
    };
    let synth =
        Synth::new(AST_US, Addressing::Number).with_utc("http-xsdate", "http://utc.test/xsdate");
    let mut sim = DashSim::new(
        MPD_URL,
        config,
        World::new(AST_US + 41 * MICROS + 120_000),
        Box::new(WorldBackend(synth)),
    );
    let mut victims: Vec<String> = Vec::new();
    sim.fault = Some(Box::new(move |req: &Logged, _| {
        if req.url.contains("/V/") && req.url.ends_with(".m4s") && !req.url.contains("init") {
            if victims.contains(&req.url) {
                return Some(Answer::status(500));
            }
            if victims.len() < 2 && (victims.is_empty() || req.send_elapsed_us > 14 * SEC) {
                victims.push(req.url.clone());
                return Some(Answer::status(500));
            }
        }
        None
    }));
    sim.run_for(40 * SEC);
    let skipped = kinds(&sim)
        .into_iter()
        .filter(|(k, _)| matches!(k, ErrorKind::SegmentFetchFailed { .. }))
        .count();
    assert_eq!(
        skipped, 2,
        "samples in between reset the once-per-kind rule"
    );
}

#[test]
fn the_vod_playout_gate_starts_at_the_vod_lead_and_the_live_gate_at_the_segment_based_lead() {
    let start_at = |sim: &DashSim| {
        sim.events
            .iter()
            .position(|e| matches!(e, Event::Buffer(BufferEvent::Start { .. })))
    };
    let samples_before_start = |sim: &DashSim| {
        let at = start_at(sim).expect("a Start");
        sim.events[..at]
            .iter()
            .filter(|e| matches!(e, Event::Sample { .. }))
            .count()
    };
    let mut short = test_harness::client::config();
    short.playout.vod_start_lead = Duration::from_millis(500);
    let mut long = test_harness::client::config();
    long.playout.vod_start_lead = Duration::from_micros(2_500_000);
    let a = finished(DashSim::static_origin(&url_of(MANIFEST), short));
    let b = finished(DashSim::static_origin(&url_of(MANIFEST), long));
    assert!(samples_before_start(&a) < samples_before_start(&b));

    let live = |lead: Duration| {
        let mut config = test_harness::client::config();
        config.playout.live_start_lead = lead;
        let synth = Synth::new(AST_US, Addressing::Number)
            .with_utc("http-xsdate", "http://utc.test/xsdate");
        let mut sim = DashSim::new(
            MPD_URL,
            config,
            World::new(AST_US + 41 * MICROS + 120_000),
            Box::new(WorldBackend(synth)),
        );
        sim.run_for(30 * SEC);
        sim
    };
    let quick = live(Duration::from_secs(1));
    let slow = live(Duration::from_secs(1_000));
    let cap = live(Duration::from_secs(6));
    assert!(samples_before_start(&quick) < samples_before_start(&slow));
    assert_eq!(
        samples_before_start(&slow),
        samples_before_start(&cap),
        "the lead is capped at three times maxSegmentDuration (6 s): a larger setting changes nothing"
    );
}

#[test]
fn a_closed_session_ignores_everything_and_a_dash_session_reports_ended_once() {
    let sim = finished(DashSim::static_origin(
        &url_of(MANIFEST),
        test_harness::client::config(),
    ));
    assert_eq!(
        sim.events
            .iter()
            .filter(|e| matches!(e, Event::Status(Status::Ended)))
            .count(),
        1
    );
    let mut sim = sim;
    sim.session.reconnect(ts(sim.world.mono()));
    let after = sim.log.len();
    sim.run_for(30 * SEC);
    assert_eq!(
        sim.log.len(),
        after,
        "an ended presentation ignores reconnect"
    );
    sim.session.close(ts(sim.world.mono()));
    assert!(sim.session.poll(ts(0)).is_none());
}

#[test]
fn only_the_first_mpd_not_found_or_gone_is_reported_as_not_found() {
    for status in [404u16, 410] {
        let mut sim = DashSim::static_origin(&url_of(MANIFEST), test_harness::client::config());
        let mut first = true;
        sim.fault = Some(Box::new(move |req: &Logged, _| {
            if is_mpd(req) && first {
                first = false;
                return Some(Answer::status(status));
            }
            None
        }));
        let sim = finished(sim);
        assert!(sim.ended());
        assert_eq!(
            sim.statuses()
                .iter()
                .filter(|s| **s == Status::NotFound)
                .count(),
            1,
            "{status}"
        );
    }
    let synth =
        Synth::new(AST_US, Addressing::Number).with_utc("http-xsdate", "http://utc.test/xsdate");
    let mut sim = DashSim::new(
        MPD_URL,
        test_harness::client::config(),
        World::new(AST_US + 41 * MICROS + 120_000),
        Box::new(WorldBackend(synth)),
    );
    let mut seen = 0;
    sim.fault = Some(Box::new(move |req: &Logged, _| {
        if is_mpd(req) {
            seen += 1;
            if seen == 3 {
                return Some(Answer::status(404));
            }
        }
        None
    }));
    sim.run_for(20 * SEC);
    assert!(
        !sim.statuses().contains(&Status::NotFound),
        "a refresh that 404s after a good MPD is a retry, not 'not found'"
    );
}

#[test]
fn a_truncated_mpd_transfer_is_a_transport_failure_not_a_parse_error() {
    let mut sim = DashSim::static_origin(&url_of(MANIFEST), test_harness::client::config());
    let mut first = true;
    sim.fault = Some(Box::new(move |req: &Logged, _| {
        if is_mpd(req) && first {
            first = false;
            let text = test_fixtures::read(&format!("dash/{MANIFEST}"));
            return Some(Answer::Truncated {
                body: text[..text.len() / 2].to_vec(),
                declared: text.len(),
            });
        }
        None
    }));
    let sim = finished(sim);
    assert!(sim.ended());
    assert!(
        sim.errors().is_empty(),
        "a cut-off MPD is retried silently: {:?}",
        sim.errors()
    );
}

#[test]
fn a_good_mpd_between_bad_ones_resets_the_parse_failure_count() {
    let mut config = test_harness::client::config();
    config.max_key_failures = 3;
    let synth =
        Synth::new(AST_US, Addressing::Number).with_utc("http-xsdate", "http://utc.test/xsdate");
    let mut sim = DashSim::new(
        MPD_URL,
        config,
        World::new(AST_US + 41 * MICROS + 120_000),
        Box::new(WorldBackend(synth)),
    );
    let mut seen = 0;
    sim.fault = Some(Box::new(move |req: &Logged, _| {
        if is_mpd(req) {
            seen += 1;
            if matches!(seen, 3 | 4 | 6 | 7) {
                return Some(Answer::ok(b"not xml".to_vec()));
            }
        }
        None
    }));
    sim.run_for(60 * SEC);
    assert!(sim.fatal().is_none(), "{:?}", sim.errors());
    assert!(sim.count(|e| matches!(e, Event::Sample { .. })) > 0);
}

#[test]
fn utc_timing_notices_name_the_scheme_and_the_foreign_origin() {
    let ntp = Synth::new(AST_US, Addressing::Number).with_utc("ntp", "pool.ntp.org");
    let mut sim = DashSim::new(
        MPD_URL,
        test_harness::client::config(),
        World::new(AST_US + 41 * MICROS + 120_000),
        Box::new(WorldBackend(ntp)),
    );
    sim.give_host_clock();
    sim.run_for(10 * SEC);
    assert_eq!(
        kinds(&sim),
        vec![(
            ErrorKind::UnsupportedFeature {
                feature: "utc_timing_scheme"
            },
            false
        )]
    );

    let mut config = test_harness::client::config();
    config.dash.cross_origin_urls = false;
    let foreign =
        Synth::new(AST_US, Addressing::Number).with_utc("http-xsdate", "http://utc.test/xsdate");
    let mut sim = DashSim::new(
        MPD_URL,
        config,
        World::new(AST_US + 41 * MICROS + 120_000),
        Box::new(WorldBackend(foreign)),
    );
    sim.give_host_clock();
    sim.run_for(10 * SEC);
    assert_eq!(
        kinds(&sim),
        vec![(
            ErrorKind::UnsupportedFeature {
                feature: "utc_cross_origin"
            },
            false
        )]
    );
    assert!(sim.requests_to("utc.test").is_empty());
}

#[test]
fn an_unresolved_xlink_set_is_reported_as_the_xlink_feature() {
    let text = manifest_text().replacen(
        "<AdaptationSet id=\"1\"",
        "<AdaptationSet id=\"9\" xlink:href=\"http://dash.test/remote.xml\" xlink:actuate=\"onLoad\"/><AdaptationSet id=\"1\"",
        1,
    );
    let sim = finished(text_sim(MANIFEST, text, test_harness::client::config()));
    assert!(sim.ended(), "{:?}", kinds(&sim));
    assert!(
        kinds(&sim)
            .iter()
            .any(|(k, _)| *k == ErrorKind::UnsupportedFeature { feature: "xlink" }),
        "{:?}",
        kinds(&sim)
    );
}

#[test]
fn a_stream_whose_only_track_is_encrypted_is_fatal_unsupported_encryption() {
    use dash_common::world::World as W;
    let whole = test_fixtures::read("mp4/h264-cenc.mp4");
    let split = fmp4_split::split(&whole).unwrap();
    let init = fmp4_split::drop_track(&split.init, 2);
    let segments = fmp4_split::group(&split.segments, 4);
    let mut entries = String::new();
    let mut origin = Origin::new().doc(&format!("{HOST}/m/init.mp4"), init);
    for (i, seg) in segments.iter().enumerate() {
        entries.push_str(&format!("<SegmentURL media=\"s{i}.m4s\"/>"));
        origin = origin.doc(&format!("{HOST}/m/s{i}.m4s"), seg.clone());
    }
    let mpd = format!(
        "<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"static\" mediaPresentationDuration=\"PT{}S\" minBufferTime=\"PT1S\"><Period><AdaptationSet mimeType=\"video/mp4\"><Representation id=\"m\" bandwidth=\"500000\" codecs=\"avc1.64001e\"><SegmentList timescale=\"1000\" duration=\"1000\"><Initialization sourceURL=\"init.mp4\"/>{entries}</SegmentList></Representation></AdaptationSet></Period></MPD>",
        segments.len()
    );
    let url = format!("{HOST}/m/manifest.mpd");
    let origin = origin.doc(&url, mpd.into_bytes());
    let mut sim = DashSim::new(
        &url,
        test_harness::client::config(),
        W::new(AST_US),
        Box::new(StaticBackend(origin)),
    );
    sim.run_to_terminal(120 * SEC);
    assert_eq!(
        sim.fatal(),
        Some(ErrorKind::UnsupportedEncryption {
            method: "encv".to_owned()
        })
    );
    assert_eq!(sim.count(|e| matches!(e, Event::Sample { .. })), 0);
}

#[test]
fn a_feature_is_reported_once_per_session_even_across_a_reconnect() {
    let text = manifest_text().replacen(
        "<Period id=\"0\" start=\"PT0.0S\">",
        "<Period id=\"0\" start=\"PT0.0S\"><EventStream schemeIdUri=\"urn:x:events\"/>",
        1,
    );
    let mut config = test_harness::client::config();
    config.max_inflight_segments = 1;
    let mut sim = text_sim(MANIFEST, text, config);
    while !sim.events.iter().any(|e| matches!(e, Event::Sample { .. })) {
        sim.run_for(10_000);
    }
    sim.session.reconnect(ts(sim.world.mono()));
    let sim = finished(sim);
    assert!(sim.ended());
    let n = kinds(&sim)
        .iter()
        .filter(|(k, _)| {
            *k == ErrorKind::UnsupportedFeature {
                feature: "event_stream",
            }
        })
        .count();
    assert_eq!(n, 1, "{:?}", kinds(&sim));
}

#[test]
fn live_edge_lost_is_reported_again_after_the_session_recovered() {
    let synth =
        Synth::new(AST_US, Addressing::Number).with_utc("http-xsdate", "http://utc.test/xsdate");
    let mut sim = DashSim::new(
        MPD_URL,
        test_harness::client::config(),
        World::new(AST_US + 41 * MICROS + 120_000),
        Box::new(WorldBackend(synth)),
    );
    sim.run_for(12 * SEC);
    sim.sleep(120 * SEC);
    sim.run_for(30 * SEC);
    sim.sleep(120 * SEC);
    sim.run_for(30 * SEC);
    assert!(sim.fatal().is_none(), "{:?}", kinds(&sim));
    let lost = kinds(&sim)
        .iter()
        .filter(|(k, _)| *k == ErrorKind::LiveEdgeLost)
        .count();
    assert_eq!(
        lost, 2,
        "once per run, and a run ends when samples flow again"
    );
}

#[test]
fn an_mpd_violating_a_schema_rule_is_a_parse_error_naming_its_reason() {
    let mut config = test_harness::client::config();
    config.max_key_failures = 1;
    let text = manifest_text().replacen("timescale=\"90000\"", "timescale=\"0\"", 1);
    let sim = finished(text_sim(MANIFEST, text, config));
    assert_eq!(sim.fatal(), Some(ErrorKind::MpdParse { reason: "invalid" }));
}

#[test]
fn an_mpd_over_the_period_limit_is_too_large() {
    let mut config = test_harness::client::config();
    config.max_key_failures = 1;
    let mut text = String::from(
        "<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"static\" \
         mediaPresentationDuration=\"PT3S\">",
    );
    for _ in 0..1_001 {
        text.push_str("<Period/>");
    }
    text.push_str("</MPD>");
    let sim = finished(text_sim(MANIFEST, text, config));
    assert_eq!(
        sim.fatal(),
        Some(ErrorKind::MpdParse {
            reason: "too_large"
        })
    );
}

const PLAN_HEAD: &str = "<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"static\" \
                         mediaPresentationDuration=\"PT3S\"><Period id=\"0\">\
                         <AdaptationSet contentType=\"video\" mimeType=\"video/mp4\">";
const PLAN_TAIL: &str = "</AdaptationSet></Period></MPD>";

#[test]
fn a_representation_dropped_at_segment_time_reports_its_addressing_reason() {
    let body = format!(
        "{PLAN_HEAD}<Representation id=\"0\" mimeType=\"video/mp4\" bandwidth=\"1\">\
         <SegmentTemplate timescale=\"90000\" initialization=\"init-$RepresentationID$.m4s\" \
         media=\"s-$RepresentationID$-$Number$.m4s\" startNumber=\"1\"><SegmentTimeline>\
         <S t=\"90000\" d=\"90000\"/><S t=\"0\" d=\"90000\"/></SegmentTimeline>\
         </SegmentTemplate></Representation>{PLAN_TAIL}"
    );
    let sim = finished(text_sim(MANIFEST, body, test_harness::client::config()));
    assert!(
        sim.errors().iter().any(|(kind, fatal)| !*fatal
            && matches!(
                kind,
                ErrorKind::UnsupportedAddressing {
                    reason: "timeline_not_increasing"
                }
            )),
        "the dropped Representation reports its addressing reason: {:?}",
        sim.errors()
    );
}

struct DamageFirstTwo {
    inner: StaticBackend,
    damaged: usize,
}

impl Backend for DamageFirstTwo {
    fn serve(&mut self, at: i64, req: &Logged) -> Answer {
        let answer = self.inner.serve(at, req);
        match answer {
            Answer::Full {
                status,
                headers,
                body,
            } if req.url.contains("chunk-stream0-")
                && self.damaged < 2
                && status == http::StatusCode::OK =>
            {
                self.damaged += 1;
                let mut body = body;
                let mut pos = 0;
                while pos + 8 <= body.len() {
                    let size =
                        u32::from_be_bytes(body[pos..pos + 4].try_into().expect("a box size"))
                            as usize;
                    if &body[pos + 4..pos + 8] == b"moof" {
                        body[pos..pos + 4].copy_from_slice(&8u32.to_be_bytes());
                        break;
                    }
                    if size < 8 {
                        break;
                    }
                    pos += size;
                }
                Answer::Full {
                    status,
                    headers,
                    body,
                }
            }
            other => other,
        }
    }
}

#[test]
fn two_damaged_fragments_report_one_unsupported_container() {
    let mut sim = DashSim::new(
        &url_of(MANIFEST),
        test_harness::client::config(),
        World::new(AST_US),
        Box::new(DamageFirstTwo {
            inner: StaticBackend(Origin::new()),
            damaged: 0,
        }),
    );
    sim.run_to_terminal(60 * SEC);
    let reported = sim
        .errors()
        .iter()
        .filter(|(kind, fatal)| {
            !*fatal
                && matches!(
                    kind,
                    ErrorKind::UnsupportedContainer {
                        reason: "damaged_fragment"
                    }
                )
        })
        .count();
    assert_eq!(
        reported,
        1,
        "{:?} ended={} samples={} requests={}",
        sim.errors(),
        sim.ended(),
        sim.samples().len(),
        sim.log.len()
    );
}

#[test]
fn selecting_audio_on_an_mpd_without_audio_is_no_such_rendition() {
    let text = manifest_text();
    let start = text.find("<AdaptationSet id=\"1\"").expect("audio set");
    let end = text[start..]
        .find("</AdaptationSet>")
        .map(|i| i + start + "</AdaptationSet>".len())
        .expect("audio set end");
    let video_only = format!("{}{}", &text[..start], &text[end..]);
    let mut sim = text_sim(MANIFEST, video_only, test_harness::client::config());
    sim.run_to_terminal(60 * SEC);
    assert!(matches!(
        sim.session
            .select_audio_rendition(None, ts(sim.world.mono())),
        Err(Error::NoSuchRendition)
    ));
}

#[test]
fn a_selection_after_the_end_is_accepted_and_ignored() {
    let mut sim = DashSim::static_origin(&url_of(MANIFEST), test_harness::client::config());
    sim.run_to_terminal(60 * SEC);
    assert!(sim.ended(), "{:?}", sim.errors());
    let now = ts(sim.world.mono());
    while sim.session.poll(now).is_some() {}
    while sim.session.next_event().is_some() {}
    sim.session
        .select_variant(0, now)
        .expect("the known variant is accepted");
    sim.session
        .select_audio_rendition(Some(0), now)
        .expect("the known rendition is accepted");
    let events: Vec<Event> = std::iter::from_fn(|| sim.session.next_event()).collect();
    assert!(
        events.is_empty(),
        "an ended session ignores the choice: {events:?}"
    );
    assert!(
        sim.session.poll(now).is_none(),
        "an ended session emits no action for the choice"
    );
}

struct ResetSegments(StaticBackend);

impl Backend for ResetSegments {
    fn serve(&mut self, at: i64, req: &Logged) -> Answer {
        match self.0.serve(at, req) {
            Answer::Full {
                status: http::StatusCode::OK,
                headers: _,
                body,
            } if req.url.contains(".m4s") => Answer::ResetMid(body),
            other => other,
        }
    }
}

#[test]
fn a_transport_error_before_the_body_ends_is_a_failure_not_a_sample() {
    let mut sim = DashSim::new(
        &url_of(MANIFEST),
        test_harness::client::config(),
        World::new(AST_US),
        Box::new(ResetSegments(StaticBackend(Origin::new()))),
    );
    sim.run_to_terminal(60 * SEC);
    assert!(
        sim.samples().is_empty(),
        "a body cut short by a transport error is never delivered"
    );
    assert!(
        sim.errors().iter().any(|(kind, _)| matches!(
            kind,
            ErrorKind::SegmentFetchFailed { .. } | ErrorKind::InitFetchFailed { .. }
        )),
        "{:?}",
        sim.errors()
    );
}

/// Annex L: the session does not show a selection; it says so once and
/// plays the main content. The Alternative MPD event in the same MPD is
/// executed, not reported (its alternative MPD answers 404 here).
#[test]
fn nonlinear_events_are_reported_unsupported_once() {
    let text = manifest_text().replacen(
        "<Period id=\"0\" start=\"PT0.0S\">",
        "<Period id=\"0\" start=\"PT0.0S\">\
         <EventStream schemeIdUri=\"urn:mpeg:dash:event:alternativeMPD:replace:2025\"><Event presentationTime=\"0\" id=\"1\"><ReplacePresentation uri=\"ad.mpd\"/></Event></EventStream>\
         <EventStream schemeIdUri=\"urn:mpeg:dash:nonlinearplayback:2020\"><Event presentationTime=\"1\"><SelectionInfo contactURL=\"http://c/\"><Selection parameter=\"a\"/></SelectionInfo></Event></EventStream>",
        1,
    );
    let sim = finished(text_sim(MANIFEST, text, test_harness::client::config()));
    assert!(sim.ended(), "{:?}", kinds(&sim));
    let mut features: Vec<&str> = kinds(&sim)
        .iter()
        .filter_map(|(k, fatal)| match k {
            ErrorKind::UnsupportedFeature { feature } if !fatal => Some(*feature),
            _ => None,
        })
        .collect();
    features.sort_unstable();
    assert_eq!(features, ["nonlinear_playback"]);
}

fn with_ad(event: &str) -> (Origin, String) {
    let ad = manifest_text().replacen(
        "<ProgramInformation>",
        "<BaseURL>http://ads.test/</BaseURL><ProgramInformation>",
        1,
    );
    let main = manifest_text().replacen(
        "<Period id=\"0\" start=\"PT0.0S\">",
        &format!("<Period id=\"0\" start=\"PT0.0S\">{event}"),
        1,
    );
    let url = url_of(MANIFEST);
    let origin = Origin::new()
        .doc(&url, main.into_bytes())
        .doc("http://ads.test/ad.mpd", ad.into_bytes())
        .mount("ads.test", "");
    (origin, url)
}

/// ISO/IEC 23009-1:2026 5.16: the session fetches the alternative MPD the
/// event names, plays it and returns, and every request reports CMCD as the
/// MPD's ClientDataReporting asks (Annex K.3.7), with the host's session id.
#[test]
fn an_alternative_presentation_and_cmcd_go_through_the_session() {
    let event = "<EventStream schemeIdUri=\"urn:mpeg:dash:event:alternativeMPD:insert:2025\" timescale=\"1000\"><Event presentationTime=\"1000\" duration=\"2000\" id=\"7\"><InsertPresentation uri=\"http://ads.test/ad.mpd\" maxDuration=\"2000\"/></Event></EventStream>";
    let (origin, url) = with_ad(event);
    let mut sim = DashSim::new(
        &url,
        test_harness::client::config(),
        World::new(AST_US),
        Box::new(StaticBackend(origin)),
    );
    sim.session.set_cmcd_session("s-1".to_owned());
    sim.run_to_terminal(900 * SEC);
    assert!(sim.ended(), "{:?}", kinds(&sim));
    let urls: Vec<&str> = sim.log.iter().map(|l| l.url.as_str()).collect();
    assert!(urls.contains(&"http://ads.test/ad.mpd"), "{urls:?}");
    assert!(
        urls.contains(&"http://ads.test/chunk-stream0-00001.m4s"),
        "{urls:?}"
    );
    let ad_last = urls
        .iter()
        .rposition(|u| u.starts_with("http://ads.test/chunk"))
        .unwrap();
    assert!(
        urls[ad_last..].contains(&"http://dash.test/chunk-stream0-00002.m4s"),
        "the main presentation resumes: {urls:?}"
    );
    assert!(!kinds(&sim).iter().any(|(k, _)| matches!(
        k,
        ErrorKind::UnsupportedFeature {
            feature: "alternative_mpd"
        }
    )));
}

/// The return from the alternative presentation starts the main video at the
/// sync sample before RT; the session says which of those samples are
/// decoded but not shown.
#[test]
fn the_session_reports_where_shown_video_starts_after_the_return() {
    let event = "<EventStream schemeIdUri=\"urn:mpeg:dash:event:alternativeMPD:insert:2025\" timescale=\"1000\"><Event presentationTime=\"1000\" duration=\"2000\" id=\"7\"><InsertPresentation uri=\"http://ads.test/ad.mpd\" maxDuration=\"2000\"/></Event></EventStream>";
    let (origin, url) = with_ad(event);
    let mut sim = DashSim::new(
        &url,
        test_harness::client::config(),
        World::new(AST_US),
        Box::new(StaticBackend(origin)),
    );
    sim.run_to_terminal(900 * SEC);
    assert!(sim.ended(), "{:?}", kinds(&sim));
    assert!(
        sim.events.iter().any(|e| matches!(
            e,
            broadcast_client::Event::PresentFrom { track, pts } if track.value() == 1 && *pts == 90_000
        )),
        "no PresentFrom"
    );
}

#[test]
fn cmcd_is_carried_on_the_session_s_requests() {
    let text = manifest_text().replacen(
        "<ServiceDescription id=\"0\">\n\t</ServiceDescription>",
        "<ServiceDescription id=\"0\"><ClientDataReporting schemeIdUri=\"urn:mpeg:dash:cta-5004:2023\"><CMCDParameters version=\"2\" keys=\"ot sid v bl\"/></ClientDataReporting></ServiceDescription>",
        1,
    );
    let mut sim = text_sim(MANIFEST, text, test_harness::client::config());
    sim.session.set_cmcd_session("s-1".to_owned());
    let mut host = dash_runtime::cmcd::CmcdPayload::new();
    host.insert(
        dash_runtime::cmcd::CmcdKey::Bl,
        dash_runtime::cmcd::CmcdValue::list(vec![(4000, Some("v"))]),
    );
    sim.session.set_cmcd_values(host);
    let sim = finished(sim);
    assert!(sim.ended(), "{:?}", kinds(&sim));
    let seg = sim
        .log
        .iter()
        .find(|l| l.url.contains("chunk-stream0-00001.m4s"))
        .expect("segment requested");
    assert!(
        seg.url
            .ends_with("?CMCD=bl%3D%284000%3Bv%29%2Cot%3Dv%2Csid%3D%22s-1%22%2Cv%3D2"),
        "{}",
        seg.url
    );
}
