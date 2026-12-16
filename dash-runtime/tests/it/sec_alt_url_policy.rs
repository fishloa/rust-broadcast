//! Alternative MPD and ImportedMPD URLs must obey the client's URL policy.

use crate::common;

use broadcast_core::stage::Instant;
use common::loopback::{Drive, Origin, drive, mpd_text};
use dash_runtime::client::{Action, DashClient, DashClientConfig, Notice, Output};
use url::Url;

const MAIN: &str = "https://dash.test/main.mpd";
const LIST: &str = "https://dash.test/list.mpd";
const MALICIOUS: &str = "http://169.254.169.254/latest/meta-data/";

fn with_alt(uri: &str) -> Vec<u8> {
    let stream = format!(
        "<EventStream schemeIdUri=\"urn:mpeg:dash:event:alternativeMPD:replace:2025\" timescale=\"1000\"><Event presentationTime=\"1000\" duration=\"2000\" id=\"7\"><ReplacePresentation uri=\"{uri}\" earliestResolutionTimeOffset=\"1000\"/></Event></EventStream>"
    );
    mpd_text("manifest.mpd")
        .replacen(
            "<Period id=\"0\" start=\"PT0.0S\">",
            &format!("<Period id=\"0\" start=\"PT0.0S\">{stream}"),
            1,
        )
        .into_bytes()
}

fn pinned() -> dash_runtime::client::DashConfig {
    let mut dash = test_harness::dash::dash_config();
    dash.cross_origin_urls = false;
    dash
}

fn run_alt_with(uri: &str, dash: dash_runtime::client::DashConfig) -> common::loopback::Run {
    let mut origin = Origin::new().doc(MAIN, with_alt(uri));
    let mut opts = Drive {
        dash,
        ..Drive::default()
    };
    drive(
        MAIN,
        test_harness::dash::pull_limits(),
        &mut origin,
        &mut opts,
    )
}

fn run_alt(uri: &str) -> common::loopback::Run {
    run_alt_with(uri, pinned())
}

#[test]
fn alternative_mpd_uri_obeys_scheme_and_origin_policy() {
    for uri in [
        MALICIOUS,
        "http://dash.test/ad.mpd",
        "file:///etc/passwd",
        "ftp://internal.example/x.mpd",
        "data:text/plain;base64,AAAA",
    ] {
        let run = run_alt(uri);
        assert_eq!(run.requested(uri), 0, "{uri}: {:?}", run.requests);
        assert!(
            run.outputs
                .iter()
                .any(|o| matches!(o, Output::Notice(Notice::AlternativeMpdFailed))),
            "{uri}: no failure notice"
        );
    }
}

#[test]
fn an_alternative_uri_downgrade_is_refused_even_when_cross_origin_is_allowed() {
    const URI: &str = "http://dash.test/ad.mpd";
    let run = run_alt_with(URI, test_harness::dash::dash_config());
    assert_eq!(run.requested(URI), 0, "{:?}", run.requests);
    assert!(
        run.outputs
            .iter()
            .any(|o| matches!(o, Output::Notice(Notice::AlternativeMpdFailed))),
        "no failure notice: {:?}",
        run.outputs
    );
}

#[test]
fn same_origin_alternative_mpd_still_executes() {
    let run = run_alt("https://dash.test/ad.mpd");
    assert!(
        run.requested("https://dash.test/ad.mpd") > 0,
        "{:?}",
        run.requests
    );
}

#[test]
fn imported_mpd_url_obeys_scheme_and_origin_policy() {
    for uri in [MALICIOUS, "file:///etc/passwd"] {
        let list = format!(
            "<?xml version=\"1.0\"?><MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"list\" minBufferTime=\"PT1.5S\" profiles=\"urn:mpeg:dash:profile:list:2024\"><Period id=\"ad1\" start=\"PT0S\" duration=\"PT6S\"><ImportedMPD>{uri}</ImportedMPD></Period></MPD>"
        );
        let mut origin = Origin::new().doc(LIST, list.into_bytes());
        let mut opts = Drive {
            dash: pinned(),
            ..Drive::default()
        };
        let run = drive(
            LIST,
            test_harness::dash::pull_limits(),
            &mut origin,
            &mut opts,
        );
        assert_eq!(run.requested(uri), 0, "{uri}: {:?}", run.requests);
    }
}

#[test]
fn a_refused_first_import_does_not_shift_the_second_linked_period() {
    let list = format!(
        "<?xml version=\"1.0\"?><MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"list\" minBufferTime=\"PT1.5S\" profiles=\"urn:mpeg:dash:profile:list:2024\"><Period id=\"hostile\" start=\"PT0S\" duration=\"PT3S\"><ImportedMPD>{MALICIOUS}</ImportedMPD></Period><Period id=\"good\" start=\"PT3S\" duration=\"PT3S\"><ImportedMPD>https://dash.test/good.mpd</ImportedMPD></Period></MPD>"
    );
    let mut origin = Origin::new().doc(LIST, list.into_bytes()).doc(
        "https://dash.test/good.mpd",
        mpd_text("manifest.mpd").into_bytes(),
    );
    let mut opts = Drive {
        dash: pinned(),
        ..Drive::default()
    };
    let run = drive(
        LIST,
        test_harness::dash::pull_limits(),
        &mut origin,
        &mut opts,
    );
    assert_eq!(run.requested(MALICIOUS), 0, "{:?}", run.requests);
    assert_eq!(
        run.requested("https://dash.test/good.mpd"),
        1,
        "{:?}",
        run.requests
    );
    assert!(
        run.requested("chunk-stream0-00001") > 0 && run.requested("chunk-stream1-00001") > 0,
        "the second Period's imported media played: {:?}",
        run.requests
    );
}

#[test]
fn a_downgraded_import_final_url_is_not_used_as_the_base() {
    let list = "<?xml version=\"1.0\"?><MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"list\" minBufferTime=\"PT1.5S\" profiles=\"urn:mpeg:dash:profile:list:2024\"><Period id=\"p\" start=\"PT0S\" duration=\"PT3S\"><ImportedMPD>good.mpd</ImportedMPD></Period></MPD>";
    let now = Instant::ZERO;
    let mut dash = test_harness::dash::dash_config();
    dash.cross_origin_urls = true;
    let mut client = DashClient::new(DashClientConfig::new(
        Url::parse(LIST).unwrap(),
        dash,
        test_harness::dash::pull_limits(),
    ));
    assert!(matches!(client.poll(now), Some(Action::FetchMpd { .. })));
    client.on_mpd(list.as_bytes(), now).unwrap();
    let Some(Action::FetchImportedMpd { id, .. }) = client.poll(now) else {
        panic!("the import was requested");
    };
    let body = mpd_text("manifest.mpd").into_bytes();
    client
        .on_imported_mpd_with(id, &body, Some("http://dash.test/good.mpd"), now)
        .unwrap();
    let mut fetched = Vec::new();
    let mut fatal = None;
    while let Some(action) = client.poll(now) {
        let url = action.url().clone();
        assert_ne!(
            url.scheme(),
            "http",
            "downgraded import anchored media: {url}"
        );
        fetched.push(url.to_string());
    }
    while let Some(output) = client.next_output() {
        if let Output::Fatal(kind) = output {
            fatal = Some(kind);
        }
    }
    assert!(fetched.is_empty(), "{fetched:?}");
    assert!(fatal.is_none(), "downgraded import produced {fatal:?}");
}
