//! What the caller must fetch ([`Action`]) and how it names a fetch
//! ([`ResourceId`]).

use broadcast_core::impl_spec_display;
use broadcast_core::range::ByteRange;
use url::Url;

use broadcast_dash::utc_timing::UtcScheme;

/// Client-assigned identity of one Representation in one Period. Stable for
/// the life of the client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RepId(pub(crate) u32);

impl RepId {
    /// The numeric value.
    #[must_use]
    pub fn get(self) -> u32 {
        self.0
    }
}

/// One fetchable resource; correlates an [`Action`] with the `on_*` call that
/// delivers it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum ResourceId {
    /// The Initialization Segment of a Representation. Representations whose
    /// resolved init URL and range are identical share one fetch, named by
    /// the first of them.
    Init {
        /// The Representation that asked first.
        rep: RepId,
    },
    /// The `sidx` of a `SegmentBase` Representation.
    Index {
        /// The Representation.
        rep: RepId,
    },
    /// One Media Segment.
    Segment {
        /// The Representation.
        rep: RepId,
        /// Which segment of the Representation is meant, never the same for
        /// two of them: the `$Number$` (the 1-based position for a `sidx`;
        /// for a Partial Segment the number counted per Partial, 5.3.9.7.1
        /// NOTE 3), or one more than the last segment requested when the MPD
        /// derives a number no higher than that. A live `SegmentTimeline`
        /// without `@startNumber` does so on every refresh. What `$Number$`
        /// or `$Time$` was requested is in the URL of the [`Action`].
        number: u64,
    },
}

impl ResourceId {
    /// The Representation the resource belongs to.
    #[must_use]
    pub fn rep(&self) -> RepId {
        match self {
            Self::Init { rep } | Self::Index { rep } | Self::Segment { rep, .. } => *rep,
        }
    }
}

/// Identity of one `UTCTiming` request; correlates an
/// [`Action::FetchUtcTiming`] with the `on_utc_*` call that answers it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UtcId(pub(crate) u32);

impl UtcId {
    /// The numeric value.
    #[must_use]
    pub fn get(self) -> u32 {
        self.0
    }
}

/// The HTTP method of a `UTCTiming` request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum UtcMethod {
    /// `GET`; the body (or, for `http-head` re-issued after a refused `HEAD`,
    /// only the `Date` header) is the time.
    Get,
    /// `HEAD`; the `Date` header is the time.
    Head,
}

impl UtcMethod {
    /// The method token.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Head => "HEAD",
        }
    }
}
impl_spec_display!(UtcMethod);

/// The validators of the MPD the client holds; send them as `If-None-Match`
/// and `If-Modified-Since` so an unchanged MPD answers `304` (IOP 4.4.4).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct MpdValidators {
    /// The last `ETag`.
    pub etag: Option<String>,
    /// The last `Last-Modified`.
    pub last_modified: Option<String>,
}

/// One unit of I/O the caller performs.
///
/// `Debug` names the request headers and never prints their values: an
/// Annex I header can carry the MPD request's own query, where access
/// tokens live.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Action {
    /// GET the MPD (conditional when `validators` are set). A `304` is
    /// reported with [`super::DashClient::on_mpd_unchanged`].
    FetchMpd {
        /// The MPD URL: the first `Location`, else the redirect target, else
        /// the original (23009-1 A.11).
        url: Url,
        /// Validators of the MPD held now.
        validators: MpdValidators,
        /// Annex I request headers of request type `mpd` (Table I.4).
        headers: Vec<(String, String)>,
    },
    /// Fetch an MPD imported by a Linked Period (5.3.2.6). Report with
    /// [`super::DashClient::on_imported_mpd`].
    FetchImportedMpd {
        /// Correlates the answer; one per Linked Period.
        id: u32,
        /// The resolved `ImportedMPD` URI, with the Annex I query of request
        /// type `mpdlink` (Table I.4).
        url: Url,
        /// Annex I request headers of request type `mpdlink`.
        headers: Vec<(String, String)>,
    },
    /// Fetch the time from a `UTCTiming` server (23009-1 5.8.5.7). Report with
    /// [`super::DashClient::on_utc_response`] or
    /// [`super::DashClient::on_utc_failure`]. Carry no credentials: the server
    /// is chosen by the MPD.
    FetchUtcTiming {
        /// Correlates the answer.
        id: UtcId,
        /// The scheme the MPD announced.
        scheme: UtcScheme,
        /// Absolute URL.
        url: Url,
        /// `GET` or `HEAD`.
        method: UtcMethod,
    },
    /// Fetch the MPD of an alternative Media Presentation (ISO/IEC
    /// 23009-1:2026 5.16), or refresh the one playing. Report with
    /// [`super::DashClient::on_alternative_mpd`] or
    /// [`super::DashClient::on_alternative_mpd_failure`].
    FetchAlternativeMpd {
        /// `Event@id` of the Alternative MPD event.
        id: u64,
        /// `@uri` resolved against the MPD URL, with the Annex I query of
        /// request type `altmpd` (Table I.4).
        url: Url,
        /// Annex I request headers of request type `altmpd`.
        headers: Vec<(String, String)>,
    },
    /// GET an Initialization Segment.
    FetchInit {
        /// Correlates [`super::DashClient::on_init`].
        id: ResourceId,
        /// Absolute URL.
        url: Url,
        /// Byte-range request, if any.
        byte_range: Option<ByteRange>,
        /// Annex I request headers.
        headers: Vec<(String, String)>,
    },
    /// GET a `sidx` (SegmentBase index).
    FetchIndex {
        /// Correlates [`super::DashClient::on_index`].
        id: ResourceId,
        /// Absolute URL.
        url: Url,
        /// Byte-range request, if any.
        byte_range: Option<ByteRange>,
        /// Annex I request headers.
        headers: Vec<(String, String)>,
    },
    /// GET a Media Segment.
    FetchSegment {
        /// Correlates [`super::DashClient::on_segment`].
        id: ResourceId,
        /// Absolute URL.
        url: Url,
        /// Byte-range request, if any.
        byte_range: Option<ByteRange>,
        /// Annex I request headers.
        headers: Vec<(String, String)>,
    },
}

/// The names of `headers`, for `Debug`.
fn header_names(headers: &[(String, String)]) -> Vec<&str> {
    headers.iter().map(|(name, _)| name.as_str()).collect()
}

impl core::fmt::Debug for Action {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::FetchMpd {
                url,
                validators,
                headers,
            } => f
                .debug_struct("FetchMpd")
                .field("url", url)
                .field("validators", validators)
                .field("header_names", &header_names(headers))
                .finish(),
            Self::FetchImportedMpd { id, url, headers } => f
                .debug_struct("FetchImportedMpd")
                .field("id", id)
                .field("url", url)
                .field("header_names", &header_names(headers))
                .finish(),
            Self::FetchAlternativeMpd { id, url, headers } => f
                .debug_struct("FetchAlternativeMpd")
                .field("id", id)
                .field("url", url)
                .field("header_names", &header_names(headers))
                .finish(),
            Self::FetchUtcTiming {
                id,
                scheme,
                url,
                method,
            } => f
                .debug_struct("FetchUtcTiming")
                .field("id", id)
                .field("scheme", scheme)
                .field("url", url)
                .field("method", method)
                .finish(),
            Self::FetchInit {
                id,
                url,
                byte_range,
                headers,
            }
            | Self::FetchIndex {
                id,
                url,
                byte_range,
                headers,
            }
            | Self::FetchSegment {
                id,
                url,
                byte_range,
                headers,
            } => {
                let name = match self {
                    Self::FetchInit { .. } => "FetchInit",
                    Self::FetchIndex { .. } => "FetchIndex",
                    _ => "FetchSegment",
                };
                f.debug_struct(name)
                    .field("id", id)
                    .field("url", url)
                    .field("byte_range", byte_range)
                    .field("header_names", &header_names(headers))
                    .finish()
            }
        }
    }
}

impl Action {
    /// The resource a fetch action names; `None` for [`Action::FetchMpd`].
    #[must_use]
    pub fn id(&self) -> Option<ResourceId> {
        match self {
            Self::FetchMpd { .. }
            | Self::FetchUtcTiming { .. }
            | Self::FetchImportedMpd { .. }
            | Self::FetchAlternativeMpd { .. } => None,
            Self::FetchInit { id, .. }
            | Self::FetchIndex { id, .. }
            | Self::FetchSegment { id, .. } => Some(*id),
        }
    }

    /// The URL to fetch.
    #[must_use]
    pub fn url(&self) -> &Url {
        match self {
            Self::FetchMpd { url, .. }
            | Self::FetchImportedMpd { url, .. }
            | Self::FetchAlternativeMpd { url, .. }
            | Self::FetchUtcTiming { url, .. }
            | Self::FetchInit { url, .. }
            | Self::FetchIndex { url, .. }
            | Self::FetchSegment { url, .. } => url,
        }
    }

    /// Annex I HTTP headers the host must send with this request.
    #[must_use]
    pub fn headers(&self) -> &[(String, String)] {
        match self {
            Self::FetchInit { headers, .. }
            | Self::FetchIndex { headers, .. }
            | Self::FetchSegment { headers, .. }
            | Self::FetchMpd { headers, .. }
            | Self::FetchImportedMpd { headers, .. }
            | Self::FetchAlternativeMpd { headers, .. } => headers,
            _ => &[],
        }
    }

    /// The byte range, if the request is ranged.
    #[must_use]
    pub fn byte_range(&self) -> Option<ByteRange> {
        match self {
            Self::FetchMpd { .. }
            | Self::FetchUtcTiming { .. }
            | Self::FetchImportedMpd { .. }
            | Self::FetchAlternativeMpd { .. } => None,
            Self::FetchInit { byte_range, .. }
            | Self::FetchIndex { byte_range, .. }
            | Self::FetchSegment { byte_range, .. } => *byte_range,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{RepId, UtcId};

    #[test]
    fn ids_carry_their_number() {
        assert_eq!(RepId(7).get(), 7);
        assert_eq!(UtcId(9).get(), 9);
        assert_ne!(RepId(7), RepId(8));
        assert_ne!(UtcId(9), UtcId(10));
    }
}
