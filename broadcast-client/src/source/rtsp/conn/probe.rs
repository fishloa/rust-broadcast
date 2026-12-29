//! The RTSP version probe of one connection, on the shared `Connection` contract: it asks the
//! server which RTSP version it speaks, and reports its outcome as [`Out`].

use alloc::boxed::Box;
use alloc::vec::Vec;

use broadcast_core::stage::Instant;
use broadcast_net::connection::{Action, Connection};
use rtsp_runtime::v2::{Probe, ProbeEvent, ProbeOutcome};

use super::Out;

pub(super) struct Probing(pub(super) Box<Probe>);

impl Probing {
    /// One event of the probe: its outcome, once there is one.
    pub(super) fn take_event(&mut self, event: ProbeEvent, out: &mut Vec<Out>) {
        let ProbeEvent::Outcome(outcome) = event else {
            return;
        };
        match *outcome {
            ProbeOutcome::V2 { client, .. } => out.push(Out::ProbeAnswered2(client)),
            ProbeOutcome::V1 {
                cause,
                next_cseq,
                leftover,
                ..
            } => out.push(Out::ProbeAnswered1 {
                reason: crate::rtsp_version::RtspVersionReason::from_v1(cause),
                next_cseq,
                leftover,
            }),
            ProbeOutcome::NoAnswer(reason) => out.push(Out::ProbeNoAnswer(reason)),
            _ => out.push(Out::Ended {
                notice: None,
                close: true,
            }),
        }
    }
}

impl Connection for Probing {
    type Event = ProbeEvent;
    type Bytes = rtsp_runtime::RequestBytes;

    fn on_data(&mut self, data: &[u8], now: Instant) {
        let _ = self.0.on_data(data, now);
    }

    fn on_closed(&mut self, now: Instant) {
        self.0.on_closed(now);
    }

    fn on_deadline(&mut self, now: Instant) {
        self.0.on_deadline(now);
    }

    fn poll(&mut self, now: Instant) -> Option<Action<Self::Bytes>> {
        self.0.poll(now)
    }

    fn next_event(&mut self) -> Option<ProbeEvent> {
        self.0.next_event()
    }

    fn next_deadline(&self) -> Option<Instant> {
        self.0.next_deadline()
    }

    fn queued(&self) -> usize {
        self.0.queued()
    }
}
