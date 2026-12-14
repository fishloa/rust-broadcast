//! Shared helpers for the seam tests.

/// Mux a whole collection through one TS muxer stage.
pub fn mux_ts(media: &test_harness::collect::Collected) -> Vec<u8> {
    let mut stage = transmux::TsMuxStage::new(
        Some(transmux::DEFAULT_PSI_INTERVAL),
        u64::MAX,
        test_harness::limits::ts_max_pcr_fill(),
    );
    let out = test_harness::collect::drive(&mut stage, media, broadcast_core::stage::Instant::ZERO)
        .expect("mux to TS");
    let mut bytes = Vec::new();
    for output in out {
        if let transmux::mux_stage::MuxOutput::Bytes(chunk) = output {
            bytes.extend_from_slice(&chunk);
        }
    }
    bytes
}

/// Fetch `url`, asserting `200 OK` and a non-empty body.
pub async fn get_non_empty(client: &reqwest::Client, url: &str) -> bytes::Bytes {
    let resp = client
        .get(url)
        .send()
        .await
        .unwrap_or_else(|e| panic!("GET {url} failed: {e}"));
    assert_eq!(resp.status(), reqwest::StatusCode::OK, "GET {url}");
    let body = resp.bytes().await.expect("response body");
    assert!(!body.is_empty(), "GET {url} returned an empty body");
    body
}

/// Bounded condition wait (not a fixed sleep).
pub async fn wait_until(what: &str, mut cond: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while !cond() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for: {what}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
}

/// The H.264 SPS/PPS of the seam tests' synthetic video track.
pub const SPROP: &str = "Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA==";
/// Video timescale of the same synthetic track.
pub const VIDEO_TIMESCALE: broadcast_core::timescale::Timescale =
    broadcast_core::timescale!(90_000);

/// One synthetic video track spec.
pub fn track_spec() -> transmux::ir::TrackSpec {
    let config = transmux::avc_config_from_sprop(SPROP).expect("valid sprop");
    transmux::ir::TrackSpec::new(
        broadcast_core::ids::TrackId::new(1),
        VIDEO_TIMESCALE,
        transmux::CodecConfig::Avc {
            config,
            width: 64,
            height: 64,
        },
    )
}

/// A small SDP fragment carrying the ICE ufrag and one candidate.
pub fn fragment(ufrag: &str, candidate: &str) -> String {
    format!(
        "a=ice-ufrag:{ufrag}\r\na=ice-pwd:whatever-is-ignored-here\r\n\
         m=video 9 UDP/TLS/RTP/SAVPF 96\r\na=mid:0\r\na=candidate:{candidate}\r\n"
    )
}

/// Poll the media playlist until it carries an `EXTINF` line.
pub async fn wait_until_live(
    client: &reqwest::Client,
    media_addr: std::net::SocketAddr,
    name: &str,
) -> String {
    crate::support::shared_it::poll_until_extinf(
        client,
        &format!("http://{media_addr}/{name}/media.m3u8"),
    )
    .await
}
