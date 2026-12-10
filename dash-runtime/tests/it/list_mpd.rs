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
    let mut samples = false;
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
                    if matches!(id, dash_runtime::client::ResourceId::Segment { .. }) {
                        segment_urls.push(url.as_str().to_owned());
                    }
                    let tail = url
                        .path()
                        .rsplit_once('/')
                        .map_or_else(|| "".to_owned(), |(_, tail)| tail.to_owned());
                    let root = loaded.url.to_file_path().unwrap();
                    let rep = url.path().rsplit('/').nth(1).unwrap_or_default();
                    let path = root.parent().unwrap().join(rep).join(&tail);
                    let bytes = std::fs::read(&path).unwrap_or_default();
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
            if matches!(output, dash_runtime::client::Output::Manifest { .. }) {
                let _ = client.select_representation(2);
            }
            if matches!(output, dash_runtime::client::Output::Samples { .. }) {
                samples = true;
            }
        }
        if segment_urls.len() >= 2 {
            break;
        }
    }
    assert_eq!(imports, 1, "one Linked Period, one imported MPD");
    assert!(!segment_urls.is_empty(), "{segment_urls:?}");
    assert!(
        segment_urls
            .iter()
            .all(|u| u.contains("/V4/") || u.contains("/A/")),
        "{segment_urls:?}"
    );
    assert!(samples, "the imported Period's samples must arrive");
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
    client.on_imported_mpd(id, b"not an MPD", now).unwrap();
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
