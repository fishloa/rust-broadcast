//! How long a session lasts without its client (RFC 7826 §10.5).
//!
//! A sign of life is a request that names the session, from the time it arrives, and RTCP. Media that
//! goes out inside the connection stands in for one, when all of the session goes that way: TCP fails
//! when nobody takes it. It does so once for each lifetime in which some went out, so a session without
//! media has no excuse. The time does not count while the server is the one that keeps the client
//! waiting. It starts anew afterwards.

use broadcast_core::stage::Instant;

use super::Server;
use super::event::SessionHandle;
use crate::v2::SessionEnd;

impl Server {
    /// The client of a session has shown that it is there.
    pub(super) fn hear(&mut self, session: SessionHandle, now: Instant) {
        if let Some(entry) = self.sessions.get_mut(&session) {
            entry.heard_at = entry.heard_at.max(now);
        }
        self.count_time(session, now);
    }

    /// Lets the media that went out so far count, before something changes about where it goes.
    pub(super) fn credit_media(&mut self, session: SessionHandle, now: Instant) {
        let entry = self.sessions.get_mut(&session);
        if entry.is_some_and(super::session::Session::take_media) {
            self.hear(session, now);
        }
    }

    /// Brings the timer of a session up to date with what has changed about it.
    pub(super) fn count_time(&mut self, session: SessionHandle, now: Instant) {
        let lifetime = self.config.session_lifetime();
        let Some(entry) = self.sessions.get_mut(&session) else {
            return;
        };
        let does_count = entry.busy.is_none();
        if does_count && entry.due.is_none() {
            entry.heard_at = entry.heard_at.max(now);
        }
        let due = does_count.then(|| entry.heard_at.checked_add(lifetime));
        let due = due.flatten();
        if let Some(old) = core::mem::replace(&mut entry.due, due) {
            self.expiries.remove(&(old, session));
        }
        self.expiries.extend(due.map(|due| (due, session)));
    }

    /// Ends a session whose time is up, unless something says that its client may still be there.
    pub(super) fn on_session_due(&mut self, session: SessionHandle, now: Instant) {
        let Some(entry) = self.sessions.get_mut(&session) else {
            self.expiries.retain(|(_, key)| *key != session);
            return;
        };
        if entry.take_media() {
            return self.hear(session, now);
        }
        let connection = entry
            .connection
            .and_then(|id| self.connections.get_mut(&id));
        if let Some(connection) = connection.filter(|connection| !connection.is_drained) {
            connection.parked.insert(session);
            if let Some(due) = entry.due.take() {
                self.expiries.remove(&(due, session));
            }
            return;
        }
        self.end_session(session, SessionEnd::TimedOut, now);
    }
}
