//! The log of connections a listener closed without serving them: the first of
//! each reason at once, then one line for each reason and interval with the
//! number since, and what is left when the listener ends. A peer can cause
//! thousands of refusals a second, so a line for each would let it fill the log.

use std::collections::BTreeMap;
use std::net::IpAddr;

use crate::repeat_log::RepeatCounts;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Refusal {
    ConnectionCap,
    PeerCap,
    SniffFailed,
}

impl Refusal {
    fn reason(self) -> &'static str {
        match self {
            Self::ConnectionCap => "connection cap reached",
            Self::PeerCap => "per-IP connection cap reached",
            Self::SniffFailed => "protocol sniff failed",
        }
    }
}

#[derive(Default)]
pub(crate) struct RefusalLog {
    counts: RepeatCounts<Refusal>,
    last_peer: BTreeMap<Refusal, IpAddr>,
}

impl RefusalLog {
    pub(crate) fn note(&mut self, refusal: Refusal, peer: IpAddr) {
        self.last_peer.insert(refusal, peer);
        if self.counts.is_first(refusal) {
            tracing::warn!(%peer, reason = refusal.reason(), "origin: closing an accepted connection");
        }
    }

    pub(crate) fn summarise(&mut self) {
        for (refusal, count) in self.counts.take() {
            tracing::warn!(
                last_peer = ?self.last_peer.get(&refusal),
                reason = refusal.reason(),
                count,
                "origin: closed more accepted connections"
            );
        }
    }
}

impl Drop for RefusalLog {
    fn drop(&mut self) {
        self.summarise();
    }
}
