//! The version policy of the RTSP source and what of it outlives one connection: the caller's
//! policy, the reason to go on in 1.0 on the next connection, and whether a 2.0 server asked the
//! pull to move. The choice itself, the engine switch and what a server answered live in
//! `rtsp_runtime::auto`; the source keeps what the host's policy needs on top of it.

use core::time::Duration;

use broadcast_core::stage::Instant;

use super::RtspSource;
use crate::events::{ErrorKind, Event};
use crate::rtsp_version::{RtspNotice, RtspVersionPolicy, RtspVersionReason};

pub(super) struct Version {
    policy: RtspVersionPolicy,
    pub(super) switch: Option<RtspVersionReason>,
    pub(super) redirected: bool,
}

impl Version {
    /// The probe waits no longer than `start_timeout`, after which the pull gives the connection up.
    pub(super) fn new(mut policy: RtspVersionPolicy, start_timeout: Duration) -> Self {
        if let RtspVersionPolicy::Rtsp2Preferred(settings)
        | RtspVersionPolicy::Rtsp2Only(settings) = &mut policy
        {
            settings.probe_timeout = settings.probe_timeout.min(start_timeout);
        }
        Self {
            policy,
            switch: None,
            redirected: false,
        }
    }

    pub(super) const fn policy(&self) -> RtspVersionPolicy {
        self.policy
    }

    pub(super) const fn is_switching(&self) -> bool {
        self.switch.is_some()
    }

    pub(super) fn take_again(&mut self) -> Option<RtspVersionReason> {
        self.switch.take()
    }
}

impl RtspSource {
    pub(super) fn fatal(&mut self, kind: ErrorKind) {
        self.out
            .events
            .push_back(Event::Error { kind, fatal: true });
        let now = self
            .live
            .as_ref()
            .map_or(Instant::ZERO, |live| live.last_byte_at);
        self.drop_connection(false, now);
        self.standby = super::Standby::Closed;
    }

    pub(super) fn redirect_ends_pull(&mut self) -> bool {
        let redirected = self.version.redirected;
        if redirected {
            self.fatal(ErrorKind::RtspRedirected);
        }
        redirected
    }

    pub(super) fn on_notice(&mut self, notice: RtspNotice, now: Instant) {
        let ends_the_stream = matches!(notice, RtspNotice::EndOfStream);
        if matches!(notice, RtspNotice::Redirect { .. }) {
            self.version.redirected = true;
        }
        self.out.events.push_back(Event::RtspNotice(notice));
        let playing = self
            .live
            .as_ref()
            .is_some_and(|live| live.phase == super::Phase::Playing);
        if ends_the_stream && playing {
            self.flush_depacketiser(now);
            let ended = self.end_of();
            self.drop_connection(true, now);
            self.after_connection_end(ended, now);
        }
    }
}
