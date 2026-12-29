//! The RTSP version probe of one connection, on the shared `Connection` contract: it asks the
//! server which RTSP version it speaks, and reports its outcome as [`Out`].

use alloc::vec::Vec;

use rtsp_runtime::v2::{ProbeEvent, ProbeOutcome};

use super::Out;

/// One event of the probe: its outcome, once there is one.
pub(super) fn take_event(event: ProbeEvent, out: &mut Vec<Out>) {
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
