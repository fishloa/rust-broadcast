//! Actions the caller must perform IO for — [`Action`] out of
//! [`crate::client::HlsClient::poll`].

use alloc::string::ToString;
use core::time::Duration;

use broadcast_core::range::ByteRange;
use broadcast_hls::{MediaSequence, PartIndex};
use url::Url;

/// Identifies one fetchable resource: the initialisation segment, a Low-Latency
/// HLS partial segment ("part", RFC 8216bis §4.4.4.9), or a whole media
/// segment. Used to correlate an [`Action::FetchResource`] with the matching
/// [`crate::client::HlsClient::on_resource`] call.
///
/// `Part`/`Segment` are keyed by Media Sequence Number (RFC 8216 §4.3.3.2) +
/// (for parts) the 0-based Part Index within that segment — stable identity
/// independent of the URI, since a delta/blocking reload can re-describe the
/// same resource with the same URI more than once.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum ResourceId {
    /// The Media Initialisation Section (`EXT-X-MAP`, RFC 8216bis §4.4.4.5).
    Init,
    /// One partial segment (RFC 8216bis §4.4.4.9): `msn`'s Media Sequence
    /// Number, `part` its 0-based Part Index.
    Part {
        /// Media Sequence Number of the parent (possibly still-open) segment.
        msn: MediaSequence,
        /// 0-based Part Index within that segment.
        part: PartIndex,
    },
    /// One whole media segment (RFC 8216 §4.3.3, non-LL full-segment
    /// fallback — a segment whose parts were never individually fetched).
    Segment {
        /// Media Sequence Number.
        msn: MediaSequence,
    },
}

/// Identifies one decryption key resource, assigned by the client per distinct
/// absolute key URI (RFC 8216 §4.3.2.4). Correlates an [`Action::FetchKey`]
/// with the matching [`crate::client::HlsClient::on_key`] call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct KeyId(pub(crate) u32);

impl KeyId {
    /// The numeric value of this id, unique within one client.
    pub fn get(self) -> u32 {
        self.0
    }
}

/// A pending blocking Playlist Reload request (RFC 8216bis §6.2.5.2): the
/// client has consumed the playlist up to (and possibly including) a given
/// Partial Segment and wants the server to hold the response until something
/// newer exists.
/// Manual `Debug`: the sequence fields render as the numbers they are.
#[derive(Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct BlockingReload {
    /// `_HLS_msn` — Media Sequence Number of the next segment (open or not
    /// yet begun) the client wants.
    pub msn: MediaSequence,
    /// `_HLS_part` — 0-based Part Index within `msn`. `None` means a bare
    /// `_HLS_msn` request: RFC 8216bis §6.2.5.2 says this waits for `msn` to
    /// become a **closed** Media Segment, distinct from `_HLS_part=0` (which
    /// is satisfied by just the first part).
    pub part: Option<PartIndex>,
}

/// Manual `Debug`: the sequence fields render as the numbers they are, as a
/// bare `u64` field did before it was typed.
impl core::fmt::Debug for ResourceId {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            ResourceId::Init => f.write_str("Init"),
            ResourceId::Part { msn, part } => f
                .debug_struct("Part")
                .field("msn", &msn.value())
                .field("part", &part.value())
                .finish(),
            ResourceId::Segment { msn } => f
                .debug_struct("Segment")
                .field("msn", &msn.value())
                .finish(),
        }
    }
}

impl core::fmt::Debug for BlockingReload {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("BlockingReload")
            .field("msn", &self.msn.value())
            .field("part", &self.part.map(PartIndex::value))
            .finish()
    }
}

/// A Media Playlist fetch: the URL and how to shape the request.
#[derive(Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PlaylistRequest {
    /// The playlist URL.
    pub url: Url,
    /// `Some` to add `_HLS_msn`/`_HLS_part` query parameters requesting a
    /// Blocking Playlist Reload (RFC 8216bis §6.2.5.2); `None` for a plain
    /// (non-blocking) GET — used when the last-seen playlist did not
    /// advertise `CAN-BLOCK-RELOAD` support.
    pub blocking: Option<BlockingReload>,
    /// Add `_HLS_skip=YES` (RFC 8216bis §6.2.5.1) requesting a Playlist
    /// Delta Update — only set once the client has already seen a full
    /// playlist to reconstruct a delta response against, and the last
    /// playlist advertised `CAN-SKIP-UNTIL`.
    pub skip: bool,
}

impl core::fmt::Debug for PlaylistRequest {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("PlaylistRequest")
            .field("url", &self.url.as_str())
            .field("blocking", &self.blocking)
            .field("skip", &self.skip)
            .finish()
    }
}

impl PlaylistRequest {
    /// The fully query-augmented URL to fetch: `_HLS_msn`/`_HLS_part`
    /// (RFC 8216bis §6.2.5.2) appended per [`Self::blocking`], then
    /// `_HLS_skip=YES` (RFC 8216bis §6.2.5.1) if [`Self::skip`] is set.
    ///
    /// This is a convenience for building the real HTTP request; the typed
    /// `blocking`/`skip` fields remain the source of truth (e.g. for a
    /// caller using a query-parameter API rather than string concatenation).
    #[must_use]
    pub fn request_url(&self) -> Url {
        let mut url = self.url.clone();
        if let Some(b) = self.blocking {
            let mut pairs = url.query_pairs_mut();
            pairs.append_pair("_HLS_msn", &b.msn.to_string());
            if let Some(part) = b.part {
                pairs.append_pair("_HLS_part", &part.to_string());
            }
        }
        if self.skip {
            url.query_pairs_mut().append_pair("_HLS_skip", "YES");
        }
        url
    }
}

/// One unit of IO the caller must perform, in response to a
/// [`crate::client::HlsClient::poll`] call. The client core never touches a socket
/// or a clock itself — every `Action` names exactly what to fetch and, for a
/// playlist reload, how to shape the request.
#[derive(Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum Action {
    /// Fetch (or long-poll) the Media Playlist.
    FetchPlaylist(PlaylistRequest),
    /// Fetch one resource (init/part/segment).
    FetchResource {
        /// Correlates the eventual [`crate::client::HlsClient::on_resource`] call.
        id: ResourceId,
        /// The resource URL (already resolved against the playlist URL).
        url: Url,
        /// The byte sub-range to fetch (RFC 8216bis §4.4.4.2/§4.4.4.9's
        /// `EXT-X-BYTERANGE`/`BYTERANGE`); `None` fetches the entire resource.
        byte_range: Option<ByteRange>,
    },
    /// Fetch one AES-128 key file (RFC 8216 §5.1: 16 raw octets). Issued once
    /// per distinct key URI for the life of the client; the response goes to
    /// [`crate::client::HlsClient::on_key`], a failure to
    /// [`crate::client::HlsClient::on_key_failure`].
    FetchKey {
        /// Correlates the eventual [`crate::client::HlsClient::on_key`] call.
        id: KeyId,
        /// The key URL (already resolved against the playlist URL).
        url: Url,
    },
    /// A non-blocking-reload timing hint: wait about this long before issuing
    /// the next `FetchPlaylist`, derived from `#EXT-X-TARGETDURATION`
    /// (RFC 8216 §4.3.3.1's "SHOULD NOT ... more frequently than once every
    /// Target Duration" reload guidance, halved for headroom) when the origin
    /// does not support blocking reload.
    Wait(Duration),
}

impl Action {
    /// For [`Action::FetchPlaylist`], the fully query-augmented URL to fetch
    /// (see [`PlaylistRequest::request_url`]). `None` for
    /// [`Action::FetchResource`]/[`Action::FetchKey`]/[`Action::Wait`]
    /// (nothing to augment — use their `url`/byte-range fields directly).
    #[must_use]
    pub fn playlist_request_url(&self) -> Option<Url> {
        match self {
            Action::FetchPlaylist(request) => Some(request.request_url()),
            Action::FetchResource { .. } | Action::FetchKey { .. } | Action::Wait(_) => None,
        }
    }
}

impl core::fmt::Debug for Action {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Action::FetchPlaylist(r) => {
                let mut d = f.debug_struct("FetchPlaylist");
                d.field("url", &r.url.as_str())
                    .field("blocking", &r.blocking)
                    .field("skip", &r.skip);
                d.finish()
            }
            Action::FetchResource {
                id,
                url,
                byte_range,
            } => f
                .debug_struct("FetchResource")
                .field("id", id)
                .field("url", &url.as_str())
                .field("byte_range", byte_range)
                .finish(),
            Action::FetchKey { id, url } => f
                .debug_struct("FetchKey")
                .field("id", id)
                .field("url", &url.as_str())
                .finish(),
            Action::Wait(wait) => f.debug_tuple("Wait").field(wait).finish(),
        }
    }
}
