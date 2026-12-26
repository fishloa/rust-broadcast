//! What a push output shows while it runs: its state, units sent and
//! dropped, bytes, reconnects and last error, published as metrics and read by
//! the admin route status.
//!
//! The series are labelled by `route`, `kind` (a fixed token per output type)
//! and `output` (the output's position in the route's configuration), so their
//! number is bounded by the configuration and no label can hold a URL, host,
//! path or key. A removed or replaced output leaves its series at state `0`,
//! as every other multimux series does, because the metrics facade cannot
//! remove one.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};

use parking_lot::Mutex;

use crate::prometheus::{
    PUSH_OUTPUT_BYTES_SENT_TOTAL, PUSH_OUTPUT_RECONNECTS_TOTAL, PUSH_OUTPUT_STATE,
    PUSH_OUTPUT_UNITS_DROPPED_TOTAL, PUSH_OUTPUT_UNITS_SENT_TOTAL,
};

/// Where a push output is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum PushState {
    /// Not yet connected for the first time.
    Connecting,
    /// Connected and sending.
    Live,
    /// The last attempt failed to reach the target or lost it; the next waits.
    BackingOff,
    /// The target answered and refused: credentials, tracks or setup.
    Refused,
    /// The reconnect policy's attempts are used up.
    GivenUp,
}

impl PushState {
    pub(crate) const ALL: [PushState; 5] = [
        PushState::Connecting,
        PushState::Live,
        PushState::BackingOff,
        PushState::Refused,
        PushState::GivenUp,
    ];

    pub(crate) fn name(self) -> &'static str {
        match self {
            PushState::Connecting => "connecting",
            PushState::Live => "live",
            PushState::BackingOff => "backing_off",
            PushState::Refused => "refused",
            PushState::GivenUp => "given_up",
        }
    }

    fn from_u8(value: u8) -> PushState {
        Self::ALL
            .into_iter()
            .find(|state| *state as u8 == value)
            .unwrap_or(PushState::Connecting)
    }
}

type SeriesKey = (String, String, usize);

static OWNERS: Mutex<Option<HashMap<SeriesKey, u64>>> = Mutex::new(None);
static NEXT_OWNER: AtomicU64 = AtomicU64::new(1);

/// One push output's live status.
#[derive(Debug)]
pub(crate) struct PushOutputStatus {
    route: String,
    kind: String,
    index: usize,
    owner: u64,
    state: AtomicU8,
    units_sent: AtomicU64,
    units_dropped: AtomicU64,
    bytes_sent: AtomicU64,
    reconnects: AtomicU64,
    last_error: Mutex<Option<String>>,
}

/// What a push output keeps, as the admin API reports it.
#[derive(Debug, Clone, serde::Serialize)]
#[non_exhaustive]
pub struct PushOutputReport {
    /// The output's position in the route's `outputs`.
    pub output: usize,
    /// The output type's token (`srt_push`, `rtmp_push`, ...).
    pub kind: String,
    /// `connecting`, `live`, `backing_off`, `refused` or `given_up`.
    pub state: &'static str,
    /// Samples (segments for a DASH-IF push) delivered.
    pub units_sent: u64,
    /// Samples (segments for a DASH-IF push) dropped or given up.
    pub units_dropped: u64,
    /// Payload bytes delivered.
    pub bytes_sent: u64,
    /// Connections made again after the first.
    pub reconnects: u64,
    /// The last error, with the destination's secrets scrubbed; `null` when
    /// there has been none.
    pub last_error: Option<String>,
}

impl PushOutputStatus {
    pub(crate) fn new(route: &str, kind: &str, index: usize) -> std::sync::Arc<Self> {
        let owner = NEXT_OWNER.fetch_add(1, Ordering::Relaxed);
        OWNERS
            .lock()
            .get_or_insert_with(HashMap::new)
            .insert((route.to_owned(), kind.to_owned(), index), owner);
        let status = std::sync::Arc::new(Self {
            route: route.to_owned(),
            kind: kind.to_owned(),
            index,
            owner,
            state: AtomicU8::new(PushState::Connecting as u8),
            units_sent: AtomicU64::new(0),
            units_dropped: AtomicU64::new(0),
            bytes_sent: AtomicU64::new(0),
            reconnects: AtomicU64::new(0),
            last_error: Mutex::new(None),
        });
        status.publish_state(PushState::Connecting);
        status
    }

    pub(crate) fn state(&self) -> PushState {
        PushState::from_u8(self.state.load(Ordering::Relaxed))
    }

    pub(crate) fn set_state(&self, state: PushState) {
        if self.state.swap(state as u8, Ordering::Relaxed) != state as u8 {
            self.publish_state(state);
        }
    }

    /// An HTTP push got a success answer: live, and a reconnect when it was
    /// not live before the first time.
    pub(crate) fn live_again(&self) {
        let previous = self.state();
        self.set_state(PushState::Live);
        if matches!(previous, PushState::BackingOff | PushState::Refused) {
            self.add_reconnects(1);
        }
    }

    /// Remember `error` (already scrubbed of the destination's secrets).
    pub(crate) fn set_error(&self, error: String) {
        *self.last_error.lock() = Some(error);
    }

    pub(crate) fn add_units_sent(&self, n: u64) {
        self.add(&self.units_sent, PUSH_OUTPUT_UNITS_SENT_TOTAL, n);
    }

    pub(crate) fn add_units_dropped(&self, n: u64) {
        self.add(&self.units_dropped, PUSH_OUTPUT_UNITS_DROPPED_TOTAL, n);
    }

    pub(crate) fn add_bytes_sent(&self, n: u64) {
        self.add(&self.bytes_sent, PUSH_OUTPUT_BYTES_SENT_TOTAL, n);
    }

    pub(crate) fn add_reconnects(&self, n: u64) {
        self.add(&self.reconnects, PUSH_OUTPUT_RECONNECTS_TOTAL, n);
    }

    fn add(&self, total: &AtomicU64, name: &'static str, n: u64) {
        if n == 0 {
            return;
        }
        total.fetch_add(n, Ordering::Relaxed);
        metrics::counter!(
            name,
            "route" => self.route.clone(),
            "kind" => self.kind.clone(),
            "output" => self.index.to_string()
        )
        .increment(n);
    }

    fn publish_state(&self, current: PushState) {
        if !self.is_owner() {
            return;
        }
        for state in PushState::ALL {
            let value = if state == current { 1.0 } else { 0.0 };
            metrics::gauge!(
                PUSH_OUTPUT_STATE,
                "route" => self.route.clone(),
                "kind" => self.kind.clone(),
                "output" => self.index.to_string(),
                "state" => state.name()
            )
            .set(value);
        }
    }

    fn is_owner(&self) -> bool {
        OWNERS
            .lock()
            .as_ref()
            .and_then(|owners| owners.get(&(self.route.clone(), self.kind.clone(), self.index)))
            == Some(&self.owner)
    }

    /// The output is gone (its route removed or replaced): every state gauge
    /// reads `0`, unless a newer output has taken the series over.
    pub(crate) fn retire(&self) {
        if !self.is_owner() {
            return;
        }
        if let Some(owners) = OWNERS.lock().as_mut() {
            owners.remove(&(self.route.clone(), self.kind.clone(), self.index));
        }
        for state in PushState::ALL {
            metrics::gauge!(
                PUSH_OUTPUT_STATE,
                "route" => self.route.clone(),
                "kind" => self.kind.clone(),
                "output" => self.index.to_string(),
                "state" => state.name()
            )
            .set(0.0);
        }
    }

    pub(crate) fn report(&self) -> PushOutputReport {
        PushOutputReport {
            output: self.index,
            kind: self.kind.clone(),
            state: self.state().name(),
            units_sent: self.units_sent.load(Ordering::Relaxed),
            units_dropped: self.units_dropped.load(Ordering::Relaxed),
            bytes_sent: self.bytes_sent.load(Ordering::Relaxed),
            reconnects: self.reconnects.load(Ordering::Relaxed),
            last_error: self.last_error.lock().clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_state_round_trips_through_its_number() {
        for state in PushState::ALL {
            assert_eq!(PushState::from_u8(state as u8), state);
        }
    }

    #[test]
    fn live_again_counts_a_reconnect_only_after_a_failure() {
        let status = PushOutputStatus::new("unit-live-again", "srt_push", 0);
        status.live_again();
        assert_eq!(status.report().reconnects, 0);
        status.set_state(PushState::BackingOff);
        status.live_again();
        assert_eq!(status.report().reconnects, 1);
        status.retire();
    }
}
