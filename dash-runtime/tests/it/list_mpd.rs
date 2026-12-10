//! List MPDs (ISO/IEC 23009-1 5.3.1.4, 5.3.2.6): a Linked Period imports
//! the real single-period ad MPD through a sans-IO fetch action.

use crate::common;
use broadcast_core::stage::Instant;
use dash_runtime::client::{Action, DashClient, ResponseMeta};

const LIST: &str = r#"<?xml version="1.0"?>
<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="list" minBufferTime="PT1.5S"
 profiles="urn:mpeg:dash:profile:isoff-on-demand:2011">
 <Period id="ad" start="PT0S" duration="PT10S">
  <ImportedMPD earliestResolutionTimeOffset="0">imported/manifest.mpd</ImportedMPD>
 </Period>
</MPD>"#;

#[test]
fn a_list_mpd_imports_and_plays_the_real_single_period_ad() {
    let rel = "dash/list-mpd/imported-single-period-ad/manifest.mpd";
    let loaded = common::load_any(rel).expect("private fixture");
    let imported = std::fs::read(test_fixtures::require(rel, "dash list MPD").unwrap())
        .expect("imported MPD bytes");
    let doc = url::Url::parse("http://dash.test/list.mpd").unwrap();
    let mut client = DashClient::new(dash_runtime::client::DashClientConfig::new(
        doc,
        test_harness::dash::dash_config(),
        test_harness::dash::pull_limits(),
    ));
    let now = Instant::ZERO;
    assert!(matches!(client.poll(now), Some(Action::FetchMpd { .. })));
    client
        .on_mpd_with(LIST.as_bytes(), &ResponseMeta::at(now), now)
        .unwrap();
    let mut imports = 0;
    let mut segment_urls = Vec::new();
    let mut dts: std::collections::BTreeMap<u32, Vec<i64>> = std::collections::BTreeMap::new();
    for _ in 0..64 {
        while let Some(action) = client.poll(now) {
            match action {
                Action::FetchImportedMpd { id, url } => {
                    assert_eq!(url.as_str(), "http://dash.test/imported/manifest.mpd");
                    imports += 1;
                    client.on_imported_mpd(id, &imported, now).unwrap();
                }
                Action::FetchUtcTiming { id, .. } => {
                    client
                        .on_utc_failure(id, broadcast_net::failures::Failure::Status(404), now)
                        .unwrap();
                }
                Action::FetchInit { id, url, .. } | Action::FetchSegment { id, url, .. } => {
                    // 5.3.2.6.3 step 3e: no BaseURL in the imported MPD, so
                    // its own URL is the Period's absolute BaseURL.
                    assert!(url.path().starts_with("/imported/"), "wrong BaseURL: {url}");
                    let relative = url.path().trim_start_matches("/imported/");
                    if matches!(id, dash_runtime::client::ResourceId::Segment { .. }) {
                        segment_urls.push(url.as_str().to_owned());
                    }
                    // The committed fixture carries V1 media; V4 is the
                    // first Representation and has no files of its own.
                    let relative = relative.replacen("V4/", "V1/", 1);
                    let path = loaded.url.to_file_path().unwrap();
                    let bytes =
                        std::fs::read(path.parent().unwrap().join(relative)).unwrap_or_default();
                    match id {
                        dash_runtime::client::ResourceId::Init { .. } => {
                            let _ = client.on_init(id, &bytes, now);
                        }
                        dash_runtime::client::ResourceId::Segment { .. } => {
                            let _ = client.on_segment(id, &bytes, now);
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        while let Some(output) = client.next_output() {
            if let dash_runtime::client::Output::Samples { track_id, samples } = output {
                dts.entry(track_id.value()).or_default().extend(
                    samples
                        .iter()
                        .filter_map(|s| s.timing.and_then(|t| t.dts())),
                );
            }
        }
        if !dts.is_empty() && segment_urls.len() >= 2 {
            break;
        }
    }
    assert_eq!(imports, 1, "one Linked Period, one imported MPD");
    assert!(!segment_urls.is_empty(), "{segment_urls:?}");
    assert!(!dts.is_empty(), "the imported Period's samples must arrive");
    for (track, times) in &dts {
        assert!(!times.is_empty(), "track {track} has samples");
        assert!(
            times.windows(2).all(|pair| pair[0] <= pair[1]),
            "track {track} samples arrive in order"
        );
    }
}

#[test]
fn a_failed_import_falls_back_to_a_regular_period() {
    let broken = LIST.replace("imported/manifest.mpd", "missing/manifest.mpd");
    let mut client = DashClient::new(dash_runtime::client::DashClientConfig::new(
        url::Url::parse("http://dash.test/list.mpd").unwrap(),
        test_harness::dash::dash_config(),
        test_harness::dash::pull_limits(),
    ));
    let now = Instant::ZERO;
    assert!(matches!(client.poll(now), Some(Action::FetchMpd { .. })));
    client
        .on_mpd_with(broken.as_bytes(), &ResponseMeta::at(now), now)
        .unwrap();
    let Some(Action::FetchImportedMpd { id, .. }) = client.poll(now) else {
        panic!("the Linked Period must be resolved through the caller");
    };
    client.on_imported_mpd_failure(id, broadcast_net::failures::Failure::Status(404), now);
    let mut segment_requests = 0;
    for _ in 0..8 {
        while let Some(action) = client.poll(now) {
            if matches!(action, Action::FetchSegment { .. }) {
                segment_requests += 1;
            }
        }
        while client.next_output().is_some() {}
    }
    assert_eq!(
        segment_requests, 0,
        "a Period with no content plays nothing"
    );
}
