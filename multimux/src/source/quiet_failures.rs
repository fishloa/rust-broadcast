//! The failures a segmented pull retries by itself: the session keeps going and the host's
//! attempt does not end, so nothing else says why a route serves no media. One warning names the
//! cause of each kind, and the next one of that kind waits until media has flowed again.

use std::collections::BTreeSet;

use broadcast_client::{ErrorKind, Event, Status};

#[derive(Default)]
pub(crate) struct QuietFailures {
    reported: BTreeSet<&'static str>,
}

impl QuietFailures {
    pub(crate) fn media(&mut self) {
        self.reported.clear();
    }

    pub(crate) fn note(&mut self, what: &'static str, event: &Event) {
        let Some(cause) = Cause::of(event) else {
            return;
        };
        if !self.reported.insert(cause.name) {
            return;
        }
        tracing::warn!(
            source = what,
            cause = cause.name,
            status = ?cause.status,
            encoding = cause.encoding,
            "a request of the pull failed; the session retries it",
        );
    }
}

/// The coding a server answered with when `event` says a request was refused for it.
pub(crate) fn refused_encoding(event: &Event) -> Option<&str> {
    match event {
        Event::Error {
            kind: ErrorKind::ContentEncoding { encoding },
            ..
        } => Some(encoding),
        _ => None,
    }
}

struct Cause<'a> {
    name: &'static str,
    status: Option<http::StatusCode>,
    encoding: &'a str,
}

impl<'a> Cause<'a> {
    fn of(event: &'a Event) -> Option<Self> {
        match event {
            Event::Error { kind, fatal: false } => Some(Self {
                name: kind.name(),
                status: kind.refusal_status(),
                encoding: match kind {
                    ErrorKind::ContentEncoding { encoding } => encoding,
                    _ => "",
                },
            }),
            Event::ServerRefused { status, .. } => Some(Self {
                name: "server_refused",
                status: Some(*status),
                encoding: "",
            }),
            Event::Status(Status::NotFound) => Some(Self {
                name: "not_found",
                status: Some(http::StatusCode::NOT_FOUND),
                encoding: "",
            }),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encoded(encoding: &str) -> Event {
        Event::Error {
            kind: ErrorKind::ContentEncoding {
                encoding: encoding.into(),
            },
            fatal: false,
        }
    }

    #[test]
    fn a_cause_is_reported_once_until_media_flows_again() {
        let mut quiet = QuietFailures::default();
        quiet.note("hls pull", &encoded("gzip"));
        quiet.note("hls pull", &encoded("gzip"));
        assert_eq!(quiet.reported.len(), 1);
        quiet.media();
        assert!(quiet.reported.is_empty());
        quiet.note("hls pull", &encoded("gzip"));
        assert_eq!(quiet.reported.len(), 1);
    }

    #[test]
    fn events_that_are_not_failures_are_not_reported() {
        let mut quiet = QuietFailures::default();
        quiet.note("hls pull", &Event::Discontinuity);
        quiet.note(
            "hls pull",
            &Event::Error {
                kind: ErrorKind::ContentEncoding {
                    encoding: "gzip".into(),
                },
                fatal: true,
            },
        );
        assert!(quiet.reported.is_empty());
    }

    #[test]
    fn refusals_and_not_found_are_causes() {
        let mut quiet = QuietFailures::default();
        quiet.note(
            "hls pull",
            &Event::ServerRefused {
                status: http::StatusCode::SERVICE_UNAVAILABLE,
                retry_after: None,
                reason: None,
            },
        );
        quiet.note("hls pull", &Event::Status(Status::NotFound));
        assert_eq!(quiet.reported.len(), 2);
    }
}
