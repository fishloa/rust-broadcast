//! The events the DASH client dispatches on receive: Alternative MPD events
//! (ISO/IEC 23009-1:2026 5.16) from Shaka Player's alternate-MPD asset,
//! Annex L selection windows from ISO example G.24, and 5.8.5.16
//! supplementary video Preselections (hand-built: no public MPD has one);
//! plus the Annex L callback, the 5.8.5.16.4 VVC `@processingInfo` syntax
//! and the Annex M ARI index (hand-built: no ARI track exists).

use std::num::NonZeroUsize;
use std::time::Duration;

use broadcast_core::stage::Instant;
use dash_runtime::ari::AriIndex;
use dash_runtime::client::{Action, DashClient, DashClientConfig, Notice, Output};
use dash_runtime::nonlinear::callback_url;
use dash_runtime::supplementary::{ProcessingInfoError, VvcProcessingInfo};
use isobmff::cmaf_ari::{AriTrackChunk, CmafAriConfigurationBox, CmafAriSample};
use url::Url;

fn outputs_of(mpd: &[u8]) -> Vec<Output> {
    let mut client = DashClient::new(dash_runtime::client::DashClientConfig::new(
        Url::parse("http://dash.test/m.mpd").unwrap(),
        test_harness::dash::dash_config(),
        test_harness::dash::pull_limits().with_max_queued_output_bytes(NonZeroUsize::MAX),
    ));
    let Some(Action::FetchMpd { .. }) = client.poll(Instant::from_micros(0)) else {
        panic!("mpd")
    };
    client.on_mpd(mpd, Instant::from_micros(0)).unwrap();
    std::iter::from_fn(|| client.next_output()).collect()
}

fn has_notice(out: &[Output], n: Notice) -> bool {
    out.iter()
        .any(|o| matches!(o, Output::Notice(x) if *x == n))
}

#[test]
fn shaka_replace_event_is_scheduled_with_its_url_deviation_reported() {
    let Some(bytes) =
        test_fixtures::require_bytes("dash/alt-mpd/shaka-dash-mpd-alternate.mpd", "shaka_events")
    else {
        return;
    };
    let out = outputs_of(&bytes);
    assert!(has_notice(&out, Notice::AlternativeMpdUrlAttribute));
    assert!(!has_notice(&out, Notice::EventStreamIgnored));
}

fn g24_mpd() -> Option<Vec<u8>> {
    let fragment = test_fixtures::require_bytes(
        "dash/iso-23009-1-ed6-examples/example_G24.xml",
        "g24_events",
    )?;
    let fragment = String::from_utf8(fragment).unwrap();
    Some(
        format!(
            "<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"static\" minBufferTime=\"PT1S\" mediaPresentationDuration=\"PT600S\"><Period id=\"1\" duration=\"PT600S\">{fragment}<AdaptationSet mimeType=\"video/mp4\"><SegmentTemplate timescale=\"1\" duration=\"2\" initialization=\"i.mp4\" media=\"$Number$.m4s\"/><Representation id=\"v\" bandwidth=\"1\" codecs=\"avc1.4d400d\"/></AdaptationSet></Period></MPD>"
        )
        .into_bytes(),
    )
}

#[test]
fn iso_g24_selection_window_is_dispatched_and_reports_through_the_callback() {
    let Some(mpd) = g24_mpd() else { return };
    let out = outputs_of(&mpd);
    let (period_id, sel) = out
        .iter()
        .find_map(|o| match o {
            Output::NonLinearSelection {
                period_id,
                selection,
                ..
            } => Some((period_id.clone(), selection.clone())),
            _ => None,
        })
        .expect("a selection window");
    assert_eq!(sel.start, Duration::from_secs(530));
    assert_eq!(sel.duration, Some(Duration::from_secs(30)));
    assert_eq!(
        sel.data_format.as_deref(),
        Some("urn:xapp:2020:userinterface1")
    );
    assert_eq!(sel.choices.len(), 3);
    assert_eq!(
        sel.choices[2].data.as_deref(),
        Some(&b"Bill frames Alice"[..])
    );
    let url = sel
        .callback_url(
            &Url::parse("http://dash.test/m.mpd").unwrap(),
            period_id.as_deref().unwrap(),
            &sel.choices[1],
        )
        .unwrap();
    assert_eq!(
        url.as_str(),
        "http://cdn.com/content_xyz/1/selection?parameter=2"
    );
    assert!(!has_notice(&out, Notice::EventStreamIgnored));
}

/// L.3.3's own examples: Period 0 choosing "blue", and a contact URL
/// without its trailing slash.
#[test]
fn the_callback_follows_the_l_3_3_examples() {
    let base = Url::parse("http://x/").unwrap();
    assert_eq!(
        callback_url(&base, "http://cdn.com/content_xyz/", "0", "blue")
            .unwrap()
            .as_str(),
        "http://cdn.com/content_xyz/0/selection?parameter=blue"
    );
    assert_eq!(
        callback_url(&base, "http://cdn.com/content_xyz", "2", "a b")
            .unwrap()
            .as_str(),
        "http://cdn.com/content_xyz/2/selection?parameter=a+b"
    );
}

#[test]
fn a_base64_selection_is_decoded_and_a_broken_one_reported() {
    let mpd = |data: &str| {
        format!(
            "<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"static\" minBufferTime=\"PT1S\" mediaPresentationDuration=\"PT10S\"><Period id=\"p\"><EventStream schemeIdUri=\"urn:mpeg:dash:nonlinearplayback:2020\"><Event presentationTime=\"1\"><SelectionInfo contactURL=\"http://c/\"><Selection parameter=\"a\" dataEncoding=\"base64\" data=\"{data}\"/></SelectionInfo></Event></EventStream><AdaptationSet mimeType=\"video/mp4\"><SegmentTemplate timescale=\"1\" duration=\"2\" initialization=\"i.mp4\" media=\"$Number$.m4s\"/><Representation id=\"v\" bandwidth=\"1\" codecs=\"avc1.4d400d\"/></AdaptationSet></Period></MPD>"
        )
    };
    let out = outputs_of(mpd("aGk=").as_bytes());
    let got = out.iter().find_map(|o| match o {
        Output::NonLinearSelection { selection, .. } => selection.choices[0].data.clone(),
        _ => None,
    });
    assert_eq!(got.as_deref(), Some(&b"hi"[..]));
    let out = outputs_of(mpd("!!").as_bytes());
    assert!(has_notice(&out, Notice::NonLinearSelectionInvalid));
}

#[test]
fn an_unknown_event_scheme_is_still_reported_ignored() {
    let out = outputs_of(b"<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"static\" minBufferTime=\"PT1S\" mediaPresentationDuration=\"PT10S\"><Period id=\"p\"><EventStream schemeIdUri=\"urn:x\"><Event presentationTime=\"1\">t</Event></EventStream><AdaptationSet mimeType=\"video/mp4\"><SegmentTemplate timescale=\"1\" duration=\"2\" initialization=\"i.mp4\" media=\"$Number$.m4s\"/><Representation id=\"v\" bandwidth=\"1\" codecs=\"avc1.4d400d\"/></AdaptationSet></Period></MPD>");
    assert!(has_notice(&out, Notice::EventStreamIgnored));
}

/// Hand-built from 5.8.5.16.4's own example: twelve subpictures, the one
/// with id 11 replaceable (`processingInfo="1 11"`).
#[test]
fn hand_built_supplementary_video_preselection_is_dispatched() {
    let out = outputs_of(b"<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"static\" minBufferTime=\"PT1S\" mediaPresentationDuration=\"PT10S\"><Period id=\"p\"><AdaptationSet id=\"1\" mimeType=\"video/mp4\"><SegmentTemplate timescale=\"1\" duration=\"2\" initialization=\"i.mp4\" media=\"$Number$.m4s\"/><Representation id=\"m\" bandwidth=\"1\" codecs=\"vvc1.1.L51.CQA.O1+3\"/></AdaptationSet><AdaptationSet id=\"2\" mimeType=\"video/mp4\"><SegmentTemplate timescale=\"1\" duration=\"2\" initialization=\"j.mp4\" media=\"s$Number$.m4s\"/><Representation id=\"s\" bandwidth=\"1\" codecs=\"vvc1.1.L51.CQA.O1+3\"/></AdaptationSet><Preselection id=\"9\" preselectionComponents=\"1 2\" codecs=\"vvc1.1.L51.CQA.O1+3\"><SupplementalProperty schemeIdUri=\"urn:mpeg:dash:supv:2022\"><SupVideoInfo processingInfo=\"1 11\"/></SupplementalProperty></Preselection></Period></MPD>");
    let video = out
        .iter()
        .find_map(|o| match o {
            Output::SupplementaryVideo { video, .. } => Some(video.clone()),
            _ => None,
        })
        .expect("supplementary video");
    assert_eq!(
        (video.main.as_str(), video.partial.as_slice()),
        ("1", &["2".to_owned()][..])
    );
    assert_eq!(video.processing_info.as_deref(), Some("1 11"));
    let vvc = video.vvc.unwrap().unwrap();
    assert!(vvc.data_units_replaceable);
    assert_eq!(vvc.region_ids, [11]);
}

#[test]
fn the_vvc_processing_info_follows_its_abnf() {
    let ok = VvcProcessingInfo::parse("0 3\t4").unwrap();
    assert!(!ok.data_units_replaceable);
    assert_eq!(ok.region_ids, [3, 4]);
    assert_eq!(
        VvcProcessingInfo::parse("2 1"),
        Err(ProcessingInfoError::DataUnitsReplaceable)
    );
    assert_eq!(
        VvcProcessingInfo::parse("1"),
        Err(ProcessingInfoError::RegionId)
    );
    assert_eq!(
        VvcProcessingInfo::parse("1 x"),
        Err(ProcessingInfoError::RegionId)
    );
    assert_eq!(
        VvcProcessingInfo::parse("1 -2"),
        Err(ProcessingInfoError::RegionId)
    );
}

fn ari_bytes(sample: &CmafAriSample) -> Vec<u8> {
    use broadcast_core::Serialize;
    let mut out = vec![0; sample.serialized_len()];
    sample.serialize_into(&mut out).unwrap();
    out
}

/// Hand-built from Annex M.2: three tracks; the best switch target fits the
/// budget, starts with a SAP of type 1 to 3 and is not lost.
#[test]
fn hand_built_ari_index_answers_per_track_and_picks_a_switch_target() {
    let config = CmafAriConfigurationBox::new(1, vec![10, 20, 30])
        .with_quality_identifiers(vec!["qlin".to_owned()]);
    let mut index = AriIndex::new(config, NonZeroUsize::new(2).unwrap());
    let sample = CmafAriSample::new(vec![
        AriTrackChunk::new(0, 1000)
            .with_sap_type(1)
            .with_qualities(vec![10]),
        AriTrackChunk::new(0, 4000)
            .with_sap_type(1)
            .with_qualities(vec![40]),
        AriTrackChunk::new(0, 3000)
            .with_sap_type(1)
            .with_qualities(vec![90])
            .with_loss(true),
    ]);
    for t in [0, 90_000, 180_000] {
        index.push(t, &ari_bytes(&sample)).unwrap();
    }
    assert_eq!(index.len(), 2, "the oldest sample leaves");
    assert!(index.chunk(10, 0).is_none());
    assert_eq!(index.chunk(20, 90_000).map(|c| c.size()), Some(4000));
    assert_eq!(index.candidates(180_000).len(), 3);
    assert_eq!(
        index.best_switch_target(180_000, 5000).map(|c| c.track_id),
        Some(20)
    );
    assert_eq!(
        index.best_switch_target(180_000, 2000).map(|c| c.track_id),
        Some(10)
    );
    assert!(index.best_switch_target(180_000, 500).is_none());
    assert!(index.push(270_000, &[0]).is_err());
}

/// A `Period@id` is one path segment of the callback, escaped, whatever it
/// holds.
#[test]
fn the_callback_escapes_the_period_id_as_one_segment() {
    let base = Url::parse("http://x/").unwrap();
    for (id, want) in [
        ("a:b", "http://c.test/n/a:b/selection?parameter=p"),
        ("x?y", "http://c.test/n/x%3Fy/selection?parameter=p"),
        ("x#y", "http://c.test/n/x%23y/selection?parameter=p"),
        ("a/b", "http://c.test/n/a%2Fb/selection?parameter=p"),
    ] {
        assert_eq!(
            callback_url(&base, "http://c.test/n/", id, "p")
                .unwrap()
                .as_str(),
            want,
            "{id}"
        );
    }
    for dots in [".", ".."] {
        assert!(callback_url(&base, "http://c.test/n/", dots, "p").is_err());
    }
}

/// A query already in `@contactURL` (a session token) is kept.
#[test]
fn the_callback_keeps_the_contact_url_query() {
    let base = Url::parse("http://x/").unwrap();
    assert_eq!(
        callback_url(&base, "http://c.test/n/?token=t1", "4", "blue")
            .unwrap()
            .as_str(),
        "http://c.test/n/4/selection?token=t1&parameter=blue"
    );
}

fn seen_events_mpd(publish: &str, with_events: bool) -> Vec<u8> {
    let events = if with_events {
        "<EventStream schemeIdUri=\"urn:mpeg:dash:nonlinearplayback:2020\" value=\"urn:x:ui\"><Event presentationTime=\"1\" duration=\"2\"><SelectionInfo selectionInfo=\"choose\" contactURL=\"http://cdn.test/\"><Selection parameter=\"1\" data=\"blue\"/></SelectionInfo></Event></EventStream>"
    } else {
        ""
    };
    let preselection = if with_events {
        "<Preselection id=\"9\" preselectionComponents=\"1\" codecs=\"avc1.4d400d\"><SupplementalProperty schemeIdUri=\"urn:mpeg:dash:supv:2022\"><SupVideoInfo processingInfo=\"1 11\"/></SupplementalProperty></Preselection>"
    } else {
        ""
    };
    format!(
        "<MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"dynamic\" availabilityStartTime=\"1970-01-01T00:00:00Z\" publishTime=\"{publish}\" minimumUpdatePeriod=\"PT1S\" timeShiftBufferDepth=\"PT60S\" minBufferTime=\"PT1S\"><Period id=\"p\" start=\"PT0S\">{events}<AdaptationSet id=\"1\" mimeType=\"video/mp4\"><SegmentTemplate timescale=\"1\" duration=\"2\" initialization=\"i.mp4\" media=\"$Number$.m4s\"/><Representation id=\"m\" bandwidth=\"1\" codecs=\"avc1.4d400d\"/></AdaptationSet>{preselection}</Period></MPD>"
    )
    .into_bytes()
}

#[test]
fn seen_selection_and_preselection_state_is_pruned_on_refresh() {
    let mut client = DashClient::new(DashClientConfig::new(
        Url::parse("http://dash.test/live.mpd").unwrap(),
        test_harness::dash::dash_config(),
        test_harness::dash::pull_limits(),
    ));
    let wall: jiff::Timestamp = "1970-01-01T00:00:40Z".parse().unwrap();
    client.set_wall_clock(wall, Instant::ZERO);
    let mut now_us = 0u64;
    while let Some(action) = client.poll(Instant::ZERO) {
        assert!(matches!(action, Action::FetchMpd { .. }));
    }
    let mut counts = Vec::new();
    for (index, (publish, with_events)) in [
        ("1970-01-01T00:00:40Z", true),
        ("1970-01-01T00:00:41Z", false),
        ("1970-01-01T00:00:42Z", true),
    ]
    .into_iter()
    .enumerate()
    {
        let mut awaited = index == 0;
        for _ in 0..30 {
            while let Some(action) = client.poll(Instant::from_micros(now_us)) {
                awaited |= matches!(action, Action::FetchMpd { .. });
            }
            if awaited {
                break;
            }
            now_us += 500_000;
        }
        assert!(awaited, "the next refresh was not requested");
        client
            .on_mpd(
                &seen_events_mpd(publish, with_events),
                Instant::from_micros(now_us),
            )
            .unwrap();
        let mut selection = 0;
        let mut supplementary = 0;
        while let Some(output) = client.next_output() {
            match output {
                Output::NonLinearSelection { .. } => selection += 1,
                Output::SupplementaryVideo { .. } => supplementary += 1,
                _ => {}
            }
        }
        counts.push((selection, supplementary));
    }
    assert_eq!(counts, [(1, 1), (0, 0), (1, 1)], "{counts:?}");
}
