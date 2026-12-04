//! SP3 (url crate). The IPv6 rows are CHARACTERISATION: main already keeps the
//! brackets via `Url::host_str()` (verified push/rtmp.rs:351-359,
//! push/rtsp.rs:94-96, source/rtsp.rs connect_addr); defect 8 was rtmp-runtime-only
//! and was fixed in W1-R-low-a. Redaction must ALSO keep working on a
//! URL the `url` parser rejects — redact.rs's documented contract.
#![cfg(feature = "test-seams")]

use multimux::redact::{redact_destination, redact_url};
use multimux::test_seam::parse_srt_url_for_test;

/// CHARACTERISATION (passes on old code too — main already brackets IPv6;
/// pins the bracketing across the `url`/`RtmpTarget` migration).
#[test]
fn an_ipv6_host_is_bracketed_in_the_connect_address_and_tc_url() {
    let tc = multimux::test_seam::tc_url_for_test("rtmp://[::1]:1935/live/stream").unwrap();
    assert_eq!(tc, "rtmp://[::1]:1935/live");
    let control = multimux::test_seam::control_url_for_test("rtsp://[2001:db8::1]:554/live")
        .expect("valid rtsp URL");
    assert_eq!(control, "rtsp://[2001:db8::1]:554/live/trackID=0");
    assert!(!tc.contains("://::1"));
    assert!(!control.contains("://2001:db8::1"));
}

#[test]
fn an_instance_app_reaches_the_rtmp_tc_url() {
    let tc = multimux::test_seam::tc_url_for_test("rtmp://h/app/inst/key").unwrap();
    assert_eq!(tc, "rtmp://h/app/inst");
}

/// CHARACTERISATION (passes on old code too — pins the behaviour across
/// the url migration).
#[test]
fn redaction_keeps_percent_encoded_credentials_opaque() {
    let url = "rtsp://user:p%40ss@cam.example/live";
    assert_eq!(redact_url(url), "rtsp://***@cam.example/live");
    assert_eq!(redact_destination(url), "rtsp://cam.example/<redacted>");
    assert!(!redact_url(url).contains("p%40ss"));
}

/// A URL the `url` parser rejects is still MASKED for the destination: the
/// whole authority (userinfo AND host) plus any path/query collapse to the
/// mask tokens, so a stream key carried in the path/query (the actual leak —
/// `rtmp://host/app/KEY`) never reaches a log line.
#[test]
fn redaction_masks_both_authority_and_tail_of_a_url_the_parser_rejects() {
    assert_eq!(
        redact_destination("rtsp://user:p@cam local/live"),
        "rtsp://<redacted>/<redacted>"
    );
    // A distinctive host and a stream-key tail must not survive.
    let masked = redact_destination("rtmp://bad host name/app/LEAKME123?token=SEKRIT");
    assert!(!masked.contains("LEAKME123"), "{masked}");
    assert!(!masked.contains("SEKRIT"), "{masked}");
    assert!(!masked.contains("bad host name"), "{masked}");
}

#[test]
fn an_srt_query_keeps_the_address_and_streamid_separate() {
    let (addr, parsed) = parse_srt_url_for_test("srt://[::1]:9000?streamid=live%2Fcam&latency=120")
        .expect("a caller URL with a percent-encoded streamid");
    assert_eq!(addr, "[::1]:9000");
    assert_eq!(parsed.stream_id.as_deref(), Some("live/cam"));
    assert_eq!(parsed.latency, Some(std::time::Duration::from_millis(120)));
}

/// A cannot-be-a-base RTSP push URL (`rtsp:cam` — no `//host`) parses but names
/// no host. `control_url` must return an error, not panic on the
/// `path_segments_mut` `expect`.
#[test]
fn a_cannot_be_a_base_rtsp_url_is_rejected_not_panicked() {
    let err = multimux::test_seam::control_url_for_test("rtsp:cam")
        .expect_err("`rtsp:cam` has no authority and must be rejected");
    assert!(
        matches!(err, rtsp_runtime::Error::InvalidUrl { what, .. } if what.contains("authority")),
        "the error must explain the missing host: {err}"
    );
    // A real authority-bearing URL is still accepted.
    assert!(multimux::test_seam::control_url_for_test("rtsp://cam/live").is_ok());
}
