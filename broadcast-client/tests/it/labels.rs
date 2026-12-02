use broadcast_client::{
    AttemptFailure, ErrorKind, Event, PauseReason, RequestPhase, ResumeMode, StarveKind, Status,
    StreamKind,
};
use broadcast_core::ids::TrackId;

#[test]
fn stream_kind_labels_are_the_literal_strings() {
    for (kind, label) in [(StreamKind::Video, "video"), (StreamKind::Audio, "audio")] {
        assert_eq!(kind.name(), label);
        assert_eq!(kind.to_string(), label);
    }
}

#[test]
fn resume_mode_labels_are_the_literal_strings() {
    for (mode, label) in [(ResumeMode::Range, "range"), (ResumeMode::Full, "full")] {
        assert_eq!(mode.name(), label);
        assert_eq!(mode.to_string(), label);
    }
}

#[test]
fn pause_reason_labels_are_the_literal_strings() {
    for (reason, label) in [
        (PauseReason::NoData, "no data"),
        (PauseReason::DataArriving, "data arriving"),
        (PauseReason::Discontinuity, "discontinuity"),
        (PauseReason::Reprime, "reprime"),
    ] {
        assert_eq!(reason.name(), label);
        assert_eq!(reason.to_string(), label);
    }
}

#[test]
fn starve_kind_labels_are_the_literal_strings() {
    for (kind, label) in [(StarveKind::Data, "data"), (StarveKind::NoData, "no-data")] {
        assert_eq!(kind.name(), label);
        assert_eq!(kind.to_string(), label);
    }
}

#[test]
fn status_labels_are_the_literal_strings() {
    for (status, label) in [
        (Status::Establishing, "establishing"),
        (Status::Live, "live"),
        (
            Status::Stalled {
                stalled: core::time::Duration::from_secs(1),
            },
            "stalled",
        ),
        (Status::Reconnecting { attempt: 2 }, "reconnecting"),
        (Status::NotFound, "not-found"),
        (Status::WaitingForCredentials, "waiting-for-credentials"),
        (Status::AwaitingTracks, "awaiting-tracks"),
        (Status::Ended, "ended"),
        (
            Status::RequestStalled {
                resume: ResumeMode::Range,
            },
            "request-stalled",
        ),
    ] {
        assert_eq!(status.name(), label);
        assert_eq!(status.to_string(), label);
    }
}

#[test]
fn ends_connection_is_true_only_for_link_ending_kinds() {
    for kind in [
        ErrorKind::SrtRejected {
            reason: "bad-secret",
        },
        ErrorKind::SrtHandshakeTimeout,
        ErrorKind::SrtPeerIdle,
        ErrorKind::RequestRefused {
            method: broadcast_client::RequestPhase::Describe,
            status: "Service Unavailable".into(),
        },
    ] {
        assert!(kind.ends_connection(), "{kind:?}");
    }
    for kind in [
        ErrorKind::MpdParse { reason: "xml" },
        ErrorKind::SegmentFetchFailed { status: None },
        ErrorKind::BufferInputsDropped,
        ErrorKind::UnknownRenderedTrack {
            track_id: TrackId::new(9),
        },
    ] {
        assert!(!kind.ends_connection(), "{kind:?}");
    }
}

#[test]
fn attempt_failure_classifies_by_who_owns_the_retries() {
    let not_found = Event::Status(Status::NotFound);
    assert_eq!(
        not_found.attempt_failure(false),
        Some(AttemptFailure::NotFound)
    );
    assert_eq!(not_found.attempt_failure(true), None);

    let forbidden = Event::Forbidden {
        status: http::StatusCode::FORBIDDEN,
    };
    assert_eq!(
        forbidden.attempt_failure(true),
        Some(AttemptFailure::Forbidden {
            status: http::StatusCode::FORBIDDEN
        })
    );
    assert_eq!(
        forbidden.attempt_failure(false),
        Some(AttemptFailure::Refused {
            status: http::StatusCode::FORBIDDEN
        })
    );

    let refused = Event::Error {
        kind: ErrorKind::RequestRefused {
            method: RequestPhase::Setup,
            status: "Service Unavailable".into(),
        },
        fatal: false,
    };
    assert_eq!(
        refused.attempt_failure(false),
        Some(AttemptFailure::RequestRefused {
            phase: RequestPhase::Setup,
            status: "Service Unavailable"
        })
    );

    let permanent = Event::Error {
        kind: ErrorKind::DecryptFailed,
        fatal: false,
    };
    assert!(matches!(
        permanent.attempt_failure(true),
        Some(AttemptFailure::Permanent { .. })
    ));
    assert_eq!(permanent.attempt_failure(false), None);
    assert!(matches!(
        Event::Error {
            kind: ErrorKind::BadKey,
            fatal: true
        }
        .attempt_failure(false),
        Some(AttemptFailure::Fatal { .. })
    ));
}
