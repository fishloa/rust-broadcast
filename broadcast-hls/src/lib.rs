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
    AttributeListError, ClientAttrNameError, CustomTagNameError, DateRangeError, Error, Result,
};
pub use lines::{DateRangeLine, ExtinfLine, PlaylistLines, PlaylistSignature};
pub use options::ParseOptions;
pub use seq::{MediaSequence, PartIndex};

use alloc::collections::BTreeMap;
use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use core::time::Duration;

use broadcast_common::hex::hex_encode;
use broadcast_core::cenc::CencScheme;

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
            AttrValue::bare(format!("0x{}", hex_encode(kid)))?,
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
}

impl ParseDiagnosticKind {
    /// The kind's stable lowercase label.
    pub fn name(&self) -> &'static str {
        match self {
            Self::InvalidProgramDateTime => "invalid_program_date_time",
            Self::DanglingSegmentTags => "dangling_segment_tags",
            Self::DateRangeWithoutStartDate => "date_range_without_start_date",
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
    /// segment, if any) currently in that Rendition (REQUIRED).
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
    /// attribute is absent.
    pub recently_removed_daterange_ids: Vec<String>,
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
    pub map: Option<MapTag>,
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
    pub fn with_map(mut self, map: MapTag) -> Self {
        self.map = Some(map);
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
/// (RFC 8216bis §4.4.6.4: "Each ... tag MUST contain either a VALUE or URI
/// attribute, but not both").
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
                .map_err(|_| crate::Error::HlsParse {
                    line_no: 0,
                    line: trimmed.to_string(),
                    reason: "EXT-X-PROGRAM-DATE-TIME value is not a valid date/time".to_string(),
                })?
                .timestamp()
        } else {
            return Err(crate::Error::HlsParse {
                line_no: 0,
                line: trimmed.to_string(),
                reason: "EXT-X-PROGRAM-DATE-TIME value is not a valid ISO 8601 date/time"
                    .to_string(),
            });
        };
        let ms = ts.as_millisecond();
        let ts = jiff::Timestamp::from_millisecond(ms).map_err(|_| crate::Error::HlsParse {
            line_no: 0,
            line: trimmed.to_string(),
            reason: "EXT-X-PROGRAM-DATE-TIME value is out of range".to_string(),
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
    pub map: Option<MapTag>,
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
    /// serialised, empty for a playlist built in code.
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
    /// (RFC 8216bis §4.4.3.8). MUST be at least `3 × part_target`; the
    /// renderer raises it to that floor if a smaller value is supplied.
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
    /// (RFC 8216bis §4.4.3.8) — enumerated-string `YES` if the server can
    /// produce Playlist Delta Updates (§6.2.5.1) that skip older
    /// `#EXT-X-DATERANGE` tags in addition to Media Segments. REQUIRES the
    /// presence of [`Self::can_skip_until`]; the renderer suppresses this
    /// attribute when that field is `None` regardless of this value.
    pub can_skip_dateranges: bool,
}

impl LowLatencyConfig {
    /// The `PART-HOLD-BACK` value actually rendered: at least
    /// `3 × part_target` per RFC 8216bis §4.4.3.8, even if
    /// [`Self::part_hold_back`] is smaller. When [`Self::part_target`] is
    /// `None` there is no floor to compute, so [`Self::part_hold_back`] is
    /// returned as given: a playlist without Partial Segments may still carry
    /// the attribute so its `#EXT-X-SERVER-CONTROL` equals the other Media
    /// Playlists' (RFC 8216bis §6.2.4).
    pub fn effective_part_hold_back(&self) -> Option<DecimalSeconds> {
        let Some(part_target) = self.part_target else {
            return self.part_hold_back;
        };
        let floor = HOLD_BACK_PART_TARGETS * part_target.get();
        // `floor` and `self.part_hold_back.get()` are both finite and
        // non-negative, so their max is too.
        Some(DecimalSeconds::new_unchecked(
            self.part_hold_back
                .map_or(floor, |phb| phb.get().max(floor)),
        ))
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
            hold_back: None,
            can_skip_dateranges: false,
        }
    }
}

// ---------------------------------------------------------------------------
// Protocol Version Compatibility — RFC 8216bis §8 (issue #871).
//
// Source of truth: `private/specs-verified/hls/ietf/rfc8216bis-version-compatibility.md`, a twice-verified
// transcription of §8 from draft-pantos-hls-rfc8216bis-22. One named
// constant per row of that table, cited by row number. `#EXT-X-VERSION` is
// always `max()` over the minimums the playlist's actual content triggers —
// never a value picked ahead of time and baked in (the bug this issue
// fixes: a low-latency origin unconditionally declaring 9 when nothing it
// emits requires more than 6, forcing every client on 6/7/8 to refuse a
// stream it could have played).
// ---------------------------------------------------------------------------

/// §8 row 2 (Media Playlist): the `IV` attribute of `EXT-X-KEY`.
const VERSION_KEY_IV: u8 = 2;
/// §8 row 3 (Media Playlist): a floating-point `EXTINF` duration.
const VERSION_FLOAT_EXTINF: u8 = 3;
/// §8 row 4 (Media Playlist): `EXT-X-BYTERANGE`, or `EXT-X-I-FRAMES-ONLY`.
const VERSION_BYTERANGE_OR_IFRAMES_ONLY: u8 = 4;
/// §8 row 5 (Media Playlist): `EXT-X-KEY` with `METHOD=SAMPLE-AES`, or its
/// `KEYFORMAT`/`KEYFORMATVERSIONS` attributes, or `EXT-X-MAP` **together
/// with** `EXT-X-I-FRAMES-ONLY`. (`EXT-X-MAP` alone, without
/// `EXT-X-I-FRAMES-ONLY`, needs [`VERSION_MAP_WITHOUT_IFRAMES_ONLY`] = 6
/// instead — the row-6 note in `private/specs-verified/hls/ietf/rfc8216bis-version-compatibility.md`.)
const VERSION_SAMPLE_AES_OR_KEYFORMAT_OR_MAP_WITH_IFRAMES_ONLY: u8 = 5;
/// §8 row 6 (Media Playlist): `EXT-X-MAP` in a playlist that does *not* also
/// carry `EXT-X-I-FRAMES-ONLY`.
const VERSION_MAP_WITHOUT_IFRAMES_ONLY: u8 = 6;
/// §8 row 7 (Multivariant Playlist): a `"SERVICE"` value for the
/// `INSTREAM-ID` attribute of `EXT-X-MEDIA`.
const VERSION_MEDIA_SERVICE_INSTREAM_ID: u8 = 7;
/// §8 row 8 (any Playlist): variable substitution.
const VERSION_VARIABLE_SUBSTITUTION: u8 = 8;
/// §8 row 9 (any Playlist): `EXT-X-SKIP`.
const VERSION_SKIP: u8 = 9;
/// §8 row 10 (any Playlist): an `EXT-X-SKIP` that replaces
/// `EXT-X-DATERANGE` tags in a Playlist Delta Update — its
/// `RECENTLY-REMOVED-DATERANGES` attribute is non-empty.
const VERSION_SKIP_REPLACES_DATERANGE: u8 = 10;
/// §8 row 11 (any Playlist): `EXT-X-DEFINE` with a `QUERYPARAM` attribute.
const VERSION_DEFINE_QUERYPARAM: u8 = 11;
/// §8 row 12 (any Playlist): an attribute whose name starts with `"REQ-"`.
const VERSION_REQ_ATTRIBUTE: u8 = 12;
/// §8 row 13 (Multivariant Playlist): `EXT-X-MEDIA` with an `INSTREAM-ID`
/// attribute for a non-`CLOSED-CAPTIONS` `TYPE`.
const VERSION_MEDIA_INSTREAM_ID_NON_CC: u8 = 13;

/// RFC 8216bis §4.3's variable-substitution marker (`{$name}`, inside a
/// quoted-string attribute value or a URI) — §8 row 8's trigger. This is
/// *not* part of the version-compatibility transcription (that section
/// states only the rule, not the substitution grammar, which lives in a
/// different part of the spec) — it is a textual heuristic over the opaque
/// strings this crate already carries (`extra_tags`, segment/variant URIs),
/// not a modeled `EXT-X-DEFINE` parser.
const VARIABLE_SUBSTITUTION_MARKER: &str = "{$";

/// Fold `n` into the running maximum `v` — §8's rule is that the highest
/// version required by any single triggered feature governs the whole
/// Playlist.
fn bump_version(v: &mut Option<u8>, n: u8) {
    *v = Some(match *v {
        Some(m) => m.max(n),
        None => n,
    });
}

/// `true` if this duration **renders** as a floating-point `EXTINF` value
/// (§8 row 3).
///
/// Deliberately defined as "does [`format_extinf`] emit a decimal point",
/// not as a numeric property of `duration`, because §8 row 3 constrains what
/// the *playlist contains* — "A Media Playlist MUST indicate an
/// EXT-X-VERSION of 3 or higher if it contains: Floating-point EXTINF
/// duration values" — not what the in-memory type happens to be. Deriving
/// the predicate from the renderer makes the two impossible to diverge.
///
/// They previously did, in both directions, and both were spec violations:
///
/// - a whole `4.0` rendered as `#EXTINF:4.000,` — a floating-point value —
///   while this predicate (integer-millisecond) called it integral, so no
///   `EXT-X-VERSION` was emitted at all and a v1/v2 client was told the
///   playlist was compatible with it before meeting a float it cannot parse;
/// - a sub-millisecond `4.0004` rendered at full precision as
///   `#EXTINF:4.0004,` (correctly, since issue #872) while the same
///   millisecond-granular rounding still called it integral.
///
/// Note the modeling boundary this implies: a playlist *parsed* from text
/// that literally said `4.000` reports no row-3 requirement here, because
/// [`MediaPlaylist`] stores the numeric duration, not its original lexical
/// form — and this crate would re-render it as `4`. The claim is about the
/// playlist this crate emits, which is the one a client will actually read.
fn is_fractional_duration(duration: DecimalSeconds) -> bool {
    format_extinf(duration).contains('.')
}

/// `true` if `s` carries a variable-substitution reference (§8 row 8).
fn contains_variable_substitution(s: &str) -> bool {
    s.contains(VARIABLE_SUBSTITUTION_MARKER)
}

/// Scan a set of opaque, verbatim tag lines (a playlist's `extra_tags`) for
/// the §8 triggers that are attributes of tags this crate does not model as
/// struct fields: `EXT-X-KEY`'s `IV`/`METHOD`/`KEYFORMAT*` attributes (rows
/// 2 and 5), `EXT-X-MEDIA`'s `INSTREAM-ID` (rows 7 and 13 —
/// Multivariant-Playlist-only; harmless to scan on a Media Playlist's
/// `extra_tags` since that tag never legitimately appears there), and any
/// attribute name starting `REQ-` (row 12). Returns the max triggered
/// version, or `None`.
///
/// **Row 11 is handled here only for the raw-line path.** `EXT-X-DEFINE`
/// gained a typed representation in issue #872, so a *parsed* playlist's
/// `EXT-X-DEFINE` tags land in `defines` and never reach `extra_tags`;
/// relying on this scan alone would make row 11 silently stop firing for
/// every parsed or programmatically-built playlist. Both `computed_version`
/// impls therefore check the typed field, and the arm below is retained
/// purely for a caller who hand-pushes a verbatim tag line. `bump_version`
/// is a max, so the two paths cannot double-count or disagree.
///
///
/// **Row 12 now fires on typed tags too.** Unknown attributes on modeled tags
/// are retained since issue #884 (`extra_attrs` on every attribute-list-bearing
/// struct); the typed check in `any_typed_req_attr` and
/// `any_media_typed_req_attr` scans those fields so `REQ-` attributes reach
/// the version derivation whether they appear on a modeled or an unmodeled
/// tag.
fn scan_tag_lines_for_version(tags: &[String]) -> Option<u8> {
    let mut v: Option<u8> = None;
    for tag in tags {
        if let Some(rest) = tag.strip_prefix("#EXT-X-KEY:") {
            let (attrs, _quoted) = parse_attribute_list(rest);
            if attrs.contains_key("IV") {
                bump_version(&mut v, VERSION_KEY_IV);
            }
            if attrs.get("METHOD").map(String::as_str) == Some("SAMPLE-AES")
                || attrs.contains_key("KEYFORMAT")
                || attrs.contains_key("KEYFORMATVERSIONS")
            {
                bump_version(
                    &mut v,
                    VERSION_SAMPLE_AES_OR_KEYFORMAT_OR_MAP_WITH_IFRAMES_ONLY,
                );
            }
        } else if let Some(rest) = tag.strip_prefix("#EXT-X-DEFINE:") {
            // Row 11 via the *raw-line* path only. Since issue #872 a parsed
            // `EXT-X-DEFINE` lands in the typed `defines` field and never
            // reaches here, so this arm no longer covers the common case —
            // both `computed_version` impls check `defines` directly. It is
            // kept because a caller may still hand-push a verbatim tag line
            // into `extra_tags`, and `bump_version` is a max, so the two
            // paths cannot double-count or disagree.
            if parse_attribute_list(rest).0.contains_key("QUERYPARAM") {
                bump_version(&mut v, VERSION_DEFINE_QUERYPARAM);
            }
        } else if let Some(rest) = tag.strip_prefix("#EXT-X-MEDIA:") {
            let (attrs, _quoted) = parse_attribute_list(rest);
            if let Some(instream_id) = attrs.get("INSTREAM-ID") {
                if instream_id.starts_with("SERVICE") {
                    bump_version(&mut v, VERSION_MEDIA_SERVICE_INSTREAM_ID);
                }
                let is_closed_captions =
                    attrs.get("TYPE").map(String::as_str) == Some("CLOSED-CAPTIONS");
                if !is_closed_captions {
                    bump_version(&mut v, VERSION_MEDIA_INSTREAM_ID_NON_CC);
                }
            }
        }
        // Row 12 applies to ANY attribute-bearing tag, not just the three
        // handled above — scan every tag's attribute keys uniformly.
        if let Some(colon) = tag.find(':')
            && parse_attribute_list(&tag[colon + 1..])
                .0
                .keys()
                .any(|k| k.starts_with("REQ-"))
        {
            bump_version(&mut v, VERSION_REQ_ATTRIBUTE);
        }
    }
    v
}

/// Check whether any extra_attrs on any typed struct carry a `REQ-` prefix
/// (RFC 8216bis §8 row 12). `start` is Option<StartPoint>, `defines` is
/// `&[Define]`, `sd` is `&[SessionData]`, `sk` is `&[SessionKey]`,
/// `cs` is `Option<&ContentSteering>`, `variants` is `&[Variant]`,
/// `iframes` is `&[IFrameVariant]`.
///
/// AttributeName contains only uppercase letters per §4.2, so the `REQ-`
/// prefix match is case-sensitive.
fn any_typed_req_attr(
    start: Option<&StartPoint>,
    defines: &[Define],
    sd: &[SessionData],
    sk: &[SessionKey],
    cs: Option<&ContentSteering>,
    media: &[MediaRendition],
    variants: &[Variant],
    iframes: &[IFrameVariant],
) -> bool {
    let extra_attr_is_req = |attrs: &[(String, AttrValue)]| -> bool {
        attrs.iter().any(|(k, _)| k.starts_with("REQ-"))
    };
    if start.is_some_and(|s| extra_attr_is_req(&s.extra_attrs)) {
        return true;
    }
    if defines.iter().any(|d| {
        let attrs = match d {
            Define::Name { extra_attrs, .. } => extra_attrs,
            Define::Import { extra_attrs, .. } => extra_attrs,
            Define::QueryParam { extra_attrs, .. } => extra_attrs,
        };
        extra_attr_is_req(attrs)
    }) {
        return true;
    }
    if sd.iter().any(|s| extra_attr_is_req(&s.extra_attrs)) {
        return true;
    }
    if sk.iter().any(|s| extra_attr_is_req(&s.extra_attrs)) {
        return true;
    }
    if cs.is_some_and(|c| extra_attr_is_req(&c.extra_attrs)) {
        return true;
    }
    if media.iter().any(|m| extra_attr_is_req(&m.extra_attrs)) {
        return true;
    }
    if variants.iter().any(|v| extra_attr_is_req(&v.extra_attrs)) {
        return true;
    }
    if iframes.iter().any(|i| extra_attr_is_req(&i.extra_attrs)) {
        return true;
    }
    false
}

/// Check whether any extra_attrs on media-playlist-specific typed structs
/// carry a `REQ-` prefix: `MapTag` (in segments/open), `PartSpec`,
/// `RenditionReport`, `SkipInfo`, `LowLatencyConfig`.
fn any_media_typed_req_attr(
    segments: &[MediaSegment],
    open_segment: Option<&OpenSegment>,
    rendition_reports: &[RenditionReport],
    skip: Option<&SkipInfo>,
    low_latency: Option<&LowLatencyConfig>,
) -> bool {
    let extra_attr_is_req = |attrs: &[(String, AttrValue)]| -> bool {
        attrs.iter().any(|(k, _)| k.starts_with("REQ-"))
    };
    if segments.iter().any(|s| {
        s.map
            .as_ref()
            .is_some_and(|m| extra_attr_is_req(&m.extra_attrs))
            || s.parts.iter().any(|p| extra_attr_is_req(&p.extra_attrs))
    }) {
        return true;
    }
    if let Some(open) = open_segment
        && (open
            .map
            .as_ref()
            .is_some_and(|m| extra_attr_is_req(&m.extra_attrs))
            || open.parts.iter().any(|p| extra_attr_is_req(&p.extra_attrs)))
    {
        return true;
    }
    if rendition_reports
        .iter()
        .any(|r| extra_attr_is_req(&r.extra_attrs))
    {
        return true;
    }
    if skip.is_some_and(|s| extra_attr_is_req(&s.extra_attrs)) {
        return true;
    }
    if low_latency.is_some_and(|ll| {
        extra_attr_is_req(&ll.sc_extra_attrs)
            || extra_attr_is_req(&ll.pi_extra_attrs)
            || extra_attr_is_req(&ll.ph_extra_attrs)
    }) {
        return true;
    }
    false
}

/// Shared floor/clamp logic behind `MediaPlaylist`'s and `MasterPlaylist`'s
/// private `effective_version` methods: `explicit` (the public `version`
/// field) acts as a floor over `computed` (the derived minimum), raised —
/// never lowered — to it. `0` means "no explicit floor".
fn effective_version(explicit: u8, computed: Option<u8>) -> Option<u8> {
    match (explicit, computed) {
        (0, None) => None,
        (0, Some(m)) => Some(m),
        (e, None) => Some(e),
        (e, Some(m)) => Some(e.max(m)),
    }
}

impl MediaPlaylist {
    /// Compute the minimum `#EXT-X-VERSION` this playlist's actual content
    /// requires, per RFC 8216bis §8 (`private/specs-verified/hls/ietf/rfc8216bis-version-compatibility.md`).
    /// `None` means the playlist is fully compatible with version 1, which
    /// per §8's opening rule need not carry the tag at all.
    ///
    /// This is `max()` over every triggered rule — see the `VERSION_*`
    /// constants above for the rule → row mapping. [`Self::to_m3u8`] uses
    /// this (via the private `effective_version`) rather than blindly
    /// trusting [`Self::version`]; see that field's docs for how an
    /// explicit value interacts with this computed minimum.
    pub fn computed_version(&self) -> Option<u8> {
        let mut v: Option<u8> = None;

        // Rows 5/6: EXT-X-MAP, present either as a structured
        // MediaSegment/OpenSegment map, or (a caller that hasn't adopted
        // that field, e.g. a raw #EXT-X-MAP: line) in `extra_tags`.
        let has_map = self.segments.iter().any(|s| s.map.is_some())
            // The open segment's map renders only with low-latency on, so it
            // only counts then (audit BH-O3, #1111).
            || (self.low_latency.is_some()
                && self.open_segment.as_ref().is_some_and(|o| o.map.is_some()))
            || self.extra_tags.iter().any(|t| t.starts_with(EXT_X_MAP_PREFIX));
        if has_map {
            bump_version(
                &mut v,
                if self.iframes_only {
                    VERSION_SAMPLE_AES_OR_KEYFORMAT_OR_MAP_WITH_IFRAMES_ONLY
                } else {
                    VERSION_MAP_WITHOUT_IFRAMES_ONLY
                },
            );
        }

        // Row 4: EXT-X-BYTERANGE, or EXT-X-I-FRAMES-ONLY.
        if self.iframes_only || self.segments.iter().any(|s| s.byte_range.is_some()) {
            bump_version(&mut v, VERSION_BYTERANGE_OR_IFRAMES_ONLY);
        }

        // Row 3: floating-point EXTINF duration.
        if self
            .segments
            .iter()
            .any(|s| is_fractional_duration(s.duration))
        {
            bump_version(&mut v, VERSION_FLOAT_EXTINF);
        }

        // Rows 9/10: EXT-X-SKIP, optionally replacing EXT-X-DATERANGE.
        if let Some(skip) = &self.skip {
            bump_version(&mut v, VERSION_SKIP);
            if !skip.recently_removed_daterange_ids.is_empty() {
                bump_version(&mut v, VERSION_SKIP_REPLACES_DATERANGE);
            }
        }

        // Row 11: EXT-X-DEFINE with a QUERYPARAM attribute. Read from the
        // typed `defines` (issue #872) — before that, `EXT-X-DEFINE` was
        // unmodeled and this row could only be reached by string-scanning
        // `extra_tags`, which now never sees the tag at all.
        if self
            .defines
            .iter()
            .any(|d| matches!(d, Define::QueryParam { .. }))
        {
            bump_version(&mut v, VERSION_DEFINE_QUERYPARAM);
        }

        // Row 8: variable substitution, wherever this crate carries a URI
        // or tag verbatim. Every string field that can legitimately hold a
        // `{$var}` reference is scanned — a URI or attribute value the
        // caller supplied, whether it reached us as a modeled field or as
        // an opaque `extra_tags` line.
        if self
            .extra_tags
            .iter()
            .any(|t| contains_variable_substitution(t))
            || self
                .segments
                .iter()
                .any(|s| contains_variable_substitution(&s.uri))
            || self.media_playlist_typed_strings_use_substitution()
        {
            bump_version(&mut v, VERSION_VARIABLE_SUBSTITUTION);
        }

        // Rows 2/5/7/12/13: EXT-X-KEY's IV/METHOD/KEYFORMAT*, EXT-X-MEDIA's
        // INSTREAM-ID, and any REQ- attribute on *unmodeled* tags — none of
        // these tags has a modeled struct field in this crate, so `extra_tags`
        // remains the substrate for the first three. Row 12 on modeled tags
        // is now checked below via the typed extra_attrs scan (issue #884).
        // (Row 11 moved to the typed check above.)
        // Since audit BH-W5 (issue #1111) segment-defining tags live on
        // `MediaSegment::pre_tags`/`OpenSegment::pre_tags` instead of the
        // playlist-level block, so the scan must cover those too — an
        // `EXT-X-KEY` with `IV=` before segment 2 still triggers row 2.
        {
            let mut opaque_tags: Vec<&String> = self.extra_tags.iter().collect();
            opaque_tags.extend(self.segments.iter().flat_map(|s| &s.pre_tags));
            if let Some(open) = &self.open_segment {
                opaque_tags.extend(open.pre_tags.iter());
            }
            let owned: Vec<String> = opaque_tags.into_iter().cloned().collect();
            if let Some(m) = scan_tag_lines_for_version(&owned) {
                bump_version(&mut v, m);
            }
        }

        // Row 12: REQ- attribute on any typed struct — modeled tags that
        // carry extra_attrs fields since issue #884.
        if any_media_typed_req_attr(
            &self.segments,
            // Open-segment parts/map render only with low-latency on.
            self.open_segment
                .as_ref()
                .filter(|_| self.low_latency.is_some()),
            &self.rendition_reports,
            self.skip.as_ref(),
            self.low_latency.as_ref(),
        ) || any_typed_req_attr(
            self.start.as_ref(),
            &self.defines,
            &[],
            &[],
            None,
            &[],
            &[],
            &[],
        ) {
            bump_version(&mut v, VERSION_REQ_ATTRIBUTE);
        }

        v
    }

    /// Row 8 helper: does any *typed* string field of this Media Playlist
    /// carry a `{$var}` reference?
    ///
    /// Segment URIs are checked by the caller; this covers the rest of the
    /// places a URI or attribute value lives once it is modeled rather than
    /// left in `extra_tags` — `EXT-X-MAP`/`EXT-X-PART` URIs (typed since
    /// before #872) and the `EXT-X-DEFINE` values / preload-hint /
    /// rendition-report URIs. Missing one of these would under-declare the
    /// version for a playlist that genuinely uses substitution.
    fn media_playlist_typed_strings_use_substitution(&self) -> bool {
        let seg_strings = self.segments.iter().flat_map(|s| {
            s.map
                .iter()
                .map(|m| &m.uri)
                .chain(s.parts.iter().map(|p| &p.uri))
        });
        let open_strings = self.open_segment.iter().flat_map(|o| {
            o.map
                .iter()
                .map(|m| &m.uri)
                .chain(o.parts.iter().map(|p| &p.uri))
        });
        let define_values = self.defines.iter().filter_map(|d| match d {
            Define::Name { value, .. } => Some(value),
            _ => None,
        });
        let report_uris = self.rendition_reports.iter().map(|r| &r.uri);
        let preload = self
            .low_latency
            .iter()
            .filter_map(|ll| ll.preload_hint_part.as_ref());

        seg_strings
            .chain(open_strings)
            .chain(define_values)
            .chain(report_uris)
            .chain(preload)
            .any(|s| contains_variable_substitution(s))
    }

    /// The `#EXT-X-VERSION` value actually rendered by [`Self::to_m3u8`]:
    /// [`Self::computed_version`], raised — never lowered — to
    /// [`Self::version`] when that field carries a nonzero explicit floor.
    /// See [`Self::version`]'s docs for the full rule.
    fn effective_version(&self) -> Option<u8> {
        effective_version(self.version, self.computed_version())
    }
}

/// The `KEYFORMAT` an `#EXT-X-KEY` with no `KEYFORMAT` attribute implies
/// (RFC 8216 §4.3.2.4).
pub const KEYFORMAT_IDENTITY: &str = "identity";

/// An `#EXT-X-KEY` tag (RFC 8216 §4.3.2.4): the same attribute set as
/// [`SessionKey`], with `METHOD=NONE` allowed.
pub type MediaKey = SessionKey;

const EXT_X_KEY_PREFIX: &str = "#EXT-X-KEY:";

const EXT_X_MAP_PREFIX: &str = "#EXT-X-MAP:";

/// The `#EXT-X-MAP:<attribute-list>` value `rest` of line `line_no`
/// (RFC 8216bis §4.4.4.5).
fn parse_map_tag(rest: &str, line_no: usize, line: &str) -> Result<MapTag> {
    let (attrs, quoted) = attributes_strict(rest)?;
    let uri = require_attr(&attrs, "URI", line_no, line, "EXT-X-MAP")?;
    let byte_range = match attrs.get("BYTERANGE") {
        Some(v) => Some(SubRange::parse(v, line_no, line)?),
        None => None,
    };
    let extra_attrs = filter_extra_attrs(&attrs, &["URI", "BYTERANGE"], &quoted)?;
    Ok(MapTag {
        uri,
        byte_range,
        extra_attrs,
    })
}

/// Which of the two kinds of Playlist a text is (RFC 8216bis §4.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PlaylistKind {
    /// A Multivariant Playlist, read by [`MasterPlaylist::parse`].
    Multivariant,
    /// A Media Playlist, read by [`MediaPlaylist::parse`].
    Media,
}

impl PlaylistKind {
    /// Which kind `input` is: a Multivariant Playlist when any line carries
    /// a `#EXT-X-STREAM-INF` or `#EXT-X-I-FRAME-STREAM-INF` tag, which only a
    /// Multivariant Playlist may carry (RFC 8216bis §4.4.6.2, §4.4.6.5),
    /// otherwise a Media Playlist. It parses nothing and applies no
    /// [`crate::limits::Limits`], so it answers for input either parse would
    /// reject; [`PlaylistSignature::of`] says when the text signals neither
    /// kind.
    pub fn of(input: &str) -> Self {
        match PlaylistSignature::of(input) {
            PlaylistSignature::Multivariant | PlaylistSignature::Both => Self::Multivariant,
            _ => Self::Media,
        }
    }

    /// The RFC 8216bis §4.1 name of the kind.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Multivariant => "Multivariant Playlist",
            Self::Media => "Media Playlist",
        }
    }
}

broadcast_core::impl_spec_display!(PlaylistKind);

/// The playlist-level tag that declares an I-frame-only Media Playlist
/// (RFC 8216 §4.3.3.6).
const EXT_X_IFRAMES_ONLY_TAG: &str = "#EXT-X-I-FRAMES-ONLY";

fn key_format_of(key: &MediaKey) -> &str {
    key.keyformat.as_deref().unwrap_or(KEYFORMAT_IDENTITY)
}

#[derive(Default)]
struct KeyState {
    identity: Option<MediaKey>,
    others: BTreeMap<String, MediaKey>,
}

impl KeyState {
    fn apply_tags(&mut self, tags: &[String]) -> Result<()> {
        self.apply_tags_with_source(tags, &mut None)
    }

    /// [`Self::apply_tags`], recording in `source` the wire line of the last
    /// identity-`KEYFORMAT` tag applied (`None` once `METHOD=NONE` clears it).
    fn apply_tags_with_source(
        &mut self,
        tags: &[String],
        source: &mut Option<String>,
    ) -> Result<()> {
        for tag in tags {
            let Some(rest) = tag.strip_prefix(EXT_X_KEY_PREFIX) else {
                continue;
            };
            let key = parse_media_key(rest, 0, tag)?;
            if key.method != EncryptionMethod::None && key.uri.is_none() {
                return Err(Error::KeyWithoutUri { method: key.method });
            }
            if key.method == EncryptionMethod::None {
                self.identity = None;
                self.others.clear();
                *source = None;
            } else if key_format_of(&key) == KEYFORMAT_IDENTITY {
                self.identity = Some(key);
                *source = Some(tag.clone());
            } else {
                self.others.insert(key_format_of(&key).to_string(), key);
            }
        }
        Ok(())
    }

    fn effective(&self) -> Result<Option<MediaKey>> {
        if let Some(key) = &self.identity {
            return Ok(Some(key.clone()));
        }
        match self.others.keys().next() {
            Some(keyformat) => Err(Error::UnsupportedKeyFormat {
                keyformat: keyformat.clone(),
            }),
            None => Ok(None),
        }
    }
}

impl MediaPlaylist {
    /// The `#EXT-X-KEY` in effect for each closed segment (RFC 8216
    /// §4.3.2.4): a tag applies to the segment it precedes and every later
    /// segment until the next `#EXT-X-KEY` with the same `KEYFORMAT` or a
    /// `METHOD` of `NONE` (RFC 8216bis §4.4.4.4), which ends every key
    /// format. Only the `identity` `KEYFORMAT` (absent means identity)
    /// participates; `METHOD=NONE` yields `None`.
    ///
    /// # Errors
    /// [`Error::KeyWithoutUri`] for a non-`NONE` key with no `URI`;
    /// [`Error::UnsupportedKeyFormat`] for a segment to which only
    /// non-identity key formats apply; [`Error::HlsParse`] for a malformed
    /// `#EXT-X-KEY`.
    pub fn segment_keys(&self) -> Result<Vec<Option<MediaKey>>> {
        self.segment_key_results()?.into_iter().collect()
    }

    /// Every `#EXT-X-MAP` line of the Media Playlist text `input`, in written
    /// order, with the identity-`KEYFORMAT` `#EXT-X-KEY` in effect at that
    /// line: `None` when the Media Initialization Section is not encrypted
    /// (RFC 8216bis §4.4.4.4, §4.4.4.5: a key tag applies to an `#EXT-X-MAP`
    /// only when it precedes it).
    ///
    /// It reads the text, not a parsed [`MediaPlaylist`], because the parse
    /// keeps neither the order of an `#EXT-X-KEY` and an `#EXT-X-MAP` written
    /// before the same segment nor a map line restating the map in effect.
    /// Each line is read on its own: a key line this crate cannot use (a
    /// malformed one, one with no `URI`, or one only in another `KEYFORMAT`)
    /// leaves the key in effect unchanged, `METHOD=NONE` clears it, and a
    /// malformed map line is left out.
    pub fn keys_at_maps(input: &str) -> Vec<(MapTag, Option<MediaKey>)> {
        let mut current: Option<MediaKey> = None;
        let mut maps = Vec::new();
        for (idx, raw_line) in input.lines().enumerate() {
            let line = raw_line.trim();
            if raw_line.starts_with(EXT_X_KEY_PREFIX) {
                let mut state = KeyState::default();
                if state.apply_tags(&[line.to_string()]).is_ok()
                    && let Ok(key) = state.effective()
                {
                    current = key;
                }
            } else if let Some(rest) = raw_line.strip_prefix(EXT_X_MAP_PREFIX)
                && let Ok(map) = parse_map_tag(rest.trim_end(), idx + 1, line)
            {
                maps.push((map, current.clone()));
            }
        }
        maps
    }

    /// Like [`Self::segment_keys`], but a segment to which only
    /// non-identity key formats apply yields its own
    /// [`Error::UnsupportedKeyFormat`] entry instead of failing the whole
    /// playlist, so the clear segments after a `METHOD=NONE` stay usable.
    ///
    /// # Errors
    /// [`Error::KeyWithoutUri`] or [`Error::HlsParse`] for a malformed
    /// `#EXT-X-KEY`, which no segment can be resolved around.
    pub fn segment_key_results(&self) -> Result<Vec<Result<Option<MediaKey>>>> {
        let mut state = KeyState::default();
        let mut keys = Vec::with_capacity(self.segments.len());
        for seg in &self.segments {
            state.apply_tags(&seg.pre_tags)?;
            keys.push(state.effective());
        }
        Ok(keys)
    }

    /// Check that the `#EXT-X-KEY` tags up to segment `index` are well formed
    /// (RFC 8216 §4.3.2.4), so a render never writes a key line `segment_keys`
    /// would refuse. The line itself is written from
    /// [`MediaSegment::pre_tags`], its one copy.
    ///
    /// # Errors
    ///
    /// [`Error::SegmentIndexOutOfRange`] when the playlist has no segment at
    /// `index`, and the key errors of [`Self::segment_keys`].
    fn validate_keys(&self, index: usize) -> Result<()> {
        let len = self.segments.len();
        self.segments
            .get(index)
            .ok_or(Error::SegmentIndexOutOfRange { index, len })?;
        let mut state = KeyState::default();
        for seg in &self.segments[..=index] {
            state.apply_tags(&seg.pre_tags)?;
        }
        Ok(())
    }

    /// The key in effect for the open (in-progress) segment, if any, under
    /// the same rules as [`Self::segment_keys`].
    ///
    /// # Errors
    /// As [`Self::segment_keys`].
    pub fn open_segment_key(&self) -> Result<Option<MediaKey>> {
        let mut state = KeyState::default();
        for seg in &self.segments {
            state.apply_tags(&seg.pre_tags)?;
        }
        if let Some(open) = &self.open_segment {
            state.apply_tags(&open.pre_tags)?;
        }
        state.effective()
    }
}

impl MediaPlaylist {
    /// Render this media playlist as an RFC 8216 `#EXTM3U` string.
    ///
    /// Emits `#EXT-X-DISCONTINUITY-SEQUENCE:<n>` after the media-sequence
    /// header when `discontinuity_sequence > 0` (RFC 8216 §4.3.3.3), and
    /// `#EXT-X-DISCONTINUITY` immediately before the `#EXTINF` of every
    /// segment whose [`MediaSegment::discontinuous`] flag is `true`
    /// (RFC 8216 §4.3.2.3).
    ///
    /// When [`Self::iframes_only`] is `true`, emits `#EXT-X-I-FRAMES-ONLY`
    /// (RFC 8216 §4.3.3.6) in the header block; the version this (and every
    /// other triggering feature) requires is derived by
    /// [`Self::computed_version`] (see the module's "Protocol version
    /// derivation" docs, issue #871) — omitted entirely when nothing in the
    /// playlist triggers a version requirement.
    ///
    /// # Errors
    ///
    /// A field this crate renders inside an RFC 8216 §4.2 quoted-string or
    /// as a URI (a segment/part/map URI, a `#EXT-X-DEFINE` `NAME`/`VALUE`,
    /// a `KEYFORMAT`/`SERVER-URI`, …) that contains `"`, CR or LF is
    /// rejected before any of it reaches the output (audit BH-W7, issue
    /// #1111) — those three characters are forbidden in a quoted-string and
    /// would let a value inject a tag line into the playlist. This renderer
    /// is the guard: it rejects such a value before a single byte of output
    /// is produced, whether the playlist came from `parse` (whose fields are
    /// already wire-valid) or was assembled by hand through the public
    /// fields.
    pub fn to_m3u8(&self) -> Result<String> {
        let mut s = self.render_header()?;
        for index in 0..self.segments.len() {
            s.push_str(&self.render_segment(index)?);
        }
        s.push_str(&self.render_endlist()?);
        Ok(s)
    }

    /// Render the header block of this Media Playlist — everything from
    /// `#EXTM3U` through the playlist-level tags, ending just before the first
    /// segment. Together with `Σ` [`Self::render_segment`] and
    /// [`Self::render_endlist`] this is exactly [`Self::to_m3u8`].
    ///
    /// An append-only writer must **pin [`Self::version`]** to the value the
    /// finished playlist will declare (or, equivalently, to at least
    /// [`Self::computed_version`] over the whole playlist). The effective
    /// version is derived from every segment, so leaving `version` at `0`
    /// lets a later segment that triggers a §8 row change the header a writer
    /// already emitted. With `version` pinned, the header and each
    /// `render_segment(i)` are stable as segments are appended.
    ///
    /// # Errors
    ///
    /// As [`Self::to_m3u8`] for the header's own fields.
    pub fn render_header(&self) -> Result<String> {
        validate_tag_body("playlist-level extra tag", &self.extra_tags)?;
        let mut s = String::new();
        s.push_str("#EXTM3U\n");
        if let Some(version) = self.effective_version() {
            s.push_str(&format!("#EXT-X-VERSION:{version}\n"));
        }
        // #EXT-X-I-FRAMES-ONLY (RFC 8216 §4.3.3.6). A parsed declaration keeps
        // its wire line in `extra_tags` too, so that opaque copy is dropped
        // rather than written twice (issue #4214).
        if self.iframes_only {
            s.push_str(EXT_X_IFRAMES_ONLY_TAG);
            s.push('\n');
        }
        // §4.4.2 tags (valid in either playlist type) — RFC 8216bis
        // §4.4.2.1/.2/.3 (issue #872).
        if self.independent_segments {
            s.push_str("#EXT-X-INDEPENDENT-SEGMENTS\n");
        }
        for def in &self.defines {
            push_define_line(&mut s, def)?;
        }
        if let Some(start) = &self.start {
            push_start_line(&mut s, start);
        }
        s.push_str(&format!("#EXT-X-TARGETDURATION:{}\n", self.target_duration));
        s.push_str(&format!("#EXT-X-MEDIA-SEQUENCE:{}\n", self.msn));
        if self.discontinuity_sequence > 0 || self.always_emit_discontinuity_sequence {
            s.push_str(&format!(
                "#EXT-X-DISCONTINUITY-SEQUENCE:{}\n",
                self.discontinuity_sequence
            ));
        }
        // §4.4.3.5 (issue #872).
        if let Some(pt) = self.playlist_type {
            s.push_str(&format!("#EXT-X-PLAYLIST-TYPE:{}\n", pt.name()));
        }

        // Low-Latency HLS header directives (RFC 8216bis §4.4.3.7/§4.4.3.8),
        // opt-in via `low_latency`.
        if let Some(ll) = &self.low_latency {
            // #EXT-X-SERVER-CONTROL — CAN-BLOCK-RELOAD (the actual value,
            // not always YES) + PART-HOLD-BACK (>= 3x part-target, enforced
            // by effective_part_hold_back) + optional HOLD-BACK +
            // optional CAN-SKIP-UNTIL + optional CAN-SKIP-DATERANGES
            // (RFC 8216bis §4.4.3.8). PART-HOLD-BACK is REQUIRED only if the
            // Playlist contains #EXT-X-PART-INF, so it renders only when
            // present (audit BH-W3, issue #1111): a SERVER-CONTROL-only
            // playlist must not fabricate PART-HOLD-BACK=0.
            s.push_str(&format!(
                "#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD={}",
                if ll.can_block_reload { "YES" } else { "NO" },
            ));
            if let Some(phb) = ll.part_hold_back.and(ll.effective_part_hold_back()) {
                s.push_str(&format!(",PART-HOLD-BACK={}", format_secs(phb)));
            }
            if let Some(hb) = ll.hold_back {
                s.push_str(&format!(",HOLD-BACK={}", format_secs(hb)));
            }
            if let Some(csu) = ll.can_skip_until {
                s.push_str(&format!(",CAN-SKIP-UNTIL={}", format_secs(csu)));
                if ll.can_skip_dateranges {
                    s.push_str(",CAN-SKIP-DATERANGES=YES");
                }
            }
            render_attribute_list(&mut s, &ll.sc_extra_attrs);
            s.push('\n');
            // #EXT-X-PART-INF — the part-target duration, rendered only when
            // a part target exists (audit BH-W3: previously always emitted,
            // rendering a bogus PART-TARGET=0 for a no-parts playlist).
            if let Some(part_target) = ll.part_target {
                s.push_str(&format!(
                    "#EXT-X-PART-INF:PART-TARGET={}",
                    format_secs(part_target),
                ));
                render_attribute_list(&mut s, &ll.pi_extra_attrs);
                s.push('\n');
            } else if !ll.pi_extra_attrs.is_empty() {
                s.push_str("#EXT-X-PART-INF:");
                let mark = s.len();
                render_attribute_list(&mut s, &ll.pi_extra_attrs);
                s.remove(mark);
                s.push('\n');
            }
        }

        // #EXT-X-SKIP (RFC 8216bis §4.4.5.2) — a Playlist Delta Update marker
        // standing in for the segments/tags before the Skip Boundary.
        if let Some(skip) = &self.skip {
            for id in &skip.recently_removed_daterange_ids {
                validate_quoted_string(id, "EXT-X-SKIP RECENTLY-REMOVED-DATERANGES id")?;
                if id.contains('\t') {
                    return Err(Error::InvalidQuotedString {
                        what: "EXT-X-SKIP RECENTLY-REMOVED-DATERANGES id".to_string(),
                        bad_char: '\t',
                        value: id.clone(),
                    });
                }
            }
            s.push_str(&format!(
                "#EXT-X-SKIP:SKIPPED-SEGMENTS={}",
                skip.skipped_segments
            ));
            if !skip.recently_removed_daterange_ids.is_empty() {
                s.push_str(&format!(
                    ",RECENTLY-REMOVED-DATERANGES=\"{}\"",
                    skip.recently_removed_daterange_ids.join("\t")
                ));
            }
            render_attribute_list(&mut s, &skip.extra_attrs);
            s.push('\n');
        }

        // An I-frame-only declaration also renders from its typed flag above,
        // so a parsed one is not written twice (issue #4214).
        for tag in declarations_without_a_typed_copy(&self.extra_tags, self.iframes_only) {
            s.push_str(&tag);
            s.push('\n');
        }

        Ok(s)
    }

    /// Render one Media Segment record — its segment-scoped tags, the
    /// discontinuity/map/bitrate/PDT tags that apply to it, `#EXTINF`, its
    /// `#EXT-X-BYTERANGE` and its URI line. This is the unit an append-only
    /// writer appends; [`Self::to_m3u8`] is the concatenation.
    ///
    /// A hand-built segment is rendered as the model holds it: one with no
    /// tags at all is just its `#EXTINF` and URI, and no timing or other
    /// tag is required of it. A key tag in [`MediaSegment::pre_tags`] is
    /// written verbatim, once, where the segment carries it.
    ///
    /// # Errors
    ///
    /// [`Error::SegmentIndexOutOfRange`] when the playlist has no segment at
    /// `index`, plus the field-validation errors of [`Self::to_m3u8`].
    pub fn render_segment(&self, index: usize) -> Result<String> {
        let len = self.segments.len();
        let seg = self
            .segments
            .get(index)
            .ok_or(Error::SegmentIndexOutOfRange { index, len })?;
        let i = index;
        validate_tag_body("segment pre-tag", &seg.pre_tags)?;
        validate_uri(&seg.uri, "segment URI")?;
        if let Some(title) = &seg.title {
            validate_quoted_string(title, "EXTINF title")?;
        }
        let mut s = String::new();
        // Segment-scoped tags in their original position (audit BH-W5).
        // A key tag is written from its one copy here, and its program date
        // time from the typed copy below (issues #4214, #4215).
        self.validate_keys(i)?;
        let pdt_line = seg
            .program_date_time
            .as_ref()
            .map(|pdt| format!("#EXT-X-PROGRAM-DATE-TIME:{pdt}"));
        for tag in &seg.pre_tags {
            if pdt_line.as_ref() == Some(tag) {
                continue;
            }
            s.push_str(tag);
            s.push('\n');
        }
        if seg.discontinuous {
            s.push_str("#EXT-X-DISCONTINUITY\n");
        }
        // #EXT-X-MAP (RFC 8216bis §4.4.4.5) — emitted only when it
        // changes from the previous segment's map, since the tag
        // applies "until the next EXT-X-MAP or the end of the Playlist".
        let prev_map = if i == 0 {
            None
        } else {
            self.segments[i - 1].map.as_ref()
        };
        if seg.map.as_ref() != prev_map
            && let Some(map) = &seg.map
        {
            push_map_line(&mut s, map)?;
        }
        // #EXT-X-BITRATE (RFC 8216bis §4.4.4.8, issue #872) — same
        // carry-forward + dedup-render rule as #EXT-X-MAP above.
        let prev_bitrate = if i == 0 {
            None
        } else {
            self.segments[i - 1].bitrate
        };
        if seg.bitrate != prev_bitrate
            && let Some(kbps) = seg.bitrate
        {
            s.push_str(&format!("#EXT-X-BITRATE:{kbps}\n"));
        }
        // #EXT-X-PROGRAM-DATE-TIME (§4.4.4.6) applies to this segment and
        // MUST precede its first #EXT-X-PART (§4.4.4.9); it follows
        // DISCONTINUITY/MAP/BITRATE, the conventional order.
        if let Some(pdt) = &seg.program_date_time {
            s.push_str(&format!("#EXT-X-PROGRAM-DATE-TIME:{pdt}\n"));
        }
        // LL-HLS partial segments precede the parent's #EXTINF
        // (RFC 8216bis §4.4.4.9), rendered only for a low-latency playlist.
        if self.low_latency.is_some() {
            for part in &seg.parts {
                push_part_line(&mut s, part)?;
            }
        }
        // #EXT-X-GAP (RFC 8216bis §4.4.4.7, issue #872) — applies to
        // exactly this segment; rendered immediately before its #EXTINF.
        if seg.gap {
            s.push_str("#EXT-X-GAP\n");
        }
        // Format with exactly 3 decimal places per RFC 8216 examples.
        match &seg.title {
            Some(title) => {
                validate_quoted_string(title, "EXTINF title")?;
                s.push_str(&format!(
                    "#EXTINF:{},{title}\n",
                    format_extinf(seg.duration)
                ));
            }
            None => {
                s.push_str(&format!("#EXTINF:{},\n", format_extinf(seg.duration)));
            }
        }
        // #EXT-X-BYTERANGE (RFC 8216bis §4.4.4.2) — after EXTINF, before
        // the URI it applies to.
        if let Some(br) = &seg.byte_range {
            s.push_str(&format!("#EXT-X-BYTERANGE:{}\n", br.render()));
        }
        s.push_str(&seg.uri);
        s.push('\n');
        Ok(s)
    }

    /// Render the trailing block of this Media Playlist: the open (live-edge)
    /// segment if any, the LL-HLS preload hint and rendition reports, and
    /// `#EXT-X-ENDLIST` when [`Self::endlist`] is set. For a closed, non-LL
    /// playlist this is just the `#EXT-X-ENDLIST` line, and it is empty when
    /// there is no endlist; an LL-HLS playlist without an endlist still has
    /// its trailing hints/reports here, so the
    /// `header + Σ segment + endlist == to_m3u8` identity holds for it too.
    ///
    /// # Errors
    ///
    /// As [`Self::to_m3u8`] for the trailing block's own fields.
    pub fn render_endlist(&self) -> Result<String> {
        let mut s = String::new();
        if let Some(open) = &self.open_segment {
            validate_tag_body("open-segment pre-tag", &open.pre_tags)?;
        }
        for report in &self.rendition_reports {
            validate_uri(&report.uri, "EXT-X-RENDITION-REPORT URI")?;
        }
        if let Some(ll) = &self.low_latency
            && let Some(uri) = &ll.preload_hint_part
        {
            validate_uri(uri, "EXT-X-PRELOAD-HINT URI")?;
        }

        // The in-progress (open) segment at the live edge — its parts are
        // known but it has not yet closed, so it carries no #EXTINF/URI
        // (RFC 8216bis §4.4.4.9). Its parts are rendered only for a
        // low-latency playlist (same opt-in gating as the closed segments'
        // parts above), but its segment-scoped pre-tags are always rendered
        // (audit BH-W5, issue #1111): the parse side only accumulates them
        // into an open segment when lines remain after the last URI, and
        // dropping them there would be the round-trip loss BH-W5 fixes.
        if let Some(open) = &self.open_segment {
            // `pre_tags` is the full verbatim list; the lines that followed a
            // part are positioned by `trailing_tags`, so a key rotation stays
            // between the parts it separates. The rest render first, in the
            // same tag order a closed segment's record uses
            // (`render_segment`, issue #3931).
            let mut positions: Vec<Option<usize>> = Vec::new();
            positions.resize(open.pre_tags.len(), None);
            for tag in &open.trailing_tags {
                if let Some(slot) = positions.get_mut(tag.pre_tag_index) {
                    *slot = Some(tag.parts_before);
                }
            }
            for (index, tag) in open.pre_tags.iter().enumerate() {
                if positions[index].is_none() {
                    s.push_str(tag);
                    s.push('\n');
                }
            }
            if open.discontinuous {
                s.push_str("#EXT-X-DISCONTINUITY\n");
            }
            if self.low_latency.is_some() {
                // Same dedup-vs-previous rule as the closed segments' loop
                // above: `#EXT-X-MAP` applies until a new one is seen, so
                // only emit it here if it differs from the last *closed*
                // segment's map (or there were no closed segments at all).
                let prev_map = self.segments.last().and_then(|s| s.map.as_ref());
                if open.map.as_ref() != prev_map
                    && let Some(map) = &open.map
                {
                    push_map_line(&mut s, map)?;
                }
                // PDT precedes the open segment's first #EXT-X-PART (§4.4.4.9).
                if let Some(pdt) = &open.program_date_time {
                    s.push_str(&format!("#EXT-X-PROGRAM-DATE-TIME:{pdt}\n"));
                }
                for (idx, part) in open.parts.iter().enumerate() {
                    for (index, tag) in open.pre_tags.iter().enumerate() {
                        if positions[index] == Some(idx) {
                            s.push_str(tag);
                            s.push('\n');
                        }
                    }
                    push_part_line(&mut s, part)?;
                }
                for (index, tag) in open.pre_tags.iter().enumerate() {
                    if positions[index].is_some_and(|at| at >= open.parts.len()) {
                        s.push_str(tag);
                        s.push('\n');
                    }
                }
            } else {
                if let Some(pdt) = &open.program_date_time {
                    s.push_str(&format!("#EXT-X-PROGRAM-DATE-TIME:{pdt}\n"));
                }
                for (index, tag) in open.pre_tags.iter().enumerate() {
                    if positions[index].is_some() {
                        s.push_str(tag);
                        s.push('\n');
                    }
                }
            }
        }

        // LL-HLS preload hint for the next not-yet-available part or map
        // (RFC 8216bis §4.4.5.3) — after the segment list, before ENDLIST.
        if let Some(ll) = &self.low_latency
            && let Some(uri) = &ll.preload_hint_part
        {
            s.push_str(&format!(
                "#EXT-X-PRELOAD-HINT:TYPE={},URI=\"{uri}\"",
                ll.preload_hint_type.name(),
            ));
            if let Some(start) = ll.preload_hint_byte_range_start {
                s.push_str(&format!(",BYTERANGE-START={start}"));
            }
            if let Some(len) = ll.preload_hint_byte_range_length {
                s.push_str(&format!(",BYTERANGE-LENGTH={len}"));
            }
            render_attribute_list(&mut s, &ll.ph_extra_attrs);
            s.push('\n');
        }

        // #EXT-X-RENDITION-REPORT entries (RFC 8216bis §4.4.5.4).
        for rr in &self.rendition_reports {
            s.push_str(&format!(
                "#EXT-X-RENDITION-REPORT:URI=\"{}\",LAST-MSN={}",
                rr.uri, rr.last_msn
            ));
            if let Some(lp) = rr.last_part {
                s.push_str(&format!(",LAST-PART={lp}"));
            }
            render_attribute_list(&mut s, &rr.extra_attrs);
            s.push('\n');
        }

        if self.endlist {
            s.push_str("#EXT-X-ENDLIST\n");
        }

        Ok(s)
    }

    /// Parse an RFC 8216bis `#EXTM3U` Media Playlist — the symmetric inverse
    /// of [`Self::to_m3u8`]. See the module docs for the recognized-tag list
    /// and the documented modeling gaps.
    ///
    /// Unrecognized `#EXT-...` tags are preserved verbatim into
    /// [`Self::extra_tags`] rather than erroring (forward-compat); a
    /// non-`#EXT` comment line (RFC 8216 §4.1) is silently ignored. A known
    /// tag with a missing required attribute or an unparsable value returns
    /// [`crate::Error::HlsParse`].
    /// Parse a Media Playlist under `limits`.
    ///
    /// # Errors
    /// [`crate::Error::TooLarge`] when the input or its segment count exceeds
    /// a bound; [`crate::Error::HlsParse`] for a known tag with a missing
    /// required attribute or an unparsable value.
    pub fn parse(input: &str, limits: &crate::limits::Limits) -> Result<Self> {
        Self::parse_with_options(input, limits, &ParseOptions::default())
    }

    /// Parse a Media Playlist under `limits`, with [`ParseOptions`] naming
    /// vendor tags that apply to one segment instead of the whole playlist.
    ///
    /// A tag named in [`ParseOptions::segment_scoped_tags`] is attached to the
    /// following segment's [`MediaSegment::pre_tags`] (the same treatment
    /// `#EXT-X-KEY` and `#EXT-X-DATERANGE` get), so it re-renders in that
    /// segment's position. With default options this is exactly
    /// [`Self::parse`].
    ///
    /// # Errors
    /// As [`Self::parse`].
    pub fn parse_with_options(
        input: &str,
        limits: &crate::limits::Limits,
        options: &ParseOptions,
    ) -> Result<Self> {
        if input.len() > limits.max_playlist_bytes {
            return Err(Error::TooLarge {
                what: "playlist bytes",
                len: input.len(),
                max: limits.max_playlist_bytes,
            });
        }
        // `0` (not `1`): distinguishes "no #EXT-X-VERSION line was present
        // on the wire at all" from "the wire explicitly said version 1",
        // so a fully-untagged input round-trips back to no tag rather than
        // gaining one (see `effective_version`/issue #871).
        let mut version: u8 = 0;
        let mut target_duration: Option<u32> = None;
        let mut msn = MediaSequence::ZERO;
        let mut discontinuity_sequence: u64 = 0;
        let mut saw_discontinuity_sequence = false;
        let mut iframes_only = false;
        let mut endlist = false;
        let mut pending_title: Option<String> = None;
        let mut extra_tags: Vec<String> = Vec::new();
        let mut segments: Vec<MediaSegment> = Vec::new();
        let mut rendition_reports: Vec<RenditionReport> = Vec::new();
        let mut skip: Option<SkipInfo> = None;
        let mut saw_extm3u = false;
        // §4.4.2/§4.4.3.5 accumulators (issue #872).
        let mut independent_segments = false;
        let mut start: Option<StartPoint> = None;
        let mut defines: Vec<Define> = Vec::new();
        let mut playlist_type: Option<PlaylistType> = None;

        // Low-Latency HLS accumulators.
        let mut part_target: Option<DecimalSeconds> = None;
        let mut part_hold_back: Option<DecimalSeconds> = None;
        let mut can_skip_until: Option<DecimalSeconds> = None;
        let mut can_skip_dateranges = false;
        let mut hold_back: Option<DecimalSeconds> = None;
        // RFC 8216bis §4.4.3.8: absent CAN-BLOCK-RELOAD (or an absent
        // #EXT-X-SERVER-CONTROL tag entirely) means the server does NOT
        // support Blocking Playlist Reload — default false, not the
        // `LowLatencyConfig::default()` convenience value of true.
        let mut can_block_reload = false;
        let mut preload_hint_part: Option<String> = None;
        let mut preload_hint_type = PreloadHintType::Part;
        let mut preload_hint_byte_range_start: Option<u64> = None;
        let mut preload_hint_byte_range_length: Option<u64> = None;
        let mut saw_ll_tag = false;
        let mut sc_extra_attrs: Vec<(String, AttrValue)> = Vec::new();
        let mut pi_extra_attrs: Vec<(String, AttrValue)> = Vec::new();
        let mut ph_extra_attrs: Vec<(String, AttrValue)> = Vec::new();

        // Per-segment pending state, reset each time a bare URI line closes
        // a segment.
        let mut current_map: Option<MapTag> = None;
        let mut pending_discontinuous = false;
        let mut pending_byte_range: Option<SubRange> = None;
        let mut pending_byte_range_line: Option<DanglingLine> = None;
        let mut pending_parts: Vec<PartSpec> = Vec::new();
        let mut pending_duration: Option<DecimalSeconds> = None;
        let mut pending_extinf_line: Option<DanglingLine> = None;
        // §4.4.4.7/§4.4.4.8 per-segment state (issue #872): GAP applies only
        // to the next segment; BITRATE carries forward like MAP.
        let mut pending_gap = false;
        let mut current_bitrate: Option<u64> = None;
        // Segment-scoped unmodeled tags accumulated for the next segment
        // (audit BH-W5, issue #1111).
        let mut pending_pre_tags: Vec<String> = Vec::new();
        // Segment-scoped tags seen after at least one pending part (issue
        // #3931): position-bearing, so a tag between two parts keeps its
        // place.
        let mut pending_trailing_tags: Vec<OpenTag> = Vec::new();
        // Typed `#EXT-X-PROGRAM-DATE-TIME` for the next segment (issue #1423).
        let mut pending_program_date_time: Option<ProgramDateTime> = None;
        let mut diagnostics: Vec<ParseDiagnostic> = Vec::new();
        let mut started_date_ranges: BTreeSet<String> = BTreeSet::new();

        for (idx, raw_line) in input.lines().enumerate() {
            let line_no = idx + 1;
            let mut line = raw_line.trim_end_matches('\r');
            if line_no == 1 {
                line = line.strip_prefix('\u{feff}').unwrap_or(line);
            }
            let line = line.trim();
            if line.is_empty() {
                continue;
            }

            if let Ok(range) = DateRange::parse_tag_line(line) {
                if range.start().is_some() {
                    started_date_ranges.insert(range.id().to_string());
                } else if !started_date_ranges.contains(range.id()) {
                    diagnostics.push(ParseDiagnostic {
                        kind: ParseDiagnosticKind::DateRangeWithoutStartDate,
                        line_no,
                        line: line.to_string(),
                    });
                }
            }

            if line == "#EXTM3U" {
                saw_extm3u = true;
            } else if let Some(rest) = line.strip_prefix("#EXT-X-VERSION:") {
                version = parse_decimal_int(rest, line_no, line, "EXT-X-VERSION")?;
            } else if let Some(rest) = line.strip_prefix("#EXT-X-TARGETDURATION:") {
                target_duration = Some(parse_decimal_int(
                    rest,
                    line_no,
                    line,
                    "EXT-X-TARGETDURATION",
                )?);
            } else if let Some(rest) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
                msn = MediaSequence::new(parse_decimal_int(
                    rest,
                    line_no,
                    line,
                    "EXT-X-MEDIA-SEQUENCE",
                )?);
            } else if let Some(rest) = line.strip_prefix("#EXT-X-DISCONTINUITY-SEQUENCE:") {
                discontinuity_sequence =
                    parse_decimal_int(rest, line_no, line, "EXT-X-DISCONTINUITY-SEQUENCE")?;
                saw_discontinuity_sequence = true;
            } else if line == EXT_X_IFRAMES_ONLY_TAG {
                iframes_only = true;
            } else if line == "#EXT-X-INDEPENDENT-SEGMENTS" {
                independent_segments = true;
            } else if let Some(rest) = line.strip_prefix("#EXT-X-START:") {
                start = Some(parse_start(rest, line_no, line)?);
            } else if let Some(rest) = line.strip_prefix("#EXT-X-DEFINE:") {
                defines.push(parse_define(rest, line_no, line)?);
            } else if let Some(rest) = line.strip_prefix("#EXT-X-PLAYLIST-TYPE:") {
                playlist_type = Some(match rest.trim() {
                    "EVENT" => PlaylistType::Event,
                    "VOD" => PlaylistType::Vod,
                    other => {
                        return Err(Error::HlsParse {
                            line_no,
                            line: line.to_string(),
                            reason: format!(
                                "EXT-X-PLAYLIST-TYPE value {other:?} is neither EVENT nor VOD"
                            ),
                        });
                    }
                });
            } else if line == "#EXT-X-ENDLIST" {
                endlist = true;
            } else if line == "#EXT-X-DISCONTINUITY" {
                pending_discontinuous = true;
            } else if line == "#EXT-X-GAP" {
                pending_gap = true;
            } else if let Some(rest) = line.strip_prefix("#EXT-X-BITRATE:") {
                current_bitrate = Some(parse_decimal_int(rest, line_no, line, "EXT-X-BITRATE")?);
            } else if let Some(rest) = line.strip_prefix("#EXT-X-BYTERANGE:") {
                if let Some(dangling) = pending_byte_range_line.take() {
                    place_dangling_line(
                        &mut pending_pre_tags,
                        &mut pending_trailing_tags,
                        &dangling,
                        pending_extinf_line.as_mut(),
                    );
                    diagnostics.push(dangling.into_diagnostic());
                }
                pending_byte_range = Some(SubRange::parse(rest, line_no, line)?);
                pending_byte_range_line = Some(DanglingLine::new(
                    line_no,
                    line,
                    pending_pre_tags.len(),
                    pending_parts.len(),
                ));
            } else if let Some(rest) = line.strip_prefix(EXT_X_MAP_PREFIX) {
                current_map = Some(parse_map_tag(rest, line_no, line)?);
            } else if let Some(rest) = line.strip_prefix("#EXTINF:") {
                if let Some(dangling) = pending_extinf_line.take() {
                    place_dangling_line(
                        &mut pending_pre_tags,
                        &mut pending_trailing_tags,
                        &dangling,
                        pending_byte_range_line.as_mut(),
                    );
                    diagnostics.push(dangling.into_diagnostic());
                }
                let (dur_str, title) = match rest.split_once(',') {
                    Some((dur, title)) => (dur, title),
                    None => (rest, ""),
                };
                pending_duration = Some(parse_decimal_seconds(
                    dur_str,
                    line_no,
                    line,
                    "EXTINF duration",
                )?);
                pending_extinf_line = Some(DanglingLine::new(
                    line_no,
                    line,
                    pending_pre_tags.len(),
                    pending_parts.len(),
                ));
                // Audit BH-W11 (issue #1111): the title after the comma
                // (RFC 8216bis §4.4.4.1) is part of the tag, so keep it —
                // it used to be split off and thrown away.
                pending_title = (!title.is_empty()).then(|| title.to_string());
            } else if let Some(rest) = line.strip_prefix("#EXT-X-PART-INF:") {
                let (attrs, quoted) = attributes_strict(rest)?;
                if let Some(v) = attrs.get("PART-TARGET") {
                    part_target = Some(parse_decimal_seconds(v, line_no, line, "PART-TARGET")?);
                }
                merge_extra_attrs(
                    &mut pi_extra_attrs,
                    filter_extra_attrs(&attrs, &["PART-TARGET"], &quoted)?,
                );
                saw_ll_tag = true;
            } else if let Some(rest) = line.strip_prefix("#EXT-X-SERVER-CONTROL:") {
                let (attrs, quoted) = attributes_strict(rest)?;
                if let Some(v) = attrs.get("PART-HOLD-BACK") {
                    part_hold_back =
                        Some(parse_decimal_seconds(v, line_no, line, "PART-HOLD-BACK")?);
                }
                if let Some(v) = attrs.get("CAN-SKIP-UNTIL") {
                    can_skip_until =
                        Some(parse_decimal_seconds(v, line_no, line, "CAN-SKIP-UNTIL")?);
                }
                can_skip_dateranges =
                    attrs.get("CAN-SKIP-DATERANGES").map(String::as_str) == Some("YES");
                can_block_reload = attrs.get("CAN-BLOCK-RELOAD").map(String::as_str) == Some("YES");
                if let Some(v) = attrs.get("HOLD-BACK") {
                    hold_back = Some(parse_decimal_seconds(v, line_no, line, "HOLD-BACK")?);
                }
                merge_extra_attrs(
                    &mut sc_extra_attrs,
                    filter_extra_attrs(
                        &attrs,
                        &[
                            "PART-HOLD-BACK",
                            "CAN-SKIP-UNTIL",
                            "CAN-BLOCK-RELOAD",
                            "HOLD-BACK",
                            "CAN-SKIP-DATERANGES",
                        ],
                        &quoted,
                    )?,
                );
                saw_ll_tag = true;
            } else if let Some(rest) = line.strip_prefix("#EXT-X-PART:") {
                let (attrs, quoted) = attributes_strict(rest)?;
                let uri = require_attr(&attrs, "URI", line_no, line, "EXT-X-PART")?;
                let duration_str = attrs.get("DURATION").ok_or_else(|| Error::HlsParse {
                    line_no,
                    line: line.to_string(),
                    reason: "EXT-X-PART missing required DURATION attribute".to_string(),
                })?;
                let duration =
                    parse_decimal_seconds(duration_str, line_no, line, "EXT-X-PART DURATION")?;
                let independent = attrs.get("INDEPENDENT").map(String::as_str) == Some("YES");
                let gap = attrs.get("GAP").map(String::as_str) == Some("YES");
                let byte_range = match attrs.get("BYTERANGE") {
                    Some(v) => Some(SubRange::parse(v, line_no, line)?),
                    None => None,
                };
                let extra_attrs = filter_extra_attrs(
                    &attrs,
                    &["URI", "DURATION", "INDEPENDENT", "GAP", "BYTERANGE"],
                    &quoted,
                )?;
                pending_parts.push(PartSpec {
                    uri,
                    duration,
                    independent,
                    byte_range,
                    gap,
                    extra_attrs,
                });
                saw_ll_tag = true;
            } else if let Some(rest) = line.strip_prefix("#EXT-X-PRELOAD-HINT:") {
                let (attrs, quoted) = attributes_strict(rest)?;
                preload_hint_type = match attrs.get("TYPE").map(String::as_str) {
                    Some("MAP") => PreloadHintType::Map,
                    _ => PreloadHintType::Part,
                };
                preload_hint_part = Some(require_attr(
                    &attrs,
                    "URI",
                    line_no,
                    line,
                    "EXT-X-PRELOAD-HINT",
                )?);
                if let Some(v) = attrs.get("BYTERANGE-START") {
                    preload_hint_byte_range_start =
                        Some(parse_decimal_int(v, line_no, line, "BYTERANGE-START")?);
                }
                if let Some(v) = attrs.get("BYTERANGE-LENGTH") {
                    preload_hint_byte_range_length =
                        Some(parse_decimal_int(v, line_no, line, "BYTERANGE-LENGTH")?);
                }
                merge_extra_attrs(
                    &mut ph_extra_attrs,
                    filter_extra_attrs(
                        &attrs,
                        &["TYPE", "URI", "BYTERANGE-START", "BYTERANGE-LENGTH"],
                        &quoted,
                    )?,
                );
                saw_ll_tag = true;
            } else if let Some(rest) = line.strip_prefix("#EXT-X-RENDITION-REPORT:") {
                let (attrs, quoted) = attributes_strict(rest)?;
                let uri = require_attr(&attrs, "URI", line_no, line, "EXT-X-RENDITION-REPORT")?;
                // Audit BH-W2 (issue #1111): LAST-MSN is REQUIRED
                // (RFC 8216bis §4.4.5.3); defaulting it to 0 fabricated a
                // report that sends clients to a long-gone segment.
                let last_msn_str =
                    require_attr(&attrs, "LAST-MSN", line_no, line, "EXT-X-RENDITION-REPORT")?;
                let last_msn = MediaSequence::new(parse_decimal_int(
                    &last_msn_str,
                    line_no,
                    line,
                    "LAST-MSN",
                )?);
                let last_part = match attrs.get("LAST-PART") {
                    Some(v) => Some(PartIndex::new(parse_decimal_int(
                        v,
                        line_no,
                        line,
                        "LAST-PART",
                    )?)),
                    None => None,
                };
                let extra_attrs =
                    filter_extra_attrs(&attrs, &["URI", "LAST-MSN", "LAST-PART"], &quoted)?;
                rendition_reports.push(RenditionReport {
                    uri,
                    last_msn,
                    last_part,
                    extra_attrs,
                });
            } else if let Some(rest) = line.strip_prefix("#EXT-X-SKIP:") {
                let (attrs, quoted) = attributes_strict(rest)?;
                let skipped_segments_str =
                    require_attr(&attrs, "SKIPPED-SEGMENTS", line_no, line, "EXT-X-SKIP")?;
                let skipped_segments =
                    parse_decimal_int(&skipped_segments_str, line_no, line, "SKIPPED-SEGMENTS")?;
                let recently_removed_daterange_ids = attrs
                    .get("RECENTLY-REMOVED-DATERANGES")
                    .map(|v| {
                        v.split('\t')
                            .filter(|s| !s.is_empty())
                            .map(ToString::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                let extra_attrs = filter_extra_attrs(
                    &attrs,
                    &["SKIPPED-SEGMENTS", "RECENTLY-REMOVED-DATERANGES"],
                    &quoted,
                )?;
                skip = Some(SkipInfo {
                    skipped_segments,
                    recently_removed_daterange_ids,
                    extra_attrs,
                });
            } else if let Some(rest) = line.strip_prefix("#EXT-X-PROGRAM-DATE-TIME:") {
                // A value that is not an ISO 8601 date-time does not fail the playlist: it is
                // reported, and its line is kept verbatim so a render reproduces it.
                match ProgramDateTime::parse(rest.trim()) {
                    Ok(pdt) => pending_program_date_time = Some(pdt),
                    Err(_) => {
                        diagnostics.push(ParseDiagnostic {
                            kind: ParseDiagnosticKind::InvalidProgramDateTime,
                            line_no,
                            line: line.to_string(),
                        });
                        pending_pre_tags.push(line.to_string());
                        if !pending_parts.is_empty() {
                            pending_trailing_tags.push(OpenTag {
                                pre_tag_index: pending_pre_tags.len() - 1,
                                parts_before: pending_parts.len(),
                            });
                        }
                    }
                }
            } else if let Some(rest) = line.strip_prefix("#EXT") {
                let _ = rest;
                // A well-formed but unrecognized tag: preserve verbatim
                // (forward-compat) rather than error or drop. A
                // segment-defining tag (`EXT-X-KEY`/`EXT-X-PROGRAM-DATE-TIME`/
                // `EXT-X-DATERANGE`/`EXT-X-CUE-*`) is attached to the
                // *following* segment so it re-renders in place; everything
                // else is playlist-level and goes in the header block
                // (audit BH-W5, issue #1111).
                if is_segment_defining_tag(line) || options.is_segment_scoped(tag_name(line)) {
                    pending_pre_tags.push(line.to_string());
                    if !pending_parts.is_empty() {
                        pending_trailing_tags.push(OpenTag {
                            pre_tag_index: pending_pre_tags.len() - 1,
                            parts_before: pending_parts.len(),
                        });
                    }
                } else {
                    extra_tags.push(line.to_string());
                }
            } else if line.starts_with('#') {
                // RFC 8216 §4.1: a non-"#EXT" '#' line is a comment — ignore.
            } else {
                // A bare (non-'#') line is always a Media Segment URI; parts
                // have no URI line of their own (their URI is an attribute).
                let duration = pending_duration.take().ok_or_else(|| Error::HlsParse {
                    line_no,
                    line: line.to_string(),
                    reason: "media segment URI with no preceding #EXTINF".to_string(),
                })?;
                if segments.len() >= limits.max_segments {
                    return Err(Error::TooLarge {
                        what: "media segments",
                        len: segments.len() + 1,
                        max: limits.max_segments,
                    });
                }
                // A closed segment's record has one pre-tag block rendered
                // before its parts, so the positional records only describe
                // the still-open segment (issue #3931).
                pending_trailing_tags.clear();
                segments.push(MediaSegment {
                    uri: line.to_string(),
                    duration,
                    discontinuous: core::mem::take(&mut pending_discontinuous),
                    parts: core::mem::take(&mut pending_parts),
                    byte_range: pending_byte_range.take(),
                    map: current_map.clone(),
                    gap: core::mem::take(&mut pending_gap),
                    bitrate: current_bitrate,
                    title: pending_title.take(),
                    pre_tags: core::mem::take(&mut pending_pre_tags),
                    program_date_time: pending_program_date_time.take(),
                });
                pending_extinf_line = None;
                pending_byte_range_line = None;
            }
        }

        if !saw_extm3u {
            return Err(Error::HlsParse {
                line_no: 1,
                line: String::new(),
                reason: "missing #EXTM3U header".to_string(),
            });
        }
        let target_duration = target_duration.ok_or_else(|| Error::HlsParse {
            line_no: 0,
            line: String::new(),
            reason: "missing required #EXT-X-TARGETDURATION".to_string(),
        })?;

        let mut leftover = [pending_extinf_line, pending_byte_range_line]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>();
        leftover.sort_by_key(|dangling| (dangling.at, dangling.line_no));
        for index in 0..leftover.len() {
            let dangling = leftover[index].clone();
            place_dangling_line(
                &mut pending_pre_tags,
                &mut pending_trailing_tags,
                &dangling,
                leftover.get_mut(index + 1),
            );
            diagnostics.push(dangling.into_diagnostic());
        }

        // Any parts accumulated but never closed by a following #EXTINF/URI
        // are the in-progress (open) segment at the live edge
        // (RFC 8216bis §4.4.4.9).
        let open_segment = if pending_parts.is_empty()
            && pending_pre_tags.is_empty()
            && pending_trailing_tags.is_empty()
            && pending_program_date_time.is_none()
            && !pending_discontinuous
        {
            None
        } else {
            let open = OpenSegment::new(core::mem::take(&mut pending_parts));
            let open = match &current_map {
                Some(map) if !open.parts.is_empty() => open.with_map(map.clone()),
                _ => open,
            };
            Some(OpenSegment {
                pre_tags: core::mem::take(&mut pending_pre_tags),
                trailing_tags: core::mem::take(&mut pending_trailing_tags),
                program_date_time: pending_program_date_time.take(),
                discontinuous: core::mem::take(&mut pending_discontinuous),
                ..open
            })
        };

        diagnostics.sort_by_key(|diagnostic| diagnostic.line_no);

        let low_latency = if saw_ll_tag {
            let mut config = LowLatencyConfig {
                part_target,
                part_hold_back,
                preload_hint_part,
                preload_hint_type,
                preload_hint_byte_range_start,
                preload_hint_byte_range_length,
                can_skip_until,
                can_block_reload,
                sc_extra_attrs,
                pi_extra_attrs,
                ph_extra_attrs,
                hold_back,
                can_skip_dateranges,
            };
            // A stated value is raised to the floor a render would write; an
            // absent one stays absent.
            if config.part_hold_back.is_some() {
                config.part_hold_back = config.effective_part_hold_back();
            }
            Some(config)
        } else {
            None
        };

        Ok(MediaPlaylist {
            version,
            target_duration,
            msn,
            diagnostics,
            discontinuity_sequence,
            always_emit_discontinuity_sequence: saw_discontinuity_sequence,
            segments,
            open_segment,
            endlist,
            extra_tags,
            low_latency,
            iframes_only,
            rendition_reports,
            skip,
            independent_segments,
            start,
            defines,
            playlist_type,
        })
    }
}

/// Render one `#EXT-X-PART:DURATION=<sec>,URI="<uri>"[,BYTERANGE="<n>[@<o>]"]
/// [,INDEPENDENT=YES][,GAP=YES]` line (RFC 8216bis §4.4.4.9) into `s`, shared
/// by both a closed segment's parts and an open (in-progress) segment's parts
/// so the two can never drift in format.
fn push_part_line(s: &mut String, part: &PartSpec) -> Result<()> {
    validate_uri(&part.uri, "EXT-X-PART URI")?;
    s.push_str(&format!(
        "#EXT-X-PART:DURATION={},URI=\"{}\"",
        format_secs(part.duration),
        part.uri,
    ));
    if let Some(br) = &part.byte_range {
        s.push_str(&format!(",BYTERANGE=\"{}\"", br.render()));
    }
    if part.independent {
        s.push_str(",INDEPENDENT=YES");
    }
    if part.gap {
        s.push_str(",GAP=YES");
    }
    render_attribute_list(s, &part.extra_attrs);
    s.push('\n');
    Ok(())
}

/// Render one `#EXT-X-MAP:URI="<uri>"[,BYTERANGE="<n>@<o>"]` line
/// (RFC 8216bis §4.4.4.5).
fn push_map_line(s: &mut String, map: &MapTag) -> Result<()> {
    validate_uri(&map.uri, "EXT-X-MAP URI")?;
    s.push_str(&format!("#EXT-X-MAP:URI=\"{}\"", map.uri));
    if let Some(br) = &map.byte_range {
        s.push_str(&format!(",BYTERANGE=\"{}\"", br.render()));
    }
    render_attribute_list(s, &map.extra_attrs);
    s.push('\n');
    Ok(())
}

/// Render one `#EXT-X-DEFINE:...` line (RFC 8216bis §4.4.2.3, issue #872).
fn push_define_line(s: &mut String, def: &Define) -> Result<()> {
    match def {
        Define::Name {
            name,
            value,
            extra_attrs,
        } => {
            validate_quoted_string(name, "EXT-X-DEFINE NAME")?;
            validate_quoted_string(value, "EXT-X-DEFINE VALUE")?;
            s.push_str(&format!("#EXT-X-DEFINE:NAME=\"{name}\",VALUE=\"{value}\""));
            render_attribute_list(s, extra_attrs);
            s.push('\n');
        }
        Define::Import { name, extra_attrs } => {
            validate_quoted_string(name, "EXT-X-DEFINE IMPORT")?;
            s.push_str(&format!("#EXT-X-DEFINE:IMPORT=\"{name}\""));
            render_attribute_list(s, extra_attrs);
            s.push('\n');
        }
        Define::QueryParam { name, extra_attrs } => {
            validate_quoted_string(name, "EXT-X-DEFINE QUERYPARAM")?;
            s.push_str(&format!("#EXT-X-DEFINE:QUERYPARAM=\"{name}\""));
            render_attribute_list(s, extra_attrs);
            s.push('\n');
        }
    }
    Ok(())
}

/// Parse an `#EXT-X-DEFINE:<attribute-list>` value (RFC 8216bis §4.4.2.3):
/// exactly one of `NAME` (+ required `VALUE`), `IMPORT`, `QUERYPARAM`.
fn parse_define(rest: &str, line_no: usize, line: &str) -> Result<Define> {
    let (attrs, quoted) = attributes_strict(rest)?;
    let present = [
        attrs.contains_key("NAME"),
        attrs.contains_key("IMPORT"),
        attrs.contains_key("QUERYPARAM"),
    ]
    .iter()
    .filter(|&&b| b)
    .count();
    if present != 1 {
        return Err(Error::HlsParse {
            line_no,
            line: line.to_string(),
            reason: "EXT-X-DEFINE must contain exactly one of NAME, IMPORT, QUERYPARAM".to_string(),
        });
    }
    if let Some(name) = attrs.get("NAME") {
        let value = require_attr(&attrs, "VALUE", line_no, line, "EXT-X-DEFINE")?;
        let extra_attrs = filter_extra_attrs(&attrs, &["NAME", "VALUE"], &quoted)?;
        Ok(Define::Name {
            name: name.clone(),
            value,
            extra_attrs,
        })
    } else if let Some(name) = attrs.get("IMPORT") {
        let extra_attrs = filter_extra_attrs(&attrs, &["IMPORT"], &quoted)?;
        Ok(Define::Import {
            name: name.clone(),
            extra_attrs,
        })
    } else {
        let name = attrs
            .get("QUERYPARAM")
            .expect("exactly one of the three checked above")
            .clone();
        let extra_attrs = filter_extra_attrs(&attrs, &["QUERYPARAM"], &quoted)?;
        Ok(Define::QueryParam { name, extra_attrs })
    }
}

/// The wire representation of one attribute-list value (RFC 8216 §4.2):
/// whether it was written as a **quoted-string** or a **bare** token
/// (enumerated-string / decimal-integer / decimal-floating-point).
///
/// `extra_attrs` (every attribute this crate does not model as a typed
/// struct field) stores one of these per entry instead of a plain `String`,
/// recorded from the actual on-wire token at parse time, so quoting
/// round-trips losslessly — including for an attribute this crate has never
/// heard of (issue #1045 / audit BH-C1). A plain `String` alone cannot
/// represent this: `parse_attribute_list` must strip the surrounding `"` either
/// way to recover a quoted value's content, so by the time the value
/// reaches `extra_attrs` the two forms are indistinguishable unless
/// recorded explicitly.
///
/// Opaque by construction (issue #1045 T12, coordinator review): a value
/// that cannot be represented in its requested kind (a quoted-string
/// containing `"`/CR/LF, or a bare value containing a character that would
/// require quoting) is rejected by [`Self::quoted`]/[`Self::bare`] rather
/// than silently mangled (e.g. percent-encoded) or emitted raw — cf. #1129
/// ("never silently wrap/mangle an over-range value"). This keeps
/// rendering (`to_m3u8`) infallible without ever letting an invalid value
/// exist in the first place; parsing constructs through the same checks
/// (a value read off the wire can never fail them — see the module docs on
/// `parse_attribute_list`/`filter_extra_attrs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttrValue {
    value: String,
    quoted: bool,
}

impl AttrValue {
    /// Build a quoted-string attribute value (RFC 8216 §4.2). Rejects a
    /// value containing `"`, CR or LF — a quoted-string must never contain
    /// any of them.
    pub fn quoted(value: impl Into<String>) -> Result<Self> {
        let value = value.into();
        if value.contains('"') || value.contains('\r') || value.contains('\n') {
            return Err(Error::InvalidAttrValue {
                value,
                kind: "a quoted-string",
            });
        }
        Ok(Self {
            value,
            quoted: true,
        })
    }

    /// Build a bare enumerated-string/decimal attribute value. Rejects a
    /// value containing `,`, `"`, CR, LF or whitespace, any of which would
    /// require quoting.
    pub fn bare(value: impl Into<String>) -> Result<Self> {
        let value = value.into();
        if value.contains(',')
            || value.contains('"')
            || value.contains('\r')
            || value.contains('\n')
            || value.contains(char::is_whitespace)
        {
            return Err(Error::InvalidAttrValue {
                value,
                kind: "a bare value",
            });
        }
        Ok(Self {
            value,
            quoted: false,
        })
    }

    /// Build a quoted value this crate formatted itself (a date or a `CUE`
    /// list), so it cannot contain a forbidden character.
    pub(crate) fn quoted_unchecked(value: impl Into<String>) -> Self {
        Self {
            value: value.into(),
            quoted: true,
        }
    }

    /// Build a bare value this crate formatted itself (a duration or a
    /// hexadecimal sequence), so it cannot contain a forbidden character.
    pub(crate) fn bare_unchecked(value: impl Into<String>) -> Self {
        Self {
            value: value.into(),
            quoted: false,
        }
    }

    /// The value's content, with wire quoting (if any) already stripped.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.value
    }

    /// Whether this value renders quoted (`"<content>"`) or bare.
    #[must_use]
    pub fn is_quoted(&self) -> bool {
        self.quoted
    }

    /// Build an [`AttrValue`] for a **programmatically constructed**
    /// attribute (e.g. assembling a fresh [`Variant`] rather than parsing
    /// one), choosing [`Self::quoted`] or [`Self::bare`] from a static
    /// table of known RFC 8216bis quoted-string attribute names
    /// (§4.4.6.2 / §4.4.6.2.1 — spec text at
    /// `private/specs-verified/ietf/specs/ietf_draft_pantos_hls_rfc8216bis.txt`, lines 2643-3055) for a
    /// recognized name, falling back to sniffing the value's content for
    /// one this crate doesn't recognize (a non-`,`/`"`/whitespace/
    /// non-empty value is left unquoted). Prefer calling
    /// [`Self::quoted`]/[`Self::bare`] directly when the correct kind is
    /// already known — this is a convenience for the common case, not the
    /// source of truth (parsing always records the true wire form). Fails
    /// exactly when the chosen constructor would (the value contains a
    /// character forbidden for that kind).
    pub fn for_attr(name: &str, value: impl Into<String>) -> Result<Self> {
        let value = value.into();
        match known_attr_value_kind(name) {
            Some(AttrValueKind::Quoted) => Self::quoted(value),
            Some(AttrValueKind::QuotedUnless(bare)) => {
                if value == bare {
                    Self::bare(value)
                } else {
                    Self::quoted(value)
                }
            }
            None => {
                if value.is_empty()
                    || value.contains(',')
                    || value.contains('"')
                    || value.contains(char::is_whitespace)
                {
                    Self::quoted(value)
                } else {
                    Self::bare(value)
                }
            }
        }
    }
}

/// `serde` support for [`AttrValue`] (issue #1140: `timed-metadata`'s
/// `DateRange::extra_attrs` needs to derive `Serialize`/`Deserialize`
/// through it). A blind field-derive would let an untrusted JSON payload
/// deserialize an `AttrValue` whose content was never checked by
/// [`AttrValue::quoted`]/[`AttrValue::bare`] — exactly the injection this
/// type exists to prevent — so `Deserialize` is hand-written to go through
/// those constructors instead.
#[cfg(feature = "serde")]
impl serde::Serialize for AttrValue {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> core::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        let mut s = serializer.serialize_struct("AttrValue", ATTR_VALUE_FIELDS)?;
        s.serialize_field("value", &self.value)?;
        s.serialize_field("quoted", &self.quoted)?;
        s.end()
    }
}

#[cfg(feature = "serde")]
impl<'de> serde::Deserialize<'de> for AttrValue {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> core::result::Result<Self, D::Error> {
        #[derive(serde::Deserialize)]
        struct Raw {
            value: String,
            quoted: bool,
        }
        let raw = Raw::deserialize(deserializer)?;
        if raw.quoted {
            AttrValue::quoted(raw.value)
        } else {
            AttrValue::bare(raw.value)
        }
        .map_err(serde::de::Error::custom)
    }
}

/// The RFC 8216bis §4.4.6.2 / §4.4.6.2.1 attribute-value *kind* for an
/// attribute name this crate does not model as a typed struct field —
/// used only by [`AttrValue::for_attr`]'s programmatic-construction
/// convenience (issue #1045 / audit BH-C1); parsing never consults this,
/// since it records the true wire form directly.
enum AttrValueKind {
    /// Always a quoted-string.
    Quoted,
    /// A quoted-string, *unless* the value is exactly this bare enumerated
    /// token (case-sensitive) — e.g. `CLOSED-CAPTIONS=NONE`.
    QuotedUnless(&'static str),
}

/// Known quoted-string attributes not modeled as typed fields on
/// [`Variant`]/[`IFrameVariant`] (`#EXT-X-STREAM-INF` / `#EXT-X-I-FRAME-
/// STREAM-INF`). Extend this list if a future unmodeled attribute is added
/// elsewhere; an attribute absent from it falls back to content-sniffing in
/// [`AttrValue::for_attr`].
fn known_attr_value_kind(name: &str) -> Option<AttrValueKind> {
    match name {
        "AUDIO"
        | "VIDEO"
        | "SUBTITLES"
        | "PATHWAY-ID"
        | "STABLE-VARIANT-ID"
        | "STABLE-RENDITION-ID"
        | "SUPPLEMENTAL-CODECS"
        | "REQ-VIDEO-LAYOUT"
        | "ALLOWED-CPC" => Some(AttrValueKind::Quoted),
        "CLOSED-CAPTIONS" => Some(AttrValueKind::QuotedUnless("NONE")),
        _ => None,
    }
}

/// An `EXTINF` or `EXT-X-BYTERANGE` line no URI has claimed yet, with where it
/// stood among the pending pre-tags and how many parts preceded it.
#[derive(Clone)]
struct DanglingLine {
    line_no: usize,
    line: String,
    at: usize,
    parts_before: usize,
}

impl DanglingLine {
    fn new(line_no: usize, line: &str, at: usize, parts_before: usize) -> Self {
        Self {
            line_no,
            line: line.to_string(),
            at,
            parts_before,
        }
    }

    fn into_diagnostic(self) -> ParseDiagnostic {
        ParseDiagnostic {
            kind: ParseDiagnosticKind::DanglingSegmentTags,
            line_no: self.line_no,
            line: self.line,
        }
    }
}

/// Put a dangling line back among the pending pre-tags where it stood on the
/// wire (after the parts that preceded it), so a render reproduces it in the
/// same place. `other` is a second dangling line recorded earlier; its
/// position moves when this line lands before it.
fn place_dangling_line(
    pre_tags: &mut Vec<String>,
    trailing: &mut Vec<OpenTag>,
    dangling: &DanglingLine,
    other: Option<&mut DanglingLine>,
) {
    let at = dangling.at;
    pre_tags.insert(at, dangling.line.clone());
    for tag in trailing.iter_mut().filter(|tag| tag.pre_tag_index >= at) {
        tag.pre_tag_index += 1;
    }
    if dangling.parts_before > 0 {
        let position = trailing
            .iter()
            .position(|tag| tag.pre_tag_index > at)
            .unwrap_or(trailing.len());
        trailing.insert(
            position,
            OpenTag {
                pre_tag_index: at,
                parts_before: dangling.parts_before,
            },
        );
    }
    if let Some(other) = other
        && (other.at > at || (other.at == at && other.line_no > dangling.line_no))
    {
        other.at += 1;
    }
}

/// Append `,NAME=VALUE` (or `,NAME="VALUE"`) for each attribute in an HLS
/// `<attribute-list>` (RFC 8216bis §4.2), in the given order, with no
/// leading tag prefix and no trailing newline.
///
/// This is the single attribute-list renderer for the workspace (issue
/// #1140 T12): `ssai-runtime` and `timed-metadata` each used to hand-format
/// `,NAME="VALUE"` themselves with no validation of the interpolated
/// content — an injection vector when that content comes from outside the
/// crate (a third-party ad-decision service, a caller-assembled
/// `DATERANGE`). Both now build a `Vec<(String, AttrValue)>` and call this
/// function instead.
///
/// Quoting is exactly what [`AttrValue`] records — no guessing at render
/// time, and infallible: an [`AttrValue`] can only ever hold content valid
/// for its kind (RFC 8216 §4.2's forbidden `"`/CR/LF in a quoted-string,
/// or `,`/`"`/CR/LF/whitespace in a bare value, are rejected at
/// construction — [`AttrValue::quoted`]/[`AttrValue::bare`], issue #1045
/// T12) — so there is nothing left to validate or sanitize here. A caller
/// assembling attributes from external data MUST go through those
/// constructors (or [`AttrValue::for_attr`]) first; this function itself
/// cannot fail.
pub fn render_attribute_list(s: &mut String, attrs: &[(String, AttrValue)]) {
    for (name, value) in attrs {
        s.push(',');
        s.push_str(name);
        s.push('=');
        if value.is_quoted() {
            s.push('"');
            s.push_str(value.as_str());
            s.push('"');
        } else {
            s.push_str(value.as_str());
        }
    }
}

/// RFC 8216 §4.2: a quoted-string is "a string ... enclosed in double
/// quotes"; it MUST NOT contain `"`, CR or LF. Every model field this crate
/// renders as a quoted-string attribute value or as a URI goes through the
/// constructors below, so a `\n` smuggled into a segment URI (e.g.
/// `"seg.m4s\n#EXT-X-ENDLIST"`) can never inject a tag line and an
/// embedded `"` can never break out of the attribute list (audit BH-W7,
/// issue #1111).
const QUOTED_STRING_FORBIDDEN: &[char] = &['"', '\r', '\n'];

/// Bytes in a CENC key id (Common Encryption, de facto) and an `#EXT-X-KEY` `IV` (RFC 8216 §4.3.2.4): both are 128-bit.
pub const KEY_MATERIAL_LEN: usize = 16;

/// Fields of the serde struct `AttrValue` renders: `value` and `quoted`.
const ATTR_VALUE_FIELDS: usize = 2;

/// First `u32` code point after C0 that a playlist forbids: `SPACE`
/// (RFC 8216bis §4.1).
const CONTROL_MAX_C0: u32 = 0x20;

/// `DEL`, the next forbidden code point (RFC 8216bis §4.1).
const DEL_CODE_POINT: u32 = 0x7F;

/// Last C1 code point, `U+009F` (RFC 8216bis §4.1).
const CONTROL_MAX_C1: u32 = 0x9F;

/// Hold-back floor as a multiple of `PART-TARGET` (RFC 8216bis §6.2.4).
const HOLD_BACK_PART_TARGETS: f64 = 3.0;

/// Fractional digits in a millihertz value: 1000 mHz per Hz.
const MILLIHERTZ_PER_HZ_DECIMAL: u32 = 1000;

/// Radix of the decimal integers a `FRAME-RATE` value carries.
const DECIMAL_BASE: u32 = 10;

/// Decimal hundreds and tens weights of the same radix.
const DECIMAL_HUNDREDS: u32 = 100;

/// Digit at or above which the same-radix rounding term carries.
const ROUND_UP_DIGIT: u32 = 5;

/// Hexadecimal digits per byte: an `SCTE35-CMD` value must hold whole bytes.
const HEX_DIGITS_PER_BYTE: usize = 2;

/// Rounding term for a value converted to whole milliseconds.
const ROUND_TO_NEAREST: f64 = 0.5;

/// Window size for walking consecutive entries.
const PAIR_WINDOW: usize = 2;

/// A control character RFC 8216bis §4.1 forbids in a playlist: C0
/// (U+0000..=U+001F), DEL (U+007F) or C1 (U+0080..=U+009F).
///
/// The new typed paths (DATERANGE and vendor tags) reject these; the general
/// [`AttrValue`] used by whole-playlist parsing deliberately keeps its
/// historical tolerance, so an unknown attribute carrying a tab still parses.
pub(crate) fn has_forbidden_control(value: &str) -> bool {
    value.chars().any(|c| {
        let code = c as u32;
        code < CONTROL_MAX_C0 || (DEL_CODE_POINT..=CONTROL_MAX_C1).contains(&code)
    })
}

/// Reject a value that cannot be rendered as an RFC 8216 §4.2
/// quoted-string (see [`QUOTED_STRING_FORBIDDEN`]).
fn validate_quoted_string(value: &str, what: &str) -> Result<()> {
    if let Some(bad) = value.chars().find(|c| QUOTED_STRING_FORBIDDEN.contains(c)) {
        return Err(Error::InvalidQuotedString {
            what: what.to_string(),
            bad_char: bad,
            value: value.to_string(),
        });
    }
    Ok(())
}

/// The opaque playlist-level tag lines that [`MediaPlaylist::iframes_only`]
/// does not also render, so `#EXT-X-I-FRAMES-ONLY` is written once
/// (issue #4214).
///
/// A parsed declaration keeps its wire line in [`MediaPlaylist::extra_tags`]
/// and sets the flag, which renders that same line in the header block; the
/// opaque copy is dropped when the flag is set. A caller-pushed line with the
/// flag cleared still renders, so a hand-built playlist keeps every line it
/// was given.
fn declarations_without_a_typed_copy(parsed: &[String], declared: bool) -> Vec<String> {
    parsed
        .iter()
        .filter(|line| !(declared && line.as_str() == EXT_X_IFRAMES_ONLY_TAG))
        .cloned()
        .collect()
}

/// A tag line this crate re-emits verbatim (an opaque `extra_tags`/
/// `pre_tags` entry) is not a quoted-string, but it is one line: a CR or LF
/// inside it would split it into two lines and inject a tag (audit BH-W7,
/// issue #1111). It must also actually be a tag — non-empty and starting
/// `#EXT` — or it would render as a URI line (a segment reference) or as a
/// bare terminator instead of the tag the caller meant (audit 20 finding 51,
/// issue #2862).
fn validate_tag_body(what: &str, tags: &[String]) -> Result<()> {
    for tag in tags {
        if let Some(bad) = tag.chars().find(|c| *c == '\r' || *c == '\n') {
            return Err(Error::InvalidQuotedString {
                what: what.to_string(),
                bad_char: bad,
                value: tag.clone(),
            });
        }
        if !tag.starts_with("#EXT") {
            return Err(Error::InvalidTagLine {
                what: what.to_string(),
                value: tag.clone(),
            });
        }
    }
    Ok(())
}

/// RFC 8216 §4.1: a URI line is the whole line, so a CR or LF inside one is
/// a tag/line injection; §4.2 forbids `"` in a quoted-string URI.
fn validate_uri(value: &str, what: &str) -> Result<()> {
    if let Some(bad) = value.chars().find(|c| QUOTED_STRING_FORBIDDEN.contains(c)) {
        return Err(Error::InvalidUri {
            what: what.to_string(),
            bad_char: bad,
            value: value.to_string(),
        });
    }
    Ok(())
}

/// Render the `#EXT-X-START:...` line (RFC 8216bis §4.4.2.2, issue #872).
fn push_start_line(s: &mut String, start: &StartPoint) {
    s.push_str(&format!(
        "#EXT-X-START:TIME-OFFSET={}",
        format_signed_secs(start.time_offset)
    ));
    if start.precise {
        s.push_str(",PRECISE=YES");
    }
    render_attribute_list(s, &start.extra_attrs);
    s.push('\n');
}

/// Parse the `#EXT-X-START:<attribute-list>` value.
fn parse_start(rest: &str, line_no: usize, line: &str) -> Result<StartPoint> {
    let (attrs, quoted) = attributes_strict(rest)?;
    let time_offset_str = require_attr(&attrs, "TIME-OFFSET", line_no, line, "EXT-X-START")?;
    let time_offset = parse_signed_decimal_seconds(&time_offset_str, line_no, line, "TIME-OFFSET")?;
    let precise = attrs.get("PRECISE").map(String::as_str) == Some("YES");
    let extra_attrs = filter_extra_attrs(&attrs, &["TIME-OFFSET", "PRECISE"], &quoted)?;
    Ok(StartPoint {
        time_offset,
        precise,
        extra_attrs,
    })
}

/// Render one `#EXT-X-SESSION-DATA:...` line (RFC 8216bis §4.4.6.4, issue #872).
fn push_session_data_line(s: &mut String, sd: &SessionData) -> Result<()> {
    validate_quoted_string(&sd.data_id, "EXT-X-SESSION-DATA DATA-ID")?;
    s.push_str(&format!("#EXT-X-SESSION-DATA:DATA-ID=\"{}\"", sd.data_id));
    match &sd.content {
        SessionDataContent::Value(v) => {
            validate_quoted_string(v, "EXT-X-SESSION-DATA VALUE")?;
            s.push_str(&format!(",VALUE=\"{v}\""));
        }
        SessionDataContent::Uri { uri, format } => {
            validate_uri(uri, "EXT-X-SESSION-DATA URI")?;
            s.push_str(&format!(",URI=\"{uri}\""));
            if *format == SessionDataFormat::Raw {
                s.push_str(",FORMAT=RAW");
            }
        }
    }
    if let Some(lang) = &sd.language {
        validate_quoted_string(lang, "EXT-X-SESSION-DATA LANGUAGE")?;
        s.push_str(&format!(",LANGUAGE=\"{lang}\""));
    }
    render_attribute_list(s, &sd.extra_attrs);
    s.push('\n');
    Ok(())
}

/// Parse an `#EXT-X-SESSION-DATA:<attribute-list>` value.
fn parse_session_data(rest: &str, line_no: usize, line: &str) -> Result<SessionData> {
    let (attrs, quoted) = attributes_strict(rest)?;
    let data_id = require_attr(&attrs, "DATA-ID", line_no, line, "EXT-X-SESSION-DATA")?;
    let value = attrs.get("VALUE");
    let uri = attrs.get("URI");
    let content = match (value, uri) {
        (Some(v), None) => SessionDataContent::Value(v.clone()),
        (None, Some(u)) => {
            let format = match attrs.get("FORMAT").map(String::as_str) {
                Some("RAW") => SessionDataFormat::Raw,
                _ => SessionDataFormat::Json,
            };
            SessionDataContent::Uri {
                uri: u.clone(),
                format,
            }
        }
        (Some(_), Some(_)) => {
            return Err(Error::HlsParse {
                line_no,
                line: line.to_string(),
                reason: "EXT-X-SESSION-DATA must not contain both VALUE and URI".to_string(),
            });
        }
        (None, None) => {
            return Err(Error::HlsParse {
                line_no,
                line: line.to_string(),
                reason: "EXT-X-SESSION-DATA must contain either VALUE or URI".to_string(),
            });
        }
    };
    let language = attrs.get("LANGUAGE").cloned();
    let known: &[&str] = match &content {
        SessionDataContent::Value(_) => &["DATA-ID", "VALUE", "LANGUAGE"],
        SessionDataContent::Uri { .. } => &["DATA-ID", "URI", "FORMAT", "LANGUAGE"],
    };
    let extra_attrs = filter_extra_attrs(&attrs, known, &quoted)?;
    Ok(SessionData {
        data_id,
        content,
        language,
        extra_attrs,
    })
}

/// The `IV` attribute value: `0x` then the 128-bit value as hexadecimal.
fn render_iv(iv: &[u8; KEY_MATERIAL_LEN]) -> String {
    format!("0x{}", hex_encode(iv))
}

/// Render one `#EXT-X-SESSION-KEY:...` line (RFC 8216bis §4.4.6.5, issue #872).
fn push_session_key_line(s: &mut String, sk: &SessionKey) -> Result<()> {
    s.push_str(&format!("#EXT-X-SESSION-KEY:METHOD={}", sk.method.name()));
    if let Some(uri) = &sk.uri {
        validate_uri(uri, "EXT-X-SESSION-KEY URI")?;
        s.push_str(&format!(",URI=\"{uri}\""));
    }
    if let Some(iv) = &sk.iv {
        s.push_str(&format!(",IV=0x{}", hex_encode(iv)));
    }
    if let Some(kf) = &sk.keyformat {
        validate_quoted_string(kf, "EXT-X-SESSION-KEY KEYFORMAT")?;
        s.push_str(&format!(",KEYFORMAT=\"{kf}\""));
    }
    if let Some(kfv) = &sk.keyformatversions {
        validate_quoted_string(kfv, "EXT-X-SESSION-KEY KEYFORMATVERSIONS")?;
        s.push_str(&format!(",KEYFORMATVERSIONS=\"{kfv}\""));
    }
    render_attribute_list(s, &sk.extra_attrs);
    s.push('\n');
    Ok(())
}

/// Parse an `#EXT-X-SESSION-KEY:<attribute-list>` value (same attribute set
/// as `#EXT-X-KEY`, RFC 8216bis §4.4.4.4, except METHOD MUST NOT be NONE).
fn parse_session_key(rest: &str, line_no: usize) -> Result<SessionKey> {
    let line = format!("#EXT-X-SESSION-KEY:{rest}");
    parse_key_attributes(rest, line_no, line.as_str(), "EXT-X-SESSION-KEY", false)
}

/// Parse an `#EXT-X-KEY:<attribute-list>` value (RFC 8216 §4.3.2.4).
fn parse_media_key(rest: &str, line_no: usize, line: &str) -> Result<SessionKey> {
    parse_key_attributes(rest, line_no, line, "EXT-X-KEY", true)
}

fn parse_key_attributes(
    rest: &str,
    line_no: usize,
    line: &str,
    tag: &str,
    allow_none: bool,
) -> Result<SessionKey> {
    let (attrs, quoted) = attributes_strict(rest)?;
    let method_str = require_attr(&attrs, "METHOD", line_no, line, tag)?;
    let method = match method_str.as_str() {
        "NONE" if allow_none => EncryptionMethod::None,
        "NONE" => {
            return Err(Error::HlsParse {
                line_no,
                line: line.to_string(),
                reason: "EXT-X-SESSION-KEY METHOD MUST NOT be NONE (RFC 8216bis §4.4.6.5)"
                    .to_string(),
            });
        }
        "AES-128" => EncryptionMethod::Aes128,
        "SAMPLE-AES" => EncryptionMethod::SampleAes,
        "SAMPLE-AES-CTR" => EncryptionMethod::SampleAesCtr,
        "AES-256-GCM" => EncryptionMethod::Aes256Gcm,
        other => {
            return Err(Error::HlsParse {
                line_no,
                line: line.to_string(),
                reason: format!("{tag} METHOD value {other:?} is not recognized"),
            });
        }
    };
    if method == EncryptionMethod::None && attrs.len() > 1 {
        return Err(Error::HlsParse {
            line_no,
            line: line.to_string(),
            reason: format!(
                "{tag} METHOD=NONE MUST NOT carry other attributes (RFC 8216bis §4.4.4.4)"
            ),
        });
    }
    let uri = attrs.get("URI").cloned();
    let iv = match attrs.get("IV") {
        Some(v) => Some(parse_iv(v)?),
        None => None,
    };
    let keyformat = attrs.get("KEYFORMAT").cloned();
    let keyformatversions = attrs.get("KEYFORMATVERSIONS").cloned();
    let extra_attrs = filter_extra_attrs(&attrs, &KEY_ATTR_NAMES, &quoted)?;
    Ok(SessionKey {
        method,
        uri,
        iv,
        keyformat,
        keyformatversions,
        extra_attrs,
    })
}

/// Parse a `0x`-prefixed hexadecimal-sequence attribute value into
/// exactly 16 bytes — the 128-bit IV of `#EXT-X-KEY`/`#EXT-X-SESSION-KEY`
/// (RFC 8216bis §4.4.4.4).
fn parse_iv(s: &str) -> Result<[u8; KEY_MATERIAL_LEN]> {
    let mut out = [0u8; KEY_MATERIAL_LEN];
    s.strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .and_then(|hex| broadcast_common::hex::hex_decode_into(hex, &mut out).ok())
        .ok_or_else(|| Error::InvalidIv {
            value: s.to_string(),
        })?;
    Ok(out)
}

/// Format a possibly-negative seconds value (RFC 8216bis §4.2
/// signed-decimal-floating-point — `#EXT-X-START`'s `TIME-OFFSET`), reusing
/// [`format_secs`] for the magnitude. Infallible: [`SignedDecimalSeconds`]
/// is always finite (issue #1140 T12/BH-W4), so there is no non-finite
/// case left to guard against.
fn format_signed_secs(v: SignedDecimalSeconds) -> String {
    let v = v.get();
    if v < 0.0 {
        // Safe: `-v` of a finite negative value is finite and non-negative.
        format!("-{}", format_secs(DecimalSeconds::new_unchecked(-v)))
    } else {
        format_secs(DecimalSeconds::new_unchecked(v))
    }
}

/// Format a non-negative seconds value as an HLS decimal-floating-point
/// (RFC 8216bis §4.2), **losslessly**.
///
/// Prefers the historical compact millisecond form (`0.334`, `1.5`, `6` —
/// trailing zeros trimmed) whenever that form re-parses to bit-identical
/// `v`, so output for the overwhelmingly common ms-granular case is
/// unchanged. When it would not (a real LL-HLS playlist's `2.00004`, a real
/// segment's `9.9766`), falls back to `core`'s `Display for f64`, which
/// emits the shortest decimal string that round-trips exactly — never
/// scientific notation, so the result is always valid §4.2 syntax.
///
/// The millisecond-rounding this replaced silently corrupted any duration
/// finer than 1 ms: `2.00004` rendered as `2`. Caught by round-tripping the
/// real Apple `fixtures/hls/real/` playlists (issue #872), which no
/// hand-made 3-decimal fixture could have surfaced.
pub(crate) fn format_secs(v: DecimalSeconds) -> String {
    // Infallible (issue #1140 T12/BH-W4): `DecimalSeconds` is always finite
    // and non-negative, so there is no NaN/inf/negative case left to guard
    // against here — the validation lives entirely at construction.
    let v = v.get();
    let millis = (v * f64::from(MILLIHERTZ_PER_HZ_DECIMAL) + ROUND_TO_NEAREST) as u64;
    let whole = millis / u64::from(MILLIHERTZ_PER_HZ_DECIMAL);
    let frac = millis % u64::from(MILLIHERTZ_PER_HZ_DECIMAL);
    let compact = if frac == 0 {
        format!("{whole}")
    } else {
        let mut f = format!("{frac:03}");
        while f.ends_with('0') {
            f.pop();
        }
        format!("{whole}.{f}")
    };
    if compact.parse::<f64>() == Ok(v) {
        return compact;
    }
    format!("{v}")
}

/// Format an `#EXTINF` duration losslessly (RFC 8216bis §4.4.4.1).
///
/// Three tiers, in order:
///
/// 1. **An exactly-whole number of seconds renders as an integer** (`4.0` ->
///    `4`), so the playlist contains no floating-point duration value and is
///    honestly compatible with protocol version 1 (§8 row 3 — see
///    [`is_fractional_duration`], which is defined in terms of this
///    function). Rendering `4.000` here instead declared a float while
///    emitting no `EXT-X-VERSION`, locking a v1/v2 client into a value it
///    cannot parse.
///
///    §4.4.4.1 makes this a MUST, not merely an option: `duration` "is a
///    decimal-floating-point **or decimal-integer** number", and "if the
///    compatibility version number is less than 3, durations MUST be
///    integers". Emitting no `EXT-X-VERSION` tag means version 1, so an
///    integral render is the only conforming output. (§4.4.4.1 also SHOULDs
///    that durations be floating-point for accuracy — but that is authoring
///    advice subordinate to the MUST, and it is satisfied the moment a
///    caller supplies a genuinely fractional duration, which every real
///    keyframe-cutting segmenter does.)
/// 2. Otherwise the historical fixed 3-decimal rendering (`9.009` — the form
///    every RFC 8216 example and every existing consumer of this crate
///    expects) whenever it re-parses to bit-identical `v`.
/// 3. Otherwise the shortest exactly-round-tripping decimal, same rule as
///    [`format_secs`]. A hardcoded `{:.3}` alone loses real-world precision —
///    Apple's BipBop playlists carry `#EXTINF:9.9766`, which would render
///    back as `9.977` (issue #882).
fn format_extinf(v: DecimalSeconds) -> String {
    // Infallible, same reasoning as `format_secs` (issue #1140 T12/BH-W4).
    let v = v.get();
    if let Some(whole) = whole_seconds(v) {
        return format!("{whole}");
    }
    let three = format!("{v:.3}");
    if three.parse::<f64>() == Ok(v) {
        return three;
    }
    format!("{v}")
}

/// `Some(n)` if `v` is exactly the whole number of seconds `n`, else `None`.
///
/// Uses an integer cast rather than `f64::fract()`, which is `std`-only and
/// unavailable to this `no_std`+`alloc` crate (same constraint that shaped
/// [`format_secs`]). The round-trip comparison is what makes it exact: a
/// value with any fractional part, however small, fails `(v as u64) as f64
/// == v` and is rejected.
fn whole_seconds(v: f64) -> Option<u64> {
    if !v.is_finite() || !(0.0..WHOLE_SECONDS_CAST_LIMIT).contains(&v) {
        return None;
    }
    let whole = v as u64;
    (whole as f64 == v).then_some(whole)
}

/// Upper bound for the `f64 -> u64` cast in [`whole_seconds`]. Beyond 2^53 an
/// `f64` cannot represent consecutive integers anyway, so a duration that
/// large is not a meaningful segment length; falling through to the decimal
/// path is the safe answer.
const WHOLE_SECONDS_CAST_LIMIT: f64 = 9_007_199_254_740_992.0; // 2^53

/// Parse an RFC 8216bis §4.2 `decimal-floating-point` value into `f64` with
/// the strict lexical grammar (audit BH-W4, issue #1111). `f64::from_str`
/// alone accepts `nan`, `inf`, `infinity`, a leading `+`, and exponent
/// notation — none of which §4.2 allows — so `#EXTINF:nan,` previously
/// parsed `Ok` into a NaN duration that a downstream range check
/// (`x < lo || x > hi`) silently treated as in-range. `signed` is true only
/// where the spec allows a signed-decimal (TIME-OFFSET, §4.4.2.2).
fn parse_decimal_float(
    s: &str,
    line_no: usize,
    line: &str,
    what: &str,
    signed: bool,
) -> Result<f64> {
    let t = s.trim();
    if !is_valid_decimal_token(t, signed) {
        return Err(Error::HlsParse {
            line_no,
            line: line.to_string(),
            reason: format!("{what} value {s:?} is not a valid decimal number"),
        });
    }
    // The grammar above accepts only finite values (non-negative unless
    // `signed`).
    t.parse::<f64>().map_err(|_| Error::HlsParse {
        line_no,
        line: line.to_string(),
        reason: format!("{what} value {s:?} is not a valid number"),
    })
}

/// Parse an RFC 8216bis §4.2 `decimal-integer` into `T` with the strict
/// lexical grammar (audit BH-W4, issue #1111). The integer `from_str` impls
/// reject `nan`/`inf`/exponent notation on their own, but they *accept* a
/// leading `+` (e.g. `BANDWIDTH=+7`), which §4.2's decimal-integer grammar
/// does not allow. `parse_decimal_float` covers the float attributes; every
/// integer attribute parse goes through here.
fn parse_decimal_int<T: core::str::FromStr>(
    s: &str,
    line_no: usize,
    line: &str,
    what: &str,
) -> Result<T> {
    let t = s.trim();
    if !is_valid_decimal_token(t, false) {
        return Err(Error::HlsParse {
            line_no,
            line: line.to_string(),
            reason: format!("{what} value {s:?} is not a valid decimal integer"),
        });
    }
    t.parse::<T>().map_err(|_| Error::HlsParse {
        line_no,
        line: line.to_string(),
        reason: format!("{what} value {s:?} is not a valid number"),
    })
}

/// Validate an RFC 8216bis §4.2 `decimal-floating-point` (or
/// `decimal-integer`) token's *lexical form* before handing it to
/// `f64::from_str`: `-`? (if `signed`) `[0-9]+` (`.` `[0-9]+`)? — nothing
/// else. `f64::from_str` alone is far more permissive than the spec (it
/// also accepts `nan`, `inf`, `infinity`, a leading `+`, and exponent
/// notation, none of which §4.2 allows) and would otherwise let
/// `#EXTINF:nan,` (audit BH-W4) parse successfully into a NaN duration
/// that a downstream range check (`x < lo || x > hi`) silently treats as
/// in-range, or that panics `Duration::from_secs_f64` later. Only
/// `TIME-OFFSET` accepts a sign, per §4.4.2.2.
fn is_valid_decimal_token(s: &str, signed: bool) -> bool {
    let s = s.strip_prefix('-').filter(|_| signed).unwrap_or(s);
    let (int_part, frac_part) = match s.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (s, None),
    };
    if int_part.is_empty() || !int_part.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    match frac_part {
        Some(f) => !f.is_empty() && f.bytes().all(|b| b.is_ascii_digit()),
        None => true,
    }
}

/// A validated RFC 8216bis §4.2 `decimal-floating-point` seconds value:
/// always finite and non-negative. The field type for every unsigned
/// duration attribute this crate models (`EXTINF`, `PART-TARGET`,
/// `PART-HOLD-BACK`, `CAN-SKIP-UNTIL`, `HOLD-BACK`, `EXT-X-PART`
/// `DURATION`) — issue #1140 T12/BH-W4: previously a directly-constructed
/// `f64` field could hold NaN/infinite/negative, and the (necessarily
/// infallible) `to_m3u8` renderer clamped it to `"0"` rather than ever
/// emitting invalid syntax. With the value validated at construction, no
/// invalid value can exist for the renderer to have to defend against.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DecimalSeconds(f64);

impl DecimalSeconds {
    /// `0.0` — always valid; the natural default.
    pub const ZERO: Self = Self(0.0);

    /// Validate `value`: finite and non-negative, or
    /// [`Error::InvalidDecimalSeconds`].
    pub fn new(value: f64) -> Result<Self> {
        if value.is_finite() && value >= 0.0 {
            Ok(Self(value))
        } else {
            Err(Error::InvalidDecimalSeconds(value))
        }
    }

    /// The validated seconds value.
    #[must_use]
    pub fn get(self) -> f64 {
        self.0
    }

    /// `duration` as seconds, infallibly: a `Duration` is always finite and
    /// non-negative, so there is no invalid value to reject.
    ///
    /// A duration whose seconds do not fit an `f64` saturates there, which
    /// keeps the value finite (an `f64`'s infinity is not a valid decimal
    /// seconds attribute).
    #[must_use]
    pub fn from_duration(duration: Duration) -> Self {
        let secs = duration.as_secs_f64();
        Self(if secs.is_finite() { secs } else { f64::MAX })
    }

    /// `scale` times `duration` as seconds, infallibly: a non-negative
    /// multiplier of a valid value is valid, and the product saturates at
    /// `f64::MAX` instead of overflowing to infinity.
    #[must_use]
    pub fn from_duration_scaled(duration: Duration, scale: f64) -> Self {
        let secs = duration.as_secs_f64() * scale;
        Self(if secs.is_finite() { secs } else { f64::MAX })
    }

    /// Construct without re-validating — only for a value already known
    /// valid (this module's own strict-grammar parse, or a literal/`ZERO`).
    fn new_unchecked(value: f64) -> Self {
        debug_assert!(value.is_finite() && value >= 0.0, "{value} must be valid");
        Self(value)
    }
}

impl Default for DecimalSeconds {
    fn default() -> Self {
        Self::ZERO
    }
}

impl core::fmt::Display for DecimalSeconds {
    /// Delegates to `f64`'s own `Display` (not `format_secs`, which is
    /// this crate's specific §4.2 wire-syntax renderer) — for a caller
    /// that just wants to print the value.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Display::fmt(&self.0, f)
    }
}

/// As [`DecimalSeconds`], but signed — the one field RFC 8216bis allows to
/// be negative (`TIME-OFFSET`, §4.4.2.2: negative means "from the end of
/// the last Media Segment").
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SignedDecimalSeconds(f64);

impl SignedDecimalSeconds {
    /// `0.0` — always valid.
    pub const ZERO: Self = Self(0.0);

    /// Validate `value`: finite, or [`Error::InvalidSignedDecimalSeconds`].
    pub fn new(value: f64) -> Result<Self> {
        if value.is_finite() {
            Ok(Self(value))
        } else {
            Err(Error::InvalidSignedDecimalSeconds(value))
        }
    }

    /// The validated seconds value.
    #[must_use]
    pub fn get(self) -> f64 {
        self.0
    }

    /// Construct without re-validating — only for a value already known
    /// valid.
    fn new_unchecked(value: f64) -> Self {
        debug_assert!(value.is_finite(), "{value} must be finite");
        Self(value)
    }
}

impl core::fmt::Display for SignedDecimalSeconds {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Display::fmt(&self.0, f)
    }
}

/// Parse an RFC 8216bis §4.2 decimal-floating-point seconds value
/// (`EXTINF`, `PART`/`PART-INF`/`SERVER-CONTROL` durations — all
/// non-negative) with the strict lexical grammar [`is_valid_decimal_token`]
/// checks, rather than `f64::from_str`'s much wider grammar (issue #1140 /
/// audit BH-W4).
fn parse_decimal_seconds(
    s: &str,
    line_no: usize,
    line: &str,
    what: &str,
) -> Result<DecimalSeconds> {
    // The grammar in `parse_decimal_float` accepts only finite,
    // non-negative values.
    parse_decimal_float(s, line_no, line, what, false).map(DecimalSeconds::new_unchecked)
}

/// As [`parse_decimal_seconds`], but also accepts a leading `-` — used only
/// for `#EXT-X-START`'s `TIME-OFFSET` (RFC 8216bis §4.4.2.2, which allows a
/// negative offset from the end of the playlist).
fn parse_signed_decimal_seconds(
    s: &str,
    line_no: usize,
    line: &str,
    what: &str,
) -> Result<SignedDecimalSeconds> {
    // The grammar in `parse_decimal_float` accepts only finite values.
    parse_decimal_float(s, line_no, line, what, true).map(SignedDecimalSeconds::new_unchecked)
}

/// Split an HLS `<attribute-list>` (RFC 8216bis §4.2: comma-separated
/// `AttributeName=AttributeValue` pairs, where a quoted-string value may
/// itself contain commas) into a name → value map, plus the set of names
/// whose value was written as a quoted-string on the wire.
///
/// This is the single attribute-list tokenizer for the workspace (issue
/// #1140 T12): `ssai-runtime` and `timed-metadata` each carried their own
/// copy of this exact honour-quoted-commas algorithm (audit r14-SSAI-O1);
/// both now call this function instead. Quoted values are returned with
/// their surrounding `"` stripped; unquoted (enumerated-string / decimal)
/// values are returned as-is — named/typed attribute extraction (every
/// `require_attr`/`.get(...)` call site) reads only the value map (issue
/// #1045 / audit BH-C1 — `filter_extra_attrs` uses the quoted-name set to
/// build a lossless [`AttrValue`] per unmodeled attribute).
pub fn parse_attribute_list(s: &str) -> (BTreeMap<String, String>, BTreeSet<String>) {
    let (map, names) = scan_attribute_list(s, false).unwrap_or_default();
    (map, names.quoted)
}

/// Strict [`parse_attribute_list`]: an unterminated quoted-string is
/// [`Error::UnterminatedQuotedString`] and a repeated `AttributeName` is
/// [`Error::DuplicateAttribute`] (RFC 8216bis §4.2: "A given AttributeName
/// MUST NOT appear more than once in a given AttributeList"). Every typed
/// playlist parser in this crate uses this form.
pub fn parse_attribute_list_strict(
    s: &str,
) -> Result<(BTreeMap<String, String>, BTreeSet<String>)> {
    let (map, names) = scan_attribute_list(s, true)?;
    Ok((map, names.quoted))
}

fn attributes_strict(s: &str) -> Result<(BTreeMap<String, String>, AttributeNames)> {
    scan_attribute_list(s, true)
}

fn scan_attribute_list(
    s: &str,
    strict: bool,
) -> Result<(BTreeMap<String, String>, AttributeNames)> {
    let mut map = BTreeMap::new();
    let mut names = AttributeNames::default();
    let bytes = s.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    while i < len {
        while i < len && (bytes[i] == b',' || bytes[i].is_ascii_whitespace()) {
            i += 1;
        }
        if i >= len {
            break;
        }
        let key_start = i;
        while i < len && bytes[i] != b'=' {
            i += 1;
        }
        if i >= len {
            break;
        }
        let key = &s[key_start..i];
        i += 1;
        let quoted = i < len && bytes[i] == b'"';
        let value = if quoted {
            i += 1;
            let value_start = i;
            while i < len && bytes[i] != b'"' {
                i += 1;
            }
            let value = &s[value_start..i];
            if i < len {
                i += 1;
            } else if strict {
                return Err(Error::UnterminatedQuotedString {
                    list: s.to_string(),
                });
            }
            value
        } else {
            let value_start = i;
            while i < len && bytes[i] != b',' {
                i += 1;
            }
            &s[value_start..i]
        };
        if strict && map.contains_key(key) {
            return Err(Error::DuplicateAttribute {
                name: key.to_string(),
            });
        }
        if map.insert(key.to_string(), value.to_string()).is_none() {
            names.order.push(key.to_string());
        }
        if quoted {
            names.quoted.insert(key.to_string());
        }
    }
    Ok((map, names))
}

/// Which attributes of a scanned list were quoted-strings, and the order the
/// names first appeared on the wire (the value map is sorted by name).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AttributeNames {
    quoted: BTreeSet<String>,
    order: Vec<String>,
}

impl AttributeNames {
    /// Whether `name` was written as a quoted-string.
    #[must_use]
    pub fn is_quoted(&self, name: &str) -> bool {
        self.quoted.contains(name)
    }
}

/// Scan an attribute list under the strict RFC 8216bis §4.2 grammar, keeping
/// every attribute in wire order and its exact [`AttrValue`] (including
/// whether it was quoted), so a parsed tag re-renders byte-identically.
///
/// Unlike [`parse_attribute_list_strict`], this rejects what a playlist
/// parser used to tolerate: whitespace outside a quoted-string, a name with
/// no `=`, an empty or trailing pair, characters after a closing quote, and a
/// bare value containing `"`.
fn scan_attribute_list_wire(s: &str) -> Result<Vec<(String, AttrValue)>> {
    let invalid = |reason| Error::InvalidAttributeList {
        list: s.to_string(),
        reason,
    };
    if s.is_empty() {
        return Err(invalid(AttributeListError::Empty));
    }
    let bytes = s.as_bytes();
    let len = bytes.len();
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    let mut i = 0;
    while i < len {
        let name_start = i;
        while i < len && bytes[i] != b'=' {
            if bytes[i] == b',' {
                return Err(invalid(AttributeListError::MissingEquals));
            }
            if bytes[i].is_ascii_whitespace() {
                return Err(invalid(AttributeListError::Whitespace));
            }
            i += 1;
        }
        if i >= len {
            return Err(invalid(AttributeListError::MissingEquals));
        }
        let name = &s[name_start..i];
        if !crate::daterange::is_attribute_name(name) {
            return Err(invalid(AttributeListError::InvalidName));
        }
        if !seen.insert(name.to_string()) {
            return Err(Error::DuplicateAttribute {
                name: name.to_string(),
            });
        }
        i += 1;
        if i >= len {
            return Err(invalid(AttributeListError::EmptyValue));
        }
        let value = if bytes[i] == b'"' {
            i += 1;
            let value_start = i;
            while i < len && bytes[i] != b'"' {
                if bytes[i] == b'\r' || bytes[i] == b'\n' {
                    return Err(invalid(AttributeListError::UnterminatedQuote));
                }
                i += 1;
            }
            if i >= len {
                return Err(invalid(AttributeListError::UnterminatedQuote));
            }
            let value = &s[value_start..i];
            i += 1;
            if i < len && bytes[i] != b',' {
                return Err(invalid(AttributeListError::TrailingCharacters));
            }
            if has_forbidden_control(value) {
                return Err(invalid(AttributeListError::ControlCharacter));
            }
            AttrValue::quoted(value)?
        } else {
            let value_start = i;
            while i < len && bytes[i] != b',' {
                if bytes[i] == b'"' {
                    return Err(invalid(AttributeListError::QuoteInBareValue));
                }
                if bytes[i].is_ascii_whitespace() {
                    return Err(invalid(AttributeListError::Whitespace));
                }
                i += 1;
            }
            let value = &s[value_start..i];
            if value.is_empty() {
                return Err(invalid(AttributeListError::EmptyValue));
            }
            if has_forbidden_control(value) {
                return Err(invalid(AttributeListError::ControlCharacter));
            }
            AttrValue::bare(value)?
        };
        out.push((name.to_string(), value));
        if i < len {
            i += 1;
            if i >= len {
                return Err(invalid(AttributeListError::TrailingComma));
            }
        }
    }
    if out.is_empty() {
        return Err(invalid(AttributeListError::Empty));
    }
    Ok(out)
}

/// A bare attribute value is a hexadecimal-sequence: `0x`/`0X` plus a
/// non-zero count of `[0-9A-F]` digits (RFC 8216bis §4.2 sets no length rule).
fn is_hexadecimal_sequence(value: &str) -> bool {
    let Some(digits) = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
    else {
        return false;
    };
    !digits.is_empty()
        && digits
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b))
        || lowercase_hexadecimal_sequence(value)
}

/// A hexadecimal-sequence as an `X-` attribute value has always been
/// written by a producer that hex-encodes opaque bytes: lowercase digits.
/// §4.4.5.1's `X-` value kinds admit it (unlike `SCTE35-*`, which this crate
/// reads strictly uppercase); the bytes decode the same.
fn lowercase_hexadecimal_sequence(value: &str) -> bool {
    let Some(digits) = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
    else {
        return false;
    };
    !digits.is_empty()
        && digits
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The `0x`-prefixed uppercase hexadecimal-sequence spelling of an
/// `SCTE35-CMD`/`-OUT`/`-IN` payload, the inverse of
/// [`daterange::DateRange::scte35`].
pub(crate) fn hex_encode_scte35(bytes: &[u8]) -> String {
    format!("0x{}", broadcast_common::hex::hex_encode_upper(bytes))
}

/// An `SCTE35-CMD`/`-OUT`/`-IN` value must be whole bytes, so its digit count
/// is even in addition to the §4.2 hexadecimal-sequence grammar.
pub(crate) fn is_scte35_hexadecimal_sequence(value: &str) -> bool {
    let Some(digits) = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
    else {
        return false;
    };
    !digits.is_empty()
        && digits.len() % HEX_DIGITS_PER_BYTE == 0
        && digits
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b))
}

/// From an already-parsed attribute map, collect every attribute whose name
/// is not in `known` into a `Vec<(name, AttrValue)>`, sorted by name for
/// deterministic serialization. `quoted` (from [`parse_attribute_list`]) decides
/// [`AttrValue::quoted`] vs. [`AttrValue::bare`] per entry — the recorded
/// wire form, not a guess (issue #1045 / audit BH-C1).
///
/// Fallible because [`AttrValue::quoted`]/[`AttrValue::bare`] validate their
/// content (issue #1045 T12); in practice this can only fail for a
/// malformed *bare* token whose text happens to contain `"` or whitespace
/// (a bare token's own scan stops at the next `,`, so it can hold those; a
/// quoted token's content can never contain an unescaped `"`, and neither
/// form can span a CR/LF since input is split into lines first).
/// Fold a repeated tag's unmodelled attributes into the ones already seen:
/// one rendered line states each name once, so a later value replaces the
/// earlier one in its place.
fn merge_extra_attrs(target: &mut Vec<(String, AttrValue)>, new: Vec<(String, AttrValue)>) {
    for (name, value) in new {
        match target.iter_mut().find(|(seen, _)| *seen == name) {
            Some(slot) => slot.1 = value,
            None => target.push((name, value)),
        }
    }
}

fn filter_extra_attrs(
    attrs: &BTreeMap<String, String>,
    known: &[&str],
    names: &AttributeNames,
) -> Result<Vec<(String, AttrValue)>> {
    names
        .order
        .iter()
        .filter(|name| !known.contains(&name.as_str()))
        .filter_map(|name| attrs.get(name).map(|value| (name, value)))
        .map(|(name, value)| {
            let value = if names.is_quoted(name) {
                AttrValue::quoted(value.clone())?
            } else {
                AttrValue::bare(value.clone())?
            };
            Ok((name.clone(), value))
        })
        .collect()
}

/// Segment-scoped, *segment-defining* tags this crate does not model with a
/// typed field (RFC 8216bis §4.4.4.4 `EXT-X-KEY`, §4.4.4.3
/// `EXT-X-PROGRAM-DATE-TIME`, §4.4.5.1 `EXT-X-DATERANGE`, and the
/// `EXT-X-CUE-*` ad-marker family — a de-facto `EXT-X-CUE-OUT`/`EXT-X-CUE-IN`
/// convention the spec text does not define, matched by prefix here):
/// per §4.4.1 each applies until the next occurrence or the end of the
/// Playlist, so its position relative to segments is load-bearing.
/// `MediaPlaylist::parse` attaches such lines to the following segment's
/// [`MediaSegment::pre_tags`] instead of hoisting them into the
/// playlist-level `extra_tags` block (audit BH-W5, issue #1111).
fn is_segment_defining_tag(line: &str) -> bool {
    const SEGMENT_SCOPED: &[&str] = &["#EXT-X-KEY:", "#EXT-X-DATERANGE:", "#EXT-X-CUE-"];
    SEGMENT_SCOPED.iter().any(|prefix| line.starts_with(prefix))
}

/// The tag name of a `#EXT...` line, without the leading `#` and the
/// attribute list (RFC 8216bis §4.1).
fn tag_name(line: &str) -> &str {
    let body = line.strip_prefix('#').unwrap_or(line);
    body.split_once(':').map_or(body, |(name, _)| name)
}

/// Fetch a required attribute from an already-parsed attribute map, or
/// return a contextual [`crate::Error::HlsParse`] naming the missing
/// attribute and the owning tag.
fn require_attr(
    attrs: &BTreeMap<String, String>,
    key: &str,
    line_no: usize,
    line: &str,
    tag: &str,
) -> Result<String> {
    attrs.get(key).cloned().ok_or_else(|| Error::HlsParse {
        line_no,
        line: line.to_string(),
        reason: format!("{tag} missing required {key} attribute"),
    })
}

/// `VIDEO-RANGE` attribute of `#EXT-X-STREAM-INF` (RFC 8216bis §4.4.6.2,
/// spec text at `private/specs-verified/ietf/specs/ietf_draft_pantos_hls_rfc8216bis.txt` lines 2786-2815):
/// an enumerated bare token describing the dynamic range of the variant's video.
///
/// `SDR` for CICP transfer characteristics 1, 6, 13, 14, 15; `HLG` for 18;
/// `PQ` for 16. Any other code point (including 2 "unspecified" and the
/// reserved values) has no mapping and the attribute is omitted (absence
/// implies SDR).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum VideoRange {
    /// Standard dynamic range (`VIDEO-RANGE=SDR`).
    Sdr,
    /// Hybrid Log-Gamma (`VIDEO-RANGE=HLG`).
    Hlg,
    /// Perceptual Quantizer (`VIDEO-RANGE=PQ`).
    Pq,
}

impl VideoRange {
    /// The spec token (`"SDR"` / `"HLG"` / `"PQ"`), rendered bare and
    /// unquoted on the wire.
    pub fn name(&self) -> &'static str {
        match self {
            VideoRange::Sdr => "SDR",
            VideoRange::Hlg => "HLG",
            VideoRange::Pq => "PQ",
        }
    }

    /// Map a CICP transfer-characteristics code point (the value returned by
    /// `transmux`'s `TransferCharacteristics::code()`) to a [`VideoRange`],
    /// per RFC 8216bis §4.4.6.2. Returns `None` for any code point with no
    /// defined mapping (including 2 "unspecified" and reserved values), so
    /// the caller omits the attribute rather than inventing a value.
    pub fn from_transfer_characteristics(code: u8) -> Option<Self> {
        // Named CICP transfer-characteristics code points (H.264 Table E-4 /
        // H.265 Table E.4), per RFC 8216bis §4.4.6.2.
        const TRANSFER_BT709: u8 = 1;
        const TRANSFER_BT601: u8 = 6;
        const TRANSFER_IEC_61966_2_1: u8 = 13;
        const TRANSFER_BT2020_10BIT: u8 = 14;
        const TRANSFER_BT2020_12BIT: u8 = 15;
        const TRANSFER_SMPTE_ST_2084: u8 = 16;
        const TRANSFER_ARIB_STD_B67: u8 = 18;
        match code {
            TRANSFER_BT709
            | TRANSFER_BT601
            | TRANSFER_IEC_61966_2_1
            | TRANSFER_BT2020_10BIT
            | TRANSFER_BT2020_12BIT => Some(Self::Sdr),
            TRANSFER_SMPTE_ST_2084 => Some(Self::Pq),
            TRANSFER_ARIB_STD_B67 => Some(Self::Hlg),
            _ => None,
        }
    }

    /// Build the `("VIDEO-RANGE", AttrValue::bare(...))` extra attribute
    /// for a [`Variant`]/[`IFrameVariant`] `extra_attrs` list (or any
    /// attribute list assembled for `#EXT-X-STREAM-INF`), per RFC 8216bis
    /// §4.4.6.2. The value is the bare enumerated token
    /// (`"SDR"`/`"HLG"`/`"PQ"`).
    pub fn attr(self) -> (String, AttrValue) {
        (
            String::from("VIDEO-RANGE"),
            AttrValue::bare(self.name()).expect("VIDEO-RANGE token is a valid bare value"),
        )
    }
}

broadcast_core::impl_spec_display!(VideoRange);

/// `FRAME-RATE` for an `#EXT-X-STREAM-INF` — Apple HLS authoring
/// specification item 9.15 (MUST for every variant that includes video) and
/// RFC 8216bis §4.4.6.2 (`decimal-floating-point`).
///
/// Stored as an exact integer number of millihertz (1/1000 Hz), so the wire
/// form `FRAME-RATE=<int>.<3 digits>` (e.g. `25.000`, `29.970`,
/// `59.940`) is rendered and parsed without any floating-point rounding.
/// Construct with [`FrameRate::from_millihertz`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameRate(u32);

impl FrameRate {
    /// Build a [`FrameRate`] from an exact millihertz value.
    #[must_use]
    pub fn from_millihertz(millihertz: u32) -> Self {
        Self(millihertz)
    }

    /// The frame rate in millihertz (1/1000 Hz).
    #[must_use]
    pub fn millihertz(self) -> u32 {
        self.0
    }
}

impl core::fmt::Display for FrameRate {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let whole = self.0 / MILLIHERTZ_PER_HZ_DECIMAL;
        let frac = self.0 % MILLIHERTZ_PER_HZ_DECIMAL;
        write!(f, "{whole}.{frac:03}")
    }
}

impl core::str::FromStr for FrameRate {
    type Err = crate::Error;

    fn from_str(s: &str) -> Result<Self> {
        parse_frame_rate(s, 0, s)
    }
}

/// Media type of an `#EXT-X-MEDIA` rendition (RFC 8216bis §4.4.6.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum MediaType {
    /// Audio rendition.
    #[default]
    Audio,
    /// Video rendition.
    Video,
    /// Subtitle rendition.
    Subtitles,
    /// Closed-caption rendition (carried in-band; no URI).
    ClosedCaptions,
}

impl MediaType {
    /// The spec token (`"AUDIO"` / `"VIDEO"` / `"SUBTITLES"` /
    /// `"CLOSED-CAPTIONS"`).
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            MediaType::Audio => "AUDIO",
            MediaType::Video => "VIDEO",
            MediaType::Subtitles => "SUBTITLES",
            MediaType::ClosedCaptions => "CLOSED-CAPTIONS",
        }
    }
}

broadcast_core::impl_spec_display!(MediaType);

/// Typed `INSTREAM-ID` value for an `#EXT-X-MEDIA` rendition
/// (RFC 8216bis §4.4.6.1).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum InstreamId {
    /// A Line 21 Data Services channel (`"CC1"`..`"CC4"`).
    Cc(u8),
    /// A Digital Television Closed Captioning service block
    /// (`"SERVICE1"`..`"SERVICE63"`).
    Service(u8),
    /// Any other in-band rendition identifier (non-closed-caption types).
    Other(String),
}

const INSTREAM_CC_PREFIX: &str = "CC";
const INSTREAM_SERVICE_PREFIX: &str = "SERVICE";
const INSTREAM_CC_RANGE: core::ops::RangeInclusive<u8> = 1..=4;
const INSTREAM_SERVICE_RANGE: core::ops::RangeInclusive<u8> = 1..=63;

impl InstreamId {
    /// Render the wire form.
    #[must_use]
    pub fn render(&self) -> String {
        match self {
            InstreamId::Cc(n) => format!("{INSTREAM_CC_PREFIX}{n}"),
            InstreamId::Service(n) => format!("{INSTREAM_SERVICE_PREFIX}{n}"),
            InstreamId::Other(s) => s.clone(),
        }
    }

    /// Parse a closed-caption `INSTREAM-ID` value, rejecting `CC5+` and
    /// `SERVICE0`/`SERVICE64+`.
    pub fn parse_closed_captions(value: &str) -> Result<Self> {
        let invalid = || Error::InvalidInstreamId {
            value: value.to_string(),
        };
        let canonical_decimal = |digits: &str| -> Option<u8> {
            let well_formed = !digits.is_empty()
                && digits.bytes().all(|b| b.is_ascii_digit())
                && !digits.starts_with('0');
            well_formed.then(|| digits.parse().ok()).flatten()
        };
        if let Some(rest) = value.strip_prefix(INSTREAM_CC_PREFIX) {
            return canonical_decimal(rest)
                .filter(|n| INSTREAM_CC_RANGE.contains(n))
                .map(InstreamId::Cc)
                .ok_or_else(invalid);
        }
        if let Some(rest) = value.strip_prefix(INSTREAM_SERVICE_PREFIX) {
            return canonical_decimal(rest)
                .filter(|n| INSTREAM_SERVICE_RANGE.contains(n))
                .map(InstreamId::Service)
                .ok_or_else(invalid);
        }
        Err(invalid())
    }
}

/// Typed reference to a closed-caption group on a `Variant`
/// (RFC 8216bis §4.4.6.2).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ClosedCaptionsRef {
    /// A quoted `GROUP-ID` value referencing an `#EXT-X-MEDIA` group.
    Group(String),
    /// The enumerated, unquoted token `NONE`.
    None,
}

/// A single `#EXT-X-MEDIA` rendition entry in a multivariant playlist
/// (RFC 8216bis §4.4.6.1).
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct MediaRendition {
    /// `TYPE` attribute (REQUIRED).
    pub media_type: MediaType,
    /// `URI` attribute (optional; MUST NOT be present for closed captions).
    pub uri: Option<String>,
    /// `GROUP-ID` attribute (REQUIRED, non-empty).
    pub group_id: String,
    /// `LANGUAGE` attribute.
    pub language: Option<String>,
    /// `ASSOC-LANGUAGE` attribute.
    pub assoc_language: Option<String>,
    /// `NAME` attribute (REQUIRED, non-empty).
    pub name: String,
    /// `STABLE-RENDITION-ID` attribute.
    pub stable_rendition_id: Option<String>,
    /// `DEFAULT` attribute (absence implies NO).
    pub default: bool,
    /// `AUTOSELECT` attribute (absence implies NO).
    pub autoselect: bool,
    /// `FORCED` attribute (absence implies NO; only for subtitles).
    pub forced: bool,
    /// `INSTREAM-ID` attribute.
    pub instream_id: Option<InstreamId>,
    /// `BIT-DEPTH` attribute (audio only).
    pub bit_depth: Option<u32>,
    /// `SAMPLE-RATE` attribute (audio only).
    pub sample_rate: Option<u32>,
    /// `CHARACTERISTICS` attribute, split into individual MCTs.
    pub characteristics: Vec<String>,
    /// `CHANNELS` attribute (audio only).
    pub channels: Option<String>,
    /// Unmodeled attributes, retained for forward-compat / `REQ-` scanning.
    pub extra_attrs: Vec<(String, AttrValue)>,
}

/// A variant stream entry in a master playlist.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Variant {
    /// `BANDWIDTH` in bits per second.
    pub bandwidth: u32,
    /// `AVERAGE-BANDWIDTH` in bits per second (RFC 8216bis §4.4.6.2), or
    /// `None` when the `#EXT-X-STREAM-INF` carried no `AVERAGE-BANDWIDTH`
    /// attribute. Apple's HLS authoring specification item 9.14 requires an
    /// authored multivariant playlist to carry it; this crate models the
    /// attribute (parse and render) and leaves that obligation to the
    /// producer.
    pub average_bandwidth: Option<u32>,
    /// `FRAME-RATE` as an exact millihertz value (Apple HLS authoring
    /// specification item 9.15 — MUST for every variant that includes
    /// video), or `None` when the `#EXT-X-STREAM-INF` carried no
    /// `FRAME-RATE` attribute. This crate models the attribute (parse and
    /// render) and leaves the obligation to the producer; it is emitted
    /// only when the stream's H.264 SPS carries VUI `timing_info`
    /// (HEVC and codecs without VUI timing omit it, never inventing a
    /// value).
    pub frame_rate: Option<FrameRate>,
    /// `CODECS` — the quoted-string value of the `CODECS` attribute (e.g.
    /// `"avc1.64001e,mp4a.40.2"`), or `None` when the `#EXT-X-STREAM-INF`
    /// carried no `CODECS` attribute at all (audit BH-W6, issue #1111: it
    /// used to default to `""`, so the renderer emitted the invalid
    /// `CODECS=""` — a malformed codec list a strict client rejects).
    pub codecs: Option<String>,
    /// `RESOLUTION` as `(width, height)`, if present.
    pub resolution: Option<(u32, u32)>,
    /// URI of the media playlist for this variant.
    pub uri: String,
    /// `AUDIO` attribute: GROUP-ID of the audio rendition group, if any.
    pub audio: Option<String>,
    /// `VIDEO` attribute: GROUP-ID of the video rendition group, if any.
    pub video: Option<String>,
    /// `SUBTITLES` attribute: GROUP-ID of the subtitle rendition group, if any.
    pub subtitles: Option<String>,
    /// `CLOSED-CAPTIONS` attribute: a group reference or `NONE`.
    pub closed_captions: Option<ClosedCaptionsRef>,
    /// Unmodeled attributes, retained so `REQ-` prefixed names can fire
    /// RFC 8216bis §8 row 12. Sorted by name on parse (deterministic).
    pub extra_attrs: Vec<(String, AttrValue)>,
}

/// An I-frame-only rendition entry for a master playlist — RFC 8216 §4.3.4.3
/// (`#EXT-X-I-FRAME-STREAM-INF`).
///
/// Unlike [`Variant`] / `#EXT-X-STREAM-INF`, the URI is an *attribute* on the
/// tag line itself (not on a following line).  Rendered as:
/// ```text
/// #EXT-X-I-FRAME-STREAM-INF:BANDWIDTH=<n>[,CODECS="<c>"][,RESOLUTION=<w>x<h>],URI="<uri>"
/// ```
#[derive(Debug, Clone, PartialEq, Default)]
pub struct IFrameVariant {
    /// `BANDWIDTH` in bits per second (required).
    pub bandwidth: u32,
    /// `AVERAGE-BANDWIDTH` in bits per second (RFC 8216bis §4.4.6.2), or
    /// `None` when the `#EXT-X-I-FRAME-STREAM-INF` carried no
    /// `AVERAGE-BANDWIDTH` attribute.
    pub average_bandwidth: Option<u32>,
    /// `CODECS` RFC 6381 string (e.g. `"hvc1.1.6.L93.B0"`).  `None` to omit.
    pub codecs: Option<String>,
    /// `RESOLUTION` as `(width, height)`.  `None` to omit.
    pub resolution: Option<(u32, u32)>,
    /// URI of the I-frame-only media playlist.
    pub uri: String,
    /// Unmodeled attributes, retained so `REQ-` prefixed names can fire
    /// RFC 8216bis §8 row 12. Sorted by name on parse (deterministic).
    pub extra_attrs: Vec<(String, AttrValue)>,
}

/// A master playlist (`#EXTM3U` / `#EXT-X-STREAM-INF` / ...).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MasterPlaylist {
    /// `#EXT-X-VERSION` — an explicit *floor*, not the rendered value. `0`
    /// means "no explicit floor": [`Self::to_m3u8`] renders exactly
    /// [`Self::computed_version`], or no tag at all when nothing triggers
    /// one. A nonzero value is raised — never lowered — to the computed
    /// minimum. See the module's "Protocol version derivation" docs
    /// (issue #871).
    pub version: u8,
    /// Ordered list of `#EXT-X-MEDIA` renditions (RFC 8216bis §4.4.6.1),
    /// rendered before the variant streams.
    pub media: Vec<MediaRendition>,
    /// Ordered list of variant streams.
    pub variants: Vec<Variant>,
    /// Ordered list of I-frame-only renditions (RFC 8216 §4.3.4.3).
    ///
    /// Each entry is rendered as an `#EXT-X-I-FRAME-STREAM-INF` line with the
    /// URI as an attribute (not a following line).  An empty `Vec` (the
    /// default) produces no such lines.
    pub iframe_variants: Vec<IFrameVariant>,
    /// Extra tag lines emitted **verbatim, first** — immediately after
    /// `#EXT-X-VERSION` and before `#EXT-X-INDEPENDENT-SEGMENTS`/`DEFINE`/
    /// `START`, the `SESSION-*`/`CONTENT-STEERING` tags, and the
    /// variant/I-frame-variant entries (audit BH-W10, issue #1111: this doc
    /// previously claimed they were emitted *after* the entries, the inverse
    /// of what [`Self::to_m3u8`] does).
    ///
    /// The Multivariant-Playlist counterpart of
    /// [`MediaPlaylist::extra_tags`]. [`Self::parse`] preserves any
    /// unrecognized `#EXT-...` tag here (forward-compat) instead of dropping
    /// it; [`Self::computed_version`] scans these lines for the §8 rows this
    /// crate does not model as typed struct fields (rows 7/12/13 —
    /// `private/specs-verified/hls/ietf/rfc8216bis-version-compatibility.md`). Rows 8 and 11 were also scanned
    /// here until issue #872 gave `EXT-X-DEFINE` a typed representation; they
    /// now read [`Self::defines`] instead.
    pub extra_tags: Vec<String>,
    /// `#EXT-X-INDEPENDENT-SEGMENTS` (RFC 8216bis §4.4.2.1, issue #872).
    pub independent_segments: bool,
    /// `#EXT-X-START` (RFC 8216bis §4.4.2.2, issue #872).
    pub start: Option<StartPoint>,
    /// `#EXT-X-DEFINE` entries (RFC 8216bis §4.4.2.3, issue #872), in wire
    /// order. Feeds §8 row 11 via [`Self::computed_version`].
    pub defines: Vec<Define>,
    /// `#EXT-X-SESSION-DATA` entries (RFC 8216bis §4.4.6.4, issue #872), in
    /// wire order.
    pub session_data: Vec<SessionData>,
    /// `#EXT-X-SESSION-KEY` entries (RFC 8216bis §4.4.6.5, issue #872), in
    /// wire order.
    pub session_keys: Vec<SessionKey>,
    /// `#EXT-X-CONTENT-STEERING` (RFC 8216bis §4.4.6.6, issue #872) — at most
    /// one per Playlist.
    pub content_steering: Option<ContentSteering>,
}

/// A parsed but not-yet-closed `#EXT-X-STREAM-INF` — `(bandwidth,
/// average_bandwidth, frame_rate, codecs, resolution, extra attributes)` —
/// awaiting the URI line that turns it into a [`Variant`]. `codecs` is `None`
/// when the tag carried no `CODECS` attribute (audit BH-W6, issue #1111);
/// `average_bandwidth` is `None` when it carried no `AVERAGE-BANDWIDTH`;
/// `frame_rate` is `None` when it carried no `FRAME-RATE`.
type PendingStreamInf = (
    u32,
    Option<u32>,
    Option<FrameRate>,
    Option<String>,
    Option<(u32, u32)>,
    Vec<(String, AttrValue)>,
);

impl MasterPlaylist {
    /// Render this master playlist as an RFC 8216 `#EXTM3U` string.
    ///
    /// After the regular `#EXT-X-STREAM-INF` variant lines, emits one
    /// `#EXT-X-I-FRAME-STREAM-INF` line per entry in
    /// [`Self::iframe_variants`] (RFC 8216 §4.3.4.3).  The URI is rendered
    /// as an attribute on the tag line itself — *not* on a following line.
    /// # Errors
    ///
    /// A field this crate renders inside an RFC 8216 §4.2 quoted-string
    /// or as a URI — a variant/I-frame-variant URI, a `CODECS`, a
    /// `#EXT-X-CONTENT-STEERING` `SERVER-URI`/`PATHWAY-ID`, a
    /// `#EXT-X-SESSION-DATA` `DATA-ID`/`VALUE`/`URI`/`LANGUAGE`, a
    /// `#EXT-X-SESSION-KEY` `URI`/`KEYFORMAT`/`KEYFORMATVERSIONS`, a
    /// `#EXT-X-DEFINE` `NAME`/`VALUE` — that contains `"`, CR or LF is
    /// rejected before any of it reaches the output (audit BH-W7, issue
    /// #1111): those three are forbidden in a quoted-string, and a
    /// newline would let a value inject a tag line into the playlist.
    pub fn to_m3u8(&self) -> Result<String> {
        self.validate_for_render()?;
        let mut s = String::new();
        s.push_str("#EXTM3U\n");
        if let Some(version) = self.effective_version() {
            s.push_str(&format!("#EXT-X-VERSION:{version}\n"));
        }

        for tag in &self.extra_tags {
            s.push_str(tag);
            s.push('\n');
        }

        // #EXT-X-MEDIA renditions (RFC 8216bis §4.4.6.1), before variants.
        for m in &self.media {
            s.push_str("#EXT-X-MEDIA:TYPE=");
            s.push_str(m.media_type.name());
            if let Some(uri) = &m.uri {
                validate_uri(uri, "EXT-X-MEDIA URI")?;
                s.push_str(&format!(",URI=\"{uri}\""));
            }
            s.push_str(&format!(",GROUP-ID=\"{}\"", m.group_id));
            if let Some(l) = &m.language {
                validate_quoted_string(l, "EXT-X-MEDIA LANGUAGE")?;
                s.push_str(&format!(",LANGUAGE=\"{l}\""));
            }
            if let Some(l) = &m.assoc_language {
                validate_quoted_string(l, "EXT-X-MEDIA ASSOC-LANGUAGE")?;
                s.push_str(&format!(",ASSOC-LANGUAGE=\"{l}\""));
            }
            validate_quoted_string(&m.name, "EXT-X-MEDIA NAME")?;
            s.push_str(&format!(",NAME=\"{}\"", m.name));
            if let Some(sri) = &m.stable_rendition_id {
                validate_quoted_string(sri, "EXT-X-MEDIA STABLE-RENDITION-ID")?;
                s.push_str(&format!(",STABLE-RENDITION-ID=\"{sri}\""));
            }
            s.push_str(&format!(
                ",DEFAULT={}",
                if m.default { "YES" } else { "NO" }
            ));
            if m.autoselect || !m.default {
                s.push_str(&format!(
                    ",AUTOSELECT={}",
                    if m.autoselect { "YES" } else { "NO" }
                ));
            }
            if m.forced {
                s.push_str(",FORCED=YES");
            } else if m.media_type == MediaType::Subtitles {
                // Preserve explicit NO for subtitles to mirror fixtures? Keep NO always for losslessness.
                s.push_str(",FORCED=NO");
            }
            if let Some(ii) = &m.instream_id {
                let v = ii.render();
                validate_quoted_string(&v, "EXT-X-MEDIA INSTREAM-ID")?;
                s.push_str(&format!(",INSTREAM-ID=\"{v}\""));
            }
            if let Some(bd) = m.bit_depth {
                s.push_str(&format!(",BIT-DEPTH={bd}"));
            }
            if let Some(sr) = m.sample_rate {
                s.push_str(&format!(",SAMPLE-RATE={sr}"));
            }
            if !m.characteristics.is_empty() {
                let joined = m.characteristics.join(",");
                validate_quoted_string(&joined, "EXT-X-MEDIA CHARACTERISTICS")?;
                s.push_str(&format!(",CHARACTERISTICS=\"{joined}\""));
            }
            if let Some(ch) = &m.channels {
                validate_quoted_string(ch, "EXT-X-MEDIA CHANNELS")?;
                s.push_str(&format!(",CHANNELS=\"{ch}\""));
            }
            render_attribute_list(&mut s, &m.extra_attrs);
            s.push('\n');
        }

        // §4.4.2 tags (issue #872).
        if self.independent_segments {
            s.push_str("#EXT-X-INDEPENDENT-SEGMENTS\n");
        }
        for def in &self.defines {
            push_define_line(&mut s, def)?;
        }
        if let Some(start) = &self.start {
            push_start_line(&mut s, start);
        }
        // §4.4.6.4/.5/.6 Multivariant Playlist tags (issue #872).
        for sk in &self.session_keys {
            push_session_key_line(&mut s, sk)?;
        }
        for sd in &self.session_data {
            push_session_data_line(&mut s, sd)?;
        }
        if let Some(cs) = &self.content_steering {
            validate_uri(&cs.server_uri, "EXT-X-CONTENT-STEERING SERVER-URI")?;
            s.push_str(&format!(
                "#EXT-X-CONTENT-STEERING:SERVER-URI=\"{}\"",
                cs.server_uri
            ));
            if let Some(pid) = &cs.pathway_id {
                validate_quoted_string(pid, "EXT-X-CONTENT-STEERING PATHWAY-ID")?;
                s.push_str(&format!(",PATHWAY-ID=\"{pid}\""));
            }
            render_attribute_list(&mut s, &cs.extra_attrs);
            s.push('\n');
        }

        for var in &self.variants {
            s.push_str(&format!("#EXT-X-STREAM-INF:BANDWIDTH={}", var.bandwidth));
            // RFC 8216bis §4.4.6.2: AVERAGE-BANDWIDTH renders immediately
            // after BANDWIDTH; an absent value renders nothing.
            if let Some(avg) = var.average_bandwidth {
                s.push_str(&format!(",AVERAGE-BANDWIDTH={avg}"));
            }
            // Audit BH-W6 (issue #1111): CODECS is optional on the tag line,
            // so an absent attribute renders nothing rather than the invalid
            // empty `CODECS=""`.
            if let Some(codecs) = &var.codecs {
                validate_quoted_string(codecs, "EXT-X-STREAM-INF CODECS")?;
                s.push_str(&format!(",CODECS=\"{codecs}\""));
            }
            if let Some((w, h)) = var.resolution {
                s.push_str(&format!(",RESOLUTION={w}x{h}"));
            }
            // Apple HLS authoring specification item 9.15 / RFC 8216bis
            // §4.4.6.2: FRAME-RATE renders after RESOLUTION as an exact
            // 3-decimal millihertz value.
            if let Some(frame_rate) = var.frame_rate {
                s.push_str(&format!(",FRAME-RATE={frame_rate}"));
            }
            if let Some(g) = &var.audio {
                validate_quoted_string(g, "EXT-X-STREAM-INF AUDIO")?;
                s.push_str(&format!(",AUDIO=\"{g}\""));
            }
            if let Some(g) = &var.video {
                validate_quoted_string(g, "EXT-X-STREAM-INF VIDEO")?;
                s.push_str(&format!(",VIDEO=\"{g}\""));
            }
            if let Some(g) = &var.subtitles {
                validate_quoted_string(g, "EXT-X-STREAM-INF SUBTITLES")?;
                s.push_str(&format!(",SUBTITLES=\"{g}\""));
            }
            match &var.closed_captions {
                Some(ClosedCaptionsRef::Group(g)) => {
                    validate_quoted_string(g, "EXT-X-STREAM-INF CLOSED-CAPTIONS")?;
                    s.push_str(&format!(",CLOSED-CAPTIONS=\"{g}\""));
                }
                Some(ClosedCaptionsRef::None) => {
                    s.push_str(",CLOSED-CAPTIONS=NONE");
                }
                None => {}
            }
            render_attribute_list(&mut s, &var.extra_attrs);
            s.push('\n');
            validate_uri(&var.uri, "variant URI")?;
            s.push_str(&var.uri);
            s.push('\n');
        }

        // I-frame-only renditions — RFC 8216 §4.3.4.3.
        // URI is an attribute on the tag line, not a following URI line.
        for iv in &self.iframe_variants {
            s.push_str(&format!(
                "#EXT-X-I-FRAME-STREAM-INF:BANDWIDTH={}",
                iv.bandwidth
            ));
            // RFC 8216bis §4.4.6.2: AVERAGE-BANDWIDTH renders immediately
            // after BANDWIDTH; an absent value renders nothing.
            if let Some(avg) = iv.average_bandwidth {
                s.push_str(&format!(",AVERAGE-BANDWIDTH={avg}"));
            }
            if let Some(c) = &iv.codecs {
                s.push_str(&format!(",CODECS=\"{c}\""));
            }
            if let Some((w, h)) = iv.resolution {
                s.push_str(&format!(",RESOLUTION={w}x{h}"));
            }
            validate_uri(&iv.uri, "I-frame-variant URI")?;
            if let Some(codecs) = &iv.codecs {
                validate_quoted_string(codecs, "EXT-X-I-FRAME-STREAM-INF CODECS")?;
            }
            render_attribute_list(&mut s, &iv.extra_attrs);
            s.push_str(&format!(",URI=\"{}\"\n", iv.uri));
        }

        Ok(s)
    }

    /// Every `AUDIO`/`VIDEO`/`SUBTITLES`/`CLOSED-CAPTIONS` group an
    /// `#EXT-X-STREAM-INF` names that no `#EXT-X-MEDIA` of the same `TYPE`
    /// declares (RFC 8216bis §4.4.6.2), as `(type, GROUP-ID)` in variant order.
    /// Parse and [`Self::to_m3u8`] both keep such a reference unchanged so a
    /// slightly non-conformant third-party playlist still round-trips; a
    /// validator reports it from here.
    #[must_use]
    pub fn dangling_group_references(&self) -> Vec<(MediaType, String)> {
        let group_exists = |gid: &str, mt: MediaType| -> bool {
            self.media
                .iter()
                .any(|m| m.group_id == gid && m.media_type == mt)
        };
        let mut dangling = Vec::new();
        for v in &self.variants {
            let named = [
                (MediaType::Audio, v.audio.as_ref()),
                (MediaType::Video, v.video.as_ref()),
                (MediaType::Subtitles, v.subtitles.as_ref()),
                (
                    MediaType::ClosedCaptions,
                    match &v.closed_captions {
                        Some(ClosedCaptionsRef::Group(g)) => Some(g),
                        _ => None,
                    },
                ),
            ];
            for (mt, group) in named {
                if let Some(g) = group
                    && !group_exists(g, mt)
                {
                    dangling.push((mt, g.clone()));
                }
            }
        }
        dangling
    }

    /// Reject any field that would be rendered inside an RFC 8216 §4.2
    /// quoted-string or as a URI but contains `"`, CR or LF (audit BH-W7,
    /// issue #1111) — a tag/attribute-list injection vector for a playlist
    /// assembled from external data. Covers every field [`Self::to_m3u8`]
    /// emits; the per-tag renderers re-check the same values, so a caller
    /// that bypasses this method still cannot emit a malformed line.
    fn validate_for_render(&self) -> Result<()> {
        validate_tag_body("playlist-level extra tag", &self.extra_tags)?;
        for def in &self.defines {
            push_define_line(&mut String::new(), def)?;
        }
        if let Some(cs) = &self.content_steering {
            validate_uri(&cs.server_uri, "EXT-X-CONTENT-STEERING SERVER-URI")?;
            if let Some(pid) = &cs.pathway_id {
                validate_quoted_string(pid, "EXT-X-CONTENT-STEERING PATHWAY-ID")?;
            }
        }
        for var in &self.variants {
            validate_uri(&var.uri, "variant URI")?;
            if let Some(codecs) = &var.codecs {
                validate_quoted_string(codecs, "EXT-X-STREAM-INF CODECS")?;
            }
        }
        for iv in &self.iframe_variants {
            validate_uri(&iv.uri, "I-frame-variant URI")?;
            if let Some(codecs) = &iv.codecs {
                validate_quoted_string(codecs, "EXT-X-I-FRAME-STREAM-INF CODECS")?;
            }
        }
        check_rendition_groups(&self.media)?;
        // EXT-X-MEDIA rendition validation (RFC 8216bis §4.4.6.1).
        for m in &self.media {
            if m.group_id.is_empty() {
                return Err(Error::HlsParse {
                    line_no: 0,
                    line: String::new(),
                    reason: "EXT-X-MEDIA GROUP-ID must be non-empty".to_string(),
                });
            }
            validate_quoted_string(&m.group_id, "EXT-X-MEDIA GROUP-ID")?;
            if m.name.is_empty() {
                return Err(Error::HlsParse {
                    line_no: 0,
                    line: String::new(),
                    reason: "EXT-X-MEDIA NAME must be non-empty".to_string(),
                });
            }
            validate_quoted_string(&m.name, "EXT-X-MEDIA NAME")?;
            if m.media_type == MediaType::ClosedCaptions {
                if m.uri.is_some() {
                    return Err(Error::HlsParse {
                        line_no: 0,
                        line: String::new(),
                        reason: "EXT-X-MEDIA URI MUST NOT be present when TYPE is CLOSED-CAPTIONS"
                            .to_string(),
                    });
                }
                if m.instream_id.is_none() {
                    return Err(Error::HlsParse {
                        line_no: 0,
                        line: String::new(),
                        reason: "EXT-X-MEDIA INSTREAM-ID REQUIRED when TYPE is CLOSED-CAPTIONS"
                            .to_string(),
                    });
                }
            } else {
                // URI allowed; instream_id optional
            }
            if m.forced && m.media_type != MediaType::Subtitles {
                return Err(Error::HlsParse {
                    line_no: 0,
                    line: String::new(),
                    reason: "EXT-X-MEDIA FORCED MUST NOT be present unless TYPE is SUBTITLES"
                        .to_string(),
                });
            }
            if m.bit_depth.is_some() && m.media_type != MediaType::Audio {
                return Err(Error::HlsParse {
                    line_no: 0,
                    line: String::new(),
                    reason: "EXT-X-MEDIA BIT-DEPTH MUST NOT be present unless TYPE is AUDIO"
                        .to_string(),
                });
            }
            if m.sample_rate.is_some() && m.media_type != MediaType::Audio {
                return Err(Error::HlsParse {
                    line_no: 0,
                    line: String::new(),
                    reason: "EXT-X-MEDIA SAMPLE-RATE MUST NOT be present unless TYPE is AUDIO"
                        .to_string(),
                });
            }
            if m.channels.is_some() && m.media_type != MediaType::Audio {
                return Err(Error::HlsParse {
                    line_no: 0,
                    line: String::new(),
                    reason: "EXT-X-MEDIA CHANNELS MUST NOT be present unless TYPE is AUDIO"
                        .to_string(),
                });
            }
            if let Some(uri) = &m.uri {
                validate_uri(uri, "EXT-X-MEDIA URI")?;
            }
            if let Some(sri) = &m.stable_rendition_id {
                validate_quoted_string(sri, "EXT-X-MEDIA STABLE-RENDITION-ID")?;
            }
            if let Some(ii) = &m.instream_id {
                let v = ii.render();
                validate_quoted_string(&v, "EXT-X-MEDIA INSTREAM-ID")?;
                let closed_captions = m.media_type == MediaType::ClosedCaptions;
                let cc_form = !matches!(ii, InstreamId::Other(_));
                if closed_captions != cc_form {
                    return Err(Error::InstreamIdTypeMismatch {
                        media_type: m.media_type,
                        value: v,
                    });
                }
                if closed_captions {
                    InstreamId::parse_closed_captions(&v)?;
                }
            }
            if let Some(ch) = &m.channels {
                validate_quoted_string(ch, "EXT-X-MEDIA CHANNELS")?;
            }
        }
        // CLOSED-CAPTIONS=NONE consistency.
        let none_used = self
            .variants
            .iter()
            .any(|v| matches!(v.closed_captions, Some(ClosedCaptionsRef::None)));
        if none_used {
            for v in &self.variants {
                if !matches!(v.closed_captions, Some(ClosedCaptionsRef::None)) {
                    return Err(Error::HlsParse {
                        line_no: 0,
                        line: String::new(),
                        reason:
                            "EXT-X-STREAM-INF CLOSED-CAPTIONS=NONE must be used on all variants"
                                .to_string(),
                    });
                }
            }
        }
        for sk in &self.session_keys {
            push_session_key_line(&mut String::new(), sk)?;
        }
        for sd in &self.session_data {
            push_session_data_line(&mut String::new(), sd)?;
        }
        Ok(())
    }

    /// Parse an RFC 8216 `#EXTM3U` Multivariant (Master) Playlist — the
    /// symmetric inverse of [`Self::to_m3u8`].
    ///
    /// Recognizes `#EXT-X-VERSION`, `#EXT-X-STREAM-INF` + its following URI
    /// line, and `#EXT-X-I-FRAME-STREAM-INF`. `#EXT-X-MEDIA` (alternate
    /// audio/subtitle renditions), `#EXT-X-DEFINE`, and any other
    /// unrecognized `#EXT-...` tag are not modeled with typed fields, but
    /// are preserved verbatim into [`Self::extra_tags`] (forward-compat),
    /// mirroring [`MediaPlaylist::parse`]. A malformed
    /// `#EXT-X-STREAM-INF`/`#EXT-X-I-FRAME-STREAM-INF` (missing required
    /// attribute, unparsable value) or a variant URI with no preceding
    /// `#EXT-X-STREAM-INF` returns [`crate::Error::HlsParse`].
    /// Parse a Master Playlist under `limits`.
    ///
    /// # Errors
    /// [`crate::Error::TooLarge`] when the input exceeds
    /// `limits.max_playlist_bytes`; [`crate::Error::HlsParse`] for a malformed
    /// tag.
    pub fn parse(input: &str, limits: &crate::limits::Limits) -> Result<Self> {
        if input.len() > limits.max_playlist_bytes {
            return Err(Error::TooLarge {
                what: "playlist bytes",
                len: input.len(),
                max: limits.max_playlist_bytes,
            });
        }
        // `0` (not `1`): see the identical comment in `MediaPlaylist::parse`.
        let mut version: u8 = 0;
        let mut variants: Vec<Variant> = Vec::new();
        let mut iframe_variants: Vec<IFrameVariant> = Vec::new();
        let mut media: Vec<MediaRendition> = Vec::new();
        let mut extra_tags: Vec<String> = Vec::new();
        let mut saw_extm3u = false;
        let mut pending_stream_inf: Option<PendingStreamInf> = None;
        // §4.4.2/§4.4.6.4/.5/.6 accumulators (issue #872).
        let mut independent_segments = false;
        let mut start: Option<StartPoint> = None;
        let mut defines: Vec<Define> = Vec::new();
        let mut session_data: Vec<SessionData> = Vec::new();
        let mut session_keys: Vec<SessionKey> = Vec::new();
        let mut content_steering: Option<ContentSteering> = None;

        for (idx, raw_line) in input.lines().enumerate() {
            let line_no = idx + 1;
            let mut line = raw_line.trim_end_matches('\r');
            if line_no == 1 {
                line = line.strip_prefix('\u{feff}').unwrap_or(line);
            }
            let line = line.trim();
            if line.is_empty() {
                continue;
            }

            if line == "#EXTM3U" {
                saw_extm3u = true;
            } else if let Some(rest) = line.strip_prefix("#EXT-X-VERSION:") {
                version = parse_decimal_int(rest, line_no, line, "EXT-X-VERSION")?;
            } else if let Some(rest) = line.strip_prefix("#EXT-X-STREAM-INF:") {
                let (attrs, quoted) = attributes_strict(rest)?;
                let bandwidth_str =
                    require_attr(&attrs, "BANDWIDTH", line_no, line, "EXT-X-STREAM-INF")?;
                let bandwidth = parse_decimal_int(&bandwidth_str, line_no, line, "BANDWIDTH")?;
                // RFC 8216bis §4.4.6.2: AVERAGE-BANDWIDTH is a
                // decimal-integer, optional on parse (Apple item 9.14 asks
                // the producer to emit it).
                let average_bandwidth = match attrs.get("AVERAGE-BANDWIDTH") {
                    Some(v) => Some(parse_decimal_int(v, line_no, line, "AVERAGE-BANDWIDTH")?),
                    None => None,
                };
                // RFC 8216bis §4.4.6.2: FRAME-RATE is a decimal-floating-point
                // value, rounded to millihertz (3 decimals) on parse.
                let frame_rate = match attrs.get("FRAME-RATE") {
                    Some(v) => Some(parse_frame_rate(v, line_no, line)?),
                    None => None,
                };
                // Audit BH-W6 (issue #1111): `CODECS` is optional on the tag
                // line, so an absent attribute stays `None` (rendering
                // nothing) instead of becoming an empty, invalid `CODECS=""`.
                let codecs = attrs.get("CODECS").cloned();
                let resolution = match attrs.get("RESOLUTION") {
                    Some(v) => Some(parse_resolution(v, line_no, line)?),
                    None => None,
                };
                let extra_attrs = filter_extra_attrs(
                    &attrs,
                    &[
                        "BANDWIDTH",
                        "AVERAGE-BANDWIDTH",
                        "CODECS",
                        "RESOLUTION",
                        "FRAME-RATE",
                    ],
                    &quoted,
                )?;
                // Audit BH-W9 (issue #1111): `#EXT-X-STREAM-INF` MUST be
                // followed by the URI line of the Variant it describes
                // (RFC 8216bis §4.4.6.2). A second STREAM-INF before that
                // line means the first Variant's URI is missing — the
                // playlist is malformed, and silently overwriting *loses*
                // a variant (which no downstream validator can recover,
                // since the information is gone by the time it sees the
                // parsed struct).
                if pending_stream_inf.is_some() {
                    return Err(Error::HlsParse {
                        line_no,
                        line: line.to_string(),
                        reason: "second #EXT-X-STREAM-INF before the first Variant's URI \
                                 line (RFC 8216bis §4.4.6.2)"
                            .to_string(),
                    });
                }
                pending_stream_inf = Some((
                    bandwidth,
                    average_bandwidth,
                    frame_rate,
                    codecs,
                    resolution,
                    extra_attrs,
                ));
            } else if let Some(rest) = line.strip_prefix("#EXT-X-I-FRAME-STREAM-INF:") {
                let (attrs, quoted) = attributes_strict(rest)?;
                let bandwidth_str = require_attr(
                    &attrs,
                    "BANDWIDTH",
                    line_no,
                    line,
                    "EXT-X-I-FRAME-STREAM-INF",
                )?;
                let bandwidth = parse_decimal_int(&bandwidth_str, line_no, line, "BANDWIDTH")?;
                let average_bandwidth = match attrs.get("AVERAGE-BANDWIDTH") {
                    Some(v) => Some(parse_decimal_int(v, line_no, line, "AVERAGE-BANDWIDTH")?),
                    None => None,
                };
                let codecs = attrs.get("CODECS").cloned();
                let resolution = match attrs.get("RESOLUTION") {
                    Some(v) => Some(parse_resolution(v, line_no, line)?),
                    None => None,
                };
                let uri = require_attr(&attrs, "URI", line_no, line, "EXT-X-I-FRAME-STREAM-INF")?;
                let extra_attrs = filter_extra_attrs(
                    &attrs,
                    &[
                        "BANDWIDTH",
                        "AVERAGE-BANDWIDTH",
                        "CODECS",
                        "RESOLUTION",
                        "URI",
                    ],
                    &quoted,
                )?;
                iframe_variants.push(IFrameVariant {
                    bandwidth,
                    average_bandwidth,
                    codecs,
                    resolution,
                    uri,
                    extra_attrs,
                });
            } else if line == "#EXT-X-INDEPENDENT-SEGMENTS" {
                independent_segments = true;
            } else if let Some(rest) = line.strip_prefix("#EXT-X-START:") {
                start = Some(parse_start(rest, line_no, line)?);
            } else if let Some(rest) = line.strip_prefix("#EXT-X-DEFINE:") {
                defines.push(parse_define(rest, line_no, line)?);
            } else if let Some(rest) = line.strip_prefix("#EXT-X-SESSION-DATA:") {
                session_data.push(parse_session_data(rest, line_no, line)?);
            } else if let Some(rest) = line.strip_prefix("#EXT-X-SESSION-KEY:") {
                session_keys.push(parse_session_key(rest, line_no)?);
            } else if let Some(rest) = line.strip_prefix("#EXT-X-CONTENT-STEERING:") {
                let (attrs, quoted) = attributes_strict(rest)?;
                let server_uri = require_attr(
                    &attrs,
                    "SERVER-URI",
                    line_no,
                    line,
                    "EXT-X-CONTENT-STEERING",
                )?;
                let pathway_id = attrs.get("PATHWAY-ID").cloned();
                let extra_attrs =
                    filter_extra_attrs(&attrs, &["SERVER-URI", "PATHWAY-ID"], &quoted)?;
                content_steering = Some(ContentSteering {
                    server_uri,
                    pathway_id,
                    extra_attrs,
                });
            } else if let Some(rest) = line.strip_prefix("#EXT-X-MEDIA:") {
                media.push(parse_media_rendition(rest, line_no, line)?);
            } else if let Some(rest) = line.strip_prefix("#EXT") {
                let _ = rest;
                // A well-formed but still-unmodeled tag (e.g. #EXT-X-MEDIA):
                // preserve verbatim (forward-compat, and the substrate
                // `computed_version` scans for §8 rows 7/12/13), mirroring
                // `MediaPlaylist::parse`. NOTE: this arm must stay LAST of
                // the `#EXT` arms — every typed arm above is a more specific
                // prefix and would otherwise be shadowed by it.
                extra_tags.push(line.to_string());
            } else if line.starts_with('#') {
                // RFC 8216 §4.1: a non-"#EXT" '#' line is a comment — ignore.
            } else {
                let (bandwidth, average_bandwidth, frame_rate, codecs, resolution, extra_attrs) =
                    pending_stream_inf.take().ok_or_else(|| Error::HlsParse {
                        line_no,
                        line: line.to_string(),
                        reason: "variant URI with no preceding #EXT-X-STREAM-INF".to_string(),
                    })?;
                // Pull the typed rendition-group references out of the
                // unmodeled attribute bag (issue #1428).
                let mut audio = None;
                let mut video = None;
                let mut subtitles = None;
                let mut closed_captions = None;
                let mut extra_attrs_filtered = Vec::new();
                for (k, v) in extra_attrs {
                    match k.as_str() {
                        "AUDIO" => audio = Some(v.as_str().to_string()),
                        "VIDEO" => video = Some(v.as_str().to_string()),
                        "SUBTITLES" => subtitles = Some(v.as_str().to_string()),
                        "CLOSED-CAPTIONS" => {
                            if v.as_str() == "NONE" {
                                closed_captions = Some(ClosedCaptionsRef::None);
                            } else {
                                closed_captions =
                                    Some(ClosedCaptionsRef::Group(v.as_str().to_string()));
                            }
                        }
                        _ => extra_attrs_filtered.push((k, v)),
                    }
                }
                variants.push(Variant {
                    bandwidth,
                    average_bandwidth,
                    frame_rate,
                    codecs,
                    resolution,
                    uri: line.to_string(),
                    audio,
                    video,
                    subtitles,
                    closed_captions,
                    extra_attrs: extra_attrs_filtered,
                });
            }
        }

        if !saw_extm3u {
            return Err(Error::HlsParse {
                line_no: 1,
                line: String::new(),
                reason: "missing #EXTM3U header".to_string(),
            });
        }
        // Audit BH-W9 (issue #1111): a trailing `#EXT-X-STREAM-INF` with no
        // URI line is a truncated playlist, not a variant silently dropped.
        if pending_stream_inf.is_some() {
            return Err(Error::HlsParse {
                line_no: 0,
                line: String::new(),
                reason: "#EXT-X-STREAM-INF with no following Variant URI line (RFC 8216bis \
                         §4.4.6.2)"
                    .to_string(),
            });
        }

        check_rendition_groups(&media)?;

        Ok(MasterPlaylist {
            version,
            media,
            variants,
            iframe_variants,
            extra_tags,
            independent_segments,
            start,
            defines,
            session_data,
            session_keys,
            content_steering,
        })
    }

    /// Compute the minimum `#EXT-X-VERSION` this Multivariant Playlist's
    /// actual content requires, per RFC 8216bis §8
    /// (`private/specs-verified/hls/ietf/rfc8216bis-version-compatibility.md`). `None` means fully compatible
    /// with version 1 (no tag required). See
    /// [`MediaPlaylist::computed_version`] for the Media-Playlist-only rows
    /// (2–6, 9–10) that do not apply to a Multivariant Playlist.
    pub fn computed_version(&self) -> Option<u8> {
        // Rows 7/13 (SERVICE INSTREAM-ID, non-CC INSTREAM-ID) — all
        // attributes of `EXT-X-MEDIA` or of tags this crate still does not
        // model, so `extra_tags` remains the substrate. Row 12 on *unmodeled*
        // tags is handled here; row 12 on modeled tags is checked below.
        let mut v = scan_tag_lines_for_version(&self.extra_tags);

        // Typed EXT-X-MEDIA renditions (issue #1428): drive the same §8
        // version floor the verbatim scanner did when these lines sat in
        // `extra_tags`.
        for m in &self.media {
            if let Some(InstreamId::Service(_)) = m.instream_id {
                bump_version(&mut v, VERSION_MEDIA_SERVICE_INSTREAM_ID);
            }
            if m.instream_id.is_some() && m.media_type != MediaType::ClosedCaptions {
                bump_version(&mut v, VERSION_MEDIA_INSTREAM_ID_NON_CC);
            }
        }

        // Row 11: EXT-X-DEFINE with a QUERYPARAM attribute — typed since
        // issue #872 (see `MediaPlaylist::computed_version` for why the
        // string scan can no longer see this tag).
        if self
            .defines
            .iter()
            .any(|d| matches!(d, Define::QueryParam { .. }))
        {
            bump_version(&mut v, VERSION_DEFINE_QUERYPARAM);
        }

        // Row 8: variable substitution across every string this playlist
        // carries — opaque tag lines, variant/I-frame-variant URIs, and the
        // typed #872 fields (EXT-X-DEFINE values, EXT-X-SESSION-DATA
        // VALUE/URI, EXT-X-SESSION-KEY URI, EXT-X-CONTENT-STEERING URIs).
        if self
            .extra_tags
            .iter()
            .any(|t| contains_variable_substitution(t))
            || self.media.iter().any(|m| {
                m.uri
                    .as_ref()
                    .is_some_and(|u| contains_variable_substitution(u))
                    || contains_variable_substitution(&m.group_id)
                    || contains_variable_substitution(&m.name)
                    || m.language
                        .as_ref()
                        .is_some_and(|x| contains_variable_substitution(x))
                    || m.assoc_language
                        .as_ref()
                        .is_some_and(|x| contains_variable_substitution(x))
                    || m.stable_rendition_id
                        .as_ref()
                        .is_some_and(|x| contains_variable_substitution(x))
                    || m.channels
                        .as_ref()
                        .is_some_and(|x| contains_variable_substitution(x))
                    || m.characteristics
                        .iter()
                        .any(|x| contains_variable_substitution(x))
            })
            || self
                .variants
                .iter()
                .any(|var| contains_variable_substitution(&var.uri))
            || self
                .iframe_variants
                .iter()
                .any(|iv| contains_variable_substitution(&iv.uri))
            || self.master_playlist_typed_strings_use_substitution()
        {
            bump_version(&mut v, VERSION_VARIABLE_SUBSTITUTION);
        }

        // Row 12: REQ- attribute on any typed struct — modeled tags that
        // carry extra_attrs fields since issue #884.
        if any_typed_req_attr(
            self.start.as_ref(),
            &self.defines,
            &self.session_data,
            &self.session_keys,
            self.content_steering.as_ref(),
            &self.media,
            &self.variants,
            &self.iframe_variants,
        ) {
            bump_version(&mut v, VERSION_REQ_ATTRIBUTE);
        }

        v
    }

    /// Row 8 helper — the Multivariant-Playlist counterpart of
    /// [`MediaPlaylist::media_playlist_typed_strings_use_substitution`],
    /// covering the string-bearing tags issue #872 gave typed
    /// representations (before which they sat in `extra_tags` and were
    /// covered by the opaque scan).
    fn master_playlist_typed_strings_use_substitution(&self) -> bool {
        let define_values = self.defines.iter().filter_map(|d| match d {
            Define::Name { value, .. } => Some(value),
            _ => None,
        });
        let session_data_strings = self.session_data.iter().map(|sd| match &sd.content {
            SessionDataContent::Value(v) => v,
            SessionDataContent::Uri { uri, .. } => uri,
        });
        let session_key_uris = self.session_keys.iter().filter_map(|k| k.uri.as_ref());
        let steering_uris = self.content_steering.iter().map(|cs| &cs.server_uri);

        define_values
            .chain(session_data_strings)
            .chain(session_key_uris)
            .chain(steering_uris)
            .any(|s| contains_variable_substitution(s))
    }

    /// The `#EXT-X-VERSION` value actually rendered by [`Self::to_m3u8`] —
    /// see [`MediaPlaylist::effective_version`] for the shared rule.
    fn effective_version(&self) -> Option<u8> {
        effective_version(self.version, self.computed_version())
    }
}

/// Parse a `FRAME-RATE=<decimal-floating-point>` attribute value into an exact
/// millihertz [`FrameRate`], rounding half-up to three decimal places without
/// any floating-point arithmetic; any number of fraction digits is accepted
/// (RFC 8216bis §4.2 `decimal-floating-point` has no digit limit).
fn parse_frame_rate(v: &str, line_no: usize, line: &str) -> Result<FrameRate> {
    let t = v.trim();
    if !is_valid_decimal_token(t, false) {
        return Err(Error::HlsParse {
            line_no,
            line: line.to_string(),
            reason: format!("FRAME-RATE value {v:?} is not a valid decimal number"),
        });
    }
    let (int_part, frac_part) = match t.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (t, None),
    };
    let out_of_range = || Error::HlsParse {
        line_no,
        line: line.to_string(),
        reason: format!("FRAME-RATE value {v:?} is out of range"),
    };
    let int_value: u32 = int_part.parse().map_err(|_| out_of_range())?;
    let mut digits = frac_part.unwrap_or("").bytes().map(|b| u32::from(b - b'0'));
    let mut next = || digits.next().unwrap_or(0);
    let milli = next() * DECIMAL_HUNDREDS + next() * DECIMAL_BASE + next();
    let round_up = u32::from(next() >= ROUND_UP_DIGIT);
    let total = int_value
        .checked_mul(MILLIHERTZ_PER_HZ_DECIMAL)
        .and_then(|i| i.checked_add(milli + round_up))
        .ok_or_else(out_of_range)?;
    Ok(FrameRate::from_millihertz(total))
}

/// Parse a `RESOLUTION=<w>x<h>` attribute value.
fn parse_resolution(v: &str, line_no: usize, line: &str) -> Result<(u32, u32)> {
    let mut split = v.splitn(ATTR_VALUE_FIELDS, 'x');
    let w = split.next().unwrap_or("");
    let h = split.next().ok_or_else(|| Error::HlsParse {
        line_no,
        line: line.to_string(),
        reason: format!("RESOLUTION value {v:?} is not of the form <width>x<height>"),
    })?;
    let width = parse_decimal_int(w, line_no, line, "RESOLUTION width")?;
    let height = parse_decimal_int(h, line_no, line, "RESOLUTION height")?;
    Ok((width, height))
}

fn parse_yes_no(attrs: &BTreeMap<String, String>, attribute: &'static str) -> Result<Option<bool>> {
    match attrs.get(attribute).map(String::as_str) {
        None => Ok(None),
        Some("YES") => Ok(Some(true)),
        Some("NO") => Ok(Some(false)),
        Some(other) => Err(Error::InvalidYesNo {
            attribute,
            value: other.to_string(),
        }),
    }
}

fn check_rendition_groups(media: &[MediaRendition]) -> Result<()> {
    let mut seen: BTreeSet<(&str, &str, &str)> = BTreeSet::new();
    let mut defaults: BTreeSet<(&str, &str)> = BTreeSet::new();
    for m in media {
        let group = (m.media_type.name(), m.group_id.as_str());
        if !seen.insert((m.media_type.name(), m.group_id.as_str(), m.name.as_str())) {
            return Err(Error::DuplicateNameInGroup {
                media_type: m.media_type,
                group_id: m.group_id.clone(),
                name: m.name.clone(),
            });
        }
        if m.default && !defaults.insert(group) {
            return Err(Error::DuplicateDefaultInGroup {
                media_type: m.media_type,
                group_id: m.group_id.clone(),
            });
        }
    }
    Ok(())
}

fn parse_media_rendition(rest: &str, line_no: usize, line: &str) -> Result<MediaRendition> {
    let (attrs, quoted) = attributes_strict(rest)?;

    // TYPE (REQUIRED)
    let type_str = require_attr(&attrs, "TYPE", line_no, line, "EXT-X-MEDIA")?;
    let media_type = match type_str.as_str() {
        "AUDIO" => MediaType::Audio,
        "VIDEO" => MediaType::Video,
        "SUBTITLES" => MediaType::Subtitles,
        "CLOSED-CAPTIONS" => MediaType::ClosedCaptions,
        _ => {
            return Err(Error::HlsParse {
                line_no,
                line: line.to_string(),
                reason: format!("EXT-X-MEDIA invalid TYPE {type_str:?}"),
            });
        }
    };

    let group_id = require_attr(&attrs, "GROUP-ID", line_no, line, "EXT-X-MEDIA")?;
    if group_id.is_empty() {
        return Err(Error::HlsParse {
            line_no,
            line: line.to_string(),
            reason: "EXT-X-MEDIA GROUP-ID must be non-empty".to_string(),
        });
    }
    validate_quoted_string(&group_id, "EXT-X-MEDIA GROUP-ID")?;

    let name = require_attr(&attrs, "NAME", line_no, line, "EXT-X-MEDIA")?;
    if name.is_empty() {
        return Err(Error::HlsParse {
            line_no,
            line: line.to_string(),
            reason: "EXT-X-MEDIA NAME must be non-empty".to_string(),
        });
    }
    validate_quoted_string(&name, "EXT-X-MEDIA NAME")?;

    // URI
    let uri = attrs.get("URI").cloned();
    if media_type == MediaType::ClosedCaptions && uri.is_some() {
        return Err(Error::HlsParse {
            line_no,
            line: line.to_string(),
            reason: "EXT-X-MEDIA URI MUST NOT be present when TYPE is CLOSED-CAPTIONS".to_string(),
        });
    }
    if let Some(u) = &uri {
        validate_uri(u, "EXT-X-MEDIA URI")?;
    }

    let language = attrs.get("LANGUAGE").cloned();
    let assoc_language = attrs.get("ASSOC-LANGUAGE").cloned();
    if let Some(l) = &language {
        validate_quoted_string(l, "EXT-X-MEDIA LANGUAGE")?;
    }
    if let Some(l) = &assoc_language {
        validate_quoted_string(l, "EXT-X-MEDIA ASSOC-LANGUAGE")?;
    }

    let stable_rendition_id = attrs.get("STABLE-RENDITION-ID").cloned();
    if let Some(s) = &stable_rendition_id {
        validate_quoted_string(s, "EXT-X-MEDIA STABLE-RENDITION-ID")?;
    }

    // DEFAULT / AUTOSELECT
    let default = parse_yes_no(&attrs, "DEFAULT")?.unwrap_or(false);
    let autoselect_attr = parse_yes_no(&attrs, "AUTOSELECT")?;
    let autoselect = autoselect_attr.unwrap_or(false);
    if default && autoselect_attr == Some(false) {
        return Err(Error::HlsParse {
            line_no,
            line: line.to_string(),
            reason: "EXT-X-MEDIA AUTOSELECT MUST be YES when DEFAULT is YES".to_string(),
        });
    }

    // FORCED
    let forced = parse_yes_no(&attrs, "FORCED")?.unwrap_or(false);
    if forced && media_type != MediaType::Subtitles {
        // FORCED MUST NOT be present unless TYPE is SUBTITLES; treat YES as violation
        return Err(Error::HlsParse {
            line_no,
            line: line.to_string(),
            reason: "EXT-X-MEDIA FORCED MUST NOT be present unless TYPE is SUBTITLES".to_string(),
        });
    }
    // Also reject FORCED present for non-subtitles even if NO? Spec: MUST NOT be present.
    if attrs.contains_key("FORCED") && media_type != MediaType::Subtitles {
        return Err(Error::HlsParse {
            line_no,
            line: line.to_string(),
            reason: "EXT-X-MEDIA FORCED MUST NOT be present unless TYPE is SUBTITLES".to_string(),
        });
    }

    // INSTREAM-ID
    let instream_id = if let Some(v) = attrs.get("INSTREAM-ID") {
        validate_quoted_string(v, "EXT-X-MEDIA INSTREAM-ID")?;
        if media_type == MediaType::ClosedCaptions {
            Some(InstreamId::parse_closed_captions(v)?)
        } else {
            Some(InstreamId::Other(v.clone()))
        }
    } else {
        None
    };
    if media_type == MediaType::ClosedCaptions && instream_id.is_none() {
        return Err(Error::HlsParse {
            line_no,
            line: line.to_string(),
            reason: "EXT-X-MEDIA INSTREAM-ID REQUIRED when TYPE is CLOSED-CAPTIONS".to_string(),
        });
    }

    // BIT-DEPTH / SAMPLE-RATE / CHANNELS only for AUDIO
    let bit_depth = if let Some(v) = attrs.get("BIT-DEPTH") {
        if media_type != MediaType::Audio {
            return Err(Error::HlsParse {
                line_no,
                line: line.to_string(),
                reason: "EXT-X-MEDIA BIT-DEPTH MUST NOT be present unless TYPE is AUDIO"
                    .to_string(),
            });
        }
        Some(parse_decimal_int(v, line_no, line, "BIT-DEPTH")?)
    } else {
        None
    };
    let sample_rate = if let Some(v) = attrs.get("SAMPLE-RATE") {
        if media_type != MediaType::Audio {
            return Err(Error::HlsParse {
                line_no,
                line: line.to_string(),
                reason: "EXT-X-MEDIA SAMPLE-RATE MUST NOT be present unless TYPE is AUDIO"
                    .to_string(),
            });
        }
        Some(parse_decimal_int(v, line_no, line, "SAMPLE-RATE")?)
    } else {
        None
    };
    let channels = if let Some(v) = attrs.get("CHANNELS") {
        if media_type != MediaType::Audio {
            return Err(Error::HlsParse {
                line_no,
                line: line.to_string(),
                reason: "EXT-X-MEDIA CHANNELS MUST NOT be present unless TYPE is AUDIO".to_string(),
            });
        }
        validate_quoted_string(v, "EXT-X-MEDIA CHANNELS")?;
        Some(v.clone())
    } else {
        None
    };

    // CHARACTERISTICS
    let characteristics = attrs
        .get("CHARACTERISTICS")
        .map(|v| {
            validate_quoted_string(v, "EXT-X-MEDIA CHARACTERISTICS")?;
            Ok(v.split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>())
        })
        .transpose()?
        .unwrap_or_default();

    // extra_attrs
    const KNOWN: &[&str] = &[
        "TYPE",
        "URI",
        "GROUP-ID",
        "LANGUAGE",
        "ASSOC-LANGUAGE",
        "NAME",
        "STABLE-RENDITION-ID",
        "DEFAULT",
        "AUTOSELECT",
        "FORCED",
        "INSTREAM-ID",
        "BIT-DEPTH",
        "SAMPLE-RATE",
        "CHARACTERISTICS",
        "CHANNELS",
    ];
    let extra_attrs = filter_extra_attrs(&attrs, KNOWN, &quoted)?;

    // INSTREAM-ID version row 13 for non-CC is handled in version derivation.

    Ok(MediaRendition {
        media_type,
        uri,
        group_id,
        language,
        assoc_language,
        name,
        stable_rendition_id,
        default,
        autoselect,
        forced,
        instream_id,
        bit_depth,
        sample_rate,
        characteristics,
        channels,
        extra_attrs,
    })
}

/// Auto-detect init-segment changes across a sequence of segments and mark the
/// first segment that follows an init change as discontinuous (RFC 8216 §4.3.2.3).
///
/// `entries` is an ordered list of `(init_bytes, segment)` pairs — one per
/// media segment in playlist order. For each segment after the first, if its
/// init bytes differ from the preceding segment's, `segment.discontinuous` is
/// set to `true`. The first segment is never marked (no preceding context).
///
/// This is the building block for playlist assemblers that splice content from
/// multiple sources with different `EXT-X-MAP` init segments: detect changes
/// once, then pass the updated `MediaSegment` list to [`MediaPlaylist`].
///
/// # Example
/// ```
/// use broadcast_hls::{mark_init_discontinuities, DecimalSeconds, MediaSegment};
/// let init_a = b"moov_a" as &[u8];
/// let init_b = b"moov_b" as &[u8];
/// let five_secs = DecimalSeconds::new(5.0).unwrap();
/// let mut seg0 = MediaSegment { uri: "s0.m4s".into(), duration: five_secs, discontinuous: false, parts: vec![], ..Default::default() };
/// let mut seg1 = MediaSegment { uri: "s1.m4s".into(), duration: five_secs, discontinuous: false, parts: vec![], ..Default::default() };
/// let mut seg2 = MediaSegment { uri: "s2.m4s".into(), duration: five_secs, discontinuous: false, parts: vec![], ..Default::default() };
/// let mut entries: Vec<(&[u8], &mut MediaSegment)> = vec![
///     (init_a, &mut seg0),
///     (init_b, &mut seg1),
///     (init_b, &mut seg2),
/// ];
/// mark_init_discontinuities(&mut entries);
/// assert!(!entries[0].1.discontinuous);
/// assert!(entries[1].1.discontinuous);   // init changed: a → b
/// assert!(!entries[2].1.discontinuous);  // same init
/// ```
pub fn mark_init_discontinuities(entries: &mut [(&[u8], &mut MediaSegment)]) {
    if entries.len() < PAIR_WINDOW {
        return;
    }
    // Walk the slice as a sliding window: [prev | cur..].
    // `split_at_mut` gives two non-overlapping sub-slices so we can hold an
    // immutable read of `prev.0` while mutating `cur.1.discontinuous`.
    for i in 1..entries.len() {
        let (head, tail) = entries.split_at_mut(i);
        let prev_init: &[u8] = head[i - 1].0;
        let cur = &mut tail[0];
        if cur.0 != prev_init {
            cur.1.discontinuous = true;
        }
    }
}

#[cfg(test)]
pub(crate) fn test_limits() -> crate::limits::Limits {
    crate::limits::Limits {
        max_playlist_bytes: 4 << 20,
        max_segments: 1_000_000,
        max_segment_bytes: 64 << 20,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn render_iv_is_lowercase_zero_padded_hex() {
        let mut iv = [0u8; KEY_MATERIAL_LEN];
        iv[0] = 0x0a;
        iv[KEY_MATERIAL_LEN - 1] = 0xff;
        assert_eq!(render_iv(&iv), "0x0a0000000000000000000000000000ff");
    }

    #[test]
    fn parse_iv_decodes_exactly_sixteen_bytes_in_either_case() {
        let want = [
            0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d,
            0xef, 0xff,
        ];
        assert_eq!(
            parse_iv("0x000102030405060708090a0b0c0defff").unwrap(),
            want
        );
        assert_eq!(
            parse_iv("0X000102030405060708090A0B0C0DEFFF").unwrap(),
            want
        );
        for bad in [
            "000102030405060708090a0b0c0defff",
            "0x000102030405060708090a0b0c0def",
            "0x000102030405060708090a0b0c0defff00",
            "0x000102030405060708090a0b0c0defgf",
            "0x+00102030405060708090a0b0c0defff",
        ] {
            assert!(matches!(parse_iv(bad), Err(Error::InvalidIv { value }) if value == bad));
        }
    }

    /// RFC 8216 §4.3.2.6: `EXT-X-PROGRAM-DATE-TIME` is an ISO 8601 date-time. A zone-less
    /// date-time is accepted (taken as UTC), a bare date is not a date-time.
    #[test]
    fn program_date_time_requires_a_time_but_not_a_zone() {
        let zone_less = ProgramDateTime::parse("2026-10-02T10:00:00").expect("zone-less date-time");
        let utc = ProgramDateTime::parse("2026-10-02T10:00:00Z").expect("UTC date-time");
        assert_eq!(zone_less, utc);
        assert!(ProgramDateTime::parse("2026-10-02").is_err(), "a bare date");
        assert!(
            ProgramDateTime::parse(" 2026-10-02 ").is_err(),
            "a padded bare date"
        );
    }

    use super::*;
    use alloc::vec;

    /// A `Duration` is always a valid decimal-seconds value, so the
    /// duration constructors need no validation and never panic.
    #[test]
    fn a_duration_is_always_valid_decimal_seconds() {
        assert_eq!(
            DecimalSeconds::from_duration(Duration::from_millis(500)).get(),
            0.5
        );
        assert_eq!(
            DecimalSeconds::from_duration(Duration::ZERO),
            DecimalSeconds::ZERO
        );
        assert_eq!(
            DecimalSeconds::from_duration(Duration::from_secs(4)).get(),
            4.0
        );
        assert_eq!(
            DecimalSeconds::from_duration_scaled(Duration::from_millis(500), 3.0).get(),
            1.5
        );
        assert_eq!(
            DecimalSeconds::from_duration_scaled(Duration::ZERO, 3.0),
            DecimalSeconds::ZERO
        );
        // a product that would overflow saturates at a finite value rather than
        // becoming an infinity no renderer may emit
        let huge = DecimalSeconds::from_duration_scaled(Duration::MAX, f64::MAX);
        assert!(huge.get().is_finite());
        assert!(DecimalSeconds::new(huge.get()).is_ok());
    }

    fn seg(uri: &str, duration: f64) -> MediaSegment {
        MediaSegment {
            uri: uri.into(),
            duration: DecimalSeconds::new(duration).unwrap(),
            discontinuous: false,
            parts: vec![],
            ..Default::default()
        }
    }

    fn seg_disc(uri: &str, duration: f64) -> MediaSegment {
        MediaSegment {
            uri: uri.into(),
            duration: DecimalSeconds::new(duration).unwrap(),
            discontinuous: true,
            parts: vec![],
            ..Default::default()
        }
    }

    fn playlist(segments: Vec<MediaSegment>) -> MediaPlaylist {
        MediaPlaylist {
            version: 3,
            target_duration: 10,
            msn: MediaSequence::new(0),
            discontinuity_sequence: 0,
            segments,
            endlist: true,
            extra_tags: vec![],
            low_latency: None,
            iframes_only: false,
            open_segment: None,
            ..Default::default()
        }
    }

    #[test]
    fn media_playlist_basic() {
        let pl = MediaPlaylist {
            version: 3,
            target_duration: 10,
            msn: MediaSequence::new(0),
            discontinuity_sequence: 0,
            segments: vec![
                seg("seg0.m4s", 9.009),
                seg("seg1.m4s", 9.009),
                seg("seg2.m4s", 3.003),
            ],
            endlist: true,
            extra_tags: vec![],
            low_latency: None,
            iframes_only: false,
            open_segment: None,
            ..Default::default()
        };
        let out = pl.to_m3u8().unwrap();
        assert!(out.starts_with("#EXTM3U\n"));
        assert!(out.contains("#EXT-X-TARGETDURATION:10\n"));
        assert!(out.contains("#EXT-X-MEDIA-SEQUENCE:0\n"));
        assert_eq!(out.matches("#EXTINF:").count(), 3);
        assert!(out.ends_with("#EXT-X-ENDLIST\n"));
        // No discontinuity sequence when 0.
        assert!(!out.contains("#EXT-X-DISCONTINUITY-SEQUENCE"));
    }

    #[test]
    fn media_playlist_no_endlist() {
        let pl = MediaPlaylist {
            version: 7,
            target_duration: 6,
            msn: MediaSequence::new(42),
            discontinuity_sequence: 0,
            segments: vec![seg("seg.m4s", 6.000)],
            endlist: false,
            extra_tags: vec![],
            low_latency: None,
            iframes_only: false,
            open_segment: None,
            ..Default::default()
        };
        let out = pl.to_m3u8().unwrap();
        assert!(out.starts_with("#EXTM3U\n"));
        assert!(out.contains("#EXT-X-VERSION:7\n"));
        assert!(!out.contains("#EXT-X-ENDLIST"));
    }

    #[test]
    fn master_playlist_basic() {
        let pl = MasterPlaylist {
            version: 6,
            media: vec![],
            variants: vec![
                Variant {
                    bandwidth: 300_000,
                    average_bandwidth: None,
                    frame_rate: None,
                    codecs: Some("avc1.64001e,mp4a.40.2".into()),
                    resolution: Some((640, 360)),
                    uri: "v300/index.m3u8".into(),
                    ..Default::default()
                },
                Variant {
                    bandwidth: 800_000,
                    average_bandwidth: None,
                    frame_rate: None,
                    codecs: Some("avc1.640028,mp4a.40.2".into()),
                    resolution: Some((1280, 720)),
                    uri: "v800/index.m3u8".into(),
                    ..Default::default()
                },
            ],
            iframe_variants: vec![],
            ..Default::default()
        };
        let out = pl.to_m3u8().unwrap();
        assert!(out.starts_with("#EXTM3U\n"));
        assert_eq!(out.matches("#EXT-X-STREAM-INF:").count(), 2);
        assert!(out.contains("v300/index.m3u8"));
        assert!(out.contains("v800/index.m3u8"));
        assert!(out.contains("RESOLUTION=640x360"));
        assert!(out.contains("RESOLUTION=1280x720"));
    }

    #[test]
    fn master_playlist_no_resolution() {
        let pl = MasterPlaylist {
            version: 6,
            media: vec![],
            variants: vec![Variant {
                bandwidth: 1_000_000,
                average_bandwidth: None,
                frame_rate: None,
                codecs: Some("avc1.640028".into()),
                resolution: None,
                uri: "v1k/index.m3u8".into(),
                audio: None,
                video: None,
                subtitles: None,
                closed_captions: None,
                extra_attrs: Vec::new(),
            }],
            iframe_variants: vec![],
            ..Default::default()
        };
        let out = pl.to_m3u8().unwrap();
        assert!(!out.contains("RESOLUTION"));
        assert!(out.contains("#EXT-X-STREAM-INF:BANDWIDTH=1000000,CODECS=\"avc1.640028\""));
    }

    /// RFC 8216bis §4.4.6.2: `AVERAGE-BANDWIDTH` renders immediately after
    /// `BANDWIDTH`, and a `Variant` built with the attribute round-trips
    /// (render -> parse) with the same value.
    #[test]
    fn master_playlist_renders_average_bandwidth_after_bandwidth() {
        let pl = MasterPlaylist {
            media: vec![],
            variants: vec![Variant {
                bandwidth: 2_523_597,
                average_bandwidth: Some(2_190_673),
                frame_rate: None,
                codecs: Some("avc1.640020,mp4a.40.2".into()),
                uri: "v540/index.m3u8".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let out = pl.to_m3u8().unwrap();
        assert!(
            out.contains(
                "#EXT-X-STREAM-INF:BANDWIDTH=2523597,AVERAGE-BANDWIDTH=2190673,\
                 CODECS=\"avc1.640020,mp4a.40.2\""
            ),
            "out: {out}"
        );
        let reparsed = MasterPlaylist::parse(&out, &crate::test_limits()).unwrap();
        assert_eq!(reparsed.variants, pl.variants, "render -> parse must equal");
        assert_eq!(reparsed.variants[0].average_bandwidth, Some(2_190_673));
    }

    /// A `Variant` with no `AVERAGE-BANDWIDTH` renders no attribute and
    /// round-trips as `None` (the attribute is optional on parse).
    #[test]
    fn master_playlist_omits_absent_average_bandwidth_and_round_trips_none() {
        let pl = MasterPlaylist {
            media: vec![],
            variants: vec![Variant {
                bandwidth: 800_000,
                average_bandwidth: None,
                frame_rate: None,
                codecs: Some("avc1.640028,mp4a.40.2".into()),
                uri: "v800/index.m3u8".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let out = pl.to_m3u8().unwrap();
        assert!(!out.contains("AVERAGE-BANDWIDTH"), "out: {out}");
        let reparsed = MasterPlaylist::parse(&out, &crate::test_limits()).unwrap();
        assert_eq!(reparsed.variants, pl.variants, "render -> parse must equal");
        assert_eq!(reparsed.variants[0].average_bandwidth, None);
    }

    /// A non-decimal `AVERAGE-BANDWIDTH` is a structured parse error, like
    /// `BANDWIDTH` (RFC 8216bis §4.2 `decimal-integer`).
    #[test]
    fn average_bandwidth_must_be_a_decimal_integer() {
        let text =
            "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1000,AVERAGE-BANDWIDTH=12x\nv/index.m3u8\n";
        let err = MasterPlaylist::parse(text, &crate::test_limits()).unwrap_err();
        match err {
            Error::HlsParse { reason, .. } => {
                assert!(reason.contains("AVERAGE-BANDWIDTH"), "reason: {reason}");
            }
            other => panic!("expected HlsParse, got {other:?}"),
        }
    }

    /// RFC 8216bis §4.4.6.2: `AVERAGE-BANDWIDTH` on
    /// `#EXT-X-I-FRAME-STREAM-INF` renders immediately after `BANDWIDTH` and
    /// round-trips (render -> parse) with the same value.
    #[test]
    fn iframe_variant_renders_average_bandwidth_after_bandwidth() {
        let pl = MasterPlaylist {
            iframe_variants: vec![IFrameVariant {
                bandwidth: 200_000,
                average_bandwidth: Some(150_000),
                codecs: Some("hvc1.1.6.L93.B0".into()),
                resolution: Some((320, 240)),
                uri: "iframe.m3u8".into(),
                extra_attrs: Vec::new(),
            }],
            ..Default::default()
        };
        let out = pl.to_m3u8().unwrap();
        assert!(
            out.contains("#EXT-X-I-FRAME-STREAM-INF:BANDWIDTH=200000,AVERAGE-BANDWIDTH=150000,"),
            "out: {out}"
        );
        let reparsed = MasterPlaylist::parse(&out, &crate::test_limits()).unwrap();
        assert_eq!(reparsed.iframe_variants, pl.iframe_variants);
        assert_eq!(reparsed.iframe_variants[0].average_bandwidth, Some(150_000));
    }

    /// An I-frame variant with no `AVERAGE-BANDWIDTH` renders no attribute
    /// and round-trips as `None`.
    #[test]
    fn iframe_variant_omits_absent_average_bandwidth_and_round_trips_none() {
        let pl = MasterPlaylist {
            iframe_variants: vec![IFrameVariant {
                bandwidth: 200_000,
                average_bandwidth: None,
                codecs: Some("hvc1.1.6.L93.B0".into()),
                resolution: Some((320, 240)),
                uri: "iframe.m3u8".into(),
                extra_attrs: Vec::new(),
            }],
            ..Default::default()
        };
        let out = pl.to_m3u8().unwrap();
        assert!(!out.contains("AVERAGE-BANDWIDTH"), "out: {out}");
        let reparsed = MasterPlaylist::parse(&out, &crate::test_limits()).unwrap();
        assert_eq!(reparsed.iframe_variants, pl.iframe_variants);
        assert_eq!(reparsed.iframe_variants[0].average_bandwidth, None);
    }

    /// A parsed I-frame `#EXT-X-I-FRAME-STREAM-INF` line carrying
    /// `AVERAGE-BANDWIDTH` exposes it on the typed field and NOT in
    /// `extra_attrs`.
    #[test]
    fn iframe_variant_average_bandwidth_not_retained_in_extra_attrs() {
        let text = "#EXTM3U\n#EXT-X-I-FRAME-STREAM-INF:BANDWIDTH=1000,AVERAGE-BANDWIDTH=1200,URI=\"i.m3u8\"\n";
        let pl = MasterPlaylist::parse(text, &crate::test_limits()).unwrap();
        assert_eq!(pl.iframe_variants[0].average_bandwidth, Some(1200));
        assert!(
            pl.iframe_variants[0].extra_attrs.is_empty(),
            "extra_attrs: {:?}",
            pl.iframe_variants[0].extra_attrs
        );
        assert!(
            !pl.iframe_variants[0]
                .extra_attrs
                .iter()
                .any(|(k, _)| k == "AVERAGE-BANDWIDTH")
        );
    }

    /// A non-decimal `AVERAGE-BANDWIDTH` on an I-frame variant is a
    /// structured parse error, like `BANDWIDTH`.
    #[test]
    fn iframe_average_bandwidth_must_be_a_decimal_integer() {
        let text = "#EXTM3U\n#EXT-X-I-FRAME-STREAM-INF:BANDWIDTH=1000,AVERAGE-BANDWIDTH=12x,URI=\"i.m3u8\"\n";
        let err = MasterPlaylist::parse(text, &crate::test_limits()).unwrap_err();
        match err {
            Error::HlsParse { reason, .. } => {
                assert!(reason.contains("AVERAGE-BANDWIDTH"), "reason: {reason}");
            }
            other => panic!("expected HlsParse, got {other:?}"),
        }
    }

    /// RFC 8216bis §4.4.6.2 / Apple 9.15: `FRAME-RATE` renders after
    /// `RESOLUTION` as an exact 3-decimal millihertz value and round-trips.
    #[test]
    fn master_playlist_renders_frame_rate_after_resolution() {
        let pl = MasterPlaylist {
            media: vec![],
            variants: vec![Variant {
                bandwidth: 1_000_000,
                average_bandwidth: None,
                codecs: Some("avc1.640028".into()),
                resolution: Some((1280, 720)),
                frame_rate: Some(FrameRate::from_millihertz(29_970)),
                uri: "v/index.m3u8".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let out = pl.to_m3u8().unwrap();
        assert!(
            out.contains("RESOLUTION=1280x720,FRAME-RATE=29.970"),
            "out: {out}"
        );
        let reparsed = MasterPlaylist::parse(&out, &crate::test_limits()).unwrap();
        assert_eq!(reparsed.variants, pl.variants);
        assert_eq!(
            reparsed.variants[0].frame_rate,
            Some(FrameRate::from_millihertz(29_970))
        );
    }

    /// A `Variant` with no `FRAME-RATE` renders no attribute and round-trips
    /// as `None`.
    #[test]
    fn master_playlist_omits_absent_frame_rate_and_round_trips_none() {
        let pl = MasterPlaylist {
            media: vec![],
            variants: vec![Variant {
                bandwidth: 800_000,
                average_bandwidth: None,
                codecs: Some("avc1.640028".into()),
                resolution: None,
                frame_rate: None,
                uri: "v/index.m3u8".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let out = pl.to_m3u8().unwrap();
        assert!(!out.contains("FRAME-RATE"), "out: {out}");
        let reparsed = MasterPlaylist::parse(&out, &crate::test_limits()).unwrap();
        assert_eq!(reparsed.variants[0].frame_rate, None);
    }

    /// Parse `FRAME-RATE` decimal-floating-point values, rounding half-up to
    /// three decimals into millihertz.
    #[test]
    fn frame_rate_parses_various_forms() {
        for (text, expected) in [
            ("30", 30_000u32),
            ("29.97", 29_970u32),
            ("29.9704", 29_970u32),
        ] {
            let src = format!(
                "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1000,FRAME-RATE={text}\nv/index.m3u8\n"
            );
            let parsed = MasterPlaylist::parse(&src, &crate::test_limits()).unwrap();
            assert_eq!(
                parsed.variants[0].frame_rate,
                Some(FrameRate::from_millihertz(expected)),
                "text={text}"
            );
        }
    }

    /// `FRAME-RATE` parse rejects empty / negative / exponent / non-numeric
    /// values with a structured `HlsParse` error naming the attribute.
    #[test]
    fn frame_rate_rejects_invalid_values() {
        for value in ["", "-1", "1e3", "abc", "1.2.3"] {
            let src = format!(
                "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1000,FRAME-RATE={value}\nv/index.m3u8\n"
            );
            let err = MasterPlaylist::parse(&src, &crate::test_limits()).unwrap_err();
            match err {
                Error::HlsParse { reason, .. } => {
                    assert!(
                        reason.contains("FRAME-RATE"),
                        "value={value:?} reason={reason}"
                    );
                }
                other => panic!("value={value:?} expected HlsParse, got {other:?}"),
            }
        }
    }

    /// The 3-decimal `#EXTINF` form (`9.009` — what every RFC 8216 example
    /// and every existing consumer expects) is kept for genuinely fractional
    /// durations.
    #[test]
    fn extinf_three_decimals() {
        let pl = playlist(vec![seg("s.m4s", 9.009)]);
        let out = pl.to_m3u8().unwrap();
        assert!(out.contains("#EXTINF:9.009,\n"), "{out}");
    }

    /// RFC 8216bis §8 row 3: "A Media Playlist MUST indicate an
    /// EXT-X-VERSION of 3 or higher if it contains: Floating-point EXTINF
    /// duration values." The requirement is about what the playlist
    /// **contains**, so a whole number of seconds must render as an integer
    /// — otherwise `to_m3u8` emitted `#EXTINF:9.000,` (a floating-point
    /// value) while `computed_version` reported `None`, telling a v1/v2
    /// client the playlist was compatible with it and then handing it a
    /// float it cannot parse.
    ///
    /// MUTATION VERIFIED: restoring the old `format!("{v:.3}")`-first body
    /// of `format_extinf` makes the `#EXTINF:9,` assertion below fail
    /// (`9.000` is rendered instead). Recompiled and re-run to confirm,
    /// then reverted.
    #[test]
    fn integral_extinf_renders_as_an_integer_and_needs_no_version() {
        // `version: 0` — no explicit floor, so the rendered tag (or its
        // absence) is exactly what the derivation asks for.
        let pl = MediaPlaylist {
            version: 0,
            ..playlist(vec![seg("s.m4s", 9.0)])
        };
        let out = pl.to_m3u8().unwrap();
        assert!(out.contains("#EXTINF:9,\n"), "{out}");
        assert!(!out.contains("9.000"), "{out}");
        assert_eq!(
            pl.computed_version(),
            None,
            "a playlist with no floating-point EXTINF trips no §8 row: {out}"
        );
        assert!(!out.contains("#EXT-X-VERSION"), "{out}");
        // ...and it still re-parses to the identical f64.
        let reparsed = MediaPlaylist::parse(&out, &crate::test_limits()).expect("round-trip parse");
        assert_eq!(
            reparsed.segments[0].duration,
            DecimalSeconds::new(9.0).unwrap()
        );
    }

    /// The renderer and the §8 row-3 predicate must never disagree about
    /// whether a duration is floating-point — the divergence that caused the
    /// bug above. Pins the exact four values from the report, plus the
    /// sub-millisecond case that diverged in the *other* direction (the
    /// old integer-millisecond predicate called `4.0004` integral while
    /// issue #882's precision fallback rendered it as `4.0004`).
    #[test]
    fn extinf_rendering_and_version_derivation_never_diverge() {
        for (duration, expected_text, expected_version) in [
            (4.0_f64, "#EXTINF:4,", None),
            (4.004, "#EXTINF:4.004,", Some(3)),
            (9.9766, "#EXTINF:9.9766,", Some(3)), // issue #882 regression guard
            (4.0004, "#EXTINF:4.0004,", Some(3)), // sub-ms: predicate used to say None
        ] {
            let pl = playlist(vec![seg("s.m4s", duration)]);
            let out = pl.to_m3u8().unwrap();
            assert!(out.contains(expected_text), "{duration}: {out}");
            assert_eq!(pl.computed_version(), expected_version, "{duration}: {out}");
            // The invariant, stated directly: a rendered decimal point and a
            // row-3 requirement are the same thing.
            assert_eq!(
                out.contains(expected_text) && expected_text.contains('.'),
                expected_version == Some(3),
                "{duration}: rendered text and §8 row 3 must agree: {out}"
            );
            // Bit-exact round-trip of the duration itself.
            let reparsed =
                MediaPlaylist::parse(&out, &crate::test_limits()).expect("round-trip parse");
            assert_eq!(reparsed.segments[0].duration.get(), duration, "{out}");
        }
    }

    /// Regression (issue #872): durations finer than 1 ms must survive
    /// rendering. `to_m3u8` used a hardcoded `{:.3}` for `#EXTINF` and
    /// integer-millisecond math for every other seconds value, so real
    /// content silently lost precision — Apple's BipBop playlists carry
    /// `#EXTINF:9.9766` (rendered back as `9.977`) and RFC 8216bis §9.11's
    /// LL-HLS example carries `DURATION=2.00004` (rendered back as `2`).
    /// Found by round-tripping the real `fixtures/hls/real/` playlists; no
    /// hand-made 3-decimal fixture could have surfaced it.
    #[test]
    fn sub_millisecond_durations_survive_rendering() {
        // #EXTINF — the value that actually failed against real Apple data.
        let pl = playlist(vec![seg("main.ts", 9.9766)]);
        let out = pl.to_m3u8().unwrap();
        assert!(
            out.contains("#EXTINF:9.9766,\n"),
            "EXTINF must not be truncated to 3 decimals:\n{out}"
        );
        assert_eq!(
            MediaPlaylist::parse(&out, &crate::test_limits())
                .unwrap()
                .segments[0]
                .duration,
            DecimalSeconds::new(9.9766).unwrap(),
            "duration must survive a round trip bit-exactly"
        );

        // The ms-granular common case keeps its historical compact form.
        assert_eq!(format_secs(DecimalSeconds::new(0.334).unwrap()), "0.334");
        assert_eq!(format_secs(DecimalSeconds::new(1.5).unwrap()), "1.5");
        assert_eq!(format_secs(DecimalSeconds::new(6.0).unwrap()), "6");
        // ...and the sub-ms case is now lossless rather than rounded to it.
        assert_eq!(
            format_secs(DecimalSeconds::new(2.00004).unwrap()),
            "2.00004"
        );
        assert_eq!(
            format_secs(DecimalSeconds::new(4.00008).unwrap()),
            "4.00008"
        );
        assert_eq!(
            format_signed_secs(SignedDecimalSeconds::new(-10.5).unwrap()),
            "-10.5"
        );
        assert_eq!(
            format_signed_secs(SignedDecimalSeconds::new(-2.00004).unwrap()),
            "-2.00004"
        );
    }

    /// Audit BH-W4 (issue #1140): `f64::from_str` is far more permissive
    /// than RFC 8216bis §4.2's decimal-floating-point grammar — it also
    /// accepts `nan`/`inf`/`infinity`, a leading `+`, and exponent
    /// notation. `#EXTINF:nan,` previously parsed `Ok` into a NaN duration.
    #[test]
    fn extinf_and_ll_hls_durations_reject_non_conformant_decimal_tokens() {
        for bad in ["nan", "inf", "-inf", "infinity", "1e10", "+3", "-5", ""] {
            let pl = format!("#EXTM3U\n#EXTINF:{bad},\nmain.ts\n");
            assert!(
                matches!(
                    MediaPlaylist::parse(&pl, &crate::test_limits()),
                    Err(crate::error::Error::HlsParse { .. })
                ),
                "EXTINF:{bad} must be rejected"
            );
        }
        // TIME-OFFSET is the one signed field; it still rejects nan/inf/exponent.
        for bad in ["nan", "inf", "1e5"] {
            let pl = format!("#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXT-X-START:TIME-OFFSET={bad}\n");
            assert!(
                matches!(
                    MediaPlaylist::parse(&pl, &crate::test_limits()),
                    Err(crate::error::Error::HlsParse { .. })
                ),
                "TIME-OFFSET={bad} must be rejected"
            );
        }
        // A conformant negative TIME-OFFSET is still accepted.
        let pl = "#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXT-X-START:TIME-OFFSET=-12.5\n";
        assert_eq!(
            MediaPlaylist::parse(pl, &crate::test_limits())
                .unwrap()
                .start
                .unwrap()
                .time_offset,
            SignedDecimalSeconds::new(-12.5).unwrap()
        );
    }

    /// Coordinator follow-up to BH-W4/T12 (issue #1140): a NaN/inf/negative
    /// value must never *exist* as a `DecimalSeconds` in the first place —
    /// no silent renderer-side clamp, exactly the same discipline as
    /// `AttrValue`. `DecimalSeconds::new` rejects it at construction, so a
    /// bad value can never reach `format_secs`/`format_extinf` at all.
    #[test]
    fn decimal_seconds_rejects_non_finite_and_negative() {
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0] {
            assert!(
                matches!(
                    DecimalSeconds::new(bad),
                    Err(crate::error::Error::InvalidDecimalSeconds(..))
                ),
                "DecimalSeconds::new({bad}) must be rejected"
            );
        }
        // A finite, non-negative value round-trips through get() unchanged.
        assert_eq!(DecimalSeconds::new(6.0).unwrap().get(), 6.0);
    }

    /// As above, for the signed field (`TIME-OFFSET`): only NaN/inf are
    /// rejected, since a negative value is legitimate there.
    #[test]
    fn signed_decimal_seconds_rejects_non_finite_but_allows_negative() {
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(
                matches!(
                    SignedDecimalSeconds::new(bad),
                    Err(crate::error::Error::InvalidSignedDecimalSeconds(..))
                ),
                "SignedDecimalSeconds::new({bad}) must be rejected"
            );
        }
        assert_eq!(SignedDecimalSeconds::new(-6.0).unwrap().get(), -6.0);
    }

    /// A whole real-shaped LL-HLS playlist built from RFC 8216bis §9.11's
    /// actual sub-millisecond part/segment durations must round-trip. The
    /// spec's own §9.11 fixture can't cover this (it is unparsable — its
    /// `...` elision line, see `tests/it/hls_fixture_corpus.rs`), so the values
    /// are exercised here instead.
    #[test]
    fn round_trip_rfc_9_11_sub_millisecond_part_durations() {
        let pl = MediaPlaylist {
            version: 9,
            target_duration: 4,
            segments: vec![MediaSegment {
                uri: "fileSequence271.mp4".into(),
                duration: DecimalSeconds::new(4.00008).unwrap(),
                parts: vec![
                    PartSpec {
                        uri: "filePart271.0.mp4".into(),
                        duration: DecimalSeconds::new(2.00004).unwrap(),
                        independent: true,
                        ..Default::default()
                    },
                    PartSpec {
                        uri: "filePart271.1.mp4".into(),
                        duration: DecimalSeconds::new(0.50001).unwrap(),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }],
            low_latency: Some(LowLatencyConfig {
                part_target: Some(DecimalSeconds::new(2.00002).unwrap()),
                part_hold_back: Some(DecimalSeconds::new(6.00006).unwrap()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let text = pl.to_m3u8().unwrap();
        assert!(text.contains("#EXTINF:4.00008,"), "{text}");
        assert!(text.contains("DURATION=2.00004"), "{text}");
        assert!(text.contains("DURATION=0.50001"), "{text}");
        assert!(text.contains("PART-TARGET=2.00002"), "{text}");
        assert_eq!(
            MediaPlaylist::parse(&text, &crate::test_limits()).expect("must parse"),
            pl,
            "sub-ms LL-HLS durations must round-trip:\n{text}"
        );
    }

    // --- discontinuity tag tests ---

    #[test]
    fn discontinuity_tag_emitted_before_extinf() {
        // seg1 is discontinuous; the tag must appear before its #EXTINF.
        let pl = playlist(vec![
            seg("s0.m4s", 5.0),
            seg_disc("s1.m4s", 5.0),
            seg("s2.m4s", 5.0),
        ]);
        let out = pl.to_m3u8().unwrap();
        assert_eq!(out.matches("#EXT-X-DISCONTINUITY\n").count(), 1);
        // The tag must immediately precede the #EXTINF for s1.
        let disc_pos = out.find("#EXT-X-DISCONTINUITY\n").unwrap();
        let extinf_pos = out.find("#EXTINF:5.000,\n#s1.m4s\n").unwrap_or_else(|| {
            // Find the position of "s1.m4s" in the output and trace back to its #EXTINF.
            let s1_pos = out.find("s1.m4s\n").unwrap();
            // The #EXTINF line starts 11 chars before "5.000,\n" — find it preceding s1.
            out[..s1_pos].rfind("#EXTINF:").unwrap()
        });
        assert!(
            disc_pos < extinf_pos,
            "#EXT-X-DISCONTINUITY must appear before #EXTINF of s1"
        );
        // The discontinuity tag must be the line immediately before #EXTINF:
        let tag_end = disc_pos + "#EXT-X-DISCONTINUITY\n".len();
        assert!(
            out[tag_end..].starts_with("#EXTINF:"),
            "#EXT-X-DISCONTINUITY must be immediately before #EXTINF, got: {:?}",
            &out[tag_end..tag_end + 20]
        );
    }

    #[test]
    fn no_discontinuity_tag_when_all_continuous() {
        let pl = playlist(vec![
            seg("s0.m4s", 5.0),
            seg("s1.m4s", 5.0),
            seg("s2.m4s", 5.0),
        ]);
        let out = pl.to_m3u8().unwrap();
        assert!(
            !out.contains("#EXT-X-DISCONTINUITY\n"),
            "no tag when all segments are continuous"
        );
    }

    #[test]
    fn discontinuity_sequence_emitted_when_nonzero() {
        let pl = MediaPlaylist {
            version: 3,
            target_duration: 6,
            msn: MediaSequence::new(5),
            discontinuity_sequence: 2,
            segments: vec![seg("s5.m4s", 6.0)],
            endlist: false,
            extra_tags: vec![],
            low_latency: None,
            iframes_only: false,
            open_segment: None,
            ..Default::default()
        };
        let out = pl.to_m3u8().unwrap();
        assert!(
            out.contains("#EXT-X-DISCONTINUITY-SEQUENCE:2\n"),
            "header must be present when n>0"
        );
    }

    #[test]
    fn discontinuity_sequence_absent_when_zero() {
        let pl = playlist(vec![seg("s0.m4s", 6.0)]);
        let out = pl.to_m3u8().unwrap();
        assert!(
            !out.contains("#EXT-X-DISCONTINUITY-SEQUENCE"),
            "header must be absent when n==0"
        );
    }

    // --- LL-HLS render tests (issue #702: OpenSegment) ---

    fn ll_config() -> LowLatencyConfig {
        LowLatencyConfig {
            part_target: Some(DecimalSeconds::new(0.5).unwrap()),
            part_hold_back: Some(DecimalSeconds::new(1.5).unwrap()),
            preload_hint_part: None,
            ..Default::default()
        }
    }

    #[test]
    fn server_control_without_part_target_keeps_part_hold_back() {
        let pl = MediaPlaylist {
            target_duration: 4,
            low_latency: Some(LowLatencyConfig {
                part_target: None,
                part_hold_back: Some(DecimalSeconds::new(1.5).unwrap()),
                hold_back: Some(DecimalSeconds::new(12.0).unwrap()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let out = pl.to_m3u8().unwrap();
        assert!(out.contains("PART-HOLD-BACK=1.5"), "{out}");
        assert!(!out.contains("#EXT-X-PART-INF"), "{out}");
    }

    #[test]
    fn ll_hls_renders_server_control_part_inf_and_parts() {
        let pl = MediaPlaylist {
            version: 9,
            target_duration: 4,
            msn: MediaSequence::new(0),
            discontinuity_sequence: 0,
            segments: vec![MediaSegment {
                uri: "seg-1-4.m4s".into(),
                duration: DecimalSeconds::new(4.0).unwrap(),
                discontinuous: false,
                parts: vec![PartSpec {
                    uri: "part-1-1.m4s".into(),
                    duration: DecimalSeconds::new(0.5).unwrap(),
                    independent: true,
                    ..Default::default()
                }],
                ..Default::default()
            }],
            endlist: false,
            extra_tags: vec![],
            low_latency: Some(ll_config()),
            iframes_only: false,
            open_segment: None,
            ..Default::default()
        };
        let out = pl.to_m3u8().unwrap();
        assert!(out.contains("#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES"));
        assert!(out.contains("#EXT-X-PART-INF:PART-TARGET="));
        assert!(out.contains("#EXT-X-PART:DURATION=0.5,URI=\"part-1-1.m4s\""));
    }

    #[test]
    fn open_segment_renders_parts_without_extinf() {
        let pl = MediaPlaylist {
            version: 9,
            target_duration: 4,
            msn: MediaSequence::new(0),
            discontinuity_sequence: 0,
            segments: vec![MediaSegment {
                uri: "seg-1-4.m4s".into(),
                duration: DecimalSeconds::new(4.0).unwrap(),
                discontinuous: false,
                parts: vec![],
                ..Default::default()
            }],
            endlist: false,
            extra_tags: vec![],
            low_latency: Some(ll_config()),
            iframes_only: false,
            open_segment: Some(OpenSegment::new(vec![PartSpec {
                uri: "part-1-5.0.m4s".into(),
                duration: DecimalSeconds::new(0.5).unwrap(),
                independent: true,
                ..Default::default()
            }])),
            ..Default::default()
        };
        let out = pl.to_m3u8().unwrap();
        // The open part is rendered as an #EXT-X-PART line.
        assert!(
            out.contains("#EXT-X-PART:DURATION=0.5,URI=\"part-1-5.0.m4s\",INDEPENDENT=YES"),
            "open segment's part must render:\n{out}"
        );
        // The closed segment is still rendered with its #EXTINF (a whole
        // 4.0 s renders as the integer `4` — see
        // `integral_extinf_renders_as_an_integer_and_needs_no_version`).
        assert!(out.contains("#EXTINF:4,\n"), "{out}");
        assert!(out.contains("seg-1-4.m4s"));
        // The open part's URI never appears on an #EXTINF/plain-URI line — only
        // inside its #EXT-X-PART line (there is no #EXTINF for an open segment).
        assert!(
            !out.contains("#EXTINF:0.500,\npart-1-5.0.m4s"),
            "open segment must not be rendered as a closed #EXTINF segment:\n{out}"
        );
        // Exact count: only 1 closed segment, so exactly 1 #EXTINF occurrence.
        assert_eq!(
            out.matches("#EXTINF:").count(),
            1,
            "only closed segments should have #EXTINF lines; open segment must not:\n{out}"
        );
        let lines: Vec<&str> = out.lines().collect();
        for (i, line) in lines.iter().enumerate() {
            if *line == "part-1-5.0.m4s" {
                panic!("open part URI must not appear on its own URI line: {out}");
            }
            if line.starts_with("#EXTINF") && i + 1 < lines.len() {
                assert_ne!(
                    lines[i + 1],
                    "part-1-5.0.m4s",
                    "open part URI must not follow an #EXTINF line:\n{out}"
                );
            }
        }
    }

    /// Audit BH-O3 (#1111): the open segment's EXT-X-MAP is rendered only
    /// with low-latency on, so it must not raise the computed version
    /// (EXT-X-MAP needs >= 6) when LL is off.
    #[test]
    fn open_segment_map_does_not_count_toward_version_without_low_latency() {
        let mut open = OpenSegment::new(vec![PartSpec {
            uri: "part-1-5.0.m4s".into(),
            duration: DecimalSeconds::new(0.5).unwrap(),
            independent: true,
            ..Default::default()
        }]);
        open.map = Some(MapTag {
            uri: "init.mp4".into(),
            byte_range: None,
            extra_attrs: Vec::new(),
        });
        let mut pl = MediaPlaylist {
            target_duration: 4,
            segments: vec![seg("seg-1-4.m4s", 4.0)],
            open_segment: Some(open),
            ..Default::default()
        };
        assert_eq!(
            pl.computed_version(),
            None,
            "map not rendered, no version row"
        );
        pl.low_latency = Some(ll_config());
        assert!(pl.computed_version() >= Some(6));
    }

    #[test]
    fn open_segment_not_rendered_without_low_latency() {
        let pl = MediaPlaylist {
            version: 9,
            target_duration: 4,
            msn: MediaSequence::new(0),
            discontinuity_sequence: 0,
            segments: vec![seg("seg-1-4.m4s", 4.0)],
            endlist: false,
            extra_tags: vec![],
            low_latency: None,
            iframes_only: false,
            open_segment: Some(OpenSegment::new(vec![PartSpec {
                uri: "part-1-5.0.m4s".into(),
                duration: DecimalSeconds::new(0.5).unwrap(),
                independent: true,
                ..Default::default()
            }])),
            ..Default::default()
        };
        let out = pl.to_m3u8().unwrap();
        assert!(
            !out.contains("part-1-5.0.m4s"),
            "open segment parts must not render without low_latency:\n{out}"
        );
        assert!(!out.contains("#EXT-X-PART:"));
    }

    /// Issue #3931: one segment carrying a pre-tag, a discontinuity and a PDT
    /// must emit its tag lines in the same order whether it is rendered as
    /// the last closed segment or as the open (live-edge) segment. A torn
    /// record therefore re-renders byte-identically once it closes.
    #[test]
    fn open_and_closed_segment_render_tags_in_the_same_order() {
        let pdt = ProgramDateTime::parse("2024-01-01T00:00:00.000Z").unwrap();
        const PRE_TAG: &str =
            "#EXT-X-DATERANGE:ID=\"ad-1\",START-DATE=\"2024-01-01T00:00:00.000Z\",DURATION=15.0";
        let expected = vec![
            PRE_TAG.to_string(),
            "#EXT-X-DISCONTINUITY".to_string(),
            "#EXT-X-PROGRAM-DATE-TIME:2024-01-01T00:00:00.000Z".to_string(),
        ];
        let tag_lines = |text: &str| -> Vec<String> {
            text.lines()
                .filter(|line| {
                    line.starts_with("#EXT-X-DATERANGE:")
                        || *line == "#EXT-X-DISCONTINUITY"
                        || line.starts_with("#EXT-X-PROGRAM-DATE-TIME:")
                })
                .map(str::to_string)
                .collect()
        };

        let closed = MediaPlaylist {
            target_duration: 4,
            segments: vec![
                seg("seg-0.m4s", 4.0),
                MediaSegment {
                    uri: "seg-1.m4s".into(),
                    duration: DecimalSeconds::new(4.0).unwrap(),
                    discontinuous: true,
                    program_date_time: Some(pdt),
                    pre_tags: vec![PRE_TAG.into()],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let closed_text = closed.render_segment(1).unwrap();
        assert_eq!(
            tag_lines(&closed_text),
            expected,
            "closed segment record tag order:\n{closed_text}"
        );

        let mut open = OpenSegment::new(vec![]);
        open.pre_tags = vec![PRE_TAG.into()];
        open.discontinuous = true;
        open.program_date_time = Some(pdt);
        let live = MediaPlaylist {
            target_duration: 4,
            segments: vec![seg("seg-0.m4s", 4.0)],
            open_segment: Some(open),
            ..Default::default()
        };
        let open_text = live.render_endlist().unwrap();
        assert_eq!(
            tag_lines(&open_text),
            expected,
            "open segment tag order must match the closed record:\n{open_text}"
        );
    }

    /// Issue #3931: an open segment carrying a pre-tag, a discontinuity and a
    /// PDT parses back to the same bytes, so a torn record whose tag lines
    /// landed in the closed-segment order does not reorder on re-render.
    #[test]
    fn open_segment_with_pre_tag_discontinuity_and_pdt_round_trips_bytes() {
        let text = "#EXTM3U\n\
#EXT-X-VERSION:9\n\
#EXT-X-TARGETDURATION:4\n\
#EXT-X-MEDIA-SEQUENCE:0\n\
#EXTINF:4,\n\
seg-0.m4s\n\
#EXT-X-DATERANGE:ID=\"ad-1\",START-DATE=\"2024-01-01T00:00:00.000Z\",DURATION=15.0\n\
#EXT-X-DISCONTINUITY\n\
#EXT-X-PROGRAM-DATE-TIME:2024-01-01T00:00:04.000Z\n";
        let pl = MediaPlaylist::parse(text, &crate::test_limits()).expect("parse must succeed");
        assert!(
            pl.open_segment
                .as_ref()
                .is_some_and(|o| !o.pre_tags.is_empty() && o.discontinuous),
            "the trailing tags must land on the open segment"
        );
        assert_eq!(
            pl.to_m3u8().unwrap(),
            text,
            "open-segment tag order must survive parse -> render"
        );
    }

    /// Issue #3931: a tag before the open segment's first part and one
    /// between two parts each keep their wire position, so a key rotation
    /// applies only to the parts after it and the playlist re-renders
    /// byte-identically.
    #[test]
    fn open_segment_tags_before_and_between_parts_round_trip_bytes() {
        const KEY_A: &str = "#EXT-X-KEY:METHOD=AES-128,URI=\"a.key\"";
        const KEY_B: &str = "#EXT-X-KEY:METHOD=AES-128,URI=\"b.key\"";
        let text = "#EXTM3U\n\
#EXT-X-VERSION:9\n\
#EXT-X-TARGETDURATION:4\n\
#EXT-X-MEDIA-SEQUENCE:0\n\
#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=NO\n\
#EXTINF:4,\n\
seg-0.m4s\n\
#EXT-X-KEY:METHOD=AES-128,URI=\"a.key\"\n\
#EXT-X-PART:DURATION=1,URI=\"s1.0.m4s\"\n\
#EXT-X-KEY:METHOD=AES-128,URI=\"b.key\"\n\
#EXT-X-PART:DURATION=1,URI=\"s1.1.m4s\"\n";
        let pl = MediaPlaylist::parse(text, &crate::test_limits()).expect("parse must succeed");
        let open = pl.open_segment.as_ref().expect("open segment expected");
        assert_eq!(open.pre_tags, vec![KEY_A.to_string(), KEY_B.to_string()]);
        assert_eq!(
            open.trailing_tags,
            vec![OpenTag {
                pre_tag_index: 1,
                parts_before: 1,
            }],
            "a tag after the first part keeps its position"
        );
        assert_eq!(
            pl.to_m3u8().unwrap(),
            text,
            "tags before and between parts must survive parse -> render"
        );
    }

    #[test]
    fn preload_hint_rendered_from_low_latency() {
        let mut ll = ll_config();
        ll.preload_hint_part = Some("part-1-5.1.m4s".into());
        let pl = MediaPlaylist {
            version: 9,
            target_duration: 4,
            msn: MediaSequence::new(0),
            discontinuity_sequence: 0,
            segments: vec![seg("seg-1-4.m4s", 4.0)],
            endlist: false,
            extra_tags: vec![],
            low_latency: Some(ll),
            iframes_only: false,
            open_segment: None,
            ..Default::default()
        };
        let out = pl.to_m3u8().unwrap();
        assert!(out.contains("#EXT-X-PRELOAD-HINT:TYPE=PART,URI=\"part-1-5.1.m4s\""));
    }

    #[test]
    fn open_segment_parts_precede_preload_hint() {
        let mut ll = ll_config();
        ll.preload_hint_part = Some("part-1-5.1.m4s".into());
        let pl = MediaPlaylist {
            version: 9,
            target_duration: 4,
            msn: MediaSequence::new(0),
            discontinuity_sequence: 0,
            segments: vec![MediaSegment {
                uri: "seg-1-4.m4s".into(),
                duration: DecimalSeconds::new(4.0).unwrap(),
                discontinuous: false,
                parts: vec![],
                ..Default::default()
            }],
            endlist: false,
            extra_tags: vec![],
            low_latency: Some(ll),
            iframes_only: false,
            open_segment: Some(OpenSegment::new(vec![PartSpec {
                uri: "part-1-5.0.m4s".into(),
                duration: DecimalSeconds::new(0.5).unwrap(),
                independent: true,
                ..Default::default()
            }])),
            ..Default::default()
        };
        let out = pl.to_m3u8().unwrap();
        // Both the open-segment part and preload-hint must be present.
        assert!(
            out.contains("#EXT-X-PART:DURATION=0.5,URI=\"part-1-5.0.m4s\",INDEPENDENT=YES"),
            "open-segment part must be present:\n{out}"
        );
        assert!(
            out.contains("#EXT-X-PRELOAD-HINT:TYPE=PART,URI=\"part-1-5.1.m4s\""),
            "preload-hint must be present:\n{out}"
        );
        // The open-segment #EXT-X-PART line must appear BEFORE the #EXT-X-PRELOAD-HINT line.
        let part_pos = out
            .find("#EXT-X-PART:DURATION=0.5,URI=\"part-1-5.0.m4s\",INDEPENDENT=YES")
            .expect("open-segment part line not found");
        let preload_pos = out
            .find("#EXT-X-PRELOAD-HINT:TYPE=PART,URI=\"part-1-5.1.m4s\"")
            .expect("preload-hint line not found");
        assert!(
            part_pos < preload_pos,
            "open-segment #EXT-X-PART must precede #EXT-X-PRELOAD-HINT:\npart at {}, preload at {}\noutput:\n{out}",
            part_pos,
            preload_pos
        );
    }

    /// Issue #717 slice 5 follow-up fix: `#EXT-X-MAP` applies "until the
    /// next `EXT-X-MAP` tag or the end of the Playlist" (RFC 8216bis
    /// §4.4.4.5) — including to the *open* (never-yet-closed) segment, even
    /// when NO segment has closed yet (the very first segment of a
    /// freshly-tuned-into live stream). Before this fix, `OpenSegment`
    /// carried no `map` field at all, so a client parsing a playlist with
    /// only an open segment had no way to learn the init segment's URI
    /// until that segment's first *closed* appearance — needlessly
    /// delaying every part's playback until then.
    #[test]
    fn open_segment_inherits_map_when_no_segment_has_closed_yet() {
        let text = "#EXTM3U\n\
#EXT-X-VERSION:9\n\
#EXT-X-TARGETDURATION:4\n\
#EXT-X-MEDIA-SEQUENCE:1\n\
#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,PART-HOLD-BACK=1.5\n\
#EXT-X-PART-INF:PART-TARGET=0.5\n\
#EXT-X-MAP:URI=\"init-1.mp4\"\n\
#EXT-X-PART:DURATION=0.5,URI=\"part-1-1.0.m4s\",INDEPENDENT=YES\n\
#EXT-X-PRELOAD-HINT:TYPE=PART,URI=\"part-1-1.1.m4s\"\n";
        let pl = MediaPlaylist::parse(text, &crate::test_limits()).expect("must parse");
        assert!(pl.segments.is_empty(), "no segment has closed yet");
        let open = pl.open_segment.as_ref().expect("one open segment");
        assert_eq!(
            open.map,
            Some(MapTag {
                uri: "init-1.mp4".into(),
                byte_range: None,
                extra_attrs: Vec::new(),
            }),
            "the open segment must inherit the EXT-X-MAP that precedes it, \
             even though no segment has closed yet"
        );
    }

    /// Round trip the same no-closed-segments-yet shape through
    /// `to_m3u8`/`parse`, proving the renderer emits the `#EXT-X-MAP` line
    /// for a bare open segment (not just for closed ones).
    #[test]
    fn round_trip_open_segment_only_with_map() {
        let pl = MediaPlaylist {
            version: 9,
            target_duration: 4,
            msn: MediaSequence::new(1),
            discontinuity_sequence: 0,
            segments: vec![],
            open_segment: Some(
                OpenSegment::new(vec![PartSpec {
                    uri: "part-1-1.0.m4s".into(),
                    duration: DecimalSeconds::new(0.5).unwrap(),
                    independent: true,
                    ..Default::default()
                }])
                .with_map(MapTag {
                    uri: "init-1.mp4".into(),
                    byte_range: None,
                    extra_attrs: Vec::new(),
                }),
            ),
            endlist: false,
            extra_tags: vec![],
            low_latency: Some(ll_config()),
            iframes_only: false,
            ..Default::default()
        };
        let text = pl.to_m3u8().unwrap();
        assert!(
            text.contains("#EXT-X-MAP:URI=\"init-1.mp4\""),
            "renderer must emit EXT-X-MAP for a bare open segment:\n{text}"
        );
        let parsed =
            MediaPlaylist::parse(&text, &crate::test_limits()).expect("parse must succeed");
        assert_eq!(parsed, pl, "round trip must be lossless:\n{text}");
    }

    // --- parsing (issue #717 slice 1): round-trip + real-world-sample tests ---

    fn ll_config_full() -> LowLatencyConfig {
        LowLatencyConfig {
            part_target: Some(DecimalSeconds::new(0.5).unwrap()),
            part_hold_back: Some(DecimalSeconds::new(1.5).unwrap()), // already at the 3x floor: idempotent through render.
            preload_hint_part: Some("part-9.2.m4s".into()),
            preload_hint_type: PreloadHintType::Part,
            preload_hint_byte_range_start: Some(0),
            preload_hint_byte_range_length: Some(1000),
            can_skip_until: Some(DecimalSeconds::new(24.0).unwrap()),
            can_block_reload: true,
            hold_back: None,
            can_skip_dateranges: false,
            ..Default::default()
        }
    }

    #[test]
    fn round_trip_live_ll_playlist_with_parts_preload_and_server_control() {
        let map = MapTag {
            uri: "init.mp4".into(),
            byte_range: Some(SubRange {
                length: 800,
                offset: Some(0),
            }),
            extra_attrs: Vec::new(),
        };
        let pl = MediaPlaylist {
            version: 9,
            target_duration: 4,
            msn: MediaSequence::new(100),
            discontinuity_sequence: 0,
            segments: vec![MediaSegment {
                uri: "seg-9.m4s".into(),
                duration: DecimalSeconds::new(4.0).unwrap(),
                discontinuous: false,
                parts: vec![
                    PartSpec {
                        uri: "part-9.0.m4s".into(),
                        duration: DecimalSeconds::new(0.5).unwrap(),
                        independent: true,
                        byte_range: None,
                        gap: false,
                        ..Default::default()
                    },
                    PartSpec {
                        uri: "part-9.1.m4s".into(),
                        duration: DecimalSeconds::new(0.5).unwrap(),
                        independent: false,
                        byte_range: Some(SubRange {
                            length: 500,
                            offset: Some(1000),
                        }),
                        gap: false,
                        ..Default::default()
                    },
                ],
                byte_range: None,
                map: Some(map.clone()),
                ..Default::default()
            }],
            // `#EXT-X-MAP` applies "until the next EXT-X-MAP or the end of
            // the Playlist" (RFC 8216bis §4.4.4.5) — the open segment is
            // still governed by the same map as the preceding closed
            // segment (no new `#EXT-X-MAP` appears between them), so it
            // must carry it too for a lossless round trip.
            open_segment: Some(
                OpenSegment::new(vec![PartSpec {
                    uri: "part-10.0.m4s".into(),
                    duration: DecimalSeconds::new(0.5).unwrap(),
                    independent: true,
                    byte_range: None,
                    gap: true,
                    extra_attrs: Vec::new(),
                }])
                .with_map(map.clone()),
            ),
            endlist: false,
            extra_tags: vec![],
            low_latency: Some(ll_config_full()),
            iframes_only: false,
            rendition_reports: vec![RenditionReport {
                uri: "../audio/playlist.m3u8".into(),
                last_msn: MediaSequence::new(100),
                last_part: Some(PartIndex::new(1)),
                extra_attrs: Vec::new(),
            }],
            skip: None,
            ..Default::default()
        };
        let text = pl.to_m3u8().unwrap();
        let parsed =
            MediaPlaylist::parse(&text, &crate::test_limits()).expect("parse must succeed");
        assert_eq!(parsed, pl, "round trip must be lossless:\n{text}");
    }

    #[test]
    fn round_trip_vod_playlist_with_byteranges_map_and_endlist() {
        let map = MapTag {
            uri: "init.mp4".into(),
            byte_range: None,
            extra_attrs: Vec::new(),
        };
        let pl = MediaPlaylist {
            version: 6,
            target_duration: 10,
            msn: MediaSequence::new(0),
            discontinuity_sequence: 0,
            segments: vec![
                MediaSegment {
                    uri: "media.ts".into(),
                    duration: DecimalSeconds::new(10.0).unwrap(),
                    discontinuous: false,
                    parts: vec![],
                    byte_range: Some(SubRange {
                        length: 500_000,
                        offset: Some(0),
                    }),
                    map: Some(map.clone()),
                    ..Default::default()
                },
                MediaSegment {
                    uri: "media.ts".into(),
                    duration: DecimalSeconds::new(10.0).unwrap(),
                    discontinuous: false,
                    parts: vec![],
                    // No offset: continues immediately after the previous
                    // sub-range of the same resource (RFC 8216bis §4.4.4.2).
                    byte_range: Some(SubRange {
                        length: 500_000,
                        offset: None,
                    }),
                    // Same map as the previous segment — to_m3u8 must dedup
                    // (emit the tag only once) and parse must carry it forward.
                    map: Some(map.clone()),
                    pre_tags: vec![
                        "#EXT-X-DATERANGE:ID=\"ad-1\",START-DATE=\"2024-01-01T00:00:00.000Z\",DURATION=15.0"
                            .into(),
                    ],
                    ..Default::default()
                },
            ],
            open_segment: None,
            endlist: true,
            low_latency: None,
            iframes_only: false,
            rendition_reports: vec![],
            skip: None,
            ..Default::default()
        };
        let text = pl.to_m3u8().unwrap();
        // The map is only emitted once (dedup), not once per segment.
        assert_eq!(
            text.matches("#EXT-X-MAP:").count(),
            1,
            "identical map on consecutive segments must render once:\n{text}"
        );
        let parsed =
            MediaPlaylist::parse(&text, &crate::test_limits()).expect("parse must succeed");
        assert_eq!(parsed, pl, "round trip must be lossless:\n{text}");
    }

    /// Round-trips the remaining new §4.4.2/§4.4.3.5/§4.4.4.7/§4.4.4.8 tags
    /// that live on [`MediaPlaylist`] (issue #872): INDEPENDENT-SEGMENTS,
    /// START, DEFINE (IMPORT form — only valid in a Media Playlist),
    /// PLAYLIST-TYPE, GAP, and BITRATE (carry-forward + dedup, like MAP).
    #[test]
    fn round_trip_media_playlist_with_new_872_tags() {
        let pl = MediaPlaylist {
            version: 6,
            target_duration: 10,
            msn: MediaSequence::new(0),
            discontinuity_sequence: 0,
            independent_segments: true,
            start: Some(StartPoint {
                time_offset: SignedDecimalSeconds::new(5.5).unwrap(),
                precise: false,
                extra_attrs: Vec::new(),
            }),
            defines: vec![Define::Import {
                name: "base".into(),
                extra_attrs: Vec::new(),
            }],
            playlist_type: Some(PlaylistType::Vod),
            segments: vec![
                MediaSegment {
                    uri: "seg0.ts".into(),
                    duration: DecimalSeconds::new(10.0).unwrap(),
                    bitrate: Some(2000),
                    ..Default::default()
                },
                MediaSegment {
                    uri: "seg1.ts".into(),
                    duration: DecimalSeconds::new(10.0).unwrap(),
                    gap: true,
                    bitrate: Some(2000),
                    ..Default::default()
                },
                MediaSegment {
                    uri: "seg2.ts".into(),
                    duration: DecimalSeconds::new(10.0).unwrap(),
                    bitrate: Some(1800),
                    ..Default::default()
                },
            ],
            endlist: true,
            ..Default::default()
        };
        let text = pl.to_m3u8().unwrap();
        assert!(text.contains("#EXT-X-INDEPENDENT-SEGMENTS\n"));
        assert!(text.contains("#EXT-X-DEFINE:IMPORT=\"base\"\n"));
        assert!(text.contains("#EXT-X-START:TIME-OFFSET=5.5\n"));
        assert!(
            !text.contains("PRECISE"),
            "PRECISE=NO must be omitted:\n{text}"
        );
        assert!(text.contains("#EXT-X-PLAYLIST-TYPE:VOD\n"));
        assert!(text.contains("#EXT-X-GAP\n"));
        // BITRATE carries forward + dedups: 2000 (seg0), unchanged for seg1
        // (no re-emit), then 1800 for seg2 — exactly 2 EXT-X-BITRATE lines.
        assert_eq!(
            text.matches("#EXT-X-BITRATE:").count(),
            2,
            "unchanged bitrate must not re-emit:\n{text}"
        );
        assert!(text.contains("#EXT-X-BITRATE:2000\n"));
        assert!(text.contains("#EXT-X-BITRATE:1800\n"));
        let parsed =
            MediaPlaylist::parse(&text, &crate::test_limits()).expect("parse must succeed");
        assert_eq!(parsed, pl, "round trip must be lossless:\n{text}");
    }

    /// `#EXT-X-PLAYLIST-TYPE` with an unrecognized value must error rather
    /// than silently default (issue #872): unlike some other attributes,
    /// there is no spec-sanctioned fallback for a garbage mutability token.
    #[test]
    fn parse_rejects_unrecognized_playlist_type() {
        let text = "#EXTM3U\n\
#EXT-X-VERSION:3\n\
#EXT-X-TARGETDURATION:6\n\
#EXT-X-PLAYLIST-TYPE:LIVE\n\
#EXTINF:6.000,\n\
s0.m4s\n";
        let err = MediaPlaylist::parse(text, &crate::test_limits())
            .expect_err("unrecognized PLAYLIST-TYPE must error");
        assert!(matches!(err, Error::HlsParse { .. }));
    }

    /// `#EXT-X-DEFINE` with zero or more than one of NAME/IMPORT/QUERYPARAM
    /// must error (RFC 8216bis §4.4.2.3, issue #872).
    #[test]
    fn parse_rejects_define_with_wrong_attribute_count() {
        let none = "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-DEFINE:VALUE=\"x\"\n\
#EXT-X-TARGETDURATION:6\n#EXTINF:6.000,\ns0.m4s\n";
        let err = MediaPlaylist::parse(none, &crate::test_limits())
            .expect_err("DEFINE with none of the three must error");
        assert!(matches!(err, Error::HlsParse { .. }));

        let both = "#EXTM3U\n#EXT-X-VERSION:3\n\
#EXT-X-DEFINE:NAME=\"a\",VALUE=\"1\",IMPORT=\"b\"\n\
#EXT-X-TARGETDURATION:6\n#EXTINF:6.000,\ns0.m4s\n";
        let err = MediaPlaylist::parse(both, &crate::test_limits())
            .expect_err("DEFINE with two of the three must error");
        assert!(matches!(err, Error::HlsParse { .. }));
    }

    /// `#EXT-X-SESSION-DATA` requires exactly one of VALUE/URI (issue #872).
    #[test]
    fn parse_rejects_session_data_with_wrong_content_count() {
        let neither = "#EXTM3U\n#EXT-X-SESSION-DATA:DATA-ID=\"x\"\n";
        let err = MasterPlaylist::parse(neither, &crate::test_limits())
            .expect_err("SESSION-DATA with neither VALUE nor URI must error");
        assert!(matches!(err, Error::HlsParse { .. }));

        let both = "#EXTM3U\n#EXT-X-SESSION-DATA:DATA-ID=\"x\",VALUE=\"v\",URI=\"u\"\n";
        let err = MasterPlaylist::parse(both, &crate::test_limits())
            .expect_err("SESSION-DATA with both VALUE and URI must error");
        assert!(matches!(err, Error::HlsParse { .. }));
    }

    /// `#EXT-X-SESSION-KEY`'s `IV` must be exactly 32 hex digits (issue #872).
    #[test]
    fn parse_rejects_malformed_session_key_iv() {
        let text = "#EXTM3U\n\
#EXT-X-SESSION-KEY:METHOD=AES-128,URI=\"k\",IV=0xnotahexvalue\n";
        let err = MasterPlaylist::parse(text, &crate::test_limits())
            .expect_err("malformed IV must error");
        assert!(matches!(err, Error::InvalidIv { value } if value == "0xnotahexvalue"));
    }

    #[test]
    fn round_trip_multivariant_playlist() {
        let pl = MasterPlaylist {
            version: 7,
            media: vec![],
            variants: vec![
                Variant {
                    bandwidth: 300_000,
                    average_bandwidth: None,
                    frame_rate: None,
                    codecs: Some("avc1.64001e,mp4a.40.2".into()),
                    resolution: Some((640, 360)),
                    uri: "v300/index.m3u8".into(),
                    ..Default::default()
                },
                Variant {
                    bandwidth: 800_000,
                    average_bandwidth: None,
                    frame_rate: None,
                    codecs: Some("avc1.640028,mp4a.40.2".into()),
                    resolution: Some((1280, 720)),
                    uri: "v800/index.m3u8".into(),
                    ..Default::default()
                },
            ],
            iframe_variants: vec![IFrameVariant {
                bandwidth: 50_000,
                average_bandwidth: None,
                codecs: Some("avc1.64001e".into()),
                resolution: Some((640, 360)),
                uri: "v300/iframe.m3u8".into(),
                extra_attrs: Vec::new(),
            }],
            ..Default::default()
        };
        let text = pl.to_m3u8().unwrap();
        let parsed =
            MasterPlaylist::parse(&text, &crate::test_limits()).expect("parse must succeed");
        assert_eq!(parsed, pl, "round trip must be lossless:\n{text}");
    }

    /// Round-trips all 6 new §4.4.2/§4.4.6 Multivariant Playlist tags
    /// together (issue #872): INDEPENDENT-SEGMENTS, START, DEFINE (NAME/
    /// VALUE + QUERYPARAM forms), SESSION-DATA (VALUE + URI/FORMAT forms),
    /// SESSION-KEY, CONTENT-STEERING.
    #[test]
    fn round_trip_multivariant_playlist_with_new_872_tags() {
        // version 11 is not arbitrary: the QUERYPARAM `EXT-X-DEFINE` below
        // triggers §8 row 11, so `computed_version()` derives 11 and
        // `to_m3u8` renders it. Setting the floor to anything lower would
        // still render 11 (issue #880's floor semantics: raised, never
        // lowered), which would then re-parse to 11 and break the identity
        // round trip below — so the floor must match the derived minimum.
        let pl = MasterPlaylist {
            version: 11,
            independent_segments: true,
            start: Some(StartPoint {
                time_offset: SignedDecimalSeconds::new(-10.5).unwrap(),
                precise: true,
                extra_attrs: Vec::new(),
            }),
            defines: vec![
                Define::Name {
                    name: "base".into(),
                    value: "https://cdn.example.com/video12".into(),
                    extra_attrs: Vec::new(),
                },
                Define::QueryParam {
                    name: "token".into(),
                    extra_attrs: Vec::new(),
                },
            ],
            session_data: vec![
                SessionData {
                    data_id: "com.example.lyrics".into(),
                    content: SessionDataContent::Uri {
                        uri: "lyrics.json".into(),
                        format: SessionDataFormat::Json,
                    },
                    language: None,
                    extra_attrs: Vec::new(),
                },
                SessionData {
                    data_id: "com.example.title".into(),
                    content: SessionDataContent::Value("This is an example".into()),
                    language: Some("en".into()),
                    extra_attrs: Vec::new(),
                },
            ],
            session_keys: vec![
                SessionKey {
                    method: EncryptionMethod::Aes128,
                    uri: Some("https://priv.example.com/key.php?r=52".into()),
                    iv: None,
                    keyformat: Some("identity".into()),
                    keyformatversions: Some("1".into()),
                    extra_attrs: Vec::new(),
                },
                SessionKey {
                    method: EncryptionMethod::SampleAesCtr,
                    uri: Some("skd://key2".into()),
                    iv: Some([
                        0x9c, 0x7d, 0xb8, 0x77, 0x85, 0x70, 0xd0, 0x5c, 0x3a, 0x5e, 0x3d, 0x2c,
                        0x8a, 0xe5, 0x5e, 0x46,
                    ]),
                    keyformat: None,
                    keyformatversions: None,
                    extra_attrs: Vec::new(),
                },
            ],
            content_steering: Some(ContentSteering {
                server_uri: "/steering?video=00012".into(),
                pathway_id: Some("CDN-A".into()),
                extra_attrs: Vec::new(),
            }),
            media: vec![],
            variants: vec![Variant {
                bandwidth: 1_280_000,
                average_bandwidth: None,
                frame_rate: None,
                codecs: Some("avc1.64001e,mp4a.40.2".into()),
                resolution: Some((640, 360)),
                uri: "low/index.m3u8".into(),
                audio: None,
                video: None,
                subtitles: None,
                closed_captions: None,
                extra_attrs: Vec::new(),
            }],
            iframe_variants: vec![],
            extra_tags: vec![],
        };
        assert_eq!(
            pl.computed_version(),
            Some(11),
            "EXT-X-DEFINE with QUERYPARAM must derive §8 row 11 from the \
             typed `defines` field (issue #872 + #880 integration)"
        );
        let text = pl.to_m3u8().unwrap();
        assert!(text.contains("#EXT-X-INDEPENDENT-SEGMENTS\n"));
        assert!(text.contains("#EXT-X-START:TIME-OFFSET=-10.5,PRECISE=YES\n"));
        assert!(
            text.contains(
                "#EXT-X-DEFINE:NAME=\"base\",VALUE=\"https://cdn.example.com/video12\"\n"
            )
        );
        assert!(text.contains("#EXT-X-DEFINE:QUERYPARAM=\"token\"\n"));
        assert!(
            text.contains(
                "#EXT-X-SESSION-DATA:DATA-ID=\"com.example.lyrics\",URI=\"lyrics.json\"\n"
            )
        );
        assert!(text.contains(
            "#EXT-X-SESSION-KEY:METHOD=SAMPLE-AES-CTR,URI=\"skd://key2\",IV=0x9c7db8778570d05c3a5e3d2c8ae55e46\n"
        ));
        assert!(text.contains(
            "#EXT-X-CONTENT-STEERING:SERVER-URI=\"/steering?video=00012\",PATHWAY-ID=\"CDN-A\"\n"
        ));
        let parsed =
            MasterPlaylist::parse(&text, &crate::test_limits()).expect("parse must succeed");
        assert_eq!(parsed, pl, "round trip must be lossless:\n{text}");
    }

    /// Real-world sample: RFC 8216bis §9.11 "Low-Latency Playlist" appendix
    /// example, verbatim for the segment/part/discontinuity/preload-hint/
    /// rendition-report lines (only the elided `...` header lines were filled
    /// in with plausible values, since the spec elides them for brevity).
    #[test]
    fn real_world_sample_ll_playlist_from_rfc8216bis_appendix() {
        let text = "\
#EXTM3U
#EXT-X-VERSION:9
#EXT-X-TARGETDURATION:4
#EXT-X-MEDIA-SEQUENCE:266
#EXT-X-PART-INF:PART-TARGET=2.00002
#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,PART-HOLD-BACK=6.00006
#EXTINF:4.00008,
fileSequence268.mp4
#EXTINF:4.00008,
fileSequence269.mp4
#EXTINF:4.00008,
fileSequence270.mp4
#EXT-X-PART:DURATION=2.00004,INDEPENDENT=YES,URI=\"filePart271.0.mp4\"
#EXT-X-PART:DURATION=2.00004,URI=\"filePart271.1.mp4\"
#EXTINF:4.00008,
fileSequence271.mp4
#EXT-X-PART:DURATION=2.00004,INDEPENDENT=YES,URI=\"filePart272.0.mp4\"
#EXT-X-PART:DURATION=0.50001,URI=\"filePart272.1.mp4\"
#EXTINF:2.50005,
fileSequence272.mp4
#EXT-X-DISCONTINUITY
#EXT-X-PART:DURATION=2.00004,INDEPENDENT=YES,URI=\"midRoll273.0.mp4\"
#EXT-X-PART:DURATION=2.00004,URI=\"midRoll273.1.mp4\"
#EXTINF:4.00008,
midRoll273.mp4
#EXT-X-PART:DURATION=2.00004,INDEPENDENT=YES,URI=\"midRoll274.0.mp4\"
#EXT-X-PRELOAD-HINT:TYPE=PART,URI=\"midRoll274.1.mp4\"
#EXT-X-RENDITION-REPORT:URI=\"/1M/LL-HLS.m3u8\",LAST-MSN=274,LAST-PART=1
";
        let pl = MediaPlaylist::parse(text, &crate::test_limits())
            .expect("real-world LL sample must parse");
        assert_eq!(pl.version, 9);
        assert_eq!(pl.target_duration, 4);
        assert_eq!(pl.msn, MediaSequence::new(266));
        // 5 closed segments: 268, 269, 270, 271, 272 + the discontinuous
        // midRoll273 = 6; midRoll274 has parts but never closes with an
        // EXTINF/URI, so it becomes the open (in-progress) segment.
        assert_eq!(pl.segments.len(), 6, "{:?}", pl.segments);
        assert_eq!(pl.segments[4].uri, "fileSequence272.mp4");
        assert_eq!(pl.segments[4].parts.len(), 2);
        assert!(pl.segments[4].parts[0].independent);
        assert!(!pl.segments[4].parts[1].independent);
        assert_eq!(pl.segments[5].uri, "midRoll273.mp4");
        assert!(
            pl.segments[5].discontinuous,
            "midRoll273 follows #EXT-X-DISCONTINUITY"
        );
        let open = pl.open_segment.as_ref().expect("midRoll274 is open");
        assert_eq!(open.parts.len(), 1);
        assert_eq!(open.parts[0].uri, "midRoll274.0.mp4");
        let ll = pl.low_latency.as_ref().expect("LL config must be present");
        assert_eq!(ll.preload_hint_part.as_deref(), Some("midRoll274.1.mp4"));
        assert!(
            ll.can_block_reload,
            "CAN-BLOCK-RELOAD=YES in the fixture must parse to true"
        );
        assert_eq!(pl.rendition_reports.len(), 1);
        assert_eq!(pl.rendition_reports[0].uri, "/1M/LL-HLS.m3u8");
        assert_eq!(pl.rendition_reports[0].last_msn, MediaSequence::new(274));
        assert_eq!(pl.rendition_reports[0].last_part, Some(PartIndex::new(1)));
    }

    /// Real-world-shaped sample: a Playlist Delta Update (`#EXT-X-SKIP`),
    /// hand-written per RFC 8216bis §4.4.5.2's confirmed attribute grammar
    /// (no full numeric example is given in the spec appendix for this tag).
    #[test]
    fn real_world_sample_delta_update_with_skip() {
        let text = "#EXTM3U\n\
#EXT-X-VERSION:9\n\
#EXT-X-TARGETDURATION:4\n\
#EXT-X-MEDIA-SEQUENCE:1000\n\
#EXT-X-PART-INF:PART-TARGET=0.5\n\
#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,CAN-SKIP-UNTIL=24.0,PART-HOLD-BACK=1.5\n\
#EXT-X-SKIP:SKIPPED-SEGMENTS=996,RECENTLY-REMOVED-DATERANGES=\"ad-1\tad-2\"\n\
#EXTINF:4.00000,\n\
fileSequence1996.mp4\n\
#EXTINF:4.00000,\n\
fileSequence1997.mp4\n";
        let pl = MediaPlaylist::parse(text, &crate::test_limits())
            .expect("delta update sample must parse");
        assert_eq!(pl.msn, MediaSequence::new(1000));
        assert_eq!(pl.segments.len(), 2);
        assert_eq!(pl.segments[0].uri, "fileSequence1996.mp4");
        let skip = pl.skip.as_ref().expect("EXT-X-SKIP must be captured");
        assert_eq!(skip.skipped_segments, 996);
        assert_eq!(skip.recently_removed_daterange_ids, vec!["ad-1", "ad-2"]);
        let ll = pl.low_latency.as_ref().expect("LL config must be present");
        assert_eq!(ll.can_skip_until, Some(DecimalSeconds::new(24.0).unwrap()));
        assert!(!pl.endlist);
    }

    /// Audit T12: a RECENTLY-REMOVED-DATERANGES id with `"`, CR, LF or the
    /// tab separator must be rejected, not injected into the tag line.
    #[test]
    fn skip_recently_removed_ids_reject_injection() {
        let text = "#EXTM3U\n#EXT-X-VERSION:10\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:0\n\
#EXT-X-SKIP:SKIPPED-SEGMENTS=3,RECENTLY-REMOVED-DATERANGES=\"ad-1\\tad-2\"\n\
#EXTINF:4,\na.mp4\n"
            .replace("\\t", "\t");
        let good = MediaPlaylist::parse(&text, &crate::test_limits()).unwrap();
        // multi-id list round-trips byte-exact
        assert_eq!(good.to_m3u8().unwrap(), text);
        for bad in ["a\"b", "a\rb", "a\nb", "a\tb"] {
            let mut pl = good.clone();
            pl.skip.as_mut().unwrap().recently_removed_daterange_ids = vec![bad.to_string()];
            assert!(
                matches!(pl.to_m3u8(), Err(Error::InvalidQuotedString { .. })),
                "{bad:?}"
            );
        }
    }

    /// Issue #717 slice 1 fix: an origin that advertises LL-HLS tags but
    /// explicitly declines blocking reload (`CAN-BLOCK-RELOAD=NO`) must
    /// parse to `can_block_reload == false` — a client inferring support
    /// from `low_latency.is_some()` alone would get this wrong.
    #[test]
    fn real_world_sample_can_block_reload_no_is_parsed_not_inferred() {
        let text = "#EXTM3U\n\
#EXT-X-VERSION:9\n\
#EXT-X-TARGETDURATION:4\n\
#EXT-X-MEDIA-SEQUENCE:0\n\
#EXT-X-PART-INF:PART-TARGET=0.5\n\
#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=NO,PART-HOLD-BACK=1.5\n\
#EXTINF:4.00000,\n\
seg0.mp4\n";
        let pl = MediaPlaylist::parse(text, &crate::test_limits()).expect("must parse");
        let ll = pl
            .low_latency
            .as_ref()
            .expect("LL config must be present (PART-INF seen)");
        assert!(
            !ll.can_block_reload,
            "CAN-BLOCK-RELOAD=NO must not be inferred as true just because low_latency is Some"
        );
    }

    /// RFC 8216bis §4.4.3.8: an absent `CAN-BLOCK-RELOAD` attribute (or an
    /// entirely absent `#EXT-X-SERVER-CONTROL` tag) means the server does
    /// NOT support blocking reload — default `false`, distinct from
    /// [`LowLatencyConfig::default()`]'s convenience value of `true`.
    #[test]
    fn parse_defaults_can_block_reload_false_when_attribute_absent() {
        let text = "#EXTM3U\n\
#EXT-X-VERSION:9\n\
#EXT-X-TARGETDURATION:4\n\
#EXT-X-MEDIA-SEQUENCE:0\n\
#EXT-X-PART-INF:PART-TARGET=0.5\n\
#EXTINF:4.00000,\n\
seg0.mp4\n";
        let pl = MediaPlaylist::parse(text, &crate::test_limits()).expect("must parse");
        let ll = pl
            .low_latency
            .as_ref()
            .expect("LL config must be present (PART-INF seen)");
        assert!(
            !ll.can_block_reload,
            "absent CAN-BLOCK-RELOAD/SERVER-CONTROL must default to false, not true"
        );
    }

    /// Round trip a `CAN-BLOCK-RELOAD=NO` config through `to_m3u8`/`parse`
    /// to prove the renderer emits the actual value (not a hardcoded YES).
    #[test]
    fn round_trip_can_block_reload_no() {
        let pl = MediaPlaylist {
            version: 9,
            target_duration: 4,
            msn: MediaSequence::new(0),
            discontinuity_sequence: 0,
            segments: vec![MediaSegment {
                uri: "seg0.mp4".into(),
                duration: DecimalSeconds::new(4.0).unwrap(),
                ..Default::default()
            }],
            low_latency: Some(LowLatencyConfig {
                part_target: Some(DecimalSeconds::new(0.5).unwrap()),
                part_hold_back: Some(DecimalSeconds::new(1.5).unwrap()),
                can_block_reload: false,
                ..Default::default()
            }),
            ..Default::default()
        };
        let text = pl.to_m3u8().unwrap();
        assert!(
            text.contains("CAN-BLOCK-RELOAD=NO"),
            "renderer must emit the actual value:\n{text}"
        );
        let parsed =
            MediaPlaylist::parse(&text, &crate::test_limits()).expect("parse must succeed");
        assert_eq!(parsed, pl, "round trip must be lossless:\n{text}");
    }

    #[test]
    fn parse_ignores_unrecognized_tag_by_preserving_it_into_extra_tags() {
        let text = "#EXTM3U\n\
#EXT-X-VERSION:3\n\
#EXT-X-TARGETDURATION:6\n\
#EXT-X-MEDIA-SEQUENCE:0\n\
#EXT-X-PROGRAM-DATE-TIME:2024-01-01T00:00:00.000Z\n\
#EXTINF:6.000,\n\
s0.m4s\n\
#EXT-X-ENDLIST\n";
        let pl = MediaPlaylist::parse(text, &crate::test_limits())
            .expect("unrecognized tag must not error");
        // Audit BH-W5: `#EXT-X-PROGRAM-DATE-TIME` is segment-defining, so it
        // is preserved verbatim on the *following* segment's `pre_tags`
        // rather than the playlist-level block.
        assert!(
            pl.segments
                .first()
                .is_some_and(|s| s.program_date_time.is_some()),
            "EXT-X-PROGRAM-DATE-TIME must be preserved as a typed field, not dropped: {:?}",
            pl.segments.first().map(|s| s.program_date_time)
        );
    }

    #[test]
    fn parse_rejects_missing_targetduration() {
        let text = "#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:6.000,\ns0.m4s\n";
        let err = MediaPlaylist::parse(text, &crate::test_limits())
            .expect_err("missing TARGETDURATION must error");
        assert!(matches!(err, Error::HlsParse { .. }));
    }

    #[test]
    fn parse_rejects_malformed_part_missing_duration() {
        let text = "#EXTM3U\n\
#EXT-X-VERSION:9\n\
#EXT-X-TARGETDURATION:4\n\
#EXT-X-PART-INF:PART-TARGET=0.5\n\
#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,PART-HOLD-BACK=1.5\n\
#EXT-X-PART:URI=\"part.m4s\"\n\
#EXTINF:4.000,\n\
seg.m4s\n";
        let err = MediaPlaylist::parse(text, &crate::test_limits())
            .expect_err("EXT-X-PART without DURATION must error");
        let Error::HlsParse { reason, .. } = err else {
            panic!("expected Error::HlsParse, got {err:?}")
        };
        assert!(reason.contains("DURATION"), "{reason}");
    }

    #[test]
    fn parse_rejects_variant_uri_with_no_preceding_stream_inf() {
        let text = "#EXTM3U\n#EXT-X-VERSION:6\nv300/index.m3u8\n";
        let err = MasterPlaylist::parse(text, &crate::test_limits())
            .expect_err("orphan variant URI must error");
        assert!(matches!(err, Error::HlsParse { .. }));
    }

    #[test]
    fn parse_master_playlist_models_ext_x_media() {
        let text = "#EXTM3U\n\
#EXT-X-VERSION:7\n\
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aac\",NAME=\"English\",DEFAULT=YES,AUTOSELECT=YES,URI=\"eng.m3u8\"\n\
#EXT-X-STREAM-INF:BANDWIDTH=300000,CODECS=\"avc1.64001e,mp4a.40.2\",AUDIO=\"aac\"\n\
v300/index.m3u8\n";
        let pl =
            MasterPlaylist::parse(text, &crate::test_limits()).expect("EXT-X-MEDIA must parse");
        assert_eq!(pl.variants.len(), 1);
        assert_eq!(pl.media.len(), 1);
        assert_eq!(pl.media[0].name, "English");
    }

    // -----------------------------------------------------------------------
    // Protocol version derivation (RFC 8216bis §8, issue #871) — table-driven
    // per private/specs-verified/hls/ietf/rfc8216bis-version-compatibility.md, plus the five named regression
    // cases from that issue.
    // -----------------------------------------------------------------------

    /// A minimal, otherwise-untriggering Media Playlist: integer-second
    /// duration, no map/byte-range/iframes-only/skip/extra_tags. Every
    /// table-driven test starts here and flips exactly one trigger.
    fn base_media_playlist() -> MediaPlaylist {
        MediaPlaylist {
            version: 0,
            target_duration: 6,
            msn: MediaSequence::new(0),
            segments: vec![seg("s0.m4s", 6.0)],
            endlist: true,
            ..Default::default()
        }
    }

    /// Extract the `#EXT-X-VERSION:<n>` value from rendered text, or `None`
    /// if no such line is present.
    fn rendered_version(m3u8: &str) -> Option<u8> {
        m3u8.lines()
            .find_map(|l| l.strip_prefix("#EXT-X-VERSION:"))
            .map(|v| v.parse::<u8>().expect("version must be a valid u8"))
    }

    #[test]
    fn version_row1_no_trigger_omits_the_tag() {
        let out = base_media_playlist().to_m3u8().unwrap();
        assert_eq!(rendered_version(&out), None, "no trigger:\n{out}");
    }

    #[test]
    fn version_row2_key_iv_triggers_v2() {
        let mut pl = base_media_playlist();
        pl.extra_tags = vec![
            "#EXT-X-KEY:METHOD=AES-128,URI=\"https://k\",IV=0x00000000000000000000000000000001"
                .into(),
        ];
        let out = pl.to_m3u8().unwrap();
        assert_eq!(rendered_version(&out), Some(2), "{out}");
    }

    #[test]
    fn version_row3_float_extinf_triggers_v3() {
        let mut pl = base_media_playlist();
        pl.segments = vec![seg("s0.m4s", 6.5)];
        let out = pl.to_m3u8().unwrap();
        assert_eq!(rendered_version(&out), Some(3), "{out}");
    }

    #[test]
    fn version_row4_byterange_triggers_v4() {
        let mut pl = base_media_playlist();
        pl.segments[0].byte_range = Some(SubRange {
            length: 1000,
            offset: Some(0),
        });
        let out = pl.to_m3u8().unwrap();
        assert_eq!(rendered_version(&out), Some(4), "{out}");
    }

    #[test]
    fn version_row4_iframes_only_triggers_v4() {
        let mut pl = base_media_playlist();
        pl.iframes_only = true;
        let out = pl.to_m3u8().unwrap();
        assert_eq!(rendered_version(&out), Some(4), "{out}");
    }

    #[test]
    fn version_row5_sample_aes_triggers_v5() {
        let mut pl = base_media_playlist();
        pl.extra_tags = vec!["#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"https://k\",KEYID=0x01".into()];
        let out = pl.to_m3u8().unwrap();
        assert_eq!(rendered_version(&out), Some(5), "{out}");
    }

    #[test]
    fn version_row5_keyformat_triggers_v5() {
        let mut pl = base_media_playlist();
        pl.extra_tags = vec![
            "#EXT-X-KEY:METHOD=AES-128,URI=\"https://k\",KEYFORMAT=\"com.example\",\
             KEYFORMATVERSIONS=\"1\""
                .into(),
        ];
        let out = pl.to_m3u8().unwrap();
        assert_eq!(rendered_version(&out), Some(5), "{out}");
    }

    #[test]
    fn version_row5_map_with_iframes_only_triggers_v5_not_v6() {
        let mut pl = base_media_playlist();
        pl.iframes_only = true;
        pl.segments[0].map = Some(MapTag {
            uri: "init.mp4".into(),
            byte_range: None,
            extra_attrs: Vec::new(),
        });
        let out = pl.to_m3u8().unwrap();
        assert_eq!(rendered_version(&out), Some(5), "{out}");
    }

    #[test]
    fn version_row6_map_without_iframes_only_triggers_v6() {
        let mut pl = base_media_playlist();
        pl.segments[0].map = Some(MapTag {
            uri: "init.mp4".into(),
            byte_range: None,
            extra_attrs: Vec::new(),
        });
        let out = pl.to_m3u8().unwrap();
        assert_eq!(rendered_version(&out), Some(6), "{out}");
    }

    #[test]
    fn version_row7_media_service_instream_id_triggers_v7_multivariant_only() {
        let mut pl = MasterPlaylist {
            version: 0,
            media: vec![],
            variants: vec![Variant {
                bandwidth: 300_000,
                average_bandwidth: None,
                frame_rate: None,
                codecs: Some("avc1.64001e".into()),
                resolution: None,
                uri: "v300/index.m3u8".into(),
                audio: None,
                video: None,
                subtitles: None,
                closed_captions: None,
                extra_attrs: Vec::new(),
            }],
            iframe_variants: vec![],
            extra_tags: vec![],
            ..Default::default()
        };
        pl.extra_tags = vec![
            "#EXT-X-MEDIA:TYPE=CLOSED-CAPTIONS,GROUP-ID=\"cc\",NAME=\"CC1\",\
             INSTREAM-ID=\"SERVICE1\""
                .into(),
        ];
        let out = pl.to_m3u8().unwrap();
        assert_eq!(rendered_version(&out), Some(7), "{out}");
    }

    #[test]
    fn version_row8_variable_substitution_triggers_v8() {
        let mut pl = base_media_playlist();
        pl.segments = vec![seg("seg-{$id}.m4s", 6.0)];
        let out = pl.to_m3u8().unwrap();
        assert_eq!(rendered_version(&out), Some(8), "{out}");
    }

    #[test]
    fn version_row8_variable_substitution_triggers_v8_multivariant() {
        let pl = MasterPlaylist {
            version: 0,
            media: vec![],
            variants: vec![Variant {
                bandwidth: 300_000,
                average_bandwidth: None,
                frame_rate: None,
                codecs: Some("avc1.64001e".into()),
                resolution: None,
                uri: "{$base}/index.m3u8".into(),
                audio: None,
                video: None,
                subtitles: None,
                closed_captions: None,
                extra_attrs: Vec::new(),
            }],
            iframe_variants: vec![],
            extra_tags: vec![],
            ..Default::default()
        };
        let out = pl.to_m3u8().unwrap();
        assert_eq!(rendered_version(&out), Some(8), "{out}");
    }

    #[test]
    fn version_row9_skip_triggers_v9() {
        let mut pl = base_media_playlist();
        pl.skip = Some(SkipInfo {
            skipped_segments: 5,
            recently_removed_daterange_ids: vec![],
            ..Default::default()
        });
        let out = pl.to_m3u8().unwrap();
        assert_eq!(rendered_version(&out), Some(9), "{out}");
    }

    #[test]
    fn version_row10_skip_replacing_daterange_triggers_v10() {
        let mut pl = base_media_playlist();
        pl.skip = Some(SkipInfo {
            skipped_segments: 5,
            recently_removed_daterange_ids: vec!["ad-1".into()],
            ..Default::default()
        });
        let out = pl.to_m3u8().unwrap();
        assert_eq!(rendered_version(&out), Some(10), "{out}");
    }

    #[test]
    fn version_row11_define_queryparam_triggers_v11() {
        let mut pl = base_media_playlist();
        pl.extra_tags = vec!["#EXT-X-DEFINE:QUERYPARAM=\"auth\"".into()];
        let out = pl.to_m3u8().unwrap();
        assert_eq!(rendered_version(&out), Some(11), "{out}");
    }

    #[test]
    fn version_row11_define_queryparam_triggers_v11_multivariant() {
        let pl = MasterPlaylist {
            version: 0,
            media: vec![],
            variants: vec![Variant {
                bandwidth: 300_000,
                average_bandwidth: None,
                frame_rate: None,
                codecs: Some("avc1.64001e".into()),
                resolution: None,
                uri: "v300/index.m3u8".into(),
                ..Default::default()
            }],
            iframe_variants: vec![],
            extra_tags: vec!["#EXT-X-DEFINE:QUERYPARAM=\"auth\"".into()],
            ..Default::default()
        };
        let out = pl.to_m3u8().unwrap();
        assert_eq!(rendered_version(&out), Some(11), "{out}");
    }

    #[test]
    fn version_row12_req_attribute_triggers_v12() {
        let mut pl = base_media_playlist();
        pl.extra_tags = vec!["#EXT-X-FUTURE-FEATURE:REQ-CODEC=\"av01\"".into()];
        let out = pl.to_m3u8().unwrap();
        assert_eq!(rendered_version(&out), Some(12), "{out}");
    }

    /// Audit BH-W8 (issue #1111): the §8 row-12 `REQ-` scan must see the
    /// per-tag `SC`/`PI`/`PH` attribute lists, not a separate playlist-wide
    /// union that the renderer never read. A config built directly with a
    /// `REQ-` attribute in `sc_extra_attrs` used to render that attribute
    /// while leaving `EXT-X-VERSION` at 11 — an under-declaration the §8
    /// rule forbids (and the before/after difference is exactly this test:
    /// with the duplicate field present the scan missed it).
    #[test]
    fn version_row12_req_attribute_in_per_tag_lists_triggers_v12() {
        let mut pl = base_media_playlist();
        pl.low_latency = Some(LowLatencyConfig {
            sc_extra_attrs: vec![(
                "REQ-LATENCY".to_string(),
                AttrValue::bare("ultra-low").unwrap(),
            )],
            ..Default::default()
        });
        let out = pl.to_m3u8().unwrap();
        assert!(out.contains("REQ-LATENCY=ultra-low"), "{out}");
        assert_eq!(rendered_version(&out), Some(12), "{out}");

        // Same for PART-INF and PRELOAD-HINT.
        for (list, name) in [("pi", "REQ-VIDEO"), ("ph", "REQ-INFO")] {
            let mut pl = base_media_playlist();
            let attr = vec![(name.to_string(), AttrValue::bare("1").unwrap())];
            let mut ll = LowLatencyConfig::default();
            match list {
                "pi" => ll.pi_extra_attrs = attr,
                _ => ll.ph_extra_attrs = attr,
            }
            pl.low_latency = Some(ll);
            let out = pl.to_m3u8().unwrap();
            assert_eq!(rendered_version(&out), Some(12), "{list}: {out}");
        }
    }

    #[test]
    fn version_row12_req_attribute_triggers_v12_multivariant() {
        let pl = MasterPlaylist {
            version: 0,
            media: vec![],
            variants: vec![Variant {
                bandwidth: 300_000,
                average_bandwidth: None,
                frame_rate: None,
                codecs: Some("avc1.64001e".into()),
                resolution: None,
                uri: "v300/index.m3u8".into(),
                ..Default::default()
            }],
            iframe_variants: vec![],
            extra_tags: vec!["#EXT-X-FUTURE-FEATURE:REQ-CODEC=\"av01\"".into()],
            ..Default::default()
        };
        let out = pl.to_m3u8().unwrap();
        assert_eq!(rendered_version(&out), Some(12), "{out}");
    }

    #[test]
    fn version_row13_media_instream_id_non_cc_triggers_v13_multivariant_only() {
        let pl = MasterPlaylist {
            version: 0,
            media: vec![],
            variants: vec![Variant {
                bandwidth: 300_000,
                average_bandwidth: None,
                frame_rate: None,
                codecs: Some("avc1.64001e".into()),
                resolution: None,
                uri: "v300/index.m3u8".into(),
                ..Default::default()
            }],
            iframe_variants: vec![],
            extra_tags: vec![
                "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud\",NAME=\"Eng\",INSTREAM-ID=\"CC1\"".into(),
            ],
            ..Default::default()
        };
        let out = pl.to_m3u8().unwrap();
        assert_eq!(rendered_version(&out), Some(13), "{out}");
    }

    #[test]
    fn version_multivariant_no_trigger_omits_the_tag() {
        let pl = MasterPlaylist {
            version: 0,
            media: vec![],
            variants: vec![Variant {
                bandwidth: 300_000,
                average_bandwidth: None,
                frame_rate: None,
                codecs: Some("avc1.64001e".into()),
                resolution: None,
                uri: "v300/index.m3u8".into(),
                ..Default::default()
            }],
            iframe_variants: vec![],
            extra_tags: vec![],
            ..Default::default()
        };
        let out = pl.to_m3u8().unwrap();
        assert_eq!(rendered_version(&out), None, "{out}");
    }

    // --- The five named regression cases from issue #871 ---

    /// Case 1: the specific regression this issue exists for. Shaped like
    /// `hls-runtime`'s actual LL-HLS media playlist (fMP4 segments, an
    /// `EXT-X-MAP` conveyed via `extra_tags` exactly as that origin emits
    /// it, `low_latency` config, no `EXT-X-I-FRAMES-ONLY`, no `EXT-X-SKIP`)
    /// — must render **6**, never the old hardcoded **9**.
    #[test]
    fn named_case_1_fmp4_low_latency_renders_6_not_9() {
        let pl = MediaPlaylist {
            version: 0, // hls-runtime no longer supplies an explicit floor.
            target_duration: 4,
            msn: MediaSequence::new(100),
            segments: vec![MediaSegment {
                uri: "seg-1-100.m4s".into(),
                duration: DecimalSeconds::new(4.0).unwrap(),
                ..Default::default()
            }],
            open_segment: Some(OpenSegment::new(vec![PartSpec {
                uri: "part-1-101.0.m4s".into(),
                duration: DecimalSeconds::new(0.5).unwrap(),
                independent: true,
                ..Default::default()
            }])),
            extra_tags: vec!["#EXT-X-MAP:URI=\"init-1.mp4\"".into()],
            low_latency: Some(LowLatencyConfig {
                part_target: Some(DecimalSeconds::new(0.5).unwrap()),
                part_hold_back: Some(DecimalSeconds::new(1.5).unwrap()),
                ..Default::default()
            }),
            iframes_only: false,
            ..Default::default()
        };
        let out = pl.to_m3u8().unwrap();
        assert_eq!(
            rendered_version(&out),
            Some(6),
            "fMP4 + low-latency must render 6, not the old hardcoded 9:\n{out}"
        );
        assert!(!out.contains("#EXT-X-VERSION:9"), "{out}");
    }

    /// Case 2: a classic MPEG-TS playlist (no fMP4/LL features at all) whose
    /// segment durations are genuine floating-point values renders **3**.
    #[test]
    fn named_case_2_classic_mpegts_float_extinf_renders_3() {
        let pl = MediaPlaylist {
            version: 0,
            target_duration: 10,
            msn: MediaSequence::new(0),
            segments: vec![
                seg("seg0.ts", 9.009),
                seg("seg1.ts", 9.009),
                seg("seg2.ts", 3.003),
            ],
            endlist: true,
            ..Default::default()
        };
        let out = pl.to_m3u8().unwrap();
        assert_eq!(rendered_version(&out), Some(3), "{out}");
    }

    /// Case 3: adding `EXT-X-SKIP` to an otherwise-untriggering playlist
    /// raises the rendered version to **9** automatically.
    #[test]
    fn named_case_3_adding_skip_raises_version_to_9() {
        let mut pl = base_media_playlist();
        assert_eq!(
            rendered_version(&pl.to_m3u8().unwrap()),
            None,
            "sanity: no trigger before adding EXT-X-SKIP"
        );
        pl.skip = Some(SkipInfo {
            skipped_segments: 3,
            recently_removed_daterange_ids: vec![],
            ..Default::default()
        });
        let out = pl.to_m3u8().unwrap();
        assert_eq!(rendered_version(&out), Some(9), "{out}");
    }

    /// Case 4: a playlist triggering nothing renders NO `EXT-X-VERSION` tag
    /// at all (RFC 8216bis §8's opening rule).
    #[test]
    fn named_case_4_no_trigger_renders_no_version_tag() {
        let out = base_media_playlist().to_m3u8().unwrap();
        assert!(!out.contains("#EXT-X-VERSION"), "{out}");
    }

    /// Case 5: `SAMPLE-AES` (the CBCS CENC key tag this crate's own
    /// `cenc_ext_x_key` produces) renders **5**.
    #[test]
    fn named_case_5_sample_aes_renders_5() {
        let tag = cenc_ext_x_key(CencScheme::Cbcs, &[0xab; 16], "https://k.example/key")
            .expect("valid key_uri")
            .expect("cbcs must emit an EXT-X-KEY tag");
        let mut pl = base_media_playlist();
        pl.extra_tags = vec![tag];
        let out = pl.to_m3u8().unwrap();
        assert_eq!(rendered_version(&out), Some(5), "{out}");
    }

    // --- F1 + F4: HOLD-BACK and CAN-SKIP-DATERANGES attribute coverage ---

    /// RFC 8216bis §4.4.3.8: `CAN-SKIP-DATERANGES=YES` with `CAN-SKIP-UNTIL`
    /// must survive parse -> serialize -> re-parse losslessly.
    #[test]
    fn parse_and_round_trip_can_skip_dateranges_yes() {
        let text = "#EXTM3U\n\
#EXT-X-VERSION:9\n\
#EXT-X-TARGETDURATION:4\n\
#EXT-X-PART-INF:PART-TARGET=0.5\n\
#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,PART-HOLD-BACK=1.5,CAN-SKIP-UNTIL=24.0,CAN-SKIP-DATERANGES=YES\n\
#EXTINF:4.000,\n\
seg0.m4s\n";
        let pl = MediaPlaylist::parse(text, &crate::test_limits()).expect("parse must succeed");
        let ll = pl.low_latency.as_ref().expect("must have low_latency");
        assert!(
            ll.can_skip_dateranges,
            "CAN-SKIP-DATERANGES=YES must parse to true"
        );
        let round = pl.to_m3u8().unwrap();
        assert!(
            round.contains("CAN-SKIP-DATERANGES=YES"),
            "render must emit CAN-SKIP-DATERANGES=YES:\n{round}"
        );
        let reparse =
            MediaPlaylist::parse(&round, &crate::test_limits()).expect("reparse must succeed");
        let re_ll = reparse
            .low_latency
            .as_ref()
            .expect("must have low_latency on reparse");
        assert!(
            re_ll.can_skip_dateranges,
            "CAN-SKIP-DATERANGES=YES must survive round trip"
        );
    }

    /// RFC 8216bis §4.4.3.8: `CAN-SKIP-DATERANGES` suppressed when
    /// `CAN-SKIP-UNTIL` is absent (REQUIRES relationship).
    #[test]
    fn can_skip_dateranges_not_rendered_without_can_skip_until() {
        let pl = MediaPlaylist {
            version: 9,
            target_duration: 4,
            msn: MediaSequence::new(0),
            segments: vec![],
            low_latency: Some(LowLatencyConfig {
                part_target: Some(DecimalSeconds::new(0.5).unwrap()),
                part_hold_back: Some(DecimalSeconds::new(1.5).unwrap()),
                can_skip_until: None,
                can_skip_dateranges: true,
                can_block_reload: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        let out = pl.to_m3u8().unwrap();
        assert!(
            !out.contains("CAN-SKIP-DATERANGES"),
            "CAN-SKIP-DATERANGES must NOT render without CAN-SKIP-UNTIL:\n{out}"
        );
    }

    /// RFC 8216bis §4.4.3.8: `HOLD-BACK` attribute survives parse ->
    /// serialize -> re-parse losslessly.
    #[test]
    fn parse_and_round_trip_hold_back() {
        let text = "#EXTM3U\n\
#EXT-X-VERSION:9\n\
#EXT-X-TARGETDURATION:4\n\
#EXT-X-PART-INF:PART-TARGET=0.5\n\
#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,PART-HOLD-BACK=1.5,HOLD-BACK=12.0\n\
#EXTINF:4.000,\n\
seg0.m4s\n";
        let pl = MediaPlaylist::parse(text, &crate::test_limits()).expect("parse must succeed");
        let ll = pl.low_latency.as_ref().expect("must have low_latency");
        assert_eq!(
            ll.hold_back,
            Some(DecimalSeconds::new(12.0).unwrap()),
            "HOLD-BACK=12.0 must parse"
        );
        let round = pl.to_m3u8().unwrap();
        // format_secs renders 12.0 as "12" (no trailing zero).
        assert!(
            round.contains("HOLD-BACK=12"),
            "render must emit HOLD-BACK=12:\n{round}"
        );
        let reparse =
            MediaPlaylist::parse(&round, &crate::test_limits()).expect("reparse must succeed");
        let re_ll = reparse
            .low_latency
            .as_ref()
            .expect("must have low_latency on reparse");
        assert_eq!(
            re_ll.hold_back,
            Some(DecimalSeconds::new(12.0).unwrap()),
            "HOLD-BACK must survive round trip"
        );
    }

    /// `HOLD-BACK` omitted when `None` (spec default: 3× Target Duration).
    #[test]
    fn hold_back_omitted_when_none() {
        let pl = MediaPlaylist {
            version: 9,
            target_duration: 4,
            msn: MediaSequence::new(0),
            segments: vec![MediaSegment {
                uri: "seg0.m4s".into(),
                duration: DecimalSeconds::new(4.0).unwrap(),
                ..Default::default()
            }],
            low_latency: Some(LowLatencyConfig {
                part_target: Some(DecimalSeconds::new(0.5).unwrap()),
                part_hold_back: Some(DecimalSeconds::new(1.5).unwrap()),
                hold_back: None,
                can_block_reload: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        let out = pl.to_m3u8().unwrap();
        assert!(
            !out.contains(",HOLD-BACK="),
            "HOLD-BACK must be absent when None:\n{out}"
        );
    }

    // --- F3: EXT-X-SESSION-KEY METHOD=NONE rejection ---

    /// RFC 8216bis §4.4.6.5: `EXT-X-SESSION-KEY` MUST NOT have a METHOD of
    /// NONE. Parsing a playlist with `METHOD=NONE` must error.
    #[test]
    fn session_key_method_none_is_rejected() {
        let text = "#EXTM3U\n\
#EXT-X-VERSION:6\n\
#EXT-X-STREAM-INF:BANDWIDTH=5000000\n\
v300/index.m3u8\n\
#EXT-X-SESSION-KEY:METHOD=NONE,URI=\"https://k.example/key\"\n";
        let err = MasterPlaylist::parse(text, &crate::test_limits())
            .expect_err("EXT-X-SESSION-KEY with METHOD=NONE must be rejected");
        let Error::HlsParse { reason, .. } = err else {
            panic!("expected Error::HlsParse, got {err:?}")
        };
        assert!(reason.contains("NONE"), "error must mention NONE: {reason}");
    }

    /// `EXT-X-SESSION-KEY` with a real method (AES-128) is accepted and
    /// round-trips.
    #[test]
    fn session_key_real_method_is_accepted_and_round_trips() {
        let text = "#EXTM3U\n\
#EXT-X-VERSION:6\n\
#EXT-X-STREAM-INF:BANDWIDTH=5000000\n\
v300/index.m3u8\n\
#EXT-X-SESSION-KEY:METHOD=AES-128,URI=\"https://k.example/key\"\n";
        let pl = MasterPlaylist::parse(text, &crate::test_limits())
            .expect("legitimate session key must parse");
        assert_eq!(pl.session_keys.len(), 1);
        assert_eq!(pl.session_keys[0].method, EncryptionMethod::Aes128);
        let round = pl.to_m3u8().unwrap();
        let reparse =
            MasterPlaylist::parse(&round, &crate::test_limits()).expect("reparse must succeed");
        assert_eq!(reparse.session_keys.len(), 1);
        assert_eq!(reparse.session_keys[0].method, EncryptionMethod::Aes128);
    }

    /// Interaction test (rebase #893 + #894): EXT-X-SERVER-CONTROL with
    /// typed attributes (HOLD-BACK, CAN-SKIP-DATERANGES) plus a REQ-
    /// attribute must round-trip all three and compute version 12
    /// (RFC 8216bis §8 row 12 + §4.4.3.8). The REQ- attribute must
    /// survive in `sc_extra_attrs`/`extra_attrs` and not be swallowed
    /// by the typed field parser.
    #[test]
    fn server_control_typed_and_req_attrs_round_trip_and_version_12() {
        let text = "#EXTM3U\n\
#EXT-X-VERSION:12\n\
#EXT-X-TARGETDURATION:4\n\
#EXT-X-PART-INF:PART-TARGET=0.5,REQ-VIDEO=720p\n\
#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,PART-HOLD-BACK=1.5,HOLD-BACK=12.0,CAN-SKIP-UNTIL=24.0,CAN-SKIP-DATERANGES=YES,REQ-LATENCY=ultra-low\n\
#EXTINF:4,\n\
seg0.m4s\n";
        let pl = MediaPlaylist::parse(text, &crate::test_limits()).expect("parse must succeed");
        let ll = pl.low_latency.as_ref().expect("must have low_latency");

        // Typed attributes survive.
        assert_eq!(ll.hold_back, Some(DecimalSeconds::new(12.0).unwrap()));
        assert!(ll.can_skip_dateranges);

        // REQ-VIDEO from PART-INF → pi_extra_attrs.
        assert!(
            ll.pi_extra_attrs
                .iter()
                .any(|(k, v)| k == "REQ-VIDEO" && v.as_str() == "720p"),
            "REQ-VIDEO must survive in pi_extra_attrs"
        );

        // REQ-LATENCY from SERVER-CONTROL → sc_extra_attrs.
        assert!(
            ll.sc_extra_attrs
                .iter()
                .any(|(k, v)| k == "REQ-LATENCY" && v.as_str() == "ultra-low"),
            "REQ-LATENCY must survive in sc_extra_attrs"
        );

        // Each tag's own list keeps its own unmodeled attributes.
        assert!(ll.pi_extra_attrs.iter().any(|(k, _)| k == "REQ-VIDEO"));
        assert!(ll.sc_extra_attrs.iter().any(|(k, _)| k == "REQ-LATENCY"));

        // Version must be 12.
        let round = pl.to_m3u8().unwrap();
        assert!(
            round.contains("#EXT-X-VERSION:12"),
            "must emit version 12:\n{round}"
        );

        // Round-trip lossless.
        let reparse =
            MediaPlaylist::parse(&round, &crate::test_limits()).expect("reparse must succeed");
        let re_ll = reparse
            .low_latency
            .as_ref()
            .expect("must have low_latency on reparse");
        assert_eq!(re_ll.hold_back, Some(DecimalSeconds::new(12.0).unwrap()));
        assert!(re_ll.can_skip_dateranges);
        assert!(re_ll.sc_extra_attrs.iter().any(|(k, _)| k == "REQ-LATENCY"));
        assert!(re_ll.pi_extra_attrs.iter().any(|(k, _)| k == "REQ-VIDEO"));
    }

    // --- #958 overflow tests: the playlist parses and keeps the range as written; the consumer that resolves it refuses the one segment ---

    #[test]
    fn byterange_offset_plus_length_overflow_is_kept_and_round_trips() {
        let input = "#EXTM3U\n\
                      #EXT-X-TARGETDURATION:10\n\
                      #EXTINF:10,\n\
                      #EXT-X-BYTERANGE:1@18446744073709551615\n\
                      seg0.ts\n";
        let playlist = MediaPlaylist::parse(input, &crate::test_limits()).expect("parses");
        assert_eq!(
            playlist.segments[0].byte_range,
            Some(SubRange {
                length: 1,
                offset: Some(u64::MAX)
            })
        );
        let again =
            MediaPlaylist::parse(&playlist.to_m3u8().expect("render"), &crate::test_limits())
                .expect("again");
        assert_eq!(again.segments, playlist.segments);
    }

    #[test]
    fn byterange_exact_max_accepted() {
        let input = "#EXTM3U\n\
                      #EXT-X-TARGETDURATION:10\n\
                      #EXTINF:10,\n\
                      #EXT-X-BYTERANGE:1@18446744073709551614\n\
                      seg0.ts\n";
        let pl = MediaPlaylist::parse(input, &crate::test_limits())
            .expect("u64::MAX exactly must parse");
        assert_eq!(pl.segments[0].byte_range.as_ref().unwrap().length, 1);
        assert_eq!(
            pl.segments[0].byte_range.as_ref().unwrap().offset,
            Some(u64::MAX - 1)
        );
    }

    #[test]
    fn byterange_no_offset_max_length_accepted() {
        let input = "#EXTM3U\n\
                      #EXT-X-TARGETDURATION:10\n\
                      #EXTINF:10,\n\
                      #EXT-X-BYTERANGE:18446744073709551615\n\
                      seg0.ts\n";
        let pl = MediaPlaylist::parse(input, &crate::test_limits())
            .expect("no offset means no overflow check");
        assert_eq!(pl.segments[0].byte_range.as_ref().unwrap().length, u64::MAX);
        assert!(pl.segments[0].byte_range.as_ref().unwrap().offset.is_none());
    }

    #[test]
    fn map_part_and_hint_byterange_overflow_are_kept() {
        let input = "#EXTM3U\n\
                      #EXT-X-TARGETDURATION:10\n\
                      #EXT-X-PART-INF:PART-TARGET=1.0\n\
                      #EXT-X-MAP:URI=\"init.mp4\",BYTERANGE=\"1@18446744073709551615\"\n\
                      #EXTINF:10,\n\
                      seg0.ts\n\
                      #EXT-X-PART:URI=\"p0.m4s\",DURATION=1.0,BYTERANGE=\"1@18446744073709551615\"\n\
                      #EXT-X-PRELOAD-HINT:TYPE=PART,URI=\"next.m4s\",\
                      BYTERANGE-START=18446744073709551615,BYTERANGE-LENGTH=1\n";
        let playlist = MediaPlaylist::parse(input, &crate::test_limits()).expect("parses");
        let map = playlist.segments[0].map.as_ref().expect("map");
        assert_eq!(map.byte_range.map(|r| r.offset), Some(Some(u64::MAX)));
        let low_latency = playlist.low_latency.as_ref().expect("low latency");
        assert_eq!(low_latency.preload_hint_byte_range_start, Some(u64::MAX));
        assert_eq!(low_latency.preload_hint_byte_range_length, Some(1));
    }
}
