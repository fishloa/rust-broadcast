//! Every MPD the DASH-IF ingest sources push validates against the
//! ISO/IEC 23009-1 ed6 schema (`xmllint`; review m8). Each case is ffmpeg's
//! own capture pushed through the engine.

use std::time::Duration;

use broadcast_core::stage::Instant;
use bytes::Bytes;
use dash_runtime::ingest::cmaf_sender::{
    CmafMedia, CmafNaming, CmafSender, CmafSenderConfig, CmafTrack,
};
use dash_runtime::ingest::interface2::sender::{
    DashManifest, DeletePolicy, OutgoingSegment, ResponseHead, Sender, SenderConfig, SenderLimits,
    SenderTimings,
};
use http::StatusCode;
use test_fixtures::process::xsd;

const SEG: Duration = Duration::from_secs(2);

fn at(ms: u64) -> Instant {
    Instant::from_millis(ms)
}

fn capture(who: &str) -> Option<impl Fn(&str) -> Bytes> {
    let log = test_fixtures::require("dash/ingest-interface2/cap-dash/requests.jsonl", who)?;
    let base = log.parent().unwrap().to_path_buf();
    Some(move |name: &str| Bytes::from(std::fs::read(base.join(name)).expect(name)))
}

fn interface2() -> Sender {
    let start = jiff::Timestamp::from_second(1_765_000_000).unwrap();
    Sender::new(
        SenderConfig::new(
            url::Url::parse("http://h/live/1/").unwrap(),
            "live",
            "ua",
            SenderTimings::for_profile(broadcast_core::Profile::Server),
            SenderLimits::for_profile(broadcast_core::Profile::Server).with_window_segments(3),
            DeletePolicy::Never,
        )
        .unwrap()
        .with_dash(DashManifest::new(start)),
    )
}

/// Every MPD `s` uploads while each due request is answered `status_of`.
fn uploaded_mpds(s: &mut Sender, status_of: impl Fn(&str) -> StatusCode) -> Vec<String> {
    let mut mpds = Vec::new();
    while let Some(request) = s.poll(at(0)) {
        if request.url.path().ends_with(".mpd") {
            mpds.push(String::from_utf8(request.body.to_vec()).unwrap());
        }
        let status = status_of(request.url.path());
        s.on_response(request.id, &ResponseHead::new(status), at(0));
    }
    mpds
}

fn check(schema: &std::path::Path, name: &str, mpds: &[String]) {
    assert!(!mpds.is_empty(), "{name}: no MPD was pushed");
    for (i, mpd) in mpds.iter().enumerate() {
        if let Err(diagnostics) = xsd::validate(schema, &format!("{name}-{i}"), mpd) {
            panic!("{name} MPD {i} is invalid:\n{diagnostics}\n{mpd}");
        }
    }
}

/// Interface 2: a live window that slides, a refused segment (a gap), an
/// initialization change (a new Period) and the end of the stream (static).
#[test]
fn pushed_mpd_xsd_interface2() {
    let who = "pushed_mpd_xsd_interface2";
    let Some(schema) = xsd::dash_mpd_schema(who) else {
        return;
    };
    let Some(read) = capture(who) else {
        return;
    };
    let mut s = interface2();
    s.on_init(read("body-live__init-stream0.m4s"), at(0));
    let mut mpds = Vec::new();
    for n in 1..=4 {
        let chunk = read(&format!("body-live__chunk-stream0-{n:05}.m4s"));
        s.on_segment(OutgoingSegment::new(chunk, SEG), at(0));
        mpds.extend(uploaded_mpds(&mut s, |path| {
            if path.ends_with("segment-3.m4s") {
                StatusCode::BAD_REQUEST
            } else {
                StatusCode::OK
            }
        }));
    }
    s.on_init(read("body-live__init-stream1.m4s"), at(0));
    for n in 1..=2 {
        let chunk = read(&format!("body-live__chunk-stream1-{n:05}.m4s"));
        s.on_segment(OutgoingSegment::new(chunk, SEG), at(0));
        mpds.extend(uploaded_mpds(&mut s, |_| StatusCode::OK));
    }
    s.on_end(at(0));
    mpds.extend(uploaded_mpds(&mut s, |_| StatusCode::OK));
    check(&schema, who, &mpds);
}

/// Interface 1: the item-16 MPD over ffmpeg's two tracks.
#[test]
fn pushed_mpd_xsd_interface1() {
    let who = "pushed_mpd_xsd_interface1";
    let Some(schema) = xsd::dash_mpd_schema(who) else {
        return;
    };
    let Some(read) = capture(who) else {
        return;
    };
    let config = CmafSenderConfig::new(
        url::Url::parse("http://h/pp/").unwrap(),
        CmafNaming::Manifest,
        "ua",
        SenderTimings::for_profile(broadcast_core::Profile::Server),
        SenderLimits::for_profile(broadcast_core::Profile::Server),
    )
    .unwrap();
    let tracks = vec![
        CmafTrack::new("v", CmafMedia::Video, 12_800, SEG, 1),
        CmafTrack::new("a", CmafMedia::Audio, 48_000, SEG, 1),
    ];
    let mut s = CmafSender::new(config, tracks, at(0));
    s.on_header("v", read("body-live__init-stream0.m4s"), at(0));
    s.on_header("a", read("body-live__init-stream1.m4s"), at(0));
    s.on_segment("v", read("body-live__chunk-stream0-00001.m4s"), SEG, at(0));
    s.on_segment("a", read("body-live__chunk-stream1-00001.m4s"), SEG, at(0));
    let mut mpds = Vec::new();
    while let Some(request) = s.poll(at(0)) {
        if request.url.path().ends_with(".mpd") {
            mpds.push(String::from_utf8(request.body.to_vec()).unwrap());
        }
        s.on_response(request.id, &ResponseHead::new(StatusCode::OK), at(0));
    }
    check(&schema, who, &mpds);
}
