/// Render one `#EXT-X-PART:DURATION=<sec>,URI="<uri>"[,BYTERANGE="<n>[@<o>]"]
/// [,INDEPENDENT=YES][,GAP=YES]` line (RFC 8216bis §4.4.4.9) into `s`, shared
/// by both a closed segment's parts and an open (in-progress) segment's parts
/// so the two can never drift in format.
use super::*;

pub(super) fn push_part_line(s: &mut String, part: &PartSpec) -> Result<()> {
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
pub(super) fn push_map_line(s: &mut String, map: &MapTag) -> Result<()> {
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
pub(super) fn push_define_line(s: &mut String, def: &Define) -> Result<()> {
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
pub(super) fn parse_define(rest: &str, line_no: usize, line: &str) -> Result<Define> {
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
        return Err(Error::hls_parse(
            line_no,
            line,
            "EXT-X-DEFINE must contain exactly one of NAME, IMPORT, QUERYPARAM".to_string(),
        ));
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
pub(super) enum AttrValueKind {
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
pub(super) fn known_attr_value_kind(name: &str) -> Option<AttrValueKind> {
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
pub(super) struct DanglingLine {
    pub(super) line_no: usize,
    line: String,
    pub(super) at: usize,
    parts_before: usize,
}

impl DanglingLine {
    pub(super) fn new(line_no: usize, line: &str, at: usize, parts_before: usize) -> Self {
        Self {
            line_no,
            line: line.to_string(),
            at,
            parts_before,
        }
    }

    pub(super) fn into_diagnostic(self) -> ParseDiagnostic {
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
/// position moves when this line lands before it. `map_line_at` is the place
/// of a pending `#EXT-X-MAP` line among the same pre-tags, which moves with
/// them.
pub(super) fn place_dangling_line(
    pre_tags: &mut Vec<String>,
    trailing: &mut Vec<OpenTag>,
    dangling: &DanglingLine,
    other: Option<&mut DanglingLine>,
    map_line_at: &mut Option<usize>,
) {
    let at = dangling.at;
    pre_tags.insert(at, dangling.line.clone());
    for tag in trailing.iter_mut().filter(|tag| tag.pre_tag_index >= at) {
        tag.pre_tag_index += 1;
    }
    if let Some(index) = map_line_at.as_mut()
        && *index >= at
    {
        *index += 1;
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
pub(super) const QUOTED_STRING_FORBIDDEN: &[char] = &['"', '\r', '\n'];

/// Bytes in a CENC key id (Common Encryption, de facto) and an `#EXT-X-KEY` `IV` (RFC 8216 §4.3.2.4): both are 128-bit.
pub const KEY_MATERIAL_LEN: usize = 16;

/// Fields of the serde struct `AttrValue` renders: `value` and `quoted`.
pub(super) const ATTR_VALUE_FIELDS: usize = 2;

/// First `u32` code point after C0 that a playlist forbids: `SPACE`
/// (RFC 8216bis §4.1).
pub(super) const CONTROL_MAX_C0: u32 = 0x20;

/// `DEL`, the next forbidden code point (RFC 8216bis §4.1).
pub(super) const DEL_CODE_POINT: u32 = 0x7F;

/// Last C1 code point, `U+009F` (RFC 8216bis §4.1).
pub(super) const CONTROL_MAX_C1: u32 = 0x9F;

/// Hold-back floor as a multiple of `PART-TARGET` (RFC 8216bis §6.2.4).
pub(super) const HOLD_BACK_PART_TARGETS: f64 = 3.0;
/// The smallest legal `PART-HOLD-BACK`, in Part Target Durations (RFC 8216bis
/// §4.4.3.8).
pub(super) const MIN_HOLD_BACK_PART_TARGETS: f64 = 2.0;

/// Fractional digits in a millihertz value: 1000 mHz per Hz.
pub(super) const MILLIHERTZ_PER_HZ_DECIMAL: u32 = 1000;

/// Radix of the decimal integers a `FRAME-RATE` value carries.
pub(super) const DECIMAL_BASE: u32 = 10;

/// Decimal hundreds and tens weights of the same radix.
pub(super) const DECIMAL_HUNDREDS: u32 = 100;

/// Digit at or above which the same-radix rounding term carries.
pub(super) const ROUND_UP_DIGIT: u32 = 5;

/// Hexadecimal digits per byte: an `SCTE35-CMD` value must hold whole bytes.
pub(super) const HEX_DIGITS_PER_BYTE: usize = 2;

/// Rounding term for a value converted to whole milliseconds.
pub(super) const ROUND_TO_NEAREST: f64 = 0.5;

/// Window size for walking consecutive entries.
pub(super) const PAIR_WINDOW: usize = 2;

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
pub(super) fn validate_quoted_string(value: &str, what: &str) -> Result<()> {
    if let Some(bad) = value.chars().find(|c| QUOTED_STRING_FORBIDDEN.contains(c)) {
        return Err(Error::InvalidQuotedString {
            what: what.to_string(),
            bad_char: bad,
            value: value.to_string(),
        });
    }
    Ok(())
}

/// Reject a value that would end its line: an `#EXTINF` title is plain text to
/// the end of the line (RFC 8216 §4.3.2.1), so a `"` in it is fine.
pub(super) fn validate_line(value: &str, what: &str) -> Result<()> {
    match value.chars().find(|c| matches!(c, '\r' | '\n')) {
        Some(bad) => Err(Error::InvalidQuotedString {
            what: what.to_string(),
            bad_char: bad,
            value: value.to_string(),
        }),
        None => Ok(()),
    }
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
pub(super) fn declarations_without_a_typed_copy(parsed: &[String], declared: bool) -> Vec<String> {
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
pub(super) fn validate_tag_body(what: &str, tags: &[String]) -> Result<()> {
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
pub(super) fn validate_uri(value: &str, what: &str) -> Result<()> {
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
pub(super) fn push_start_line(s: &mut String, start: &StartPoint) {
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
pub(super) fn parse_start(rest: &str, line_no: usize, line: &str) -> Result<StartPoint> {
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
pub(super) fn push_session_data_line(s: &mut String, sd: &SessionData) -> Result<()> {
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
pub(super) fn parse_session_data(rest: &str, line_no: usize, line: &str) -> Result<SessionData> {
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
            return Err(Error::hls_parse(
                line_no,
                line,
                "EXT-X-SESSION-DATA must not contain both VALUE and URI".to_string(),
            ));
        }
        (None, None) => {
            return Err(Error::hls_parse(
                line_no,
                line,
                "EXT-X-SESSION-DATA must contain either VALUE or URI".to_string(),
            ));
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

/// The `IV` attribute value: `0x` then the 128-bit value as hexadecimal
/// (RFC 8216bis §4.2: a hexadecimal-sequence is `0x` and digits of `[0-9]`
/// and `[A-F]`).
pub(super) fn render_iv(iv: &[u8; KEY_MATERIAL_LEN]) -> String {
    format!("0x{}", broadcast_common::hex::hex_encode_upper(iv))
}

/// Render one `#EXT-X-SESSION-KEY:...` line (RFC 8216bis §4.4.6.5, issue #872).
pub(super) fn push_session_key_line(s: &mut String, sk: &SessionKey) -> Result<()> {
    s.push_str(&format!("#EXT-X-SESSION-KEY:METHOD={}", sk.method.name()));
    if let Some(uri) = &sk.uri {
        validate_uri(uri, "EXT-X-SESSION-KEY URI")?;
        s.push_str(&format!(",URI=\"{uri}\""));
    }
    if let Some(iv) = &sk.iv {
        s.push_str(&format!(
            ",IV=0x{}",
            broadcast_common::hex::hex_encode_upper(iv)
        ));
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
pub(super) fn parse_session_key(rest: &str, line_no: usize) -> Result<SessionKey> {
    let line = format!("#EXT-X-SESSION-KEY:{rest}");
    parse_key_attributes(rest, line_no, line.as_str(), "EXT-X-SESSION-KEY", false)
}

/// Parse an `#EXT-X-KEY:<attribute-list>` value (RFC 8216 §4.3.2.4).
pub(super) fn parse_media_key(rest: &str, line_no: usize, line: &str) -> Result<SessionKey> {
    parse_key_attributes(rest, line_no, line, "EXT-X-KEY", true)
}

pub(super) fn parse_key_attributes(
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
            return Err(Error::hls_parse(
                line_no,
                line,
                "EXT-X-SESSION-KEY METHOD MUST NOT be NONE (RFC 8216bis §4.4.6.5)".to_string(),
            ));
        }
        "AES-128" => EncryptionMethod::Aes128,
        "SAMPLE-AES" => EncryptionMethod::SampleAes,
        "SAMPLE-AES-CTR" => EncryptionMethod::SampleAesCtr,
        "AES-256-GCM" => EncryptionMethod::Aes256Gcm,
        other => {
            return Err(Error::hls_parse(
                line_no,
                line,
                format!("{tag} METHOD value {other:?} is not recognized"),
            ));
        }
    };
    if method == EncryptionMethod::None && attrs.len() > 1 {
        return Err(Error::hls_parse(
            line_no,
            line,
            format!("{tag} METHOD=NONE MUST NOT carry other attributes (RFC 8216bis §4.4.4.4)"),
        ));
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
pub(super) fn parse_iv(s: &str) -> Result<[u8; KEY_MATERIAL_LEN]> {
    let mut out = [0u8; KEY_MATERIAL_LEN];
    s.strip_prefix("0x")
        .or_else(|| s.strip_prefix("0X"))
        .and_then(|hex| broadcast_common::hex::hex_decode_into(hex, &mut out).ok())
        .ok_or_else(|| Error::InvalidIv {
            value: s.to_string(),
        })?;
    Ok(out)
}

/// Keep a compact decimal when it re-parses bit-identically; otherwise fall
/// back to the shortest exactly-round-tripping decimal, never scientific
/// notation (RFC 8216bis §4.2). Shared by the generic and EXTINF formatters.
pub(super) fn exact_decimal(v: f64, preferred: String) -> String {
    if preferred.parse::<f64>() == Ok(v) {
        preferred
    } else {
        format!("{v}")
    }
}

/// Format a possibly-negative seconds value (RFC 8216bis §4.2
/// signed-decimal-floating-point — `#EXT-X-START`'s `TIME-OFFSET`), reusing
/// [`format_secs`] for the magnitude. Infallible: [`SignedDecimalSeconds`]
/// is always finite (issue #1140 T12/BH-W4), so there is no non-finite
/// case left to guard against.
pub(super) fn format_signed_secs(v: SignedDecimalSeconds) -> String {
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
    exact_decimal(v, compact)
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
///    §4.4.4.1 makes this a MUST, not merely an option: `duration` is a
///    decimal-floating-point or decimal-integer number, and below
///    compatibility version 3 it must be an integer. Emitting no
///    `EXT-X-VERSION` tag means version 1, so an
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
pub(super) fn format_extinf(v: DecimalSeconds) -> String {
    // Infallible, same reasoning as `format_secs` (issue #1140 T12/BH-W4).
    let v = v.get();
    if let Some(whole) = whole_seconds(v) {
        return format!("{whole}");
    }
    let three = format!("{v:.3}");
    exact_decimal(v, three)
}

/// `Some(n)` if `v` is exactly the whole number of seconds `n`, else `None`.
///
/// Uses an integer cast rather than `f64::fract()`, which is `std`-only and
/// unavailable to this `no_std`+`alloc` crate (same constraint that shaped
/// [`format_secs`]). The round-trip comparison is what makes it exact: a
/// value with any fractional part, however small, fails `(v as u64) as f64
/// == v` and is rejected.
pub(super) fn whole_seconds(v: f64) -> Option<u64> {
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
pub(super) const WHOLE_SECONDS_CAST_LIMIT: f64 = 9_007_199_254_740_992.0; // 2^53

/// Parse an RFC 8216bis §4.2 `decimal-floating-point` value into `f64` with
/// the strict lexical grammar (audit BH-W4, issue #1111). `f64::from_str`
/// alone accepts `nan`, `inf`, `infinity`, a leading `+`, and exponent
/// notation — none of which §4.2 allows — so `#EXTINF:nan,` previously
/// parsed `Ok` into a NaN duration that a downstream range check
/// (`x < lo || x > hi`) silently treated as in-range. `signed` is true only
/// where the spec allows a signed-decimal (TIME-OFFSET, §4.4.2.2).
pub(super) fn parse_decimal_float(
    s: &str,
    line_no: usize,
    line: &str,
    what: &str,
    signed: bool,
) -> Result<f64> {
    let t = s.trim();
    if !is_valid_decimal_token(t, signed) {
        return Err(Error::hls_parse(
            line_no,
            line,
            format!("{what} value {s:?} is not a valid decimal number"),
        ));
    }
    // The grammar above accepts only finite values (non-negative unless
    // `signed`).
    t.parse::<f64>().map_err(|_| {
        Error::hls_parse(
            line_no,
            line,
            format!("{what} value {s:?} is not a valid number"),
        )
    })
}

/// Parse an RFC 8216bis §4.2 `decimal-integer` into `T` with the strict
/// lexical grammar (audit BH-W4, issue #1111). The integer `from_str` impls
/// reject `nan`/`inf`/exponent notation on their own, but they *accept* a
/// leading `+` (e.g. `BANDWIDTH=+7`), which §4.2's decimal-integer grammar
/// does not allow. `parse_decimal_float` covers the float attributes; every
/// integer attribute parse goes through here.
pub(super) fn parse_decimal_int<T: core::str::FromStr>(
    s: &str,
    line_no: usize,
    line: &str,
    what: &str,
) -> Result<T> {
    let t = s.trim();
    if !is_valid_decimal_token(t, false) {
        return Err(Error::hls_parse(
            line_no,
            line,
            format!("{what} value {s:?} is not a valid decimal integer"),
        ));
    }
    t.parse::<T>().map_err(|_| {
        Error::hls_parse(
            line_no,
            line,
            format!("{what} value {s:?} is not a valid number"),
        )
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
pub(super) fn is_valid_decimal_token(s: &str, signed: bool) -> bool {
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
    /// The value is the `f64` nearest to the duration's decimal seconds, so
    /// it is written with the duration's own digits: `Duration::as_secs_f64`
    /// adds the seconds and the fraction as two `f64`, and 2.28 s came out as
    /// `2.2800000000000002`.
    #[must_use]
    pub fn from_duration(duration: Duration) -> Self {
        let decimal = format!("{}.{:09}", duration.as_secs(), duration.subsec_nanos());
        Self(decimal.parse().unwrap_or(f64::MAX))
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
    pub(super) fn new_unchecked(value: f64) -> Self {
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
    pub(super) fn new_unchecked(value: f64) -> Self {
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
pub(super) fn parse_decimal_seconds(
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
pub(super) fn parse_signed_decimal_seconds(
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
/// [`Error::DuplicateAttribute`] (RFC 8216bis §4.2 allows an AttributeName
/// only once in an AttributeList). Every typed
/// playlist parser in this crate uses this form.
pub fn parse_attribute_list_strict(
    s: &str,
) -> Result<(BTreeMap<String, String>, BTreeSet<String>)> {
    let (map, names) = scan_attribute_list(s, true)?;
    Ok((map, names.quoted))
}

pub(super) fn attributes_strict(s: &str) -> Result<(BTreeMap<String, String>, AttributeNames)> {
    scan_attribute_list(s, true)
}

pub(super) fn scan_attribute_list(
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
pub(super) fn scan_attribute_list_wire(s: &str) -> Result<Vec<(String, AttrValue)>> {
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
pub(super) fn is_hexadecimal_sequence(value: &str) -> bool {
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
pub(super) fn lowercase_hexadecimal_sequence(value: &str) -> bool {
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
pub(super) fn merge_extra_attrs(
    target: &mut Vec<(String, AttrValue)>,
    new: Vec<(String, AttrValue)>,
) {
    for (name, value) in new {
        match target.iter_mut().find(|(seen, _)| *seen == name) {
            Some(slot) => slot.1 = value,
            None => target.push((name, value)),
        }
    }
}

pub(super) fn filter_extra_attrs(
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
pub(super) fn is_segment_defining_tag(line: &str) -> bool {
    const SEGMENT_SCOPED: &[&str] = &["#EXT-X-KEY:", "#EXT-X-DATERANGE:", "#EXT-X-CUE-"];
    SEGMENT_SCOPED.iter().any(|prefix| line.starts_with(prefix))
}

/// The tag name of a `#EXT...` line, without the leading `#` and the
/// attribute list (RFC 8216bis §4.1).
pub(super) fn tag_name(line: &str) -> &str {
    let body = line.strip_prefix('#').unwrap_or(line);
    body.split_once(':').map_or(body, |(name, _)| name)
}

/// Fetch a required attribute from an already-parsed attribute map, or
/// return a contextual [`crate::Error::HlsParse`] naming the missing
/// attribute and the owning tag.
pub(super) fn require_attr(
    attrs: &BTreeMap<String, String>,
    key: &str,
    line_no: usize,
    line: &str,
    tag: &str,
) -> Result<String> {
    attrs.get(key).cloned().ok_or_else(|| {
        Error::hls_parse(
            line_no,
            line,
            format!("{tag} missing required {key} attribute"),
        )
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

pub(super) const INSTREAM_CC_PREFIX: &str = "CC";
pub(super) const INSTREAM_SERVICE_PREFIX: &str = "SERVICE";
pub(super) const INSTREAM_CC_RANGE: core::ops::RangeInclusive<u8> = 1..=4;
pub(super) const INSTREAM_SERVICE_RANGE: core::ops::RangeInclusive<u8> = 1..=63;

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
#[derive(Debug, Clone, Default, PartialEq)]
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
#[derive(Debug, Clone, Default, PartialEq)]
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
#[derive(Debug, Clone, Default, PartialEq)]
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

/// One entry's wire metadata, parallel to the typed model.
///
/// Lines are 1-based; `0` means the entry was built programmatically. The
/// attributes keep their original quoted/bare form, sorted by name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceMeta {
    source_line: usize,
    source_attrs: Vec<(String, AttrValue)>,
}

impl SourceMeta {
    pub(super) fn new(source_line: usize, source_attrs: Vec<(String, AttrValue)>) -> Self {
        Self {
            source_line,
            source_attrs,
        }
    }

    /// The 1-based line of the source tag, or `0` when built in code.
    #[must_use]
    pub const fn line(&self) -> usize {
        self.source_line
    }

    /// Every attribute of the source tag, sorted by name.
    #[must_use]
    pub fn attrs(&self) -> &[(String, AttrValue)] {
        &self.source_attrs
    }
}

/// A tolerant Multivariant read with the raw wire metadata kept alongside
/// the typed model.
///
/// [`MasterPlaylist::parse_tolerant`] returns this so a validator can report
/// a specific finding even where the typed fields must hold a safe default.
/// The metadata is deliberately *not* stored on [`Variant`] or
/// [`IFrameVariant`]: those structs have public fields, so adding one would
/// break callers that construct them with a struct literal.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct TolerantMasterPlaylist {
    playlist: MasterPlaylist,
    media: Vec<SourceMeta>,
    variants: Vec<SourceMeta>,
    iframe_variants: Vec<SourceMeta>,
    diagnostics: Vec<ParseDiagnostic>,
}

impl TolerantMasterPlaylist {
    pub(super) fn new(
        playlist: MasterPlaylist,
        media: Vec<SourceMeta>,
        variants: Vec<SourceMeta>,
        iframe_variants: Vec<SourceMeta>,
        diagnostics: Vec<ParseDiagnostic>,
    ) -> Self {
        Self {
            playlist,
            media,
            variants,
            iframe_variants,
            diagnostics,
        }
    }

    /// Defects of the text that were tolerated (a second `#EXT-X-VERSION`,
    /// RFC 8216bis §4.4.1.2, reported as
    /// [`ParseDiagnosticKind::DuplicateVersion`]).
    #[must_use]
    pub fn diagnostics(&self) -> &[ParseDiagnostic] {
        &self.diagnostics
    }

    /// The typed model.
    #[must_use]
    pub const fn playlist(&self) -> &MasterPlaylist {
        &self.playlist
    }

    /// Consume the wrapper, keeping the typed model.
    #[must_use]
    pub fn into_playlist(self) -> MasterPlaylist {
        self.playlist
    }

    /// Source metadata of the `#EXT-X-MEDIA` entry at `index`.
    #[must_use]
    pub fn media_source(&self, index: usize) -> Option<&SourceMeta> {
        self.media.get(index)
    }

    /// Source metadata of the `#EXT-X-STREAM-INF` entry at `index`.
    #[must_use]
    pub fn variant_source(&self, index: usize) -> Option<&SourceMeta> {
        self.variants.get(index)
    }

    /// Source metadata of the `#EXT-X-I-FRAME-STREAM-INF` entry at `index`.
    #[must_use]
    pub fn iframe_variant_source(&self, index: usize) -> Option<&SourceMeta> {
        self.iframe_variants.get(index)
    }
}

impl core::ops::Deref for TolerantMasterPlaylist {
    type Target = MasterPlaylist;

    fn deref(&self) -> &Self::Target {
        &self.playlist
    }
}

impl PartialEq for TolerantMasterPlaylist {
    /// Source metadata is a view of the original text, not part of the model:
    /// a render and re-parse stays equal even though line numbers move.
    fn eq(&self, other: &Self) -> bool {
        self.playlist == other.playlist
    }
}

/// A parsed but not-yet-closed `#EXT-X-STREAM-INF` — `(bandwidth,
/// average_bandwidth, frame_rate, codecs, resolution, extra attributes)` —
/// awaiting the URI line that turns it into a [`Variant`]. `codecs` is `None`
/// when the tag carried no `CODECS` attribute (audit BH-W6, issue #1111);
/// `average_bandwidth` is `None` when it carried no `AVERAGE-BANDWIDTH`;
/// `frame_rate` is `None` when it carried no `FRAME-RATE`.
pub(super) type PendingStreamInf = (
    u32,
    Option<u32>,
    Option<FrameRate>,
    Option<String>,
    Option<(u32, u32)>,
    Vec<(String, AttrValue)>,
    usize,
    Vec<(String, AttrValue)>,
);
