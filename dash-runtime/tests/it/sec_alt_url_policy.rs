//! Alternative MPD and ImportedMPD URLs must obey the client's URL policy.

use crate::common;

use common::loopback::{Drive, Origin, drive, mpd_text};
use dash_runtime::client::{Notice, Output};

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

fn run_alt(uri: &str) -> common::loopback::Run {
    let mut origin = Origin::new().doc(MAIN, with_alt(uri));
    let mut opts = Drive {
        dash: pinned(),
        ..Drive::default()
    };
    drive(
        MAIN,
        test_harness::dash::pull_limits(),
        &mut origin,
        &mut opts,
    )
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
