//! A live Smooth manifest whose timeline goes back, and one that lists many streams.

use crate::common::{Host, Reply, fixture};
use smooth_runtime::{Output, SmoothClientConfig, SmoothTuning};

const CHUNK: u64 = 20_000_000;
const SECOND_MICROS: u64 = 1_000_000;

fn config() -> SmoothClientConfig {
    let profile = broadcast_core::Profile::Server;
    SmoothClientConfig::new(
        "http://origin.test/Manifest",
        isobmff::Limits::for_profile(profile),
        SmoothTuning::for_profile(profile),
    )
}

/// The committed manifest's video stream, live, listing three chunks from `start`.
fn live_manifest(start: u64) -> Vec<u8> {
    let text = String::from_utf8(fixture("av/Manifest")).expect("utf8");
    let audio = text.find("<StreamIndex Type=\"audio\"").expect("audio");
    let video = text[..audio].replace("Duration=\"30415941\"", "Duration=\"0\" IsLive=\"TRUE\"");
    let chunks = video.find("<c n").expect("chunks");
    format!(
        "{}<c t=\"{start}\" d=\"{CHUNK}\"/><c d=\"{CHUNK}\"/><c d=\"{CHUNK}\"/></StreamIndex></SmoothStreamingMedia>",
        &video[..chunks]
    )
    .into_bytes()
}

#[test]
#[ignore = "audit audpush: a live timeline that goes back never yields another fragment"]
fn an_encoder_restart_at_an_earlier_time_keeps_playing() {
    let mut host = Host::new(config());
    let body = fixture("av/QualityLevels(64528)/Fragments(video=0)");
    let starts: Vec<u64> = (450..455).chain(0..100).map(|k| k * CHUNK).collect();
    for chunk in (0..110).chain(450..460) {
        host.route(
            &format!("QualityLevels(64528)/Fragments(video={})", chunk * CHUNK),
            vec![Reply::Body(body.clone())],
        );
    }
    host.route(
        "Manifest",
        starts
            .iter()
            .map(|start| Reply::Body(live_manifest(*start)))
            .collect(),
    );
    host.run_for(60 * SECOND_MICROS);
    let after = host
        .requested
        .iter()
        .filter(|url| (0..110).any(|c| url.ends_with(&format!("video={})", c * CHUNK))))
        .count();
    assert!(
        after > 0,
        "no fragment of the restarted timeline was asked for"
    );
    assert!(
        host.outputs
            .iter()
            .any(|o| matches!(o, Output::Discontinuity))
    );
}
