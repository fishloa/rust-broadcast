//! List MPDs (ISO/IEC 23009-1 5.3.1.4, 5.3.2.6): Linked Periods import the
//! real single-period ad MPD through a sans-IO fetch action.
//!
//! The test origin serves exactly the files it holds and answers 404 for any
//! other path; every body it serves must be accepted. The ad fixture commits
//! media for Representations V1 and A only (segments 1 to 3 of 2 s), so the
//! origin serves the ad MPD with V4 and V2 cut from its text.

use std::collections::BTreeMap;

use crate::common;
use broadcast_core::ParseWith;
use broadcast_core::stage::Instant;
use broadcast_dash::Mpd;
use dash_runtime::client::{Action, DashClient, Output, ResourceId, ResponseMeta};

const AD: &str = "dash/list-mpd/imported-single-period-ad/manifest.mpd";

fn ad_mpd() -> Option<String> {
    let path = test_fixtures::require(AD, "dash list MPD")?;
    let bytes = std::fs::read(path).unwrap();
    let text = String::from_utf8(bytes).unwrap();
    let mut out = String::new();
    let mut skip = false;
    for line in text.lines() {
        if line.contains(r#"<Representation id="V4""#)
            || line.contains(r#"<Representation id="V2""#)
        {
            skip = true;
        }
        if !skip {
            out.push_str(line);
            out.push('\n');
        }
        if skip && line.contains("</Representation>") {
            skip = false;
        }
    }
    Some(out)
}

fn ad_dir() -> Option<std::path::PathBuf> {
    let loaded = common::load_any(AD)?;
    Some(
        loaded
            .url
            .to_file_path()
            .unwrap()
            .parent()
            .unwrap()
            .to_owned(),
    )
}

fn client() -> DashClient {
    DashClient::new(dash_runtime::client::DashClientConfig::new(
        url::Url::parse("http://dash.test/list.mpd").unwrap(),
        test_harness::dash::dash_config(),
        test_harness::dash::pull_limits(),
    ))
}

/// What a run against the test origin saw, in request order.
#[derive(Default)]
struct Run {
    /// `import <path>` or `get <path>` per request.
    requests: Vec<String>,
    /// Paths the origin did not hold.
    missing: Vec<String>,
    /// Sample decode times per track, split at each `PeriodChanged`.
    periods: Vec<BTreeMap<u32, Vec<i64>>>,
    /// Notices, in order.
    notices: Vec<dash_runtime::client::Notice>,
}

/// Drive `client` with `list` against an origin that holds `imports` (path
/// to MPD text) and, under each media prefix, the ad's committed files.
fn run(list: &str, imports: &[(&str, String)], media: &[&str]) -> Option<Run> {
    let dir = ad_dir()?;
    Some(run_in(&dir, list, imports, media))
}

fn run_in(dir: &std::path::Path, list: &str, imports: &[(&str, String)], media: &[&str]) -> Run {
    let mut client = client();
    let now = Instant::ZERO;
    assert!(matches!(client.poll(now), Some(Action::FetchMpd { .. })));
    client
        .on_mpd_with(list.as_bytes(), &ResponseMeta::at(now), now)
        .unwrap();
    let mut out = Run::default();
    for _ in 0..64 {
        while let Some(action) = client.poll(now) {
            match action {
                Action::FetchImportedMpd { id, url, .. } => {
                    let path = url.path().to_owned();
                    out.requests.push(format!("import {path}"));
                    match imports.iter().find(|(p, _)| *p == path) {
                        Some((_, text)) => {
                            client.on_imported_mpd(id, text.as_bytes(), now).unwrap()
                        }
                        None => {
                            out.missing.push(path);
                            client.on_imported_mpd_failure(
                                id,
                                broadcast_net::failures::Failure::Status(404),
                                now,
                            );
                        }
                    }
                }
                Action::FetchInit { id, url, .. } | Action::FetchSegment { id, url, .. } => {
                    let path = url.path().to_owned();
                    out.requests.push(format!("get {path}"));
                    let file = media
                        .iter()
                        .find_map(|prefix| path.strip_prefix(prefix))
                        .map(|tail| dir.join(tail))
                        .filter(|f| f.is_file());
                    let Some(file) = file else {
                        out.missing.push(path);
                        let _ = client.on_failure(
                            id,
                            broadcast_net::failures::Failure::Status(404),
                            now,
                        );
                        continue;
                    };
                    let bytes = std::fs::read(file).unwrap();
                    match id {
                        ResourceId::Init { .. } => client.on_init(id, &bytes, now).unwrap(),
                        ResourceId::Segment { .. } => client.on_segment(id, &bytes, now).unwrap(),
                        other => panic!("no {other:?} in these MPDs"),
                    }
                }
                other => panic!("unexpected action {other:?}"),
            }
        }
        while let Some(output) = client.next_output() {
            match output {
                Output::PeriodChanged { .. } => out.periods.push(BTreeMap::new()),
                Output::Samples { track_id, samples } => {
                    let period = out.periods.last_mut().expect("a Period started");
                    period.entry(track_id.value()).or_default().extend(
                        samples
                            .iter()
                            .filter_map(|s| s.timing.and_then(|t| t.dts())),
                    );
                }
                Output::Fatal(kind) => panic!("fatal {kind:?}"),
                Output::Notice(n) => out.notices.push(n),
                _ => {}
            }
        }
    }
    out
}

fn gets(prefix: &str) -> Vec<String> {
    let mut v = Vec::new();
    for rep in ["V1", "A"] {
        v.push(format!("get {prefix}{rep}/init.mp4"));
        for n in 1..=3 {
            v.push(format!("get {prefix}{rep}/{n}.m4s"));
        }
    }
    v.sort();
    v
}

fn assert_period_plays(period: &BTreeMap<u32, Vec<i64>>) {
    assert_eq!(period.len(), 2, "video and audio samples: {period:?}");
    for (track, times) in period {
        assert!(!times.is_empty(), "track {track}");
        assert!(
            times.windows(2).all(|w| w[0] < w[1]),
            "track {track} samples arrive in decode order"
        );
    }
}

#[test]
fn a_list_mpd_with_two_imports_plays_both_in_order() {
    // Two Linked Periods (5.3.2.6), each 6 s, each importing the ad MPD
    // (10 s). Step 3d iii: the merged @duration is min(6 s, 10 s) = 6 s,
    // so each plays ceil(6 / 2) = 3 segments of 2 s (5.3.9.5.3). Step 3e:
    // the imported MPD has no BaseURL, so each Period's BaseURL is its own
    // imported MPD URL, http://dash.test/imported/adN/manifest.mpd.
    let list = r#"<?xml version="1.0"?>
<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="list" minBufferTime="PT1.5S"
 profiles="urn:mpeg:dash:profile:list:2024">
 <Period id="ad1" start="PT0S" duration="PT6S"><ImportedMPD>imported/ad1/manifest.mpd</ImportedMPD></Period>
 <Period id="ad2" start="PT6S" duration="PT6S"><ImportedMPD>imported/ad2/manifest.mpd</ImportedMPD></Period>
</MPD>"#;
    let Some(ad) = ad_mpd() else { return };
    let Some(run) = run(
        list,
        &[
            ("/imported/ad1/manifest.mpd", ad.clone()),
            ("/imported/ad2/manifest.mpd", ad),
        ],
        &["/imported/ad1/", "/imported/ad2/"],
    ) else {
        return;
    };
    assert!(
        run.missing.is_empty(),
        "requested outside the origin: {:?}",
        run.missing
    );
    let imports: Vec<_> = run
        .requests
        .iter()
        .filter(|r| r.starts_with("import"))
        .collect();
    assert_eq!(
        imports,
        [
            "import /imported/ad1/manifest.mpd",
            "import /imported/ad2/manifest.mpd"
        ]
    );
    let first: Vec<_> = run
        .requests
        .iter()
        .filter(|r| r.starts_with("get /imported/ad1/"))
        .cloned()
        .collect();
    let second: Vec<_> = run
        .requests
        .iter()
        .filter(|r| r.starts_with("get /imported/ad2/"))
        .cloned()
        .collect();
    let mut sorted = first.clone();
    sorted.sort();
    assert_eq!(sorted, gets("/imported/ad1/"));
    let mut sorted = second.clone();
    sorted.sort();
    assert_eq!(sorted, gets("/imported/ad2/"));
    let last_first = run
        .requests
        .iter()
        .rposition(|r| r.starts_with("get /imported/ad1/"));
    let first_second = run
        .requests
        .iter()
        .position(|r| r.starts_with("get /imported/ad2/"));
    assert!(
        last_first < first_second,
        "Period ad1 is fetched before ad2"
    );
    assert_eq!(run.periods.len(), 2, "two Periods play");
    for period in &run.periods {
        assert_period_plays(period);
    }
    assert_eq!(
        run.periods[0].values().map(Vec::len).collect::<Vec<_>>(),
        run.periods[1].values().map(Vec::len).collect::<Vec<_>>(),
        "the same 6 s of the ad plays twice"
    );
}

/// A regular 6 s Period then a Linked Period with an offset of 2 s, each
/// `<Period>` opening tag given: the import must wait for the playhead to
/// reach 6 - 2 = 4 s.
fn assert_resolves_at_four_seconds(main: &str, linked: &str) {
    let Some(ad) = ad_mpd() else { return };
    let sets_at = ad.find("<AdaptationSet").unwrap();
    let sets_end = ad.rfind("</AdaptationSet>").unwrap() + "</AdaptationSet>".len();
    let sets = &ad[sets_at..sets_end];
    let list = format!(
        r#"<?xml version="1.0"?>
<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="list" minBufferTime="PT1.5S"
 profiles="urn:mpeg:dash:profile:list:2024">
 {main}<BaseURL>regular/</BaseURL>{sets}</Period>
 {linked}<ImportedMPD earliestResolutionTimeOffset="2">imported/ad/manifest.mpd</ImportedMPD></Period>
</MPD>"#
    );
    let Some(run) = run(
        &list,
        &[("/imported/ad/manifest.mpd", ad)],
        &["/regular/", "/imported/ad/"],
    ) else {
        return;
    };
    assert!(run.missing.is_empty(), "{:?}", run.missing);
    let import = run
        .requests
        .iter()
        .position(|r| r == "import /imported/ad/manifest.mpd")
        .expect("the Linked Period is resolved");
    for before in [
        "get /regular/V1/1.m4s",
        "get /regular/A/1.m4s",
        "get /regular/V1/2.m4s",
        "get /regular/A/2.m4s",
    ] {
        let at = run.requests.iter().position(|r| r == before).unwrap();
        assert!(
            at < import,
            "{before} precedes the import: {:?}",
            run.requests
        );
    }
    let at_four = ["get /regular/V1/3.m4s", "get /regular/A/3.m4s"]
        .iter()
        .filter_map(|r| run.requests.iter().position(|x| x == r))
        .min()
        .unwrap();
    assert!(
        at_four < import,
        "the playhead reached 4 s first: {:?}",
        run.requests
    );
    let linked = run
        .requests
        .iter()
        .position(|r| r.starts_with("get /imported/ad/"))
        .unwrap();
    assert!(import < linked);
    assert_eq!(run.periods.len(), 2);
    for period in &run.periods {
        assert_period_plays(period);
    }
}

#[test]
fn a_linked_period_resolves_from_the_playhead_without_holding_back_earlier_periods() {
    // Table 5: @earliestResolutionTimeOffset is the offset from PeriodStart
    // to the smallest playhead position at which the import may be
    // requested. The Linked Period starts at 6 s with an offset of 2 s, so
    // the request waits for the playhead to reach 4 s: after the regular
    // Period's segments 1 (0 s) and 2 (2 s) and a segment starting at 4 s
    // (Number 3) are requested, and before any request of the Linked Period.
    assert_resolves_at_four_seconds(
        r#"<Period id="main" start="PT0S" duration="PT6S">"#,
        r#"<Period id="ad" start="PT6S" duration="PT6S">"#,
    );
}

#[test]
fn a_linked_period_without_start_resolves_from_its_derived_period_start() {
    // 5.3.2.1: with no @start, the first Period of a static presentation
    // starts at 0 and a Period after one with @duration starts at the
    // previous PeriodStart + @duration = 0 + 6 s. Table 5 measures the
    // offset from that derived PeriodStart: the import waits for 4 s too.
    assert_resolves_at_four_seconds(
        r#"<Period id="main" duration="PT6S">"#,
        r#"<Period id="ad" duration="PT6S">"#,
    );
}

#[test]
fn an_infinite_resolution_offset_resolves_at_once_and_is_not_fatal() {
    // @earliestResolutionTimeOffset is an xs:double; INF puts the smallest
    // playhead position at minus infinity, so the import may be requested
    // at any time.
    let list = r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="list" minBufferTime="PT1S" availabilityStartTime="1970-01-01T00:00:00Z">
      <Period id="p" start="PT0S" duration="PT6S"><ImportedMPD earliestResolutionTimeOffset="INF">imported/ad1/manifest.mpd</ImportedMPD></Period>
     </MPD>"#;
    let Some(ad) = ad_mpd() else { return };
    let Some(run) = run(
        list,
        &[("/imported/ad1/manifest.mpd", ad)],
        &["/imported/ad1/"],
    ) else {
        return;
    };
    assert_eq!(run.requests[0], "import /imported/ad1/manifest.mpd");
    assert!(run.missing.is_empty());
    assert_eq!(run.periods.len(), 1);
}

#[test]
fn a_failed_import_falls_back_to_a_regular_period() {
    // Step 2: the Linked Period carries no content of its own, so with the
    // ImportedMPD removed it is invalid and removed; the next Period plays.
    let list = r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="list" minBufferTime="PT1S">
      <Period id="gone" start="PT0S" duration="PT6S"><ImportedMPD>missing/manifest.mpd</ImportedMPD></Period>
      <Period id="ad" start="PT6S" duration="PT6S"><ImportedMPD>imported/ad1/manifest.mpd</ImportedMPD></Period>
     </MPD>"#;
    let Some(ad) = ad_mpd() else { return };
    let Some(run) = run(
        list,
        &[("/imported/ad1/manifest.mpd", ad)],
        &["/imported/ad1/"],
    ) else {
        return;
    };
    assert_eq!(run.missing, ["/missing/manifest.mpd"]);
    let mut got: Vec<_> = run
        .requests
        .iter()
        .filter(|r| r.starts_with("get "))
        .cloned()
        .collect();
    got.sort();
    assert_eq!(got, gets("/imported/ad1/"));
    assert_eq!(run.periods.len(), 1);
    assert_period_plays(&run.periods[0]);
}

#[test]
fn the_imported_period_merges_per_the_reference_processing_model() {
    // 5.3.2.6.3 step 3 on a Linked Period and an imported MPD:
    // 3a iii: the imported MPD-level SupplementalProperty "urn:x:mpd"
    //   moves to Period level; 3a iv: Period@minBufferTime takes the
    //   imported MPD@minBufferTime (PT3S).
    // 3b: of the Linked Period only @start, @duration, @id, ServiceDescription,
    //   SupplementalProperty, EssentialProperty, EventStream and RequestParam
    //   remain; its BaseURL and AssetIdentifier go.
    // 3c: equivalent elements from the imported Period replace the Linked
    //   Period's (EventStream "urn:x:e"/"1", SupplementalProperty
    //   "urn:x:s"/"1", ServiceDescription@id 7); the rest are kept (both
    //   RequestParams, EventStream "urn:x:linked").
    // 3d: @id and @start of the Linked Period win; @duration is the smaller.
    let target = r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="list" minBufferTime="PT1S" profiles="urn:mpeg:dash:profile:list:2024">
      <Period id="linked" start="PT10S" duration="PT6S">
       <BaseURL>http://other.test/</BaseURL>
       <AssetIdentifier schemeIdUri="urn:x:asset" value="linked"/>
       <SupplementalProperty schemeIdUri="urn:x:s" value="1" id="linked"/>
       <EssentialProperty schemeIdUri="urn:x:keep" value="1"/>
       <EventStream schemeIdUri="urn:x:e" value="1" timescale="1"/>
       <EventStream schemeIdUri="urn:x:linked" timescale="1"/>
       <ServiceDescription id="7"><Scope schemeIdUri="urn:x:linked"/></ServiceDescription>
       <RequestParam queryString="l=1"/>
       <ImportedMPD>ad.mpd</ImportedMPD>
      </Period></MPD>"#;
    let imported = r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" minBufferTime="PT3S" mediaPresentationDuration="PT10S" profiles="urn:mpeg:dash:profile:sps:2024">
      <SupplementalProperty schemeIdUri="urn:x:mpd" value="m"/>
      <Period id="imported" duration="PT10S">
       <SupplementalProperty schemeIdUri="urn:x:s" value="1" id="imported"/>
       <EventStream schemeIdUri="urn:x:e" value="1" timescale="1000"/>
       <EventStream schemeIdUri="urn:x:imported" timescale="1"/>
       <ServiceDescription id="7"><Scope schemeIdUri="urn:x:imported"/></ServiceDescription>
       <RequestParam queryString="i=1"/>
       <AdaptationSet mimeType="video/mp4"><SegmentTemplate media="$Number$.m4s" duration="2" startNumber="1"/><Representation id="v" bandwidth="1"/></AdaptationSet>
      </Period></MPD>"#;
    let limits = test_harness::limits::dash();
    let mut target = Mpd::parse_with(target.as_bytes(), &limits).unwrap();
    let imported = Mpd::parse_with(imported.as_bytes(), &limits).unwrap();
    let document = url::Url::parse("http://dash.test/ads/ad.mpd").unwrap();
    assert!(dash_runtime::mpd::list::merge(
        &mut target,
        0,
        &imported,
        &document
    ));
    let p = &target.periods[0];
    assert_eq!(p.id.as_deref(), Some("linked"));
    assert_eq!(p.start, Some(std::time::Duration::from_secs(10)));
    assert_eq!(p.duration, Some(std::time::Duration::from_secs(6)));
    assert_eq!(p.min_buffer_time, Some(std::time::Duration::from_secs(3)));
    assert!(p.imported_mpd.is_none());
    assert!(p.asset_identifier.is_none());
    assert_eq!(
        p.base_urls
            .iter()
            .map(|b| b.url.as_str())
            .collect::<Vec<_>>(),
        ["http://dash.test/ads/ad.mpd"]
    );
    assert_eq!(p.adaptation_sets.len(), 1);
    let supplemental: Vec<_> = p
        .supplemental_properties
        .iter()
        .map(|d| (d.scheme_id_uri.as_str(), d.id.as_deref()))
        .collect();
    assert_eq!(
        supplemental,
        [("urn:x:s", Some("imported")), ("urn:x:mpd", None)]
    );
    assert_eq!(
        p.essential_properties
            .iter()
            .map(|d| d.scheme_id_uri.as_str())
            .collect::<Vec<_>>(),
        ["urn:x:keep"]
    );
    let events: Vec<_> = p
        .event_streams
        .iter()
        .map(|e| (e.scheme_id_uri.as_str(), e.timescale.map(|t| t.get())))
        .collect();
    assert_eq!(
        events,
        [
            ("urn:x:e", Some(1000)),
            ("urn:x:linked", Some(1)),
            ("urn:x:imported", Some(1))
        ]
    );
    assert_eq!(p.service_descriptions.len(), 1);
    assert_eq!(
        p.request_params
            .iter()
            .map(|r| r.query.query_string.as_deref())
            .collect::<Vec<_>>(),
        [Some("l=1"), Some("i=1")]
    );
    assert!(
        target
            .profiles
            .iter()
            .any(|p| p == "urn:mpeg:dash:profile:sps:2024")
    );
}

/// 5.3.2.6.3 step 3e with 5.6.5: every alternative of the imported MPD stays one.
#[test]
fn an_imported_period_keeps_every_alternative_of_its_mpd() {
    let limits = test_harness::limits::dash();
    let parse = |text: &str| Mpd::parse_with(text.as_bytes(), &limits).unwrap();
    let mut target = parse(
        r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="list" minBufferTime="PT1S">
      <Period id="p" start="PT0S"><ImportedMPD>ad.mpd</ImportedMPD></Period></MPD>"#,
    );
    let imported = parse(
        r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" xmlns:dvb="urn:dvb:dash:dash-extensions:2014-1" type="static" minBufferTime="PT1S">
      <BaseURL serviceLocation="a" availabilityTimeOffset="1.5">http://a.test/</BaseURL>
      <BaseURL serviceLocation="b" dvb:priority="2">http://b.test/x/</BaseURL>
      <Period duration="PT10S"><BaseURL availabilityTimeOffset="2">p/</BaseURL><BaseURL>http://c.test/</BaseURL>
       <AdaptationSet mimeType="video/mp4"><SegmentTemplate media="$Number$.m4s" duration="2"/><Representation id="v" bandwidth="1"/></AdaptationSet>
      </Period></MPD>"#,
    );
    let document = url::Url::parse("http://dash.test/ads/ad.mpd").unwrap();
    assert!(dash_runtime::mpd::list::merge(
        &mut target,
        0,
        &imported,
        &document
    ));
    let bases: Vec<_> = target.periods[0]
        .base_urls
        .iter()
        .map(|b| (b.url.as_str(), b.service_location.as_deref(), b.priority))
        .collect();
    assert_eq!(
        bases,
        [
            ("http://a.test/p/", Some("a"), None),
            ("http://c.test/", None, None),
            ("http://b.test/x/p/", Some("b"), Some(2)),
        ]
    );
    let offsets: Vec<_> = target.periods[0]
        .base_urls
        .iter()
        .map(|b| b.availability_time_offset)
        .collect();
    assert_eq!(
        offsets,
        [Some(3.5), None, Some(2.0)],
        "the sum of the levels"
    );
}

/// The client gives the import the time of its wall clock.
#[test]
fn the_client_refuses_an_import_whose_end_time_has_passed() {
    let list = r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="list" minBufferTime="PT1S">
      <Period id="ad" start="PT0S" duration="PT6S"><ImportedMPD>ad.mpd</ImportedMPD></Period></MPD>"#;
    let imported = r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" minBufferTime="PT1S" availabilityEndTime="2026-06-01T12:00:00Z">
      <Period duration="PT6S"><AdaptationSet mimeType="video/mp4"><SegmentTemplate media="$Number$.m4s" initialization="i.mp4" duration="2"/><Representation id="v" bandwidth="1"/></AdaptationSet></Period></MPD>"#;
    for (wall, plays) in [
        ("2026-06-01T11:59:59Z", true),
        ("2026-06-01T12:00:01Z", false),
    ] {
        let mut client = client();
        let now = Instant::ZERO;
        client.set_wall_clock(wall.parse().unwrap(), now);
        assert!(matches!(client.poll(now), Some(Action::FetchMpd { .. })));
        client
            .on_mpd_with(list.as_bytes(), &ResponseMeta::at(now), now)
            .unwrap();
        let Some(Action::FetchImportedMpd { id, .. }) = client.poll(now) else {
            panic!("the import is requested");
        };
        client
            .on_imported_mpd(id, imported.as_bytes(), now)
            .unwrap();
        let requested = client.poll(now).is_some();
        assert_eq!(requested, plays, "{wall}");
    }
}

/// 5.3.2.6.3 step 1c: only an `@availabilityEndTime` that has passed fails the import.
#[test]
fn an_imported_mpd_with_an_end_time_is_refused_once_it_has_passed() {
    use dash_runtime::mpd::list::{importable, importable_at};
    let mpd = Mpd::parse_with(
        br#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" minBufferTime="PT1S" availabilityEndTime="2026-06-01T12:00:00Z"><Period/></MPD>"#,
        &test_harness::limits::dash(),
    )
    .unwrap();
    let at = |text: &str| Some(text.parse::<jiff::Timestamp>().unwrap());
    assert!(importable_at(&mpd, at("2026-06-01T12:00:00Z")));
    assert!(!importable_at(&mpd, at("2026-06-01T12:00:01Z")));
    assert!(importable(&mpd), "the time is not known");
}

#[test]
fn a_rejected_merge_leaves_the_target_untouched() {
    // Step 5: an invalid result (no AdaptationSet) is reverted entirely,
    // MPD@profiles included.
    let limits = test_harness::limits::dash();
    let text = r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="list" minBufferTime="PT1S" profiles="urn:mpeg:dash:profile:list:2024">
      <Period id="linked" start="PT0S"><ImportedMPD>ad.mpd</ImportedMPD></Period></MPD>"#;
    let mut target = Mpd::parse_with(text.as_bytes(), &limits).unwrap();
    let before = target.clone();
    let empty = Mpd::parse_with(
        br#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" minBufferTime="PT1S" mediaPresentationDuration="PT1S" profiles="urn:x:other"><Period/></MPD>"#,
        &limits,
    )
    .unwrap();
    let document = url::Url::parse("http://dash.test/ad.mpd").unwrap();
    assert!(!dash_runtime::mpd::list::merge(
        &mut target,
        0,
        &empty,
        &document
    ));
    assert_eq!(target, before);
}

#[test]
fn mpdlink_parameters_reach_the_imported_mpd_request() {
    // Table I.4 "mpdlink": an MPD-level RequestParam (queryString "t=1")
    // and a Linked-Period-level one with header "X-Ad" (queryString
    // "p=2&q=3") apply to the import request: the query is appended with
    // "?" (I.3.5.2) and the header value is "p=2, q=3" (I.3.5.3).
    let list = r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="list" minBufferTime="PT1S">
      <RequestParam queryString="t=1" includeInRequests="mpdlink"/>
      <Period id="p" start="PT0S" duration="PT6S">
       <RequestParam queryString="p=2&amp;q=3" header="X-Ad" includeInRequests="mpdlink"/>
       <ImportedMPD>imported/ad1/manifest.mpd</ImportedMPD>
      </Period></MPD>"#;
    let mut client = client();
    let now = Instant::ZERO;
    assert!(matches!(client.poll(now), Some(Action::FetchMpd { .. })));
    client
        .on_mpd_with(list.as_bytes(), &ResponseMeta::at(now), now)
        .unwrap();
    let Some(Action::FetchImportedMpd { url, headers, .. }) = client.poll(now) else {
        panic!("the import is requested");
    };
    assert_eq!(
        url.as_str(),
        "http://dash.test/imported/ad1/manifest.mpd?t=1"
    );
    assert_eq!(headers, vec![("X-Ad".to_owned(), "p=2, q=3".to_owned())]);
}

#[test]
fn a_negative_resolution_offset_is_read_as_zero_with_a_notice() {
    // A negative offset would put resolution after PeriodStart, which the
    // playhead cannot reach while the Period is unresolved; it is read as 0
    // (resolve at PeriodStart, here 0 s, so at once) and reported.
    let list = r#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="list" minBufferTime="PT1S">
      <Period id="p" duration="PT6S"><ImportedMPD earliestResolutionTimeOffset="-5">imported/ad1/manifest.mpd</ImportedMPD></Period>
     </MPD>"#;
    let Some(ad) = ad_mpd() else { return };
    let Some(run) = run(
        list,
        &[("/imported/ad1/manifest.mpd", ad)],
        &["/imported/ad1/"],
    ) else {
        return;
    };
    assert_eq!(run.requests[0], "import /imported/ad1/manifest.mpd");
    assert_eq!(
        run.notices,
        [dash_runtime::client::Notice::ResolutionOffsetCoerced]
    );
    assert_eq!(run.periods.len(), 1);
}
