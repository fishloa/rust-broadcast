//! UDP, RTP and SRT: the socket, and the TS or SDP-described RTP its datagrams carry.

use alloc::collections::VecDeque;
use alloc::string::ToString;
use alloc::vec::Vec;

use http::{HeaderMap, StatusCode};

use buffering_runtime::Hint;

use crate::ConnId;
use crate::error::TransportError;
use crate::events::{Action, ErrorKind, Event};
use crate::source::api::{Cx, Said, Source};
use crate::source::datagram::Datagram;
use crate::source::fetch::conn::{ConnAlloc, ConnLease};
use crate::source::srt::Notice;
use crate::source::ts_http::TsHttpSource;
use crate::source::ts_http_pull::TsFeed;
use crate::tshttp::Action as TsAction;

/// What is still to be done with what arrived. Each step waits until the session has heard
/// everything the one before it said, for that may have ended the session.
enum Step {
    Say(Event),
    Feed(Vec<u8>),
    Link,
    Lost(Option<TransportError>),
    Deadline,
}

pub(crate) struct DatagramPull {
    pub(crate) datagram: Box<Datagram>,
    feed: TsFeed,
    conns: ConnAlloc,
    conn: Option<ConnLease>,
    connected: bool,
    /// Something moved the timers since the wake was last armed.
    rearm: bool,
    steps: VecDeque<Step>,
    said: VecDeque<Said>,
}

impl DatagramPull {
    pub(crate) fn new(datagram: Box<Datagram>, ts: TsHttpSource, config: &crate::Config) -> Self {
        Self {
            datagram,
            feed: TsFeed::new(ts, config.wake_tick),
            conns: ConnAlloc::new(),
            conn: None,
            connected: false,
            rearm: true,
            steps: VecDeque::new(),
            said: VecDeque::new(),
        }
    }

    fn is_on(&self, conn: ConnId) -> bool {
        self.conn.as_ref().is_some_and(|lease| lease.id() == conn)
    }

    fn live(&self) -> Option<ConnId> {
        self.conn
            .as_ref()
            .filter(|_| self.connected)
            .map(ConnLease::id)
    }

    fn release(&mut self, released: rtp_packet::PushOut) {
        let steps = &mut self.steps;
        steps.extend(
            released
                .damage
                .into_iter()
                .map(|d| Step::Say(Event::Damage(d))),
        );
        steps.extend(released.tail.into_iter().map(Step::Feed));
        steps.extend(
            released
                .discontinuity
                .then_some(Step::Say(Event::Discontinuity)),
        );
        steps.extend(released.payloads.into_iter().map(Step::Feed));
        steps.push_back(Step::Link);
    }

    fn take(&mut self, step: Step, cx: &Cx<'_>) {
        match step {
            Step::Say(event) => self.said.push_back(Said::Event(event)),
            Step::Feed(payload) => {
                self.rearm = true;
                self.said.push_back(Said::Bytes {
                    payload: payload.len(),
                    media: payload.len(),
                });
                self.feed.read(&payload, cx.now);
            }
            Step::Link => self.hear_link(cx),
            Step::Lost(error) => self.lost(error.as_ref(), cx),
            Step::Deadline => {
                // At the start timeout the units held back for their order or duration come out:
                // a source that has sent some has started, however slow it is.
                if self.feed.ts.start_due(cx.now) && self.datagram.flush_sdp() {
                    let (events, _) = self.datagram.take_sdp_output();
                    self.said.extend(events.into_iter().map(Said::Event));
                    self.feed.ts.on_media(0, true, cx.now);
                }
                self.rearm = true;
                self.feed.ts.on_deadline(cx.now);
            }
        }
    }

    fn hear_link(&mut self, cx: &Cx<'_>) {
        let sampled = self.datagram.has_sdp_sample();
        let (events, accepted) = self.datagram.take_sdp_output();
        let mut steps: Vec<Step> = events.into_iter().map(Step::Say).collect();
        if accepted > 0 {
            let len = usize::try_from(accepted).unwrap_or(usize::MAX);
            self.said.push_back(Said::Bytes {
                payload: len,
                media: len,
            });
            self.feed.ts.on_media(len, sampled, cx.now);
        }
        let effects = self.datagram.take_effects();
        if let Some(conn) = self.live() {
            let sends = effects.sends.into_iter();
            self.said
                .extend(sends.map(|bytes| Said::Do(Action::Send { conn, bytes })));
            if let Some(notice) = effects.notices.into_iter().next() {
                let kind = match notice {
                    Notice::Rejected(reason) => Some(ErrorKind::SrtRejected { reason }),
                    Notice::HandshakeTimedOut => Some(ErrorKind::SrtHandshakeTimeout),
                    Notice::PeerIdle => Some(ErrorKind::SrtPeerIdle),
                    Notice::PeerShutdown => None,
                };
                let error = kind
                    .is_some()
                    .then(|| TransportError::other("srt link lost".to_string()));
                steps.extend(kind.map(|kind| Step::Say(Event::Error { kind, fatal: false })));
                steps.push(Step::Lost(error));
            }
        }
        for step in steps.into_iter().rev() {
            self.steps.push_front(step);
        }
    }

    fn lost(&mut self, error: Option<&TransportError>, cx: &Cx<'_>) {
        let Some(lease) = self.conn.take() else {
            return;
        };
        self.said
            .push_back(Said::Do(Action::Close { conn: lease.id() }));
        self.said.push_back(Said::Hint(match error {
            Some(_) => Hint::SourceError,
            None => Hint::SourceEnded,
        }));
        self.rearm = true;
        self.feed.ts.on_closed(error, cx.now);
    }
}

impl Source for DatagramPull {
    fn on_connected(&mut self, conn: ConnId, cx: &mut Cx<'_>) {
        if !self.is_on(conn) {
            return;
        }
        self.connected = true;
        self.rearm = true;
        self.feed
            .ts
            .on_response(StatusCode::OK, &HeaderMap::new(), cx.now);
        let refused = self.datagram.on_connected(cx.now).err();
        self.steps.push_back(Step::Link);
        self.steps
            .extend(refused.map(|e| Step::Lost(Some(TransportError::other(e.to_string())))));
    }

    fn on_data(&mut self, conn: ConnId, bytes: &[u8], cx: &mut Cx<'_>) {
        if self.is_on(conn) {
            let released = self.datagram.on_datagram(bytes, cx.now);
            self.release(released);
        }
    }

    fn on_closed(&mut self, conn: ConnId, error: Option<&TransportError>, cx: &mut Cx<'_>) {
        if self.is_on(conn) {
            self.lost(error, cx);
        }
    }

    fn on_deadline(&mut self, cx: &mut Cx<'_>) {
        let released = self.datagram.poll(cx.now);
        self.release(released);
        self.steps.push_back(Step::Deadline);
    }

    fn reconnect(&mut self, cx: &mut Cx<'_>) {
        self.rearm = true;
        self.feed.ts.reconnect(cx.now);
    }

    fn farewell(&mut self, now: broadcast_core::stage::Instant) -> Vec<Action> {
        let bytes = self.live().zip(self.datagram.shutdown_datagram(now));
        bytes
            .map(|(conn, bytes)| Action::Send { conn, bytes })
            .into_iter()
            .collect()
    }

    fn next(&mut self, cx: &mut Cx<'_>) -> Option<Said> {
        loop {
            if let Some(said) = self.said.pop_front() {
                return Some(said);
            }
            if self.feed.event(&mut self.said) {
                continue;
            }
            match self.feed.ts.poll_action() {
                Some(TsAction::Open { .. }) => {
                    let lease = self.conns.lease();
                    self.connected = false;
                    self.said
                        .push_back(Said::Do(self.datagram.bind_action(lease.id())));
                    self.conn = Some(lease);
                    self.steps.push_front(Step::Link);
                    continue;
                }
                Some(TsAction::Abort) => {
                    let farewell = self.farewell(cx.now);
                    self.said.extend(farewell.into_iter().map(Said::Do));
                    if let Some(lease) = self.conn.take() {
                        self.said
                            .push_back(Said::Do(Action::Close { conn: lease.id() }));
                    }
                    continue;
                }
                Some(TsAction::Reconnect { after }) => {
                    self.said.extend(self.feed.wake_after(after, cx.now));
                    continue;
                }
                None => {}
            }
            if let Some(said) = self.feed.rest() {
                return Some(said);
            }
            let Some(step) = self.steps.pop_front() else {
                if !core::mem::take(&mut self.rearm) {
                    return None;
                }
                let link_due = self.datagram.next_deadline(cx.now);
                return self.feed.arm(link_due, cx.now);
            };
            self.take(step, cx);
        }
    }
}
