//! Error type returned by [`crate::client::HlsClient`].

use alloc::string::String;
use thiserror::Error;

/// Crate-wide result alias.
pub type Result<T> = core::result::Result<T, Error>;

/// Error variants [`crate::client::HlsClient`] can return.
#[derive(Debug, Error, Clone, PartialEq)]
#[non_exhaustive]
pub enum Error {
    /// The caller's damage policy refused a report: the client stops and
    /// returns the same report inside this error.
    #[error(transparent)]
    Damage(#[from] broadcast_core::damage::DamageError),

    /// The playlist bytes fed to [`crate::client::HlsClient::on_playlist`]
    /// are not valid UTF-8 (RFC 8216 §4.1 playlists are UTF-8 text).
    #[error("playlist is not valid UTF-8: {0}")]
    PlaylistNotUtf8(#[from] core::str::Utf8Error),

    /// `broadcast_hls::MediaPlaylist::parse` rejected the playlist text (a
    /// known tag with a missing/unparsable required attribute).
    #[error("playlist parse: {0}")]
    PlaylistParse(#[from] broadcast_hls::Error),

    /// The playlist exceeded a [`broadcast_hls::limits::Limits`] bound. The
    /// same response will exceed it however often it is fetched, so this is a
    /// permanent failure: a caller must not retry it (audit 20 finding 41,
    /// #2852).
    #[error("playlist {what} is {len}, over the limit of {max}")]
    #[non_exhaustive]
    PlaylistTooLarge {
        /// What exceeded the bound (e.g. `"playlist bytes"`).
        what: &'static str,
        /// The observed size.
        len: usize,
        /// The bound it exceeded.
        max: usize,
    },

    /// [`crate::client::HlsClient::on_resource`] was fed bytes for a
    /// [`crate::client::ResourceId`] the client never requested (a
    /// caller/driver bug, or a stale/duplicate delivery after the client
    /// already moved past it).
    #[error("resource delivered for an id the client did not request: {id:?}")]
    #[non_exhaustive]
    UnrequestedResource {
        /// The unexpected id.
        id: super::action::ResourceId,
    },

    /// Defensive-only: a Part/Segment reached the demux step with no init
    /// segment cached. In normal operation this cannot happen —
    /// [`crate::client::HlsClient::on_resource`] buffers any Part/Segment
    /// that arrives before the init segment and replays it once the init is
    /// delivered, so callers may complete fetches in any order.
    #[error("resource {id:?} delivered before the init segment was available")]
    #[non_exhaustive]
    InitNotYetAvailable {
        /// The id that could not be demuxed yet.
        id: super::action::ResourceId,
    },

    /// The streaming MP4 stage failed on a fetched Part/Segment resource (or
    /// on the init it was fed).
    #[error("demux of resource {id:?} failed: {source}")]
    #[non_exhaustive]
    Demux {
        /// The id whose bytes failed to demux.
        id: super::action::ResourceId,
        /// The underlying transmux error.
        #[source]
        source: transmux::Error,
    },

    /// A segment of an fMP4 playlist is a progressive movie (`moov`, no
    /// `moof`): HLS fMP4 segments carry movie fragments (RFC 8216 §3.3), so no
    /// sample can be taken from it.
    #[error("resource {id:?} is a non-fragmented MP4: HLS fMP4 segments carry movie fragments")]
    #[non_exhaustive]
    NotFragmented {
        /// The id whose bytes are a progressive MP4.
        id: super::action::ResourceId,
    },

    /// A fetched Part/Segment answered with bytes that are not media for its
    /// container: for MPEG-TS (ISO/IEC 13818-1 §2.4.3.2) no sync-byte lattice, for ISO BMFF (ISO/IEC 14496-12:2026 §8.8.4) no complete
    /// `moof` followed by its `mdat`. The resource is marked unrequested, so a
    /// retry ([`crate::client::HlsClient::retry_resource`] or the next
    /// playlist) fetches it again. Structurally valid media that yields no
    /// samples is not this error.
    #[error("resource {id:?} is not media for its container")]
    #[non_exhaustive]
    NotMedia {
        /// The id whose bytes are not media.
        id: super::action::ResourceId,
    },

    /// A resource body exceeded
    /// [`HlsClientConfig::limits`](crate::client::HlsClientConfig::limits)'s
    /// `max_segment_bytes`. The body is refused before it is buffered or
    /// demuxed, and is not requested again (audit 20 finding 41, issue #2852).
    #[error("resource {id:?} is {len} bytes, over the limit of {max}")]
    #[non_exhaustive]
    ResourceTooLarge {
        /// The resource whose body was too large.
        id: super::action::ResourceId,
        /// The body size received.
        len: usize,
        /// The configured maximum.
        max: usize,
    },

    /// A fetched Media Initialization Section holds no `moov` box (it is not an
    /// ISO BMFF init at all, or it is truncated). The init is marked failed, so
    /// [`crate::client::HlsClient::retry_init`] fetches it again.
    #[error("media initialization section holds no complete moov box")]
    InitUndecodable,

    /// An `EXT-X-BYTERANGE` (or `EXT-X-PRELOAD-HINT` byte range,
    /// RFC 8216bis §4.4.4.9/§4.4.5.3) `offset + length` overflowed `u64`.
    /// Both values come straight from the remote origin's playlist text —
    /// `broadcast_hls::MediaPlaylist::parse` places no upper bound on
    /// either (confirmed: it is a bare `str::parse::<u64>()`) — so a
    /// malicious or corrupt origin can advertise e.g.
    /// `BYTERANGE:18446744073709551615@0`, or a chain of omitted-offset
    /// ranges whose per-URL running cursor
    /// ([`crate::client::HlsClient`]'s `byte_range_cursor`) accumulates past
    /// `u64::MAX`. Rejected outright rather than saturating: a saturated
    /// range would silently become a *different, wrong* byte range, and the
    /// client would demux whatever bytes the origin happened to return for
    /// it — a worse outcome than simply failing this one fetch.
    #[error("byte range for {url:?} overflows u64: offset {offset} + length {length}")]
    #[non_exhaustive]
    ByteRangeOverflow {
        /// The resolved resource URL the range applies to.
        url: String,
        /// The range's starting offset (explicit, or the carried-forward
        /// cursor for this URL).
        offset: u64,
        /// The range's length, as advertised by the playlist.
        length: u64,
    },

    /// [`crate::client::HlsClient::on_resource`] was fed a second delivery
    /// of a [`crate::client::ResourceId`] it has already accepted (for
    /// example a driver retry racing a slow success). Rejected so a part's
    /// samples are never emitted twice and the outstanding-fetch count never
    /// drifts (the `Output` exactly-once contract).
    #[error("resource {id:?} was already delivered")]
    #[non_exhaustive]
    DuplicateResource {
        /// The id delivered twice.
        id: super::action::ResourceId,
    },

    /// `#EXT-X-MEDIA-SEQUENCE` plus the playlist's segment count overflows
    /// `u64` (RFC 8216 §4.3.3.2 puts no upper bound on the tag's value, so a
    /// hostile or corrupt origin can advertise one). Rejected outright
    /// rather than wrapping the derived Media Sequence Numbers.
    #[error("media sequence {msn} + {segments} segments overflows u64")]
    #[non_exhaustive]
    MediaSequenceOverflow {
        /// The playlist's `EXT-X-MEDIA-SEQUENCE`.
        msn: broadcast_hls::MediaSequence,
        /// The number of closed segments the playlist lists.
        segments: usize,
    },

    /// The playlist declares `#EXT-X-DEFINE` variables (RFC 8216bis §4.4.2.3).
    /// This client does not expand `{$name}` substitution, so a URI naming a
    /// variable would be fetched literally; the playlist is refused instead
    /// (audit 20 finding 19, issue #2830).
    #[error("EXT-X-DEFINE variable substitution is not supported")]
    UnsupportedDefine,

    /// A playlist reference (a segment, Part, init, key or variant URI) could
    /// not be resolved against the playlist URL: it carried an ASCII control
    /// character, or the two did not form a URL (issue #2458). The reference is
    /// never sanitised and never requested; playback carries on with the rest
    /// of the playlist.
    #[error("unresolvable playlist reference {uri:?}: {source}")]
    #[non_exhaustive]
    UnresolvableReference {
        /// The reference exactly as the playlist wrote it.
        uri: String,
        /// Why it could not be resolved.
        #[source]
        source: broadcast_net::url_ref::Error,
    },

    /// More playlist references were refused than the client reports one by
    /// one: the queue keeps the first `MAX_PENDING_ERRORS` reports and
    /// coalesces the rest into this count, so a playlist naming an unbounded
    /// number of bad references cannot grow the queue without bound (audit 20
    /// finding 33, issue #2844).
    #[error("{count} further unresolvable playlist references")]
    #[non_exhaustive]
    UnresolvableReferences {
        /// How many further references were refused.
        count: usize,
    },

    /// Every Media Initialization Section slot is in flight or bound to a
    /// segment not yet delivered, so a further `EXT-X-MAP` cannot be held: the
    /// segments that need it wait until delivered ones free a slot.
    #[error("all {max} initialization section slots are in use")]
    #[non_exhaustive]
    InitSlotsFull {
        /// The caller's [`crate::client::ClientBounds::max_init_slots`].
        max: usize,
    },

    /// More errors than the queue holds were raised: the queue keeps the first
    /// ones and coalesces the rest, of whatever kind, into this count.
    #[error("{count} further errors")]
    #[non_exhaustive]
    FurtherErrors {
        /// How many further errors were dropped.
        count: usize,
    },

    /// [`crate::client::HlsClient::select_variant`] named a variant index that
    /// does not exist, or was called before any master playlist had been seen.
    #[error("no such variant: {index}")]
    #[non_exhaustive]
    NoSuchVariant {
        /// The requested index.
        index: usize,
    },

    /// [`crate::client::HlsClient::on_key`] was fed bytes that are not exactly
    /// one AES-128 key (RFC 8216 §5.1: a key file is 16 octets).
    #[error("key {id:?} is {len} bytes, an AES-128 key is exactly 16")]
    #[non_exhaustive]
    BadKeyLength {
        /// The key whose response was the wrong size.
        id: super::action::KeyId,
        /// The number of bytes received.
        len: usize,
    },

    /// [`crate::client::HlsClient::on_key`] was fed a [`super::action::KeyId`]
    /// the client never assigned, or one whose key it already holds.
    #[error("key delivered for an id the client did not request: {id:?}")]
    #[non_exhaustive]
    UnrequestedKey {
        /// The unexpected id.
        id: super::action::KeyId,
    },

    /// A segment could not be AES-128 decrypted (ciphertext not a positive
    /// multiple of 16 bytes, or invalid PKCS7 padding — e.g. the wrong key).
    #[error("segment {id:?} could not be decrypted with key {key_id:?}")]
    #[non_exhaustive]
    DecryptFailed {
        /// The segment that failed to decrypt.
        id: super::action::ResourceId,
        /// The key it was decrypted with.
        key_id: super::action::KeyId,
    },

    /// The playlist uses an encryption this client does not decrypt. The
    /// segment is never passed through as plaintext.
    #[error("unsupported encryption ({method}): {what}")]
    #[non_exhaustive]
    UnsupportedEncryption {
        /// The `METHOD` of the key that applies.
        method: broadcast_hls::EncryptionMethod,
        /// What is unsupported.
        what: &'static str,
    },

    /// Encrypted segments waiting for their key exceeded the buffering cap;
    /// the oldest was dropped and will be requested again by a later reload.
    #[error("encrypted segments waiting for a key exceed the buffer cap; dropped {dropped:?}")]
    #[non_exhaustive]
    PendingKeyedOverflow {
        /// The ciphertext that was dropped.
        dropped: super::action::ResourceId,
    },

    /// Part/Segment bodies waiting for their init segment exceeded the
    /// buffering cap; the oldest was dropped and will be requested again by a
    /// later reload (audit 20 finding 3, issue #2814).
    #[error("segments waiting for an init segment exceed the buffer cap; dropped {dropped:?}")]
    #[non_exhaustive]
    PendingDemuxOverflow {
        /// The body that was dropped.
        dropped: super::action::ResourceId,
    },

    /// A delta playlist (`EXT-X-SKIP`) could not be merged into a full view,
    /// so none of its segments was processed; a full playlist has been
    /// requested instead.
    #[error(
        "delta playlist at media sequence {msn} skipping {skipped_segments} segments cannot be merged"
    )]
    #[non_exhaustive]
    DeltaNotMergeable {
        /// The delta's `EXT-X-MEDIA-SEQUENCE`.
        msn: broadcast_hls::MediaSequence,
        /// Its `EXT-X-SKIP` `SKIPPED-SEGMENTS`.
        skipped_segments: u64,
    },
}
