//! What the source does with the RTSP 1.0 engine beyond the `Connection` contract: its request
//! commands (returning `false` when the engine refused one), its credentials, and its own events
//! ([`Out`]).

use alloc::vec::Vec;

use broadcast_core::stage::Instant;
use rtsp_runtime::v1::{Client, ClientEvent, Response};

use super::{Answer, Out};

/// The engine is given credentials: the challenge that was shown before first (so the next
/// request answers it), else held for the next challenge.
pub(super) fn authenticate(
    client: &mut Client,
    creds: broadcast_auth::Credentials,
    challenge: Option<&str>,
) {
    if let Some(challenge) = challenge
        && client
            .session_mut()
            .authenticate_with(creds.clone(), Some(challenge))
            .is_ok()
    {
        return;
    }
    client.set_credentials(creds);
}

pub(super) fn describe(client: &mut Client, uri: &str, now: Instant) -> bool {
    client.describe(uri, now).is_ok()
}

pub(super) fn setup(
    client: &mut Client,
    uri: &str,
    transport: &rtsp_runtime::Transport,
    now: Instant,
) -> bool {
    let _ = client.session_mut().take_negotiated_transport();
    client.setup(uri, transport, now).is_ok()
}

pub(super) fn play(client: &mut Client, uri: &str, now: Instant) -> bool {
    client.play(uri, now).is_ok()
}

pub(super) fn teardown(client: &mut Client, uri: &str, now: Instant) -> bool {
    client.teardown(uri, now).is_ok()
}

/// One event of the 1.0 engine, as one thing the source acts on.
pub(super) fn take_event(event: ClientEvent, out: &mut Vec<Out>) {
    match event {
        ClientEvent::Response(response) => {
            let Response {
                method,
                status,
                body,
                location,
                content_base,
                challenge,
                rtp_info,
                transport,
                ..
            } = *response;
            out.push(Out::Answer(Box::new(Answer {
                method,
                status,
                body,
                location,
                content_base,
                challenge,
                withheld: None,
                rtp_info,
                transport,
                v2: None,
            })));
        }
        ClientEvent::AuthRetry { .. } => out.push(Out::AuthRetry),
        ClientEvent::Media { channel, data } => out.push(Out::Media(
            rtsp_runtime::InterleavedFrame::new(channel, data),
        )),
        ClientEvent::Damage(damage) => out.push(Out::Damage(damage)),
        ClientEvent::KeepAliveRefused { .. } | ClientEvent::ServerRequest { .. } => {}
        ClientEvent::Disconnected(reason) => out.push(Out::Ended {
            notice: None,
            close: !matches!(reason, rtsp_runtime::v1::Disconnect::Closed),
        }),
        _ => {}
    }
}
