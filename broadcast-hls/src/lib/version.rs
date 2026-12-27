use super::*;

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
pub(super) const VERSION_KEY_IV: u8 = 2;
/// §8 row 3 (Media Playlist): a floating-point `EXTINF` duration.
pub(super) const VERSION_FLOAT_EXTINF: u8 = 3;
/// §8 row 4 (Media Playlist): `EXT-X-BYTERANGE`, or `EXT-X-I-FRAMES-ONLY`.
pub(super) const VERSION_BYTERANGE_OR_IFRAMES_ONLY: u8 = 4;
/// §8 row 5 (Media Playlist): `EXT-X-KEY` with `METHOD=SAMPLE-AES`, or its
/// `KEYFORMAT`/`KEYFORMATVERSIONS` attributes, or `EXT-X-MAP` **together
/// with** `EXT-X-I-FRAMES-ONLY`. (`EXT-X-MAP` alone, without
/// `EXT-X-I-FRAMES-ONLY`, needs [`VERSION_MAP_WITHOUT_IFRAMES_ONLY`] = 6
/// instead — the row-6 note in `private/specs-verified/hls/ietf/rfc8216bis-version-compatibility.md`.)
pub(super) const VERSION_SAMPLE_AES_OR_KEYFORMAT_OR_MAP_WITH_IFRAMES_ONLY: u8 = 5;
/// §8 row 6 (Media Playlist): `EXT-X-MAP` in a playlist that does *not* also
/// carry `EXT-X-I-FRAMES-ONLY`.
pub(super) const VERSION_MAP_WITHOUT_IFRAMES_ONLY: u8 = 6;
/// §8 row 7 (Multivariant Playlist): a `"SERVICE"` value for the
/// `INSTREAM-ID` attribute of `EXT-X-MEDIA`.
pub(super) const VERSION_MEDIA_SERVICE_INSTREAM_ID: u8 = 7;
/// §8 row 8 (any Playlist): variable substitution.
pub(super) const VERSION_VARIABLE_SUBSTITUTION: u8 = 8;
/// §8 row 9 (any Playlist): `EXT-X-SKIP`.
pub(super) const VERSION_SKIP: u8 = 9;
/// §8 row 10 (any Playlist): an `EXT-X-SKIP` that replaces
/// `EXT-X-DATERANGE` tags in a Playlist Delta Update — its
/// `RECENTLY-REMOVED-DATERANGES` attribute is non-empty.
pub(super) const VERSION_SKIP_REPLACES_DATERANGE: u8 = 10;
/// §8 row 11 (any Playlist): `EXT-X-DEFINE` with a `QUERYPARAM` attribute.
pub(super) const VERSION_DEFINE_QUERYPARAM: u8 = 11;
/// §8 row 12 (any Playlist): an attribute whose name starts with `"REQ-"`.
pub(super) const VERSION_REQ_ATTRIBUTE: u8 = 12;
/// §8 row 13 (Multivariant Playlist): `EXT-X-MEDIA` with an `INSTREAM-ID`
/// attribute for a non-`CLOSED-CAPTIONS` `TYPE`.
pub(super) const VERSION_MEDIA_INSTREAM_ID_NON_CC: u8 = 13;

/// RFC 8216bis §4.3's variable-substitution marker (`{$name}`, inside a
/// quoted-string attribute value or a URI) — §8 row 8's trigger. This is
/// *not* part of the version-compatibility transcription (that section
/// states only the rule, not the substitution grammar, which lives in a
/// different part of the spec) — it is a textual heuristic over the opaque
/// strings this crate already carries (`extra_tags`, segment/variant URIs),
/// not a modeled `EXT-X-DEFINE` parser.
pub(super) const VARIABLE_SUBSTITUTION_MARKER: &str = "{$";

pub(super) fn defines_use_queryparam(defines: &[Define]) -> bool {
    defines
        .iter()
        .any(|d| matches!(d, Define::QueryParam { .. }))
}

/// Fold `n` into the running maximum `v` — §8's rule is that the highest
/// version required by any single triggered feature governs the whole
/// Playlist.
pub(super) fn bump_version(v: &mut Option<u8>, n: u8) {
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
/// the *playlist contains* — a Media Playlist with floating-point EXTINF
/// values must declare EXT-X-VERSION 3 or higher — not what the in-memory
/// type happens to be. Deriving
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
pub(super) fn is_fractional_duration(duration: DecimalSeconds) -> bool {
    format_extinf(duration).contains('.')
}

/// `true` if `s` carries a variable-substitution reference (§8 row 8).
pub(super) fn contains_variable_substitution(s: &str) -> bool {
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
pub(super) fn scan_tag_lines_for_version<'a>(
    tags: impl IntoIterator<Item = &'a str>,
) -> Option<u8> {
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
/// One RFC 8216bis §8 row-12 scan: does an attribute list carry a `REQ-`
/// name? Shared by the multivariant and media-playlist walks so the prefix
/// rule has one home.
pub(super) fn has_req_attr(attrs: &[(String, AttrValue)]) -> bool {
    attrs.iter().any(|(k, _)| k.starts_with("REQ-"))
}

pub(super) fn any_typed_req_attr(
    start: Option<&StartPoint>,
    defines: &[Define],
    sd: &[SessionData],
    sk: &[SessionKey],
    cs: Option<&ContentSteering>,
    media: &[MediaRendition],
    variants: &[Variant],
    iframes: &[IFrameVariant],
) -> bool {
    if start.is_some_and(|s| has_req_attr(&s.extra_attrs)) {
        return true;
    }
    if defines.iter().any(|d| {
        let attrs = match d {
            Define::Name { extra_attrs, .. } => extra_attrs,
            Define::Import { extra_attrs, .. } => extra_attrs,
            Define::QueryParam { extra_attrs, .. } => extra_attrs,
        };
        has_req_attr(attrs)
    }) {
        return true;
    }
    if sd.iter().any(|s| has_req_attr(&s.extra_attrs)) {
        return true;
    }
    if sk.iter().any(|s| has_req_attr(&s.extra_attrs)) {
        return true;
    }
    if cs.is_some_and(|c| has_req_attr(&c.extra_attrs)) {
        return true;
    }
    if media.iter().any(|m| has_req_attr(&m.extra_attrs)) {
        return true;
    }
    if variants.iter().any(|v| has_req_attr(&v.extra_attrs)) {
        return true;
    }
    if iframes.iter().any(|i| has_req_attr(&i.extra_attrs)) {
        return true;
    }
    false
}

/// Check whether any extra_attrs on media-playlist-specific typed structs
/// carry a `REQ-` prefix: `MapTag` (in segments/open), `PartSpec`,
/// `RenditionReport`, `SkipInfo`, `LowLatencyConfig`.
pub(super) fn any_media_typed_req_attr(
    segments: &[MediaSegment],
    open_segment: Option<&OpenSegment>,
    rendition_reports: &[RenditionReport],
    skip: Option<&SkipInfo>,
    low_latency: Option<&LowLatencyConfig>,
) -> bool {
    if segments.iter().any(|s| {
        s.map.as_ref().is_some_and(|m| has_req_attr(&m.extra_attrs))
            || s.parts.iter().any(|p| has_req_attr(&p.extra_attrs))
    }) {
        return true;
    }
    if let Some(open) = open_segment
        && (open
            .map
            .as_ref()
            .is_some_and(|m| has_req_attr(&m.extra_attrs))
            || open.parts.iter().any(|p| has_req_attr(&p.extra_attrs)))
    {
        return true;
    }
    if rendition_reports
        .iter()
        .any(|r| has_req_attr(&r.extra_attrs))
    {
        return true;
    }
    if skip.is_some_and(|s| has_req_attr(&s.extra_attrs)) {
        return true;
    }
    if low_latency.is_some_and(|ll| {
        has_req_attr(&ll.sc_extra_attrs)
            || has_req_attr(&ll.pi_extra_attrs)
            || has_req_attr(&ll.ph_extra_attrs)
            || ll
                .other_preload_hints
                .iter()
                .any(|hint| has_req_attr(&hint.extra_attrs))
    }) {
        return true;
    }
    false
}

/// Shared floor/clamp logic behind `MediaPlaylist`'s and `MasterPlaylist`'s
/// private `effective_version` methods: `explicit` (the public `version`
/// field) acts as a floor over `computed` (the derived minimum), raised —
/// never lowered — to it. `0` means "no explicit floor".
pub(super) fn effective_version(explicit: u8, computed: Option<u8>) -> Option<u8> {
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
            if skip.states_removed_dateranges || !skip.recently_removed_daterange_ids.is_empty() {
                bump_version(&mut v, VERSION_SKIP_REPLACES_DATERANGE);
            }
        }

        // Row 11: EXT-X-DEFINE with a QUERYPARAM attribute. Read from the
        // typed `defines` (issue #872) — before that, `EXT-X-DEFINE` was
        // unmodeled and this row could only be reached by string-scanning
        // `extra_tags`, which now never sees the tag at all.
        if defines_use_queryparam(&self.defines) {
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
            if let Some(m) = scan_tag_lines_for_version(opaque_tags.into_iter().map(String::as_str))
            {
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
    pub(super) fn effective_version(&self) -> Option<u8> {
        effective_version(self.version, self.computed_version())
    }
}

/// The `KEYFORMAT` an `#EXT-X-KEY` with no `KEYFORMAT` attribute implies
/// (RFC 8216 §4.3.2.4).
pub const KEYFORMAT_IDENTITY: &str = "identity";

/// An `#EXT-X-KEY` tag (RFC 8216 §4.3.2.4): the same attribute set as
/// [`SessionKey`], with `METHOD=NONE` allowed.
pub type MediaKey = SessionKey;

pub(super) const EXT_X_KEY_PREFIX: &str = "#EXT-X-KEY:";

pub(super) const EXT_X_MAP_PREFIX: &str = "#EXT-X-MAP:";

/// The `#EXT-X-MAP:<attribute-list>` value `rest` of line `line_no`
/// (RFC 8216bis §4.4.4.5).
pub(super) fn parse_map_tag(rest: &str, line_no: usize, line: &str) -> Result<MapTag> {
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
pub(super) const EXT_X_IFRAMES_ONLY_TAG: &str = "#EXT-X-I-FRAMES-ONLY";

pub(super) fn key_format_of(key: &MediaKey) -> &str {
    key.keyformat.as_deref().unwrap_or(KEYFORMAT_IDENTITY)
}

#[derive(Default)]
pub(super) struct KeyState {
    identity: Option<SharedKey>,
    others: BTreeMap<alloc::sync::Arc<str>, SharedKey>,
}

impl KeyState {
    /// A copy of the carried state, for reading a key in effect at a point
    /// inside a segment without changing the carried state.
    pub(super) fn at_point(&self) -> Self {
        Self {
            identity: self.identity.clone(),
            others: self.others.clone(),
        }
    }

    pub(super) fn apply_tags(&mut self, tags: &[String]) -> Result<()> {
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
                self.identity = Some(SharedKey::new(key));
                *source = Some(tag.clone());
            } else {
                let format = alloc::sync::Arc::from(key_format_of(&key));
                self.others.insert(format, SharedKey::new(key));
            }
        }
        Ok(())
    }

    /// The identity-format key in effect, if any: what an `#EXT-X-MAP`
    /// written at this point is encrypted with (RFC 8216bis §4.4.4.4).
    pub(super) fn identity_key(&self) -> Option<SharedKey> {
        self.identity.clone()
    }

    pub(super) fn effective(&self) -> Result<Option<SharedKey>> {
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
