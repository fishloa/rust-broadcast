//! The RTSP 1.0 engine of one connection, on the shared `Connection` contract. What the source
//! needs of it beyond the contract: the request commands, the credentials, and whether the
//! engine holds credentials a 401 is answered with (its own retry replays the request).

use alloc::string::ToString;
use alloc::vec::Vec;

use broadcast_core::stage::Instant;
use broadcast_net::connection::{Action, Connection};
use rtsp_runtime::v1::{Client, ClientEvent};

use super::{Answer, Out};

pub(super) struct V1 {
    pub(super) client: Client,
    /// The engine holds credentials a 401 is answered with: its own retry replays the request.
    pub(super) authed: bool,
}

impl V1 {
    pub(super) fn new(client: Client) -> Self {
        Self {
            client,
            authed: false,
        }
    }

    /// The engine is given credentials: the challenge that was shown before first (so the next
    /// request answers it), else held for the next challenge.
    pub(super) fn authenticate(
        &mut self,
        creds: broadcast_auth::Credentials,
        challenge: Option<&str>,
    ) {
        self.authed = true;
        if let Some(challenge) = challenge
            && self
                .client
                .session_mut()
                .authenticate_with(creds.clone(), Some(challenge))
                .is_ok()
        {
            return;
        }
        self.client.set_credentials(creds);
    }

    pub(super) fn describe(&mut self, uri: &str, now: Instant) -> bool {
        self.client.describe(uri, now).is_ok()
    }

    pub(super) fn setup(
        &mut self,
        uri: &str,
        transport: &rtsp_runtime::Transport,
        now: Instant,
    ) -> bool {
        let _ = self.client.session_mut().take_negotiated_transport();
        self.client.setup(uri, transport, now).is_ok()
    }

    pub(super) fn play(&mut self, uri: &str, now: Instant) -> bool {
        self.client.play(uri, now).is_ok()
    }

    pub(super) fn teardown(&mut self, uri: &str, now: Instant) -> bool {
        self.client.teardown(uri, now).is_ok()
    }

    /// One event of the 1.0 engine, as one thing the source acts on.
    pub(super) fn take_event(&mut self, event: ClientEvent, out: &mut Vec<Out>) {
        match event {
            ClientEvent::Response {
                method,
                status,
                body,
                ..
            } => out.push(Out::Answer(Answer {
                method,
                status,
                body,
                location: self
                    .client
                    .session()
                    .redirect_location()
                    .map(ToString::to_string),
                content_base: self
                    .client
                    .session()
                    .content_base()
                    .map(ToString::to_string),
                challenge: self
                    .client
                    .session()
                    .last_challenge()
                    .map(ToString::to_string),
                withheld: None,
                rtp_info: self.client.session_mut().take_rtp_info(),
                transport: self.client.session_mut().take_negotiated_transport(),
                v2: None,
            })),
            ClientEvent::Media { channel, data } => out.push(Out::Media {
                channel,
                data: data.to_vec(),
            }),
            ClientEvent::Damage(damage) => out.push(Out::Damage(damage)),
            ClientEvent::KeepAliveRefused { .. } | ClientEvent::ServerRequest { .. } => {}
            ClientEvent::Disconnected(reason) => out.push(Out::Ended {
                notice: None,
                close: !matches!(reason, rtsp_runtime::v1::Disconnect::Closed),
            }),
            _ => {}
        }
    }
}

impl Connection for V1 {
    type Event = ClientEvent;
    type Bytes = rtsp_runtime::RequestBytes;

    fn on_data(&mut self, data: &[u8], now: Instant) {
        self.client.on_data(data, now);
    }

    fn on_closed(&mut self, now: Instant) {
        self.client.on_closed(now);
    }

    fn on_deadline(&mut self, now: Instant) {
        self.client.on_deadline(now);
    }

    fn poll(&mut self, now: Instant) -> Option<Action<Self::Bytes>> {
        self.client.poll(now)
    }

    fn next_event(&mut self) -> Option<ClientEvent> {
        self.client.next_event()
    }

    fn next_deadline(&self) -> Option<Instant> {
        self.client.next_deadline()
    }

    fn queued(&self) -> usize {
        self.client.queued()
    }
}
