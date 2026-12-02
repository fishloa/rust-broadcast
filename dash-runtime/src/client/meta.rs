//! What the caller reports about a response beyond its body: the instants it
//! measured on its own monotonic clock and the headers the client reads.

use broadcast_core::stage::Instant;

/// An MPD response as the caller observed it.
///
/// `sent` and `received` are the caller's monotonic instants when the
/// request left and when the first response byte arrived; the client
/// places the server's `FetchTime` at their midpoint (23009-1 A.2). Every
/// header is optional: a client with none of them still plays, it just
/// refreshes unconditionally and has no `Date` clock fallback.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ResponseMeta<'a> {
    /// Monotonic instant the request was sent.
    pub sent: Instant,
    /// Monotonic instant the first response byte arrived.
    pub received: Instant,
    /// The `Date` header.
    pub date: Option<jiff::Timestamp>,
    /// The `ETag` header's value, quotes included.
    pub etag: Option<String>,
    /// The `Last-Modified` header's value as sent.
    pub last_modified: Option<String>,
    /// The URL the response came from after redirects, when it differs from
    /// the URL requested.
    pub final_url: Option<&'a str>,
}

impl<'a> ResponseMeta<'a> {
    /// A response exchanged between `sent` and `received`, no headers.
    #[must_use]
    pub fn new(sent: Instant, received: Instant) -> Self {
        Self {
            sent,
            received,
            date: None,
            etag: None,
            last_modified: None,
            final_url: None,
        }
    }

    /// A response with no round trip of its own: sent and received at `now`.
    #[must_use]
    pub fn at(now: Instant) -> Self {
        Self::new(now, now)
    }

    /// Set the `Date` header.
    #[must_use]
    pub fn with_date(mut self, date: jiff::Timestamp) -> Self {
        self.date = Some(date);
        self
    }

    /// Set the `ETag` header.
    #[must_use]
    pub fn with_etag(mut self, etag: impl Into<String>) -> Self {
        self.etag = Some(etag.into());
        self
    }

    /// Set the `Last-Modified` header.
    #[must_use]
    pub fn with_last_modified(mut self, last_modified: impl Into<String>) -> Self {
        self.last_modified = Some(last_modified.into());
        self
    }

    /// Set the post-redirect URL.
    #[must_use]
    pub fn with_final_url(mut self, final_url: &'a str) -> Self {
        self.final_url = Some(final_url);
        self
    }
}

/// A `UTCTiming` response as the caller observed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct UtcResponse<'a> {
    /// Monotonic instant the request was sent.
    pub sent: Instant,
    /// Monotonic instant the first response byte arrived.
    pub received: Instant,
    /// The `Date` header (the time of an `http-head` exchange).
    pub date: Option<jiff::Timestamp>,
    /// The body, empty for a `HEAD`.
    pub body: &'a [u8],
}

impl<'a> UtcResponse<'a> {
    /// A response with a body and no `Date`.
    #[must_use]
    pub fn new(sent: Instant, received: Instant, body: &'a [u8]) -> Self {
        Self {
            sent,
            received,
            date: None,
            body,
        }
    }

    /// Set the `Date` header.
    #[must_use]
    pub fn with_date(mut self, date: jiff::Timestamp) -> Self {
        self.date = Some(date);
        self
    }
}
