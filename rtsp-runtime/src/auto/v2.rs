//! The RTSP 2.0 engine of one connection, on the shared `Connection` contract, and what the
//! source keeps beside it for the answers it asked for.

use std::string::ToString;
use std::vec::Vec;

use crate::v2::{
    Client, Disconnect, Event, NotifyReason, RedirectDue, RequestId, SessionKey, Withheld,
};
use broadcast_core::stage::Instant;
use url::Url;

use super::{AutoAnswer, Out, RtspNotice, RtspWithheld};

/// What the source keeps beside the 2.0 client for the connection: its session and the request it
/// waits for.
pub(crate) struct State {
    pub(super) session: SessionKey,
    /// The request the source waits for.
    awaiting: Option<RequestId>,
    withheld: Option<RtspWithheld>,
}

impl State {
    pub(super) fn new(
        mut client: Client,
        creds: Option<(&broadcast_auth::Credentials, Option<&str>)>,
    ) -> Option<(Client, Self)> {
        let session = client.open(crate::v2::Startup::Sequential).ok()?;
        if let Some((creds, challenge)) = creds {
            apply_credentials(&mut client, creds.clone(), challenge);
        }
        Some((
            client,
            Self {
                session,
                awaiting: None,
                withheld: None,
            },
        ))
    }

    fn awaited(&mut self, id: Option<RequestId>) -> bool {
        self.awaiting = id;
        id.is_some()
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
                let withheld = if status == crate::StatusCode::Unauthorized {
                    self.withheld.take()
                } else {
                    None
                };
                let content_base = answer.control_uri(None).map(|url| url.to_string());
                let rtp_info = match answer.rtp_info() {
                    Some(info) => info
                        .streams()
                        .iter()
                        .filter_map(|stream| {
                            let uri = stream.resolve(answer.request_uri()).ok()?;
                            let rtptime = stream.ssrcs().iter().find_map(|ssrc| ssrc.rtptime());
                            Some(crate::RtpInfoEntry {
                                uri: uri.to_string(),
                                seq: None,
                                rtptime,
                            })
                        })
                        .collect(),
                    None => answer.rtp_info_1_0().to_vec(),
                };
                out.push(Out::Answer(Box::new(AutoAnswer {
                    method: method.clone(),
                    status,
                    body,
                    location,
                    content_base,
                    challenge,
                    withheld,
                    rtp_info,
                    transport: None,
                    v2: Some(answer),
                })));
            }
            Event::CredentialsWithheld { reason, .. } => {
                self.withheld = Some(match reason {
                    Withheld::InsecureConnection => RtspWithheld::InsecureConnection,
                    _ => RtspWithheld::UnusableChallenge,
                });
            }
            Event::Media { frame, .. } => out.push(Out::Media(frame)),
            Event::Damage(damage) => out.push(Out::Damage(damage)),
            Event::AnsweredInRtsp1 { .. } => out.push(Out::AnsweredInRtsp1),
            Event::Notified { notification, .. } => {
                let notice = match notification.reason() {
                    NotifyReason::EndOfStream => RtspNotice::EndOfStream,
                    NotifyReason::MediaPropertiesUpdate => RtspNotice::MediaPropertiesChanged,
                    NotifyReason::ScaleChange => RtspNotice::ScaleChanged,
                    _ => return,
                };
                out.push(Out::Notice(notice));
            }
            Event::Redirected { redirect, .. } => {
                let after = match redirect.due() {
                    RedirectDue::At(due) => Some(due.saturating_duration_since(Instant::ZERO)),
                    _ => None,
                };
                let location = redirect.location().map(|location| {
                    broadcast_auth::strip_userinfo(location.url())
                        .unwrap_or_else(|_| location.url().clone())
                });
                out.push(Out::Notice(RtspNotice::Redirect { location, after }));
            }
            Event::TornDownByServer { .. } => {
                out.push(Out::Notice(RtspNotice::TornDown));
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

pub(super) fn describe(client: &mut Client, state: &mut State, uri: &str, now: Instant) -> bool {
    let Ok(uri) = Url::parse(uri) else {
        return false;
    };
    let sent = crate::v2::DescribeRequest::new()
        .with_accept(super::SDP_TYPE)
        .ok()
        .and_then(|request| client.describe(&uri, request, now).ok());
    state.awaited(sent)
}

pub(super) fn setup(
    client: &mut Client,
    state: &mut State,
    uri: &str,
    channels: (u8, u8),
    now: Instant,
) -> bool {
    let Ok(uri) = Url::parse(uri) else {
        return false;
    };
    let offer = crate::v2::InterleavedChannels::new(channels.0, channels.1)
        .ok()
        .map(|c| crate::v2::TransportSpec::interleaved(crate::v2::RtpProfile::Avp, c))
        .and_then(|spec| crate::v2::TransportOffer::new([spec]).ok());
    let ranges = crate::v2::AcceptRanges::new([crate::v2::RangeFormat::Npt]).ok();
    let sent = match (offer, ranges) {
        (Some(offer), Some(ranges)) => client
            .setup(
                state.session,
                &uri,
                crate::v2::SetupRequest::new(offer, ranges),
                now,
            )
            .ok(),
        _ => None,
    };
    state.awaited(sent)
}

pub(super) fn play(client: &mut Client, state: &mut State, uri: &str, now: Instant) -> bool {
    let Ok(uri) = Url::parse(uri) else {
        return false;
    };
    let sent = client
        .play(state.session, &uri, crate::v2::PlayRequest::new(), now)
        .ok();
    state.awaited(sent)
}

pub(super) fn teardown(client: &mut Client, state: &State, aggregate: &Url, now: Instant) -> bool {
    let streams = client.streams(state.session);
    client
        .teardown(state.session, aggregate, now)
        .or_else(|first| {
            streams.first().map_or(Err(first), |stream| {
                client.teardown(state.session, stream, now)
            })
        })
        .is_ok()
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
