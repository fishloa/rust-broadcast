//! The RTSP 2.0 engine of one connection, on the shared `Connection` contract, and what the
//! source keeps beside it for the answers it asked for.

use alloc::string::ToString;
use alloc::vec::Vec;

use broadcast_core::stage::Instant;
use broadcast_net::connection::{Action, Connection};
use rtsp_runtime::v2::{
    Client, Disconnect, Event, NotifyReason, RedirectDue, RequestId, SessionKey, Withheld,
};
use url::Url;

use super::{Answer, Out};

pub(super) struct V2 {
    pub(super) client: Client,
    pub(super) session: SessionKey,
    /// The request the source waits for.
    awaiting: Option<RequestId>,
    pub(super) location: Option<Url>,
    pub(super) withheld: Option<crate::rtsp_version::RtspWithheld>,
}

impl V2 {
    pub(super) fn new(
        mut client: Client,
        creds: Option<(&broadcast_auth::Credentials, Option<&str>)>,
    ) -> Option<Self> {
        let session = client.open(rtsp_runtime::v2::Startup::Sequential).ok()?;
        if let Some((creds, challenge)) = creds {
            apply_credentials(&mut client, creds.clone(), challenge);
        }
        Some(Self {
            client,
            session,
            awaiting: None,
            location: None,
            withheld: None,
        })
    }

    fn awaited(&mut self, id: Option<RequestId>) -> bool {
        self.awaiting = id;
        id.is_some()
    }

    pub(super) fn describe(&mut self, uri: &str, now: Instant) -> bool {
        let Ok(uri) = Url::parse(uri) else {
            return false;
        };
        let sent = rtsp_runtime::v2::DescribeRequest::new()
            .with_accept(super::SDP_TYPE)
            .ok()
            .and_then(|request| self.client.describe(&uri, request, now).ok());
        self.awaited(sent)
    }

    pub(super) fn setup(&mut self, uri: &str, channels: (u8, u8), now: Instant) -> bool {
        let Ok(uri) = Url::parse(uri) else {
            return false;
        };
        let offer = rtsp_runtime::v2::InterleavedChannels::new(channels.0, channels.1)
            .ok()
            .map(|c| {
                rtsp_runtime::v2::TransportSpec::interleaved(rtsp_runtime::v2::RtpProfile::Avp, c)
            })
            .and_then(|spec| rtsp_runtime::v2::TransportOffer::new([spec]).ok());
        let ranges = rtsp_runtime::v2::AcceptRanges::new([rtsp_runtime::v2::RangeFormat::Npt]).ok();
        let sent = match (offer, ranges) {
            (Some(offer), Some(ranges)) => self
                .client
                .setup(
                    self.session,
                    &uri,
                    rtsp_runtime::v2::SetupRequest::new(offer, ranges),
                    now,
                )
                .ok(),
            _ => None,
        };
        self.awaited(sent)
    }

    pub(super) fn play(&mut self, uri: &str, now: Instant) -> bool {
        let Ok(uri) = Url::parse(uri) else {
            return false;
        };
        let sent = self
            .client
            .play(
                self.session,
                &uri,
                rtsp_runtime::v2::PlayRequest::new(),
                now,
            )
            .ok();
        self.awaited(sent)
    }

    pub(super) fn teardown(&mut self, uri: &str, aggregate: &Url, now: Instant) -> bool {
        let _ = uri;
        let streams = self.client.streams(self.session);
        self.client
            .teardown(self.session, aggregate, now)
            .or_else(|first| {
                streams.first().map_or(Err(first), |stream| {
                    self.client.teardown(self.session, stream, now)
                })
            })
            .is_ok()
    }

    /// One event of the 2.0 engine, as one thing the source acts on.
    pub(super) fn take_event(&mut self, event: Event, out: &mut Vec<Out>) {
        match event {
            Event::Response {
                request,
                method,
                answer,
                ..
            } => {
                if self.awaiting != Some(request) {
                    return;
                }
                self.awaiting = None;
                let status = answer.status();
                let body = answer.body().to_vec();
                let location = answer.location().map(|location| location.url().to_string());
                let challenge = answer.www_authenticate().map(ToString::to_string);
                let rtp_info: Vec<rtsp_runtime::RtpInfoEntry> = match answer.rtp_info() {
                    Some(_) => Vec::new(),
                    None => answer.rtp_info_1_0().to_vec(),
                };
                if let Some(url) = location.as_deref().and_then(|l| Url::parse(l).ok()) {
                    self.location = Some(url);
                }
                let withheld = if status == rtsp_runtime::StatusCode::Unauthorized {
                    self.withheld.take()
                } else {
                    None
                };
                out.push(Out::Answer(Answer {
                    method: method.clone(),
                    status,
                    body,
                    location,
                    content_base: answer.control_uri(None).map(|url| url.to_string()),
                    challenge,
                    withheld,
                    rtp_info,
                    transport: None,
                    v2: Some(answer),
                }));
            }
            Event::CredentialsWithheld { reason, .. } => {
                self.withheld = Some(match reason {
                    Withheld::InsecureConnection => {
                        crate::rtsp_version::RtspWithheld::InsecureConnection
                    }
                    _ => crate::rtsp_version::RtspWithheld::UnusableChallenge,
                });
            }
            Event::Media { frame, .. } => out.push(Out::Media {
                channel: frame.channel,
                data: frame.payload.to_vec(),
            }),
            Event::Damage(damage) => out.push(Out::Damage(damage)),
            Event::AnsweredInRtsp1 { .. } => out.push(Out::AnsweredInRtsp1),
            Event::Notified { notification, .. } => {
                let notice = match notification.reason() {
                    NotifyReason::EndOfStream => crate::rtsp_version::RtspNotice::EndOfStream,
                    NotifyReason::MediaPropertiesUpdate => {
                        crate::rtsp_version::RtspNotice::MediaPropertiesChanged
                    }
                    NotifyReason::ScaleChange => crate::rtsp_version::RtspNotice::ScaleChanged,
                    _ => return,
                };
                out.push(Out::Notice(notice));
            }
            Event::Redirected { redirect, .. } => {
                let after = match redirect.due() {
                    RedirectDue::At(due) => Some(due.saturating_duration_since(Instant::ZERO)),
                    _ => None,
                };
                let location = redirect
                    .location()
                    .map(|location| crate::redirect::request_url(location.url().clone()));
                out.push(Out::Notice(crate::rtsp_version::RtspNotice::Redirect {
                    location,
                    after,
                }));
            }
            Event::TornDownByServer { .. } => {
                out.push(Out::Notice(crate::rtsp_version::RtspNotice::TornDown));
            }
            Event::SessionEnded { .. } => out.push(Out::ConnectionOver),
            Event::KeepAliveNotSent { .. } => out.push(Out::KeepAliveNotSent),
            Event::Disconnected(
                Disconnect::Unreadable(_) | Disconnect::Damage(_) | Disconnect::Limit(_),
            ) => out.push(Out::Ended {
                notice: None,
                close: true,
            }),
            Event::Disconnected(_) => out.push(Out::ConnectionOver),
            _ => {}
        }
    }
}

/// Gives a 2.0 client the credentials, answering `challenge` first when one was shown before. A
/// challenge they cannot answer leaves them set for the next one.
pub(super) fn apply_credentials(
    client: &mut Client,
    creds: broadcast_auth::Credentials,
    challenge: Option<&str>,
) {
    let _ = match challenge {
        Some(challenge) => client.set_credentials_for(creds, challenge),
        None => {
            client.set_credentials(creds);
            Ok(())
        }
    };
}

impl Connection for V2 {
    type Event = Event;
    type Bytes = rtsp_runtime::RequestBytes;

    fn on_data(&mut self, data: &[u8], now: Instant) {
        let _ = self.client.on_data(data, now);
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

    fn next_event(&mut self) -> Option<Event> {
        self.client.next_event()
    }

    fn next_deadline(&self) -> Option<Instant> {
        self.client.next_deadline()
    }

    fn queued(&self) -> usize {
        self.client.queued()
    }
}
