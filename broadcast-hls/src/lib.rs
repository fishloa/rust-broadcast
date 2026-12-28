//! HLS (M3U8) playlist syntax, per RFC 8216 and its second edition
//! `draft-pantos-hls-rfc8216bis` (-22) with Low-Latency HLS: typed Media and
//! Multivariant Playlists that parse from text and render back, covering all
//! 32 tags of the draft's §4.4 (30 as typed fields, 2 kept verbatim), partial
//! segments, blocking reload, delta updates, preload hints and rendition
//! reports, I-frame trick play, discontinuities, typed `EXT-X-DATERANGE`
//! (SCTE-35 cues and HLS Interstitials), and the `EXT-X-KEY` line for CENC and
//! CBCS protected CMAF. `EXT-X-VERSION` is computed from the content, never
//! trusted from the caller.
//!
//! The crate is playlist syntax only, kept below the container hub so a
//! consumer that needs only playlists (`hls-runtime`'s client and origin,
//! `media-doctor`, `ssai-runtime`, `timed-metadata`, a fuzz target) does not
//! take `transmux`, whose HLS segmenters render through it. It depends only
//! on `broadcast-core`, `broadcast-common`, `thiserror` and `jiff`, is
//! `no_std` + `alloc` without the `std` feature, and does no I/O. Parsing is
//! bounded by the caller's [`limits::Limits`]; rendering is fallible, refusing
//! a value that would inject a tag line. A second parse of the rendered text
//! equals the first parse; tag order and whitespace are canonicalised.
//!
//! # Choosing limits
//!
//! No limit struct here has a `Default`. Each one offers
//! `for_profile(broadcast_core::Profile)`, a complete preset whose every
//! number is a documented constant, and a typed `with_*` setter per field:
//!
//! | Profile | Sized for |
//! |---|---|
//! | `Embedded` | one program, a few hundred MB of memory, 32-bit or wasm32, few elementary streams (values checked against the 256 MiB budget where exercised, #4834) |
//! | `Device` | single-service playback on a phone, tablet, TV or desktop, about 30 s of read-ahead |
//! | `Server` | a live origin or HLS server carrying several programs |
//! | `Headend` | a whole multiplex with full SI/EPG, up to 2048 PIDs |
//!
//! The preset: [`limits::Limits`]. A preset delivers a damaged unit flagged;
//! dropping it is the caller's opt-in.
//!
//! # Quickstart
//!
//! Build a media playlist from fields, render it, and parse it back:
//!
//! ```
//! use broadcast_hls::limits::Limits;
//! use broadcast_hls::{DecimalSeconds, MediaPlaylist, MediaSegment};
//!
//! let playlist = MediaPlaylist {
//!     target_duration: 10,
//!     segments: vec![
//!         MediaSegment {
//!             uri: "seg0.m4s".into(),
//!             duration: DecimalSeconds::new(9.009)?,
//!             ..Default::default()
//!         },
//!         MediaSegment {
//!             uri: "seg1.m4s".into(),
//!             duration: DecimalSeconds::new(3.003)?,
//!             ..Default::default()
//!         },
//!     ],
//!     endlist: true,
//!     ..Default::default()
//! };
//! let m3u8 = playlist.to_m3u8()?;
//! assert!(m3u8.starts_with("#EXTM3U"));
//!
//! let limits = Limits::for_profile(broadcast_core::Profile::Server)
//!     .with_max_playlist_bytes(1 << 20)
//!     .with_max_segments(10_000)
//!     .with_max_segment_bytes(16 << 20);
//! let parsed = MediaPlaylist::parse(&m3u8, &limits)?;
//! assert_eq!(parsed.segments, playlist.segments);
//! assert!(parsed.endlist);
//! # Ok::<(), broadcast_hls::Error>(())
//! ```
//!
//! # How do I...
//!
//! - Parse a media playlist: [`MediaPlaylist::parse`], [`limits::Limits`],
//!   `examples/parse_playlist.rs`.
//! - Build and render a media playlist: [`MediaPlaylist`], [`MediaSegment`],
//!   [`DecimalSeconds`], [`MediaPlaylist::to_m3u8`],
//!   `examples/build_playlist.rs`.
//! - Read a multivariant playlist's variants, I-frame variants and
//!   renditions: [`MasterPlaylist::parse`], [`Variant`], [`IFrameVariant`],
//!   [`MediaRendition`], [`MasterPlaylist::dangling_group_references`],
//!   `examples/multivariant.rs`.
//! - Tell a multivariant from a media playlist before parsing:
//!   [`PlaylistSignature::of`], `examples/multivariant.rs`.
//! - Read Low-Latency parts, the open segment, the preload hint and
//!   rendition reports: [`LowLatencyConfig`], [`PartSpec`], [`OpenSegment`],
//!   [`RenditionReport`], `examples/low_latency.rs`.
//! - Read SCTE-35 cues from `EXT-X-DATERANGE`: [`DateRange::parse_tag_line`],
//!   [`DateRange::scte35`], [`Scte35Kind`], `examples/daterange.rs`.
//! - Build an HLS Interstitial: [`DateRange`], [`INTERSTITIAL_CLASS`],
//!   [`INTERSTITIAL_ASSET_URI`], [`DateRange::set_quoted_client_attr`],
//!   `examples/daterange.rs`.
//! - Append segments to a live playlist without re-rendering it:
//!   [`MediaPlaylist::render_header`], [`MediaPlaylist::render_segment`],
//!   [`MediaPlaylist::render_endlist`]; no example yet.
//! - Find the key in effect for each segment:
//!   [`MediaPlaylist::segment_keys`], [`MediaKey`]; no example yet.
//! - Signal CENC or CBCS protection: [`cenc_ext_x_key`],
//!   [`CENC_KEYFORMAT`]; no example yet.
//! - Keep a vendor tag attached to its segment: [`ParseOptions`],
//!   [`CustomTagName`], [`MediaPlaylist::parse_with_options`]; no example
//!   yet.
//! - Mark discontinuities where the init segment changes:
//!   [`mark_init_discontinuities`]; no example yet.
//! - Read or write an attribute list directly:
//!   [`parse_attribute_list_strict`], [`render_attribute_list`],
//!   [`AttrValue`]; no example yet.
//!
//! # Modules
//!
//! - [`limits`]: the caller's hostile-input bounds for parsing.
//! - [`seq`]: the media sequence number and part index types.
//!
//! Everything else is at the root: the playlists ([`MediaPlaylist`],
//! [`MasterPlaylist`]) and their parts, the typed tags, [`DateRange`] and
//! [`CustomTag`], the attribute-list helpers, the line readers
//! ([`PlaylistLines`], [`PlaylistSignature`]) and [`Error`].
//!
//! # Feature flags
//!
//! - `std` (default): links `std`; without it the crate is `no_std` +
//!   `alloc`.
//! - `serde`: `serde::Serialize` on the public types.
//!
//! # Spec citations
//!
//! - `draft-pantos-hls-rfc8216bis-22` (1 May 2026): §4.4 tags, §8 protocol
//!   version derivation, §9 examples (`private/specs-verified/ietf/specs/ietf_draft_pantos_hls_rfc8216bis.txt`).
//! - RFC 8216: §4.2 attribute lists and quoted strings, §4.3 tags including
//!   I-frame variants (`private/specs-verified/ietf/specs/ietf_rfc8216_hls.txt`).
//! - Apple HLS timed metadata: `EXT-X-DATERANGE` and SCTE-35 attributes; the
//!   HLS Interstitials `CLASS` and `X-` attributes.
//! - ISO/IEC 23001-7: the CENC scheme a `#EXT-X-KEY` signals.
#![cfg_attr(not(feature = "std"), no_std)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![deny(missing_docs)]

extern crate alloc;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

mod custom_tag;
mod daterange;
mod error;
pub mod limits;
mod lines;
mod options;
pub mod seq;

pub use custom_tag::{CustomTag, CustomTagName};
pub use daterange::{
    ClientAttrName, Cue, CueTrigger, DateRange, INTERSTITIAL_ASSET_LIST, INTERSTITIAL_ASSET_URI,
    INTERSTITIAL_CLASS, INTERSTITIAL_PLAYOUT_LIMIT, INTERSTITIAL_RESTRICT,
    INTERSTITIAL_RESUME_OFFSET, INTERSTITIAL_SNAP, Scte35Kind,
};
pub use error::{
    AttributeListError, ClientAttrNameError, CustomTagNameError, DateRangeError, Error,
    MasterAttributeViolationKind, Result,
};
pub use lines::{DateRangeLine, ExtinfLine, PlaylistLines, PlaylistSignature};
pub use options::ParseOptions;
pub use seq::{MediaSequence, PartIndex};

use alloc::collections::BTreeMap;
use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

use core::time::Duration;

use broadcast_core::cenc::CencScheme;

#[path = "lib/attributes.rs"]
mod attributes;
#[path = "lib/master.rs"]
mod master;
#[path = "lib/media.rs"]
mod media;
#[path = "lib/version.rs"]
mod version;

pub use attributes::*;
pub use master::*;
pub use version::*;

// ---------------------------------------------------------------------------
// CENC/CBCS DRM signalling — ISO/IEC 23001-7 `cbcs` over CMAF-HLS (issue #564).
// ---------------------------------------------------------------------------

/// `KEYFORMAT` for the generic CENC identification (mirrors DASH's
/// `ContentProtection@schemeIdUri` for the "common" scheme —
/// ISO/IEC 23001-7 / `urn:mpeg:dash:mp4protection:2011`).
pub const CENC_KEYFORMAT: &str = "urn:mpeg:dash:mp4protection:2011";

/// `KEYFORMATVERSIONS` for [`CENC_KEYFORMAT`] (there is only version `"1"`).
pub const CENC_KEYFORMATVERSIONS: &str = "1";

/// Build the `#EXT-X-KEY` tag line for a CMAF track protected with either
/// Common Encryption scheme (RFC 8216bis §4.4.4.4): `cbcs` (AES-128 pattern
/// CBC) renders `METHOD=SAMPLE-AES`, `cenc` (AES-128 full-block CTR) renders
/// `METHOD=SAMPLE-AES-CTR`. In both cases `KEYFORMAT`/`KEYFORMATVERSIONS`
/// per [`CENC_KEYFORMAT`]/[`CENC_KEYFORMATVERSIONS`], plus the `KEYID`
/// attribute Apple's HLS CMAF/fMP4 authoring guidance uses to identify the
/// CENC key ID. Per §4.4.4.4, encryption with SAMPLE-AES-CTR is defined only
/// for fMP4 Media Segments and the `IV` attribute MUST NOT be present, so no
/// `IV` is ever emitted here.
///
/// `key_uri` is caller-supplied (a key-server URL, `skd://`, or `data:`
/// URI — no DRM logic lives here) and `kid` is the track's Track Encryption
/// Box default KID (`tenc.default_kid`, Common Encryption (de facto) — the
/// `transmux` crate's `cenc::TrackEncryptionBox::default_kid` /
/// `media::TrackProtection::tenc::default_kid`).
///
/// `Err` if `key_uri` cannot be represented as a quoted-string (`"`, CR or
/// LF — RFC 8216 §4.2; issue #1140 / audit r05-W10: a key-server URL
/// assembled from request data previously went straight into the tag
/// unvalidated, an attribute-list-injection vector).
pub fn cenc_ext_x_key(
    scheme: CencScheme,
    kid: &[u8; KEY_MATERIAL_LEN],
    key_uri: &str,
) -> Result<Option<String>> {
    // Audit BH-W1 (issue #1111): `cenc` used to return `None` on the claim
    // that "CTR is not a valid HLS METHOD". RFC 8216bis §4.4.4.4 defines
    // exactly that method — SAMPLE-AES-CTR — for `cenc`-protected fMP4.
    let method = match scheme {
        CencScheme::Cbcs => "SAMPLE-AES",
        CencScheme::Cenc => "SAMPLE-AES-CTR",
        // Other CencScheme values (the enum is #[non_exhaustive]) have no
        // defined HLS METHOD.
        _ => return Ok(None),
    };
    let mut s = format!("#EXT-X-KEY:METHOD={method}");
    let attrs = [
        (String::from("URI"), AttrValue::quoted(key_uri)?),
        (
            String::from("KEYFORMAT"),
            AttrValue::quoted(CENC_KEYFORMAT)?,
        ),
        (
            String::from("KEYFORMATVERSIONS"),
            AttrValue::quoted(CENC_KEYFORMATVERSIONS)?,
        ),
        (
            String::from("KEYID"),
            AttrValue::bare(format!(
                "0x{}",
                broadcast_common::hex::hex_encode_upper(kid)
            ))?,
        ),
    ];
    render_attribute_list(&mut s, &attrs);
    Ok(Some(s))
}

/// A byte sub-range into a resource.
///
/// Shared by three tags that all use the same underlying notation:
/// - `#EXT-X-BYTERANGE:<n>[@<o>]` (RFC 8216bis §4.4.4.2) — [`MediaSegment::byte_range`].
/// - `#EXT-X-PART`'s `BYTERANGE="<n>[@<o>]"` attribute (RFC 8216bis
///   §4.4.4.9, "same format as the EXT-X-BYTERANGE tag") — [`PartSpec::byte_range`].
/// - `#EXT-X-MAP`'s `BYTERANGE="<n>@<o>"` attribute (RFC 8216bis §4.4.4.5) —
///   [`MapTag::byte_range`]. Unlike the other two, the spec says the offset
///   `o` is **REQUIRED** here (there is no "previous sub-range" to continue
///   from for an Initialization Section).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubRange {
    /// `n` — length of the sub-range in bytes.
    pub length: u64,
    /// `o` — byte offset of the sub-range from the start of the resource.
    /// `None` means "immediately following the previous Media/Partial
    /// Segment's sub-range of the same resource" (only meaningful for
    /// `EXT-X-BYTERANGE`/`EXT-X-PART`'s `BYTERANGE`; `EXT-X-MAP`'s
    /// `BYTERANGE` always carries `Some`).
    pub offset: Option<u64>,
}

impl SubRange {
    /// Render the `<n>[@<o>]` wire notation (used inside a quoted attribute
    /// value for `PART`/`MAP`, or as the whole `#EXT-X-BYTERANGE` tag value).
    fn render(&self) -> String {
        match self.offset {
            Some(o) => format!("{}@{o}", self.length),
            None => format!("{}", self.length),
        }
    }

    /// Parse the `<n>[@<o>]` wire notation.
    fn parse(s: &str, line_no: usize, line: &str) -> Result<Self> {
        let mut split = s.splitn(ATTR_VALUE_FIELDS, '@');
        let n = split.next().unwrap_or("");
        let length = parse_decimal_int::<u64>(n, line_no, line, "BYTERANGE length")?;
        let offset = match split.next() {
            Some(o) => Some(parse_decimal_int::<u64>(
                o,
                line_no,
                line,
                "BYTERANGE offset",
            )?),
            None => None,
        };
        Ok(SubRange { length, offset })
    }
}

/// The Media Initialization Section reference of `#EXT-X-MAP` (RFC 8216bis
/// §4.4.4.5) — see [`MediaSegment::map`] for carry-forward/dedup semantics.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MapTag {
    /// `URI` — the resource containing the Media Initialization Section
    /// (REQUIRED).
    pub uri: String,
    /// `BYTERANGE` — a sub-range of `uri` containing just the
    /// Initialization Section. `None` means the entire resource. The
    /// offset is always present when this is `Some` (spec requires it here,
    /// unlike [`MediaSegment::byte_range`]/[`PartSpec::byte_range`]).
    pub byte_range: Option<SubRange>,
    /// Unmodeled attributes, retained so `REQ-` prefixed names can fire
    /// RFC 8216bis §8 row 12. Sorted by name on parse (deterministic).
    pub extra_attrs: Vec<(String, AttrValue)>,
}

/// A Media Initialization Section shared by every segment it applies to.
///
/// `EXT-X-MAP` carries forward until the next map (RFC 8216bis §4.4.4.5), so
/// storing one copy per segment makes the playlist's heap size proportional
/// to the product of the map's size and the segment count (issue #4938).
/// Cloning this handle shares the map without copying its URI or attributes.
#[derive(Debug, Clone, Default)]
pub struct SharedMap(Arc<MapTag>, Option<usize>);

impl PartialEq for SharedMap {
    /// Two handles are equal when they name the same map value: the recorded
    /// line position is a place in the playlist text read, not part of the
    /// map (see [`Self::map_position`]).
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

impl Eq for SharedMap {}

impl SharedMap {
    /// Share one `EXT-X-MAP` value.
    #[must_use]
    pub fn new(map: MapTag) -> Self {
        Self(Arc::new(map), None)
    }

    /// Where the `#EXT-X-MAP` line of this handle stood among its segment's
    /// [`MediaSegment::pre_tags`] when the playlist was read: written before
    /// the pre-tag at the returned index (`pre_tags.len()` is after all of
    /// them). `None` for a map without a line of its own — built by hand (see
    /// [`Self::with_map_position`]), or carried forward onto a later segment
    /// whose map did not change. `to_m3u8` writes a hand-built segment's map
    /// after its pre-tags, as before.
    ///
    /// An `#EXT-X-KEY` applies to an `#EXT-X-MAP` only when the key precedes
    /// it (RFC 8216bis §4.4.4.4, §4.4.4.5), so the order of the map line and
    /// the key lines of its segment decides whether the initialization
    /// section is read as encrypted. The map line is not in
    /// [`MediaSegment::pre_tags`]: it is written from the map, at this
    /// position, and two maps of the same value with different positions
    /// write their line at different places.
    ///
    /// The position is left out of [`PartialEq`] (two handles to the same
    /// map value are equal, as before) and is not serialised: it is a place
    /// in the playlist text read, not part of the map.
    #[must_use]
    pub fn map_position(&self) -> Option<usize> {
        self.1
    }

    /// Put the map line before its segment's [`MediaSegment::pre_tags`] entry
    /// at `index`; `None` restores the default place (after them). See
    /// [`Self::map_position`].
    #[must_use]
    pub fn with_map_position(mut self, index: Option<usize>) -> Self {
        self.1 = index;
        self
    }

    /// Whether both handles name the same shared value, without comparing
    /// the (possibly very large) URI and attributes (#4938).
    #[must_use]
    pub fn same_source(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// A process-local identity for this shared value, unique only while the
    /// handle is alive. Interning callers must drop stored ids with their
    /// handles to avoid comparing an id that has been reused (#4938).
    #[must_use]
    pub fn source_id(&self) -> usize {
        Arc::as_ptr(&self.0) as usize
    }
}

impl core::ops::Deref for SharedMap {
    type Target = MapTag;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl AsRef<MapTag> for SharedMap {
    fn as_ref(&self) -> &MapTag {
        &self.0
    }
}

impl From<MapTag> for SharedMap {
    fn from(map: MapTag) -> Self {
        Self::new(map)
    }
}

impl PartialEq<MapTag> for SharedMap {
    fn eq(&self, other: &MapTag) -> bool {
        **self == *other
    }
}

impl PartialEq<SharedMap> for MapTag {
    fn eq(&self, other: &SharedMap) -> bool {
        *self == **other
    }
}

/// A Media Encryption Key shared by every segment it applies to.
///
/// `EXT-X-KEY` carries forward until the next key (RFC 8216bis §4.4.4.4), so
/// one copy per segment makes resolving a playlist's keys cost the product of
/// the key's size and the segment count (issue #4938).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedKey(Arc<MediaKey>);

impl SharedKey {
    /// Share one `EXT-X-KEY` value.
    #[must_use]
    pub fn new(key: MediaKey) -> Self {
        Self(Arc::new(key))
    }
}

impl core::ops::Deref for SharedKey {
    type Target = MediaKey;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl AsRef<MediaKey> for SharedKey {
    fn as_ref(&self) -> &MediaKey {
        &self.0
    }
}

impl From<MediaKey> for SharedKey {
    fn from(key: MediaKey) -> Self {
        Self::new(key)
    }
}

/// `TYPE` attribute of `#EXT-X-PRELOAD-HINT` (RFC 8216bis §4.4.5.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum PreloadHintType {
    /// `PART` — the hinted resource is a Partial Segment.
    #[default]
    Part,
    /// `MAP` — the hinted resource is a Media Initialization Section.
    Map,
}

impl PreloadHintType {
    /// The spec token (`"PART"` / `"MAP"`).
    pub fn name(&self) -> &'static str {
        match self {
            PreloadHintType::Part => "PART",
            PreloadHintType::Map => "MAP",
        }
    }
}

broadcast_core::impl_spec_display!(PreloadHintType);

/// One `#EXT-X-PRELOAD-HINT` (RFC 8216bis §4.4.5.3).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PreloadHint {
    /// `TYPE` — what the hinted resource is.
    pub hint_type: PreloadHintType,
    /// `URI` of the hinted resource.
    pub uri: String,
    /// `BYTERANGE-START`; `None` implies 0.
    pub byte_range_start: Option<u64>,
    /// `BYTERANGE-LENGTH`; `None` means to the end of the resource.
    pub byte_range_length: Option<u64>,
    /// Unmodeled attributes, sorted by name on parse.
    pub extra_attrs: Vec<(String, AttrValue)>,
}

impl PreloadHint {
    /// A hint for the whole resource at `uri`.
    #[must_use]
    pub fn new(hint_type: PreloadHintType, uri: String) -> Self {
        Self {
            hint_type,
            uri,
            byte_range_start: None,
            byte_range_length: None,
            extra_attrs: Vec::new(),
        }
    }

    /// Set `BYTERANGE-START` and `BYTERANGE-LENGTH`.
    #[must_use]
    pub fn with_byte_range(mut self, start: Option<u64>, length: Option<u64>) -> Self {
        self.byte_range_start = start;
        self.byte_range_length = length;
        self
    }
}

/// What a [`ParseDiagnostic`] reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ParseDiagnosticKind {
    /// An `#EXT-X-PROGRAM-DATE-TIME` value that is not an ISO 8601 date-time (RFC 8216 §4.3.2.6;
    /// a bare date is one): the tag is kept verbatim among the segment's
    /// pre-tags and reported, but sets no [`MediaSegment::program_date_time`].
    InvalidProgramDateTime,
    /// An `#EXTINF` or `#EXT-X-BYTERANGE` (a tag that needs a following URI
    /// line to close a Media Segment) appeared with no URI line before the end
    /// of input: it names no segment, so it is reported rather than silently
    /// dropped. A trailing incomplete record in a playlist being written
    /// (crash or open period) is exactly this.
    DanglingSegmentTags,
    /// An `#EXT-X-DATERANGE` without `START-DATE` that no earlier
    /// `EXT-X-DATERANGE` with the same `ID` and a `START-DATE` precedes
    /// (RFC 8216bis §4.4.5.1,
    /// `private/specs-verified/ietf/specs/ietf_draft_pantos_hls_rfc8216bis.txt`).
    /// The tag is kept in place, since a client consolidates it with others of
    /// the same `ID`.
    DateRangeWithoutStartDate,
    /// An `#EXT-X-PRELOAD-HINT` that cannot be read (RFC 8216bis §4.4.5.3).
    /// Playback does not need it, so its line is kept verbatim in
    /// [`MediaPlaylist::extra_tags`] and the playlist stays usable.
    InvalidPreloadHint,
    /// An `#EXT-X-RENDITION-REPORT` that cannot be read (RFC 8216bis
    /// §4.4.5.4), kept like an [`InvalidPreloadHint`](Self::InvalidPreloadHint).
    InvalidRenditionReport,
    /// A second `#EXT-X-VERSION` in one playlist (RFC 8216bis §4.4.1.2): the
    /// last one names the version, as for every tag that appears once.
    DuplicateVersion,
}

impl ParseDiagnosticKind {
    /// The kind's stable lowercase label.
    pub fn name(&self) -> &'static str {
        match self {
            Self::InvalidProgramDateTime => "invalid_program_date_time",
            Self::DanglingSegmentTags => "dangling_segment_tags",
            Self::DateRangeWithoutStartDate => "date_range_without_start_date",
            Self::InvalidPreloadHint => "invalid_preload_hint",
            Self::InvalidRenditionReport => "invalid_rendition_report",
            Self::DuplicateVersion => "duplicate_version",
        }
    }
}

broadcast_core::impl_spec_display!(ParseDiagnosticKind);

/// A defect [`MediaPlaylist::parse`] tolerated instead of failing the playlist: parsing went on,
/// and the offending tag's treatment is stated by its [`ParseDiagnosticKind`]. Read
/// from [`MediaPlaylist::diagnostics`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ParseDiagnostic {
    /// What was wrong.
    pub kind: ParseDiagnosticKind,
    /// 1-based line number of the reported tag.
    pub line_no: usize,
    /// The reported line, verbatim.
    pub line: String,
}

/// `#EXT-X-RENDITION-REPORT` (RFC 8216bis §4.4.5.4) — a pointer to the
/// current state of an associated Rendition's own Media Playlist, so an
/// LL-HLS client following one Rendition can discover how far another has
/// progressed without polling it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct RenditionReport {
    /// `URI` of the Rendition's Media Playlist, relative to the playlist
    /// carrying this tag (REQUIRED).
    pub uri: String,
    /// `LAST-MSN` — Media Sequence Number of the last segment (or partial
    /// segment, if any) currently in that Rendition. A server may leave it out
    /// when it is that of the playlist the report is in; the parse then fills
    /// in that value.
    pub last_msn: MediaSequence,
    /// `LAST-PART` — Part Index of the last partial segment at `last_msn`,
    /// if that Rendition has partial segments.
    pub last_part: Option<PartIndex>,
    /// Unmodeled attributes, retained so `REQ-` prefixed names can fire
    /// RFC 8216bis §8 row 12. Sorted by name on parse (deterministic).
    pub extra_attrs: Vec<(String, AttrValue)>,
}

/// `#EXT-X-SKIP` (RFC 8216bis §4.4.5.2) — present on a Playlist Delta Update
/// response in place of the segments/tags before the Skip Boundary.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct SkipInfo {
    /// `SKIPPED-SEGMENTS` — count of Media Segments elided (REQUIRED).
    pub skipped_segments: u64,
    /// `RECENTLY-REMOVED-DATERANGES` — `EXT-X-DATERANGE` `ID`s removed from
    /// the playlist recently (tab-delimited on the wire). Empty when the
    /// attribute is absent or empty.
    pub recently_removed_daterange_ids: Vec<String>,
    /// Whether the attribute is there even with no `ID` in it: it is REQUIRED,
    /// and may be empty, in an update that skips `EXT-X-DATERANGE` tags. It is
    /// always written when there are `ID`s.
    pub states_removed_dateranges: bool,
    /// Unmodeled attributes, retained so `REQ-` prefixed names can fire
    /// RFC 8216bis §8 row 12. Sorted by name on parse (deterministic).
    pub extra_attrs: Vec<(String, AttrValue)>,
}

/// A single partial segment ("part") of a [`MediaSegment`] — RFC 8216bis
/// §4.4.4.9 (`#EXT-X-PART`).
///
/// A part is an independently addressable CMAF chunk (a `moof`+`mdat` fragment)
/// covering a sub-duration of its parent segment; a client can fetch and play it
/// before the parent segment is complete. Parts are emitted as `#EXT-X-PART`
/// lines immediately before the parent segment's `#EXTINF`.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct PartSpec {
    /// The part URI (e.g. `"seg0.1.m4s"`).
    pub uri: String,
    /// The part duration in seconds (e.g. `0.334`).
    pub duration: DecimalSeconds,
    /// If `true`, render `,INDEPENDENT=YES` — the part begins with an
    /// independently decodable frame (a sync sample). RFC 8216bis §4.4.4.9.
    pub independent: bool,
    /// `BYTERANGE` attribute (RFC 8216bis §4.4.4.9) — the part is a
    /// sub-range of the resource named by [`Self::uri`], same `<n>[@<o>]`
    /// format as [`MediaSegment::byte_range`]. `None` when the part is the
    /// entire resource.
    pub byte_range: Option<SubRange>,
    /// `GAP` attribute (RFC 8216bis §4.4.4.9) — `true` if this partial
    /// segment is not actually available (a hole in the part list).
    pub gap: bool,
    /// Unmodeled attributes, retained so `REQ-` prefixed names can fire
    /// RFC 8216bis §8 row 12. Sorted by name on parse (deterministic).
    pub extra_attrs: Vec<(String, AttrValue)>,
}

/// A verbatim segment-scoped tag line of an [`OpenSegment`] that followed at
/// least one of its parts on the wire — e.g. a key rotation between two
/// parts, which applies only to the parts after it (RFC 8216bis §4.4.4.4).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct OpenTag {
    /// Position of this tag's line in [`OpenSegment::pre_tags`].
    pub pre_tag_index: usize,
    /// How many of the open segment's parts precede this line on the wire.
    /// The line renders after those parts and before the next one.
    pub parts_before: usize,
}

impl OpenTag {
    /// The line at `pre_tag_index` in [`OpenSegment::pre_tags`], rendered
    /// after the first `parts_before` parts.
    pub fn new(pre_tag_index: usize, parts_before: usize) -> Self {
        Self {
            pre_tag_index,
            parts_before,
        }
    }
}

/// An in-progress (open) LL-HLS segment: its parts are known and being served,
/// but the segment is not yet complete, so it carries no `#EXTINF`/URI
/// (RFC 8216bis §4.4.4.9 — an open segment is represented by its trailing
/// `#EXT-X-PART` lines only, until it closes).
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct OpenSegment {
    /// The parts of the in-progress segment, in order.
    pub parts: Vec<PartSpec>,
    /// The Media Initialization Section in effect for this segment (RFC
    /// 8216bis §4.4.4.5) — `#EXT-X-MAP` applies "until the next `EXT-X-MAP`
    /// tag or the end of the Playlist", so this carries forward from the
    /// last `#EXT-X-MAP` seen, whether or not any segment has *closed* yet.
    /// `None` if no `#EXT-X-MAP` has appeared at all (rare in practice — a
    /// live LL-HLS playlist's very first segment normally needs one).
    pub map: Option<SharedMap>,
    /// Verbatim segment-scoped tag lines (the [`MediaSegment::pre_tags`]
    /// counterpart for the open segment): segment-defining tags that appear
    /// after the last closed segment but before the pending one — e.g. a
    /// `#EXT-X-KEY` for the next key period, or a `#EXT-X-PROGRAM-DATE-TIME`
    /// for the in-progress segment (audit BH-W5, issue #1111), in wire order.
    /// The lines that appeared before the open segment's first part render
    /// first, before its discontinuity/map/PDT/parts — the same tag order a
    /// closed segment's record uses; a line that appeared after a part is
    /// positioned by [`Self::trailing_tags`] instead, so a key rotation
    /// between parts stays where it was (issue #3931).
    pub pre_tags: Vec<String>,
    /// The subset of [`Self::pre_tags`] that appeared after at least one of
    /// the open segment's parts, each with its `pre_tags` index and the number
    /// of parts preceding it, so a key rotation between parts applies only to
    /// the parts after it and the playlist re-renders in its original order
    /// (issue #3931).
    pub trailing_tags: Vec<OpenTag>,
    /// `#EXT-X-PROGRAM-DATE-TIME` (RFC 8216bis §4.4.4.6) applying to this
    /// open (in-progress) segment, if any.
    pub program_date_time: Option<ProgramDateTime>,
    /// If `true`, emit `#EXT-X-DISCONTINUITY` immediately before this open
    /// segment's map/parts (RFC 8216 §4.3.4.3), so a period change at the
    /// live edge survives a parse/render round trip.
    pub discontinuous: bool,
}

impl OpenSegment {
    /// Build an open segment from its in-progress parts, with no map (see
    /// [`Self::with_map`] to attach one).
    pub fn new(parts: Vec<PartSpec>) -> Self {
        Self {
            parts,
            map: None,
            pre_tags: Vec::new(),
            trailing_tags: Vec::new(),
            program_date_time: None,
            discontinuous: false,
        }
    }

    /// Attach the Media Initialization Section in effect for this segment.
    pub fn with_map(mut self, map: impl Into<SharedMap>) -> Self {
        self.map = Some(map.into());
        self
    }
}

impl PartSpec {
    /// Build a part from its required URI and duration (the rest default to
    /// their absent/`false` wire values).
    #[must_use]
    pub fn new(uri: String, duration: DecimalSeconds) -> Self {
        Self {
            uri,
            duration,
            independent: false,
            byte_range: None,
            gap: false,
            extra_attrs: Vec::new(),
        }
    }

    /// Set `INDEPENDENT`.
    #[must_use]
    pub fn with_independent(mut self, independent: bool) -> Self {
        self.independent = independent;
        self
    }

    /// Set `BYTERANGE`.
    #[must_use]
    pub fn with_byte_range(mut self, byte_range: SubRange) -> Self {
        self.byte_range = Some(byte_range);
        self
    }

    /// Set `GAP`.
    #[must_use]
    pub fn with_gap(mut self, gap: bool) -> Self {
        self.gap = gap;
        self
    }
}

impl SkipInfo {
    /// Build a skip announcement from the required elided-segment count.
    #[must_use]
    pub fn new(skipped_segments: u64) -> Self {
        Self {
            skipped_segments,
            recently_removed_daterange_ids: Vec::new(),
            states_removed_dateranges: false,
            extra_attrs: Vec::new(),
        }
    }
}

impl RenditionReport {
    /// Build a rendition report from its required `URI` and `LAST-MSN`.
    #[must_use]
    pub fn new(uri: String, last_msn: MediaSequence) -> Self {
        Self {
            uri,
            last_msn,
            last_part: None,
            extra_attrs: Vec::new(),
        }
    }

    /// Set `LAST-PART`.
    #[must_use]
    pub fn with_last_part(mut self, last_part: PartIndex) -> Self {
        self.last_part = Some(last_part);
        self
    }
}

/// `#EXT-X-START` (RFC 8216bis §4.4.2.2) — a preferred playback start point.
/// Valid in either a [`MediaPlaylist`] or a [`MasterPlaylist`].
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct StartPoint {
    /// `TIME-OFFSET` — signed seconds from the start of the Playlist
    /// (positive) or from the end of the last Media Segment (negative).
    /// REQUIRED.
    pub time_offset: SignedDecimalSeconds,
    /// `PRECISE` — if `true`, a client should not render samples before
    /// `time_offset` within the segment it lands in. Absence on the wire
    /// means `false` (RFC 8216bis §4.4.2.2).
    pub precise: bool,
    /// Unmodeled attributes, retained so `REQ-` prefixed names can fire
    /// RFC 8216bis §8 row 12. Sorted by name on parse (deterministic).
    pub extra_attrs: Vec<(String, AttrValue)>,
}

/// A single `#EXT-X-DEFINE` variable declaration (RFC 8216bis §4.4.2.3).
/// Unlike every other §4.4.2 tag, `EXT-X-DEFINE` MAY appear more than once
/// per Playlist, so it is carried as a `Vec` on both [`MediaPlaylist`] and
/// [`MasterPlaylist`] rather than a single field.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Define {
    /// `NAME`/`VALUE` form — declares a Variable with a literal value.
    Name {
        /// The Variable Name (`[a-zA-Z0-9_-]` per spec).
        name: String,
        /// The Variable Value (MAY be empty).
        value: String,
        /// Unmodeled attributes, retained so `REQ-` prefixed names can fire
        /// RFC 8216bis §8 row 12. Sorted by name on parse (deterministic).
        extra_attrs: Vec<(String, AttrValue)>,
    },
    /// `IMPORT` form — imports a Variable of the same name from the parent
    /// Multivariant Playlist. The spec says this **MUST NOT** occur in a
    /// [`MasterPlaylist`] (Multivariant Playlist) — only in a
    /// [`MediaPlaylist`] loaded from one — but that is a cross-file
    /// constraint this single-playlist parser cannot check, so it is not
    /// enforced here (see the module docs on this crate's general
    /// MUST-constraint leniency).
    Import {
        /// The imported Variable Name.
        name: String,
        /// Unmodeled attributes, retained so `REQ-` prefixed names can fire
        /// RFC 8216bis §8 row 12. Sorted by name on parse (deterministic).
        extra_attrs: Vec<(String, AttrValue)>,
    },
    /// `QUERYPARAM` form — imports a Variable from the query parameter of
    /// the same name in the Playlist's own URI.
    QueryParam {
        /// The Variable Name / query parameter name.
        name: String,
        /// Unmodeled attributes, retained so `REQ-` prefixed names can fire
        /// RFC 8216bis §8 row 12. Sorted by name on parse (deterministic).
        extra_attrs: Vec<(String, AttrValue)>,
    },
}

// ---------------------------------------------------------------------------
// Media Playlist Tags — RFC 8216bis §4.4.3.5.
// ---------------------------------------------------------------------------

/// `#EXT-X-PLAYLIST-TYPE` (RFC 8216bis §4.4.3.5) mutability declaration —
/// [`MediaPlaylist`]-only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PlaylistType {
    /// `EVENT` — segments can only be appended, never removed.
    Event,
    /// `VOD` (Video On Demand) — the Playlist can never change.
    Vod,
}

impl PlaylistType {
    /// The spec token (`"EVENT"` / `"VOD"`).
    pub fn name(&self) -> &'static str {
        match self {
            PlaylistType::Event => "EVENT",
            PlaylistType::Vod => "VOD",
        }
    }
}

broadcast_core::impl_spec_display!(PlaylistType);

// ---------------------------------------------------------------------------
// Multivariant Playlist Tags — RFC 8216bis §4.4.6.4 / §4.4.6.5 / §4.4.6.6.
// All three are [`MasterPlaylist`]-only.
// ---------------------------------------------------------------------------

/// `FORMAT` attribute of `#EXT-X-SESSION-DATA` (RFC 8216bis §4.4.6.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum SessionDataFormat {
    /// `JSON` — the default when the attribute (or the whole `URI`
    /// attribute it qualifies) is absent.
    #[default]
    Json,
    /// `RAW` — the URI names a binary file.
    Raw,
}

impl SessionDataFormat {
    /// The spec token (`"JSON"` / `"RAW"`).
    pub fn name(&self) -> &'static str {
        match self {
            SessionDataFormat::Json => "JSON",
            SessionDataFormat::Raw => "RAW",
        }
    }
}

broadcast_core::impl_spec_display!(SessionDataFormat);

/// The mutually-exclusive `VALUE`/`URI` content of `#EXT-X-SESSION-DATA`
/// (RFC 8216bis §4.4.6.4 allows a `VALUE` attribute or a `URI` attribute,
/// never both).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SessionDataContent {
    /// `VALUE` — a literal data string.
    Value(String),
    /// `URI` (+ `FORMAT`) — a reference to an external resource.
    Uri {
        /// The `URI` attribute.
        uri: String,
        /// The `FORMAT` attribute — only meaningful here (ignored by the
        /// spec when `URI` is absent, i.e. for [`SessionDataContent::Value`]).
        format: SessionDataFormat,
    },
}

/// `#EXT-X-SESSION-DATA` (RFC 8216bis §4.4.6.4) — arbitrary session data
/// carried in a [`MasterPlaylist`] (Multivariant Playlist only). A Playlist
/// MAY carry multiple entries, including repeats of the same `DATA-ID`
/// distinguished by `LANGUAGE`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SessionData {
    /// `DATA-ID` — identifies this data value (REQUIRED).
    pub data_id: String,
    /// The mutually-exclusive `VALUE`/`URI` payload.
    pub content: SessionDataContent,
    /// `LANGUAGE` — an RFC 5646 language tag, typically qualifying a
    /// [`SessionDataContent::Value`].
    pub language: Option<String>,
    /// Unmodeled attributes, retained so `REQ-` prefixed names can fire
    /// RFC 8216bis §8 row 12. Sorted by name on parse (deterministic).
    pub extra_attrs: Vec<(String, AttrValue)>,
}

/// `METHOD` attribute shared by `#EXT-X-KEY`/`#EXT-X-SESSION-KEY`
/// (RFC 8216bis §4.4.4.4 / §4.4.6.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum EncryptionMethod {
    /// `NONE` — not encrypted. The spec disallows this value on
    /// `EXT-X-SESSION-KEY` specifically (not enforced at parse time here).
    None,
    /// `AES-128` — whole-segment AES-128-CBC.
    Aes128,
    /// `SAMPLE-AES` — per-sample AES (`cbcs` scheme for fMP4).
    SampleAes,
    /// `SAMPLE-AES-CTR` — per-sample AES-CTR (`cenc` scheme for fMP4).
    SampleAesCtr,
    /// `AES-256-GCM` — whole-segment AES-256-GCM.
    Aes256Gcm,
}

impl EncryptionMethod {
    /// The spec token.
    pub fn name(&self) -> &'static str {
        match self {
            EncryptionMethod::None => "NONE",
            EncryptionMethod::Aes128 => "AES-128",
            EncryptionMethod::SampleAes => "SAMPLE-AES",
            EncryptionMethod::SampleAesCtr => "SAMPLE-AES-CTR",
            EncryptionMethod::Aes256Gcm => "AES-256-GCM",
        }
    }
}

broadcast_core::impl_spec_display!(EncryptionMethod);

/// `#EXT-X-SESSION-KEY` (RFC 8216bis §4.4.6.5) — preloadable decryption key
/// info for a [`MasterPlaylist`] (Multivariant Playlist only), carrying the
/// same attributes as `#EXT-X-KEY` (§4.4.4.4) except that the spec requires
/// `METHOD` not be `NONE` (enforced at parse time).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SessionKey {
    /// `METHOD` (REQUIRED).
    pub method: EncryptionMethod,
    /// `URI` — REQUIRED unless `method` is [`EncryptionMethod::None`].
    pub uri: Option<String>,
    /// `IV` — 128-bit Initialization Vector.
    pub iv: Option<[u8; KEY_MATERIAL_LEN]>,
    /// `KEYFORMAT` — absence on the wire implies `"identity"`.
    pub keyformat: Option<String>,
    /// `KEYFORMATVERSIONS` — absence on the wire implies `"1"`.
    pub keyformatversions: Option<String>,
    /// Unmodeled attributes, retained so `REQ-` prefixed names can fire
    /// RFC 8216bis §8 row 12. Sorted by name on parse (deterministic).
    pub extra_attrs: Vec<(String, AttrValue)>,
}

/// The attribute names a key tag fixes by its typed fields, in render order.
const KEY_ATTR_NAMES: [&str; 5] = ["METHOD", "URI", "IV", "KEYFORMAT", "KEYFORMATVERSIONS"];

impl SessionKey {
    /// Parse an `#EXT-X-KEY:<attribute-list>` value into the key this crate
    /// writes for it: the exact inverse of [`Self::to_tag_line`] (RFC 8216
    /// §4.3.2.4). `METHOD=NONE` is accepted.
    ///
    /// # Errors
    ///
    /// [`Error::HlsParse`] for a missing or unrecognised `METHOD`, for
    /// `METHOD=NONE` carrying another attribute, or for an `IV` that is not a
    /// `0x`-prefixed 128-bit hexadecimal string; [`Error::InvalidAttrValue`]
    /// for an unmodeled attribute this crate cannot represent unchanged.
    pub fn parse(value: &str) -> Result<Self> {
        parse_media_key(value, 0, EXT_X_KEY_PREFIX)
    }

    /// The `KEYFORMAT` this key is in: the attribute's value, or
    /// [`KEYFORMAT_IDENTITY`] when the tag carries none (RFC 8216bis
    /// §4.4.4.4).
    pub fn effective_keyformat(&self) -> &str {
        key_format_of(self)
    }

    /// Render the `#EXT-X-KEY:<attribute-list>` line (RFC 8216 §4.3.2.4):
    /// `METHOD` first, then the present `URI`, `IV`, `KEYFORMAT` and
    /// `KEYFORMATVERSIONS`, then every unmodeled attribute.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidAttrValue`] when an attribute's value is not
    /// representable in its kind — a `URI` or `KEYFORMAT` containing `"`, CR
    /// or LF (an attribute-list-injection vector, RFC 8216 §4.2), or an
    /// unmodeled attribute that is quoted on the wire but now holds a
    /// forbidden character.
    pub fn to_tag_line(&self) -> Result<String> {
        let mut attrs = Vec::new();
        if let Some(uri) = &self.uri {
            attrs.push((String::from("URI"), AttrValue::quoted(uri.clone())?));
        }
        if let Some(iv) = &self.iv {
            attrs.push((String::from("IV"), AttrValue::bare(render_iv(iv))?));
        }
        if let Some(keyformat) = &self.keyformat {
            attrs.push((
                String::from("KEYFORMAT"),
                AttrValue::quoted(keyformat.clone())?,
            ));
        }
        if let Some(versions) = &self.keyformatversions {
            attrs.push((
                String::from("KEYFORMATVERSIONS"),
                AttrValue::quoted(versions.clone())?,
            ));
        }
        attrs.extend(
            self.extra_attrs
                .iter()
                .filter(|(name, _)| !KEY_ATTR_NAMES.contains(&name.as_str()))
                .cloned(),
        );
        let mut line = format!("{EXT_X_KEY_PREFIX}METHOD={}", self.method.name());
        render_attribute_list(&mut line, &attrs);
        Ok(line)
    }
}

/// `#EXT-X-CONTENT-STEERING` (RFC 8216bis §4.4.6.6) — a pointer to a Content
/// Steering Manifest. [`MasterPlaylist`]-only; at most one per Playlist.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ContentSteering {
    /// `SERVER-URI` — the Steering Manifest URI (REQUIRED).
    pub server_uri: String,
    /// `PATHWAY-ID` — the Pathway to apply before the first Steering
    /// Manifest has been obtained.
    pub pathway_id: Option<String>,
    /// Unmodeled attributes, retained so `REQ-` prefixed names can fire
    /// RFC 8216bis §8 row 12. Sorted by name on parse (deterministic).
    pub extra_attrs: Vec<(String, AttrValue)>,
}

/// `#EXT-X-PROGRAM-DATE-TIME` value (RFC 8216bis §4.4.4.6) — an absolute
/// date/time associated with the first sample of a Media Segment. Stored as a
/// millisecond-precision UTC [`jiff::Timestamp`] (the wire form is canonicalised
/// to `YYYY-MM-DDThh:mm:ss.SSSZ` on render; sub-millisecond precision and any
/// offset are normalised away on parse, so a round trip compares equal as a
/// typed value even when the textual form changes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ProgramDateTime(jiff::Timestamp);

impl ProgramDateTime {
    /// Parse an ISO 8601 / RFC 3339 date-time (`2010-02-19T14:54:23.031+08:00`,
    /// `2024-01-01T00:00:00.000Z`, or a zone-less value, which the spec says
    /// the client SHOULD treat as UTC; RFC 8216 §4.3.2.6 asks for a date-time, so a bare date such as
    /// `2026-10-02` is rejected). Sub-millisecond precision is truncated to
    /// milliseconds; offsets are converted to UTC. Returns an error if the value
    /// is not a recognisable date/time.
    pub fn parse(s: &str) -> crate::Result<Self> {
        let trimmed = s.trim();
        let ts = if let Ok(ts) = trimmed.parse::<jiff::Timestamp>() {
            ts
        } else if trimmed.contains(':')
            && let Ok(dt) = trimmed.parse::<jiff::civil::DateTime>()
        {
            dt.to_zoned_datetime(jiff::tz::TimeZone::UTC)
                .map_err(|_| {
                    crate::Error::hls_parse(
                        0,
                        trimmed,
                        "EXT-X-PROGRAM-DATE-TIME value is not a valid date/time".to_string(),
                    )
                })?
                .timestamp()
        } else {
            return Err(crate::Error::hls_parse(
                0,
                trimmed,
                "EXT-X-PROGRAM-DATE-TIME value is not a valid ISO 8601 date/time".to_string(),
            ));
        };
        let ms = ts.as_millisecond();
        let ts = jiff::Timestamp::from_millisecond(ms).map_err(|_| {
            crate::Error::hls_parse(
                0,
                trimmed,
                "EXT-X-PROGRAM-DATE-TIME value is out of range".to_string(),
            )
        })?;
        Ok(Self(ts))
    }

    /// Wrap a timestamp, truncating it to millisecond precision (the wire
    /// precision, §4.4.4.6).
    pub fn from_timestamp(ts: jiff::Timestamp) -> Self {
        // `as_millisecond` of a valid timestamp is always representable.
        Self(jiff::Timestamp::from_millisecond(ts.as_millisecond()).unwrap_or(ts))
    }

    /// The underlying millisecond-precision UTC timestamp.
    pub fn timestamp(&self) -> jiff::Timestamp {
        self.0
    }

    /// Render in canonical form `YYYY-MM-DDThh:mm:ss.SSSZ`.
    pub fn render(&self) -> alloc::string::String {
        self.0.strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
    }
}

impl core::str::FromStr for ProgramDateTime {
    type Err = crate::Error;
    fn from_str(s: &str) -> core::result::Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl core::fmt::Display for ProgramDateTime {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.render())
    }
}

/// A single media segment in a media playlist.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MediaSegment {
    /// The segment URI (e.g. `"seg0.m4s"`).
    pub uri: String,
    /// The segment duration in seconds (e.g. `9.009`).
    pub duration: DecimalSeconds,
    /// If `true`, emit `#EXT-X-DISCONTINUITY` immediately before this
    /// segment's `#EXTINF` line — RFC 8216 §4.3.2.3.
    pub discontinuous: bool,
    /// Low-Latency HLS partial segments of this segment (RFC 8216bis §4.4.4.9).
    /// Rendered as `#EXT-X-PART` lines *before* this segment's `#EXTINF`, but
    /// only when the playlist is low-latency (see [`MediaPlaylist::low_latency`]).
    /// Empty for a non-low-latency playlist or a segment whose parts have already
    /// been coalesced into the full `#EXTINF`.
    pub parts: Vec<PartSpec>,
    /// `#EXT-X-BYTERANGE` (RFC 8216bis §4.4.4.2) — this segment is a
    /// sub-range of the resource named by [`Self::uri`]. Rendered
    /// immediately after this segment's `#EXTINF` line, before the URI.
    /// `None` (the default) means the segment is the entire resource.
    pub byte_range: Option<SubRange>,
    /// `#EXT-X-MAP` (RFC 8216bis §4.4.4.5) applying to this segment. Per
    /// spec a map applies to every segment following it until the next
    /// `#EXT-X-MAP`; `to_m3u8` renders the tag only when it differs from the
    /// previous segment's map (dedup), and [`MediaPlaylist::parse`] carries
    /// the value forward onto every segment it applies to — so this field
    /// is `Some` on every segment covered by a given `#EXT-X-MAP`, not just
    /// the one it was written before.
    pub map: Option<SharedMap>,
    /// `#EXT-X-GAP` (RFC 8216bis §4.4.4.7) — `true` if this segment's URI
    /// does not contain media data and should not be loaded by clients.
    /// Applies to exactly the one segment it is rendered against (no
    /// carry-forward, unlike [`Self::map`]/[`Self::bitrate`]).
    pub gap: bool,
    /// `#EXT-X-BITRATE` (RFC 8216bis §4.4.4.8) in kilobits per second —
    /// carried forward (same rule as [`Self::map`]) onto every segment
    /// following the tag until the next `#EXT-X-BITRATE` or the end of the
    /// Playlist. `to_m3u8` re-emits the tag only when it changes from the
    /// previous segment (same dedup rule as `#EXT-X-MAP`). The spec says the
    /// tag does not apply to a segment carrying its own `#EXT-X-BYTERANGE`;
    /// this crate does not enforce that producer-side constraint (documented
    /// modeling gap, see the module docs).
    pub bitrate: Option<u64>,
    /// The `#EXTINF` title: the text after the duration's comma
    /// (RFC 8216bis §4.4.4.1 — "a comma-separated title string, the
    /// title of the Media Segment ... optional"; the spec notes it
    /// "applies to the entire segment, but ... is normally not displayed").
    /// `None` when the tag carried no title (the overwhelmingly common
    /// case), which renders as the bare `#EXTINF:<dur>,` — audit BH-W11
    /// (#1111): the title used to be discarded outright, so it
    /// survived no round trip.
    pub title: Option<String>,
    /// Verbatim tag lines that appeared immediately before this segment's
    /// defining line(s) and *define this segment* — `#EXT-X-KEY`,
    /// `#EXT-X-PROGRAM-DATE-TIME`, `#EXT-X-DATERANGE`, `#EXT-X-CUE-*`, or
    /// any other tag this crate does not model with a typed field
    /// (RFC 8216bis §4.4.1: such tags apply until the next occurrence or the
    /// end of the Playlist, so position is load-bearing). `to_m3u8` re-emits
    /// them here, in order, immediately before the segment — so a key
    /// rotation or a per-segment PDT survives parse → render (audit BH-W5,
    /// issue #1111; previously all such lines were hoisted into one
    /// playlist-level `extra_tags` block before every segment, which applied
    /// the last key to the whole playlist and collapsed the PDT timeline).
    /// `MediaPlaylist::parse` populates this only for tags it recognizes as
    /// segment-scoped; unrecognized *playlist-level* tags
    /// (`#EXT-X-MEDIA`, `#EXT-X-DEFINE`, …) still go to
    /// [`MediaPlaylist::extra_tags`].
    pub pre_tags: Vec<String>,
    /// `#EXT-X-PROGRAM-DATE-TIME` (RFC 8216bis §4.4.4.6) associated with
    /// this segment, if any.
    pub program_date_time: Option<ProgramDateTime>,
}

impl MediaSegment {
    /// Each `#EXT-X-KEY` line of [`Self::pre_tags`], verbatim, with the key
    /// it states (RFC 8216bis §4.4.4.4), in written order.
    pub fn key_tags(&self) -> impl Iterator<Item = (&str, Result<MediaKey>)> {
        self.pre_tags.iter().filter_map(|tag| {
            tag.strip_prefix(EXT_X_KEY_PREFIX)
                .map(|rest| (tag.as_str(), MediaKey::parse(rest)))
        })
    }
}

/// A media playlist (`#EXTM3U` / `#EXTINF` / ...).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MediaPlaylist {
    /// `#EXT-X-VERSION` — an explicit *floor*, not the rendered value. `0`
    /// (this type's `Default`) means "no explicit floor": [`Self::to_m3u8`]
    /// renders exactly [`Self::computed_version`], or no tag at all when
    /// nothing triggers one. A nonzero value is raised — never lowered — to
    /// the computed minimum. See the module's "Protocol version derivation"
    /// docs (issue #871).
    pub version: u8,
    /// `#EXT-X-TARGETDURATION` — must be >= the max rounded segment duration.
    pub target_duration: u32,
    /// `#EXT-X-MEDIA-SEQUENCE`
    pub msn: MediaSequence,
    /// Defects the parser tolerated (see [`ParseDiagnostic`]): a parse artefact that is never
    /// serialised, empty for a playlist built in code. Ordered by kind, then by the
    /// reported line's position in the input.
    pub diagnostics: Vec<ParseDiagnostic>,
    /// `#EXT-X-DISCONTINUITY-SEQUENCE` (RFC 8216 §4.3.3.3) — the count of
    /// discontinuities that have already rolled off the front of a live
    /// sliding-window playlist and are no longer represented by any in-window
    /// `#EXT-X-DISCONTINUITY` tag. Emitted as
    /// `#EXT-X-DISCONTINUITY-SEQUENCE:<n>` when `n > 0`; omitted when `0`
    /// (which is the implicit default per the spec).
    pub discontinuity_sequence: u64,
    /// If `true`, force emission of `#EXT-X-DISCONTINUITY-SEQUENCE:<n>`
    /// even when `discontinuity_sequence == 0` (Apple authoring 8.17).
    /// Set `true` on parse whenever the tag is present, so a parsed
    /// `#EXT-X-DISCONTINUITY-SEQUENCE:0` round-trips byte-stably.
    pub always_emit_discontinuity_sequence: bool,
    /// Ordered list of segments.
    pub segments: Vec<MediaSegment>,
    /// The in-progress (open) segment, if any — rendered as trailing
    /// `#EXT-X-PART` lines with no `#EXTINF` (LL-HLS live edge).
    pub open_segment: Option<OpenSegment>,
    /// If `true`, append `#EXT-X-ENDLIST`.
    pub endlist: bool,
    /// Extra tag lines emitted verbatim before segment entries
    /// (e.g. `#EXT-X-DATERANGE:...`).
    pub extra_tags: Vec<String>,
    /// Low-Latency HLS configuration (RFC 8216bis). When `Some`, `to_m3u8`
    /// renders the LL-HLS directives — `#EXT-X-SERVER-CONTROL`,
    /// `#EXT-X-PART-INF`, each segment's `#EXT-X-PART` lines, and (if set) the
    /// `#EXT-X-PRELOAD-HINT`. When `None` (the default), none of these appear —
    /// LL-HLS is strictly opt-in and a plain playlist is unchanged.
    pub low_latency: Option<LowLatencyConfig>,
    /// If `true`, emit `#EXT-X-I-FRAMES-ONLY` (RFC 8216 §4.3.3.6) in the
    /// header block, declaring that every segment in this playlist carries a
    /// single I-frame (a trick-play / thumbnail rendition).  When `true` the
    /// rendered version is at least 4 (RFC 8216 §4.3.3.6 requirement).
    pub iframes_only: bool,
    /// `#EXT-X-RENDITION-REPORT` entries (RFC 8216bis §4.4.5.4) — one per
    /// associated Rendition, pointing an LL-HLS client at that Rendition's
    /// current playlist state. Rendered after the segment list (and any
    /// preload hint), in order.
    pub rendition_reports: Vec<RenditionReport>,
    /// `#EXT-X-SKIP` (RFC 8216bis §4.4.5.2) — present on a Playlist Delta
    /// Update response, replacing the segments/tags before the Skip
    /// Boundary. `None` (the default) means this is a full playlist, not a
    /// delta update.
    pub skip: Option<SkipInfo>,
    /// `#EXT-X-INDEPENDENT-SEGMENTS` (RFC 8216bis §4.4.2.1) — every Media
    /// Segment in this Playlist can be decoded without information from any
    /// other segment.
    pub independent_segments: bool,
    /// `#EXT-X-START` (RFC 8216bis §4.4.2.2) — a preferred playback start
    /// point.
    pub start: Option<StartPoint>,
    /// `#EXT-X-DEFINE` entries (RFC 8216bis §4.4.2.3) — variable
    /// declarations/imports, in the order they appeared on the wire.
    pub defines: Vec<Define>,
    /// `#EXT-X-PLAYLIST-TYPE` (RFC 8216bis §4.4.3.5) — mutability
    /// declaration. `None` means the tag was absent (no additional
    /// restriction beyond Section 6.2.1's defaults).
    pub playlist_type: Option<PlaylistType>,
}

/// Low-Latency HLS playlist configuration — RFC 8216bis.
///
/// Presence of this config on a [`MediaPlaylist`] switches on the LL-HLS
/// directives (`#EXT-X-SERVER-CONTROL`, `#EXT-X-PART-INF`, `#EXT-X-PART`,
/// `#EXT-X-PRELOAD-HINT`); see the module docs for each tag's spec section.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct LowLatencyConfig {
    /// Part-target duration in seconds — the `PART-TARGET` of `#EXT-X-PART-INF`
    /// (RFC 8216bis §4.4.3.7). Typically 0.2–0.5 s. `None` means no
    /// `#EXT-X-PART-INF` tag is present or rendered — the shape of a playlist
    /// that carries `#EXT-X-SERVER-CONTROL` (e.g. `HOLD-BACK` or
    /// `CAN-SKIP-UNTIL`) without Partial Segments, which RFC 8216bis §4.4.3.8
    /// allows (audit BH-W3, issue #1111: this used to be a non-optional
    /// `DecimalSeconds` that re-rendered a bogus `PART-TARGET=0`).
    pub part_target: Option<DecimalSeconds>,
    /// `PART-HOLD-BACK` in seconds — the `#EXT-X-SERVER-CONTROL` attribute
    /// (RFC 8216bis §4.4.3.8). MUST be at least `2 × part_target` and SHOULD
    /// be at least `3 ×`: a value under the minimum is raised to `3 ×`, on
    /// reading and on writing, and any other is kept.
    /// REQUIRED if the Playlist contains `#EXT-X-PART-INF` (§4.4.3.8), so
    /// `to_m3u8` renders it exactly when this is `Some` — as with
    /// [`Self::part_target`], `None` emits nothing (audit BH-W3).
    pub part_hold_back: Option<DecimalSeconds>,
    /// URI of the next, not-yet-available part or map — rendered as
    /// `#EXT-X-PRELOAD-HINT:TYPE=<...>,URI="<uri>"` (RFC 8216bis §4.4.5.3). When
    /// `None`, no preload hint is emitted (e.g. an ended playlist).
    pub preload_hint_part: Option<String>,
    /// `TYPE` of [`Self::preload_hint_part`]'s hinted resource (RFC 8216bis
    /// §4.4.5.3): `PART` (a Partial Segment) or `MAP` (a Media
    /// Initialization Section). Only meaningful when `preload_hint_part` is
    /// `Some`; defaults to [`PreloadHintType::Part`] (the overwhelmingly
    /// common case).
    pub preload_hint_type: PreloadHintType,
    /// `BYTERANGE-START` of the `#EXT-X-PRELOAD-HINT` tag (RFC 8216bis
    /// §4.4.5.3) — byte offset of the hinted resource. `None` implies 0.
    pub preload_hint_byte_range_start: Option<u64>,
    /// `BYTERANGE-LENGTH` of the `#EXT-X-PRELOAD-HINT` tag (RFC 8216bis
    /// §4.4.5.3) — length in bytes. `None` means "to the end of the
    /// resource".
    pub preload_hint_byte_range_length: Option<u64>,
    /// `CAN-SKIP-UNTIL` attribute of `#EXT-X-SERVER-CONTROL` (RFC 8216bis
    /// §4.4.3.8) — the Skip Boundary in seconds, advertising support for
    /// Playlist Delta Updates (`#EXT-X-SKIP`). `None` omits the attribute.
    pub can_skip_until: Option<DecimalSeconds>,
    /// `CAN-BLOCK-RELOAD` attribute of `#EXT-X-SERVER-CONTROL` (RFC 8216bis
    /// §4.4.3.8) — whether the server supports Blocking Playlist Reload
    /// (RFC 8216bis §6.2.5.2). `to_m3u8` renders the actual value
    /// (`YES`/`NO`) rather than assuming `YES`; `MediaPlaylist::parse`
    /// derives it from the attribute's real wire value, defaulting to
    /// `false` (per RFC 8216bis) when the attribute — or the whole
    /// `#EXT-X-SERVER-CONTROL` tag — is absent. A client MUST NOT infer
    /// blocking-reload support merely from [`MediaPlaylist::low_latency`]
    /// being `Some`; it must check this field (issue #717 slice 1 gap).
    pub can_block_reload: bool,
    /// Unmodeled attributes from `#EXT-X-SERVER-CONTROL` (`#EXT-X-SERVER-CONTROL`
    /// is §4.4.3.8), retained so `REQ-` prefixed names can fire RFC 8216bis §8
    /// row 12. Sorted by name on parse (deterministic). The three per-tag
    /// lists below are the *only* copy of each tag's unmodeled attributes
    /// (audit BH-W8, issue #1111): this struct used to also carry a
    /// playlist-wide `extra_attrs` union that the renderer ignored, so a
    /// hand-built config could put a `REQ-` attribute in the union only and
    /// have it (a) never rendered and (b) missed by the §8 row-12 version
    /// scan, under-declaring `EXT-X-VERSION`.
    pub sc_extra_attrs: Vec<(String, AttrValue)>,
    /// Unmodeled attributes from `#EXT-X-PART-INF` only.
    pub pi_extra_attrs: Vec<(String, AttrValue)>,
    /// Unmodeled attributes from `#EXT-X-PRELOAD-HINT` only.
    pub ph_extra_attrs: Vec<(String, AttrValue)>,
    /// The hints beside [`Self::preload_hint_part`]: a playlist can hint the
    /// next part and the map that part needs at the same time (RFC 8216bis
    /// §6.2.6). [`Self::preload_hints`] walks all of them.
    pub other_preload_hints: Vec<PreloadHint>,
    /// `HOLD-BACK` attribute of `#EXT-X-SERVER-CONTROL` (RFC 8216bis
    /// §4.4.3.8) — the server-recommended minimum distance from the live
    /// edge for clients NOT playing in Low-Latency Mode. `None` means the
    /// attribute is absent (the spec default: three times the Target
    /// Duration). When `Some`, the value MUST be at least three times the
    /// Target Duration per the spec. Only meaningful when
    /// [`LowLatencyConfig`] is present; for a non-LL-HLS playlist with a
    /// custom hold-back, set this on a playlist that also carries the
    /// `#EXT-X-PART-INF` and `#EXT-X-SERVER-CONTROL` tags.
    pub hold_back: Option<DecimalSeconds>,
    /// `CAN-SKIP-DATERANGES` attribute of `#EXT-X-SERVER-CONTROL`
    /// (RFC 8216bis §4.4.3.8) — `YES` when the server's Playlist Delta
    /// Updates (§6.2.5.1) also leave out older `#EXT-X-DATERANGE` tags, not
    /// only Media Segments. REQUIRES the
    /// presence of [`Self::can_skip_until`]; the renderer suppresses this
    /// attribute when that field is `None` regardless of this value.
    pub can_skip_dateranges: bool,
}

impl LowLatencyConfig {
    /// The `PART-HOLD-BACK` value actually rendered: [`Self::part_hold_back`]
    /// when it is legal, at least `2 × part_target` (RFC 8216bis §4.4.3.8),
    /// and the recommended `3 × part_target` otherwise. When [`Self::part_target`] is
    /// `None` there is no floor to compute, so [`Self::part_hold_back`] is
    /// returned as given: a playlist without Partial Segments may still carry
    /// the attribute so its `#EXT-X-SERVER-CONTROL` equals the other Media
    /// Playlists' (RFC 8216bis §6.2.4).
    pub fn effective_part_hold_back(&self) -> Option<DecimalSeconds> {
        let Some(part_target) = self.part_target else {
            return self.part_hold_back;
        };
        let least = MIN_HOLD_BACK_PART_TARGETS * part_target.get();
        // The part target is finite and non-negative, so its multiple is too.
        let recommended = DecimalSeconds::new_unchecked(HOLD_BACK_PART_TARGETS * part_target.get());
        Some(
            self.part_hold_back
                .filter(|phb| phb.get() >= least)
                .unwrap_or(recommended),
        )
    }

    /// Every `#EXT-X-PRELOAD-HINT`: the one of the `preload_hint_*` fields
    /// first, which is the first `PART` hint of a parsed playlist when it has
    /// one, then [`Self::other_preload_hints`].
    pub fn preload_hints(&self) -> impl Iterator<Item = PreloadHint> + '_ {
        self.preload_hint_part
            .iter()
            .map(|uri| PreloadHint {
                hint_type: self.preload_hint_type,
                uri: uri.clone(),
                byte_range_start: self.preload_hint_byte_range_start,
                byte_range_length: self.preload_hint_byte_range_length,
                extra_attrs: self.ph_extra_attrs.clone(),
            })
            .chain(self.other_preload_hints.iter().cloned())
    }

    /// Set the hints beside the first one.
    #[must_use]
    pub fn with_other_preload_hints(mut self, hints: Vec<PreloadHint>) -> Self {
        self.other_preload_hints = hints;
        self
    }

    /// Set the part target (`PART-TARGET` of `#EXT-X-PART-INF`).
    #[must_use]
    pub fn with_part_target(mut self, part_target: DecimalSeconds) -> Self {
        self.part_target = Some(part_target);
        self
    }

    /// Set the part hold back (`PART-HOLD-BACK` of `#EXT-X-SERVER-CONTROL`).
    #[must_use]
    pub fn with_part_hold_back(mut self, part_hold_back: DecimalSeconds) -> Self {
        self.part_hold_back = Some(part_hold_back);
        self
    }

    /// Set the preload hint part URI (`URI` of `#EXT-X-PRELOAD-HINT`).
    #[must_use]
    pub fn with_preload_hint_part(mut self, uri: String) -> Self {
        self.preload_hint_part = Some(uri);
        self
    }

    /// Set the preload hint resource type (`TYPE` of `#EXT-X-PRELOAD-HINT`).
    #[must_use]
    pub fn with_preload_hint_type(mut self, ty: PreloadHintType) -> Self {
        self.preload_hint_type = ty;
        self
    }

    /// Set the `CAN-SKIP-UNTIL` skip boundary (`#EXT-X-SERVER-CONTROL`).
    #[must_use]
    pub fn with_can_skip_until(mut self, can_skip_until: Option<DecimalSeconds>) -> Self {
        self.can_skip_until = can_skip_until;
        self
    }

    /// Set `CAN-BLOCK-RELOAD` (`#EXT-X-SERVER-CONTROL`).
    #[must_use]
    pub fn with_can_block_reload(mut self, can_block_reload: bool) -> Self {
        self.can_block_reload = can_block_reload;
        self
    }

    /// Set `CAN-SKIP-DATERANGES` (`#EXT-X-SERVER-CONTROL`).
    #[must_use]
    pub fn with_can_skip_dateranges(mut self, can_skip_dateranges: bool) -> Self {
        self.can_skip_dateranges = can_skip_dateranges;
        self
    }

    /// Set `HOLD-BACK` (`#EXT-X-SERVER-CONTROL`).
    #[must_use]
    pub fn with_hold_back(mut self, hold_back: Option<DecimalSeconds>) -> Self {
        self.hold_back = hold_back;
        self
    }

    /// Set `BYTERANGE-START` of `#EXT-X-PRELOAD-HINT` (`None` implies 0).
    #[must_use]
    pub fn with_preload_hint_byte_range_start(mut self, start: Option<u64>) -> Self {
        self.preload_hint_byte_range_start = start;
        self
    }

    /// Set `BYTERANGE-LENGTH` of `#EXT-X-PRELOAD-HINT` (`None` means to the
    /// end of the resource).
    #[must_use]
    pub fn with_preload_hint_byte_range_length(mut self, length: Option<u64>) -> Self {
        self.preload_hint_byte_range_length = length;
        self
    }

    /// Set the unmodeled attributes rendered on `#EXT-X-SERVER-CONTROL`.
    #[must_use]
    pub fn with_sc_extra_attrs(mut self, attrs: Vec<(String, AttrValue)>) -> Self {
        self.sc_extra_attrs = attrs;
        self
    }

    /// Set the unmodeled attributes rendered on `#EXT-X-PART-INF`.
    #[must_use]
    pub fn with_pi_extra_attrs(mut self, attrs: Vec<(String, AttrValue)>) -> Self {
        self.pi_extra_attrs = attrs;
        self
    }

    /// Set the unmodeled attributes rendered on `#EXT-X-PRELOAD-HINT`.
    #[must_use]
    pub fn with_ph_extra_attrs(mut self, attrs: Vec<(String, AttrValue)>) -> Self {
        self.ph_extra_attrs = attrs;
        self
    }
}

impl Default for LowLatencyConfig {
    /// Defaults `can_block_reload` to `true` — this crate's own LL-HLS
    /// origin (and every in-repo test/fixture that builds a
    /// [`LowLatencyConfig`] from scratch via `..Default::default()`) always
    /// supports blocking reload, matching `to_m3u8()`'s historical
    /// `CAN-BLOCK-RELOAD=YES` output. This default is never consulted for a
    /// *parsed* playlist: [`MediaPlaylist::parse`] always derives
    /// `can_block_reload` from the wire attribute (RFC 8216bis default:
    /// `false`/absent-means-NO), independent of this `Default` impl.
    fn default() -> Self {
        Self {
            part_target: None,
            part_hold_back: None,
            preload_hint_part: None,
            preload_hint_type: PreloadHintType::default(),
            preload_hint_byte_range_start: None,
            preload_hint_byte_range_length: None,
            can_skip_until: None,
            can_block_reload: true,
            sc_extra_attrs: Vec::new(),
            pi_extra_attrs: Vec::new(),
            ph_extra_attrs: Vec::new(),
            other_preload_hints: Vec::new(),
            hold_back: None,
            can_skip_dateranges: false,
        }
    }
}

#[cfg(test)]
#[path = "lib/tests.rs"]
mod tests;
