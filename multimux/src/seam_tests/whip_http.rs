//! SP2.1: the WHIP signalling endpoint is served by an axum `Router` on
//! hyper-util — chunked bodies are accepted, the preflight carries CORS, and
//! an oversized body is rejected 413 before it is read.

use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const OFFER: &str = "v=0\r\n\
o=- 0 0 IN IP4 127.0.0.1\r\n\
s=-\r\n\
t=0 0\r\n\
m=video 9 UDP/TLS/RTP/SAVPF 96\r\n\
c=IN IP4 0.0.0.0\r\n\
a=ice-ufrag:abcd\r\n\
a=ice-pwd:abcdefghijklmnopqrstuvwx\r\n\
a=fingerprint:sha-256 00:11:22:33:44:55:66:77:88:99:aa:bb:cc:dd:ee:ff:\
00:11:22:33:44:55:66:77:88:99:aa:bb:cc:dd:ee:ff\r\n\
a=setup:actpass\r\n\
a=mid:0\r\n\
a=rtcp-mux\r\n\
a=rtpmap:96 H264/90000\r\n\
a=fmtp:96 level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f\r\n";

async fn raw(addr: std::net::SocketAddr, req: &str) -> String {
    let mut s = TcpStream::connect(addr).await.unwrap();
    // The request line/headers are written with bare `\n`; the SDP body
    // already carries its own CRLF, so normalise only a lone LF to CRLF.
    let req = req.replace("\r\n", "\n").replace('\n', "\r\n");
    s.write_all(req.as_bytes()).await.unwrap();
    let mut buf = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), s.read_to_end(&mut buf)).await;
    String::from_utf8_lossy(&buf).into_owned()
}

async fn post_offer(addr: std::net::SocketAddr) -> String {
    post_offer_as(addr, "Content-Type: application/sdp\n").await
}

async fn post_offer_as(addr: std::net::SocketAddr, content_type: &str) -> String {
    let body = OFFER.to_string();
    raw(
        addr,
        &format!(
            "POST /whip HTTP/1.1\nHost: x\n{content_type}\
             Content-Length: {}\nConnection: close\n\n{body}",
            body.len()
        ),
    )
    .await
}

#[tokio::test]
async fn whip_post_is_answered_201_with_a_location_and_typed_content_type() {
    let (addr, _shared, _token) = crate::source::whip::serve_for_test().await;
    let resp = post_offer(addr).await;
    let lower = resp.to_ascii_lowercase();
    assert!(resp.starts_with("HTTP/1.1 201"), "{resp}");
    assert!(lower.contains("content-type: application/sdp"), "{resp}");
    assert!(
        lower.contains("location:"),
        "RFC 9725 §4.1 mandates Location: {resp}"
    );
    assert!(
        lower.contains("access-control-expose-headers: location"),
        "main exposed Location so a cross-origin browser can DELETE by it: {resp}"
    );
}

#[tokio::test]
async fn whip_post_of_another_content_type_is_415() {
    let (addr, _shared, _token) = crate::source::whip::serve_for_test().await;
    let refused = post_offer_as(addr, "Content-Type: application/json\n").await;
    assert!(refused.starts_with("HTTP/1.1 415"), "{refused}");
    for accepted in [
        "",
        "Content-Type: Application/SDP; charset=utf-8\n",
        "Content-Type: text/plain;charset=UTF-8\n",
    ] {
        let resp = post_offer_as(addr, accepted).await;
        assert!(resp.starts_with("HTTP/1.1 201"), "{accepted}: {resp}");
    }
}

#[tokio::test]
async fn whip_options_preflight_is_204_with_cors() {
    let (addr, _shared, _token) = crate::source::whip::serve_for_test().await;
    let resp = raw(
        addr,
        "OPTIONS /whip HTTP/1.1\nHost: x\nOrigin: http://example\n\
         Access-Control-Request-Method: POST\nConnection: close\n\n",
    )
    .await;
    assert!(resp.starts_with("HTTP/1.1 204"), "{resp}");
    assert!(
        resp.to_ascii_lowercase()
            .contains("access-control-allow-origin:"),
        "{resp}"
    );
}

#[tokio::test]
async fn a_body_over_64_kib_is_rejected_413_before_reading() {
    let (addr, _shared, _token) = crate::source::whip::serve_for_test().await;
    let resp = raw(
        addr,
        "POST /whip HTTP/1.1\nHost: x\nContent-Type: application/sdp\n\
         Content-Length: 131073\nConnection: close\n\n",
    )
    .await;
    assert!(resp.starts_with("HTTP/1.1 413"), "{resp}");
}

/// The cap is exactly 64 KiB: one byte over is rejected, and a legitimate
/// multi-candidate offer well below it is accepted.
#[tokio::test]
async fn a_body_of_65537_is_rejected_413_even_with_an_empty_body() {
    let (addr, _shared, _token) = crate::source::whip::serve_for_test().await;
    let resp = raw(
        addr,
        "POST /whip HTTP/1.1\nHost: x\nContent-Type: application/sdp\n\
         Content-Length: 65537\nConnection: close\n\n",
    )
    .await;
    assert!(resp.starts_with("HTTP/1.1 413"), "{resp}");
}

#[tokio::test]
async fn a_valid_16_kib_offer_is_accepted() {
    let (addr, _shared, _token) = crate::source::whip::serve_for_test().await;
    let mut body = OFFER.to_string();
    body.push_str(&format!("a=x-pad:{}\r\n", "x".repeat(16 * 1024)));
    let resp = raw(
        addr,
        &format!(
            "POST /whip HTTP/1.1\nHost: x\nContent-Type: application/sdp\n\
             Content-Length: {}\nConnection: close\n\n{body}",
            body.len()
        ),
    )
    .await;
    assert!(resp.starts_with("HTTP/1.1 201"), "{resp}");
}

#[tokio::test]
async fn a_chunked_request_body_is_accepted() {
    let (addr, _shared, _token) = crate::source::whip::serve_for_test().await;
    let mut s = TcpStream::connect(addr).await.unwrap();
    let body = OFFER;
    s.write_all(
        format!(
            "POST /whip HTTP/1.1\nHost: x\nContent-Type: application/sdp\n\
             Transfer-Encoding: chunked\nConnection: close\n\n{:x}\r\n{}\r\n0\r\n\r\n",
            body.len(),
            body
        )
        .as_bytes(),
    )
    .await
    .unwrap();
    let mut buf = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), s.read_to_end(&mut buf)).await;
    let text = String::from_utf8_lossy(&buf);
    assert!(
        text.starts_with("HTTP/1.1 201"),
        "chunked body must be accepted: {text}"
    );
}

/// Issue #1149: PATCH and DELETE are real operations on the per-session
/// resource, so against a resource that does not exist they are `404` (the old
/// `405 Method Not Allowed` stub is gone), and the id-less `/whip/session`
/// path is no resource at all. Full behaviour: `whip_session_resource.rs`.
#[tokio::test]
async fn whip_patch_and_delete_on_an_unknown_resource_are_404() {
    let (addr, _shared, _token) = crate::source::whip::serve_for_test().await;
    for method in ["PATCH", "DELETE"] {
        for path in ["/whip/session/nope", "/whip/session"] {
            let resp = raw(
                addr,
                &format!(
                    "{method} {path} HTTP/1.1\nHost: x\nContent-Type: \
                     application/trickle-ice-sdpfrag\nConnection: close\n\n"
                ),
            )
            .await;
            assert!(
                resp.starts_with("HTTP/1.1 404"),
                "{method} {path} must be 404: {resp}"
            );
        }
    }
}
