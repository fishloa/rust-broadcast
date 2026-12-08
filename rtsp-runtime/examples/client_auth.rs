//! `client_auth` — answer an RTSP `401` with Digest credentials (RFC 2326 §15,
//! with the challenge parsed and answered by `broadcast-auth`).
//!
//! The client is built with [`ClientSession::with_credentials`]. When a
//! response is `401 Unauthorized` with a `WWW-Authenticate` challenge, the
//! session re-sends the request itself, with an `Authorization` header and a
//! new `CSeq`, and returns [`ClientEvent::AuthRetry`]: the caller writes those
//! bytes to the connection. The camera's answer to the retry is the ordinary
//! [`ClientEvent::Response`]. The responses here are a camera's, written out by
//! hand; there is no socket.
//!
//! ```text
//! cargo run -p rtsp-runtime --example client_auth
//! ```

use core::time::Duration;

use broadcast_auth::Credentials;
use rtsp_runtime::{ClientEvent, ClientSession, RtspClientConfig, RtspLimits};

const URL: &str = "rtsp://192.0.2.10/stream";
const LIMITS: RtspLimits = RtspLimits::for_profile(broadcast_core::Profile::Headend)
    .with_max_head_bytes(64 * 1024)
    .with_max_message_bytes(2 * 1024 * 1024)
    .with_max_inbound_bytes(1024 * 1024)
    .with_max_pending_requests(64)
    .with_max_session_warnings(16)
    .with_min_keepalive_interval(Duration::from_secs(1))
    .with_max_pending_media_frames(1024)
    .with_max_drain_items(64)
    .with_max_auth_retries(3)
    .with_max_auth_challenges(16);

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut client = ClientSession::new(RtspClientConfig::new(LIMITS))?
        .with_credentials(Credentials::new("viewer", "correct-horse"));

    let first = client.describe(URL)?;
    println!(
        "{}",
        String::from_utf8_lossy(&first).lines().next().unwrap_or("")
    );

    let challenge = "RTSP/1.0 401 Unauthorized\r\nCSeq: 1\r\n\
        WWW-Authenticate: Digest realm=\"camera\", nonce=\"3f8a2c\", qop=\"auth\"\r\n\r\n";
    let retry = match client.handle_data_strict(challenge.as_bytes())?.pop() {
        Some(ClientEvent::AuthRetry {
            method,
            cseq,
            request,
        }) => {
            println!("401: the session retries {method} as CSeq {cseq}");
            request
        }
        other => return Err(format!("expected an AuthRetry, got {other:?}").into()),
    };
    let retry_text = String::from_utf8_lossy(retry.as_slice()).into_owned();
    let authorization = retry_text
        .lines()
        .find(|line| line.to_ascii_lowercase().starts_with("authorization:"))
        .ok_or("the retry carries an Authorization header")?;
    println!("{}", authorization.split(',').next().unwrap_or(""));

    let answer = "RTSP/1.0 200 OK\r\nCSeq: 2\r\nContent-Length: 0\r\n\r\n";
    match client.handle_data_strict(answer.as_bytes())?.pop() {
        Some(ClientEvent::Response { status, .. }) if status.is_success() => {
            println!("authorised: {status:?}");
            Ok(())
        }
        other => Err(format!("expected 200 OK, got {other:?}").into()),
    }
}
