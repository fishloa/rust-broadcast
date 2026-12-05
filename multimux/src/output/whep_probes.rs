//! The observable counters and per-route limits of one running WHEP route.
//!
//! The module is private in a normal build; `output::whep` re-exports the
//! types under the crate-private test surface, which is how a soak test reads them.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize};

use webrtc_runtime::whep::server::WhepSession as WhepSignalling;

use crate::config::SignallingLimits;
use crate::webrtc_session::ResourceTable;

/// ICE changes applied to session transports (test observable).
#[derive(Debug, Default)]
pub struct IceCounters {
    /// Trickled remote candidates handed to a transport.
    pub candidates: AtomicU64,
    /// ICE restarts applied to a transport.
    pub restarts: AtomicU64,
}

/// The live counters of one running WHEP route, handed in by a caller that
/// wants to observe them (tests); the production route passes fresh ones nobody
/// reads.
#[derive(Clone, Default)]
pub struct WhepProbes {
    /// Admitted-and-not-yet-ended sessions (the capacity counter).
    pub active_sessions: Arc<AtomicUsize>,
    /// Trickled remote candidates a session task has handed to its transport.
    pub ice: Arc<IceCounters>,
    pub(super) resources: Arc<std::sync::OnceLock<Arc<ResourceTable<WhepSignalling>>>>,
}

impl WhepProbes {
    /// Live session resources (`/whep/session/<id>`); 0 before the route runs.
    #[cfg(all(test, feature = "whip", feature = "whep"))]
    pub(crate) fn live_resources(&self) -> usize {
        self.resources.get().map_or(0, |r| r.len())
    }
}

/// The per-route resource limits of a running WHEP route.
#[derive(Debug, Clone, Copy)]
pub struct WhepLimits {
    /// Concurrent viewer sessions admitted.
    pub max_sessions: usize,
    /// UDP media sockets bound per advertised IP (see `WhepRoute::with_media_sockets_per_ip`).
    pub media_sockets_per_ip: usize,
    /// The signalling listener's request bounds.
    pub signalling: SignallingLimits,
}
