//! What the engine asks its host to fetch, and how a host reports a failed fetch.

use url::Url;

/// Identifies one outstanding fetch; echoed back in `on_*` calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RequestId(u64);

impl RequestId {
    /// The request numbered `value`.
    #[must_use]
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// The wrapped value.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// Identifies a selected stream by its position in the session's stream order,
/// stable for the session. Track `n + 1` carries stream `n`'s samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StreamId(usize);

impl StreamId {
    /// The stream at position `value`.
    #[must_use]
    pub const fn new(value: usize) -> Self {
        Self(value)
    }

    /// The wrapped value.
    #[must_use]
    pub const fn get(self) -> usize {
        self.0
    }
}

/// One GET the host must perform.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Action {
    /// GET the client manifest (MS-SSTR §2.2.2).
    FetchManifest {
        /// The id to echo back.
        id: RequestId,
        /// Absolute manifest URL.
        url: Url,
    },
    /// GET one fragment (MS-SSTR §2.2.4).
    FetchFragment {
        /// The id to echo back.
        id: RequestId,
        /// The stream the fragment belongs to.
        stream: StreamId,
        /// Fragment start time, in the stream's timescale.
        start: u64,
        /// Fragment duration, in the stream's timescale.
        duration: u64,
        /// Absolute fragment URL.
        url: Url,
    },
}

/// A fetch that produced no usable body. The wait before the retry is the caller's: it paces
/// each [`super::Output::Retry`], honouring any `Retry-After` the server sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FetchFailure {
    /// The HTTP status when the server answered with a non-success one; `None`
    /// for a transport error or a timeout.
    pub status: Option<http::StatusCode>,
}

impl FetchFailure {
    /// The HTTP statuses that say a resource is not (yet) there.
    pub(crate) fn is_not_found(self) -> bool {
        matches!(
            self.status,
            Some(http::StatusCode::NOT_FOUND | http::StatusCode::GONE)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(code: u16) -> FetchFailure {
        FetchFailure {
            status: Some(http::StatusCode::from_u16(code).expect("a real status")),
        }
    }

    #[test]
    fn only_404_and_410_are_not_found() {
        assert!(status(404).is_not_found());
        assert!(status(410).is_not_found());
        assert!(!status(500).is_not_found());
        assert!(!status(403).is_not_found());
        assert!(!FetchFailure::default().is_not_found());
    }
}
