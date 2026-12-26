//! A manifest listing far more streams than a presentation has: what the
//! client holds and fetches is bounded by the caller's limits.
//!
//! One `#[test]` in this binary: [`ProcessPeak`] is process-global, so a
//! sibling test would pollute the measurement.

use broadcast_core::stage::Instant;
use smooth_runtime::{Action, SmoothClient, SmoothClientConfig, SmoothTuning};

#[global_allocator]
static ALLOC: test_alloc::ProcessPeak = test_alloc::ProcessPeak::new();

const STREAMS: usize = 1_000;
const MIB: usize = 1 << 20;

const QUALITY: &str = r#"<QualityLevel Index="0" Bitrate="64528" FourCC="H264" MaxWidth="320" MaxHeight="240" CodecPrivateData="00000001674d400deca0a0fd80880000030008000003019078a14cb00000000168ebe3cb20"/>"#;

/// Video streams, each one run of 100 000 chunks.
fn manifest() -> Vec<u8> {
    let mut out =
        String::from(r#"<SmoothStreamingMedia MajorVersion="2" MinorVersion="0" Duration="0" >"#);
    for k in 0..STREAMS {
        out.push_str(&format!(
            r#"<StreamIndex Type="video" Name="v{k}" Url="Q({{bitrate}})/F(v{k}={{start time}})">{QUALITY}<c t="0" d="1" r="100000"/></StreamIndex>"#
        ));
    }
    out.push_str("</SmoothStreamingMedia>");
    out.into_bytes()
}

#[test]
fn a_thousand_streams_stay_within_the_callers_limits() {
    let profile = broadcast_core::Profile::Server;
    let manifest = manifest();
    let mut client = SmoothClient::new(SmoothClientConfig::new(
        "http://origin.test/Manifest",
        isobmff::Limits::for_profile(profile),
        SmoothTuning::for_profile(profile),
    ));
    let now = Instant::from_micros(0);
    let Some(Action::FetchManifest { id, .. }) = client.poll(now) else {
        panic!("the manifest is fetched first");
    };
    let (peak, fetches) = ALLOC.peak_during(|| {
        client.on_manifest(id, &manifest, now);
        let mut fetches = 0;
        while let Some(Action::FetchFragment { .. }) = client.poll(now) {
            fetches += 1;
        }
        fetches
    });
    println!(
        "{} bytes of manifest: peak {} MiB, {fetches} fetches at once",
        manifest.len(),
        peak / MIB
    );
    assert!(fetches > 0);
    assert!(fetches <= 16, "{fetches} fetches at once");
    assert!(peak < 32 * MIB, "peak {peak} bytes");
}
