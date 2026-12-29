//! The RTSP 1.0 engine of one connection, on the shared `Connection` contract. What the source
//! needs of it beyond the contract: the request commands, the credentials, and the events the
//! engine tells about its own work (the answer details, the 401 replay).

use alloc::vec::Vec;

use broadcast_core::stage::Instant;
use broadcast_net::connection::{Action, Connection};
use rtsp_runtime::v1::{Client, ClientEvent};

use super::{Answer, Out};

pub(super) struct V1 {
    pub(super) client: Client,
    /// What the engine read out of the answer whose `Response` has not been told yet.
    answer: Option<AnswerParts>,
}

/// The parts of an answer a `401`/`302`/`SETUP`/`PLAY` reply carries besides its status.
struct AnswerParts {
    location: Option<alloc::string::String>,
    content_base: Option<alloc::string::String>,
    challenge: Option<alloc::string::String>,
    rtp_info: Vec<rtsp_runtime::RtpInfoEntry>,
    transport: Option<rtsp_runtime::Transport>,
}

impl V1 {
    pub(super) fn new(client: Client) -> Self {
        Self {
            client,
            answer: None,
        }
    }

    /// The engine is given credentials: the challenge that was shown before first (so the next
    /// request answers it), else held for the next challenge.
    pub(super) fn authenticate(
        &mut self,
        creds: broadcast_auth::Credentials,
        challenge: Option<&str>,
    ) {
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
            ClientEvent::Answer {
                location,
                content_base,
                challenge,
                rtp_info,
                transport,
                ..
            } => {
                self.answer = Some(AnswerParts {
                    location,
                    content_base,
                    challenge,
                    rtp_info,
                    transport,
                });
            }
            ClientEvent::Response {
                method,
                status,
                body,
                ..
            } => {
                let parts = self.answer.take();
                out.push(Out::Answer(Box::new(Answer {
                    method,
                    status,
                    body,
                    location: parts.as_ref().and_then(|p| p.location.clone()),
                    content_base: parts.as_ref().and_then(|p| p.content_base.clone()),
                    challenge: parts.as_ref().and_then(|p| p.challenge.clone()),
                    withheld: None,
                    rtp_info: parts
                        .as_ref()
                        .map(|p| p.rtp_info.clone())
                        .unwrap_or_default(),
                    transport: parts.and_then(|p| p.transport),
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
