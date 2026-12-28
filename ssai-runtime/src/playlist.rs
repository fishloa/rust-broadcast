//! Per-session HLS Interstitial playlist rendering.
//!
//! `EXT-X-DATERANGE CLASS="com.apple.hls.interstitial"` — Appendix D §D.2 of
//! draft-pantos-hls-rfc8216bis, transcribed in full at
//! `private/specs-verified/hls/ietf/rfc8216bis-interstitials.md` (§D.2, examples §D.6/§D.7). Renders
//! over `broadcast-hls`: [`render_session_playlist`] clones the primary
//! [`MediaPlaylist`] and appends this session's interstitial tag line to
//! [`MediaPlaylist::extra_tags`] — the injection point `broadcast-hls`
//! documents for exactly this purpose ("Extra tag lines emitted verbatim
//! before segment entries (e.g. `#EXT-X-DATERANGE:...`)").
//!
//! Implements the attribute set issue #929 scoped: `X-ASSET-URI`/
//! `X-ASSET-LIST`, `X-RESUME-OFFSET`, `X-PLAYOUT-LIMIT`, `X-SNAP`,
//! `X-RESTRICT`. Every other `X-` attribute — the §D.2 `X-CONTENT-MAY-VARY`,
//! `X-TIMELINE-OCCUPIES`, `X-TIMELINE-STYLE`, the §D.3
//! `X-SKIP-CONTROL-OFFSET`, `X-SKIP-CONTROL-DURATION`,
//! `X-SKIP-CONTROL-LABEL-ID`, and any vendor extension such as §D.6's
//! `X-COM-EXAMPLE-BEACON` — is carried uninterpreted in [`other_attrs`] (name
//! and typed value as the wire spelled it), so a parse then render keeps the
//! attribute.
//!
//! [`other_attrs`]: InterstitialDateRange::other_attrs
//!
//! This crate does not do wall-clock math: [`InterstitialDateRange::start_date`]
//! is a caller-supplied, already-formatted ISO-8601/RFC3339 string.
//!
//! The tag itself is `broadcast_hls::DateRange`, the workspace's one
//! `EXT-X-DATERANGE` model: [`InterstitialDateRange::to_tag_line`] builds one
//! through its typed setters and [`InterstitialDateRange::parse_tag_line`]
//! reads one back, so this crate renders no attribute text and owns no parser.

use crate::decision::{AdBreakDecision, AssetSource, RestrictMode, SnapMode};
use crate::error::{Error, Result};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use broadcast_hls::{
    AttrValue, ClientAttrName, DateRange, DecimalSeconds, INTERSTITIAL_ASSET_LIST,
    INTERSTITIAL_ASSET_URI, INTERSTITIAL_PLAYOUT_LIMIT, INTERSTITIAL_RESTRICT,
    INTERSTITIAL_RESUME_OFFSET, INTERSTITIAL_SNAP, MediaPlaylist,
};

/// The `DURATION` attribute (§4.4.5.1) this crate's errors name.
const DURATION_ATTRIBUTE: &str = "DURATION";

/// `CLASS` value for an Interstitial `EXT-X-DATERANGE` (Appendix D §D.2).
pub const INTERSTITIAL_CLASS: &str = broadcast_hls::INTERSTITIAL_CLASS;

/// A rendered Interstitial `EXT-X-DATERANGE` tag: an [`AdBreakDecision`]
/// plus the base-tag scheduling fields (`START-DATE`, `DURATION`, RFC 8216bis
/// §4.4.5.1) the decision itself does not carry.
#[derive(Debug, Clone, PartialEq)]
pub struct InterstitialDateRange {
    /// `ID` (quoted).
    pub id: String,
    /// `START-DATE` (quoted, ISO-8601/RFC3339) — caller-supplied; this
    /// module does no wall-clock math.
    pub start_date: String,
    /// `DURATION` in seconds, if known.
    pub duration: Option<f64>,
    /// `X-ASSET-URI` or `X-ASSET-LIST`.
    pub asset: AssetSource,
    /// `X-RESUME-OFFSET` in seconds.
    pub resume_offset: Option<f64>,
    /// `X-PLAYOUT-LIMIT` in seconds.
    pub playout_limit: Option<f64>,
    /// `X-SNAP` identifiers.
    pub snap: Vec<SnapMode>,
    /// `X-RESTRICT` identifiers.
    pub restrict: Vec<RestrictMode>,
    /// Every other `X-` attribute of the tag (§D.2 and §D.3 attributes this
    /// crate does not interpret, and vendor extensions), in wire order, with
    /// its value exactly as spelled on the wire (quoted-string,
    /// hexadecimal-sequence or signed-decimal-floating-point).
    pub other_attrs: Vec<(ClientAttrName, AttrValue)>,
}

/// The `X-` attributes [`InterstitialDateRange`] models as typed fields.
const MODELED_X_ATTRS: [&str; 6] = [
    INTERSTITIAL_ASSET_URI,
    INTERSTITIAL_ASSET_LIST,
    INTERSTITIAL_RESUME_OFFSET,
    INTERSTITIAL_PLAYOUT_LIMIT,
    INTERSTITIAL_SNAP,
    INTERSTITIAL_RESTRICT,
];

impl InterstitialDateRange {
    /// Build from an [`AdBreakDecision`] plus the two base-tag fields it
    /// doesn't carry.
    pub fn from_decision(
        decision: &AdBreakDecision,
        start_date: impl Into<String>,
        duration: Option<f64>,
    ) -> Self {
        InterstitialDateRange {
            id: decision.id.clone(),
            start_date: start_date.into(),
            duration,
            asset: decision.asset.clone(),
            resume_offset: decision.resume_offset,
            playout_limit: decision.playout_limit,
            snap: decision.snap.clone(),
            restrict: decision.restrict.clone(),
            other_attrs: Vec::new(),
        }
    }

    /// The uninterpreted `X-` attribute `name` (§D.2, §D.3 or vendor), as
    /// rendered or parsed: its value and whether it is a quoted-string.
    pub fn other_attr(&self, name: &str) -> Option<(&AttrValue, bool)> {
        self.other_attrs
            .iter()
            .find(|(n, _)| n.as_str() == name)
            .map(|(_, v)| (v, v.is_quoted()))
    }

    /// Replace [`Self::other_attrs`] with `attrs` (in the order given), e.g. to
    /// add the §D.3 skip-button-control attributes or a vendor extension.
    pub fn with_other_attrs(mut self, attrs: Vec<(ClientAttrName, AttrValue)>) -> Self {
        self.other_attrs = attrs;
        self
    }

    /// Render one `#EXT-X-DATERANGE:` line through
    /// [`broadcast_hls::DateRange`], whose new-tag attribute order (`ID`,
    /// `CLASS`, `START-DATE`, `DURATION`, `X-ASSET-URI`/`X-ASSET-LIST`,
    /// `X-RESUME-OFFSET`, `X-PLAYOUT-LIMIT`, `X-SNAP`, `X-RESTRICT`) is the
    /// one [`Self::parse_tag_line`] round-trips.
    ///
    /// Every attribute goes through that typed setter, so `id`, `start_date`
    /// and the asset URI/list — frequently supplied (directly or indirectly)
    /// by an [`crate::decision::AdDecisionProvider`], a third-party
    /// ad-decision service — can never terminate the attribute list and
    /// inject a tag line, whatever they carry. Every failure is therefore
    /// [`Error::HlsAttrValue`], as it always has been.
    ///
    /// A `duration` or `playout_limit` that is not finite and non-negative,
    /// and a `resume_offset` that is not finite, is
    /// [`Error::InvalidDuration`] (RFC 8216bis Appendix D; audit
    /// r14-SSAI-W4).
    pub fn to_tag_line(&self) -> Result<String> {
        if let Some(duration) = self.duration
            && !(duration.is_finite() && duration >= 0.0)
        {
            return Err(Error::InvalidDuration {
                what: DURATION_ATTRIBUTE,
                value: duration,
            });
        }
        if let Some(offset) = self.resume_offset
            && !offset.is_finite()
        {
            return Err(Error::InvalidDuration {
                what: INTERSTITIAL_RESUME_OFFSET,
                value: offset,
            });
        }
        if let Some(limit) = self.playout_limit
            && !(limit.is_finite() && limit >= 0.0)
        {
            return Err(Error::InvalidDuration {
                what: INTERSTITIAL_PLAYOUT_LIMIT,
                value: limit,
            });
        }
        self.tag_line().map_err(Error::HlsAttrValue)
    }

    fn tag_line(&self) -> core::result::Result<String, broadcast_hls::Error> {
        let mut range = DateRange::from_parts(
            self.id.as_str(),
            Some(INTERSTITIAL_CLASS),
            self.start_date.as_str(),
            self.duration.map(DecimalSeconds::new).transpose()?,
            None,
            None,
        )?;

        let uri = match &self.asset {
            AssetSource::Uri(uri) => (INTERSTITIAL_ASSET_URI, uri),
            AssetSource::List(uri) => (INTERSTITIAL_ASSET_LIST, uri),
        };
        range.set_quoted_client_attr(uri.0, Some(uri.1.clone()))?;
        if let Some(offset) = self.resume_offset {
            range.set_float_client_attr_text(
                INTERSTITIAL_RESUME_OFFSET,
                Some(seconds_text(offset)),
            )?;
        }
        if let Some(limit) = self.playout_limit {
            range.set_float_client_attr_text(
                INTERSTITIAL_PLAYOUT_LIMIT,
                Some(seconds_text(limit)),
            )?;
        }
        let snap: Vec<&str> = self.snap.iter().map(SnapMode::token).collect();
        range.set_identifier_list(INTERSTITIAL_SNAP, Some(&snap))?;
        let restrict: Vec<&str> = self.restrict.iter().map(RestrictMode::token).collect();
        range.set_identifier_list(INTERSTITIAL_RESTRICT, Some(&restrict))?;
        for (name, value) in &self.other_attrs {
            range.set_client_attr(name.clone(), value.clone())?;
        }
        range.to_tag_line()
    }

    /// Parse one `#EXT-X-DATERANGE:` line with
    /// `CLASS="com.apple.hls.interstitial"`, read through
    /// [`broadcast_hls::DateRange::parse_tag_line`]. Errors with
    /// [`Error::TagParse`] if the `CLASS` doesn't match (or is missing)
    /// or `START-DATE` is absent, and [`Error::InvalidAssetSource`] if
    /// neither or both of `X-ASSET-URI`/`X-ASSET-LIST` are present; any
    /// malformed attribute the tag model refuses is [`Error::HlsAttrValue`].
    /// A negative `X-PLAYOUT-LIMIT`, which this crate's `playout_limit` never
    /// carries, reads as absent.
    pub fn parse_tag_line(s: &str) -> Result<Self> {
        let range = DateRange::parse_tag_line(s)?;
        if range.class() != Some(INTERSTITIAL_CLASS) {
            return Err(Error::TagParse(
                "not an Interstitial EXT-X-DATERANGE (CLASS missing or mismatched)".to_string(),
            ));
        }
        let asset = match (
            range.client_attr_str(INTERSTITIAL_ASSET_URI),
            range.client_attr_str(INTERSTITIAL_ASSET_LIST),
        ) {
            (Some(uri), None) => AssetSource::Uri(uri.to_string()),
            (None, Some(list)) => AssetSource::List(list.to_string()),
            _ => return Err(Error::InvalidAssetSource),
        };
        let start_date = range
            .start()
            .ok_or_else(|| Error::TagParse("missing START-DATE".to_string()))?
            .render()
            .to_string();
        Ok(InterstitialDateRange {
            id: range.id().to_string(),
            start_date,
            duration: range.duration().map(DecimalSeconds::get),
            asset,
            resume_offset: range.float_client_attr(INTERSTITIAL_RESUME_OFFSET),
            playout_limit: non_negative(range.float_client_attr(INTERSTITIAL_PLAYOUT_LIMIT)),
            snap: range
                .identifier_list(INTERSTITIAL_SNAP)
                .into_iter()
                .map(|token| match token {
                    "OUT" => SnapMode::Out,
                    "IN" => SnapMode::In,
                    other => SnapMode::Other(other.to_string()),
                })
                .collect(),
            restrict: range
                .identifier_list(INTERSTITIAL_RESTRICT)
                .into_iter()
                .map(|token| match token {
                    "SKIP" => RestrictMode::Skip,
                    "JUMP" => RestrictMode::Jump,
                    other => RestrictMode::Other(other.to_string()),
                })
                .collect(),
            other_attrs: range
                .client_attrs()
                .into_iter()
                .filter(|(name, _)| !MODELED_X_ATTRS.contains(&name.as_str()))
                .collect(),
        })
    }
}

/// A `PLAYOUT-LIMIT` the tag model stores but this crate's own contract
/// cannot hold: a negative §D.2 exit point is not one.
fn non_negative(value: Option<f64>) -> Option<f64> {
    value.filter(|v| *v >= 0.0)
}

/// Integers up to 2^53 are exactly representable in an `f64`; beyond it the
/// saturating `as i64` cast no longer round-trips.
const EXACT_INT_LIMIT: f64 = 9_007_199_254_740_992.0;

/// A finite seconds value without a trailing `.0`, matching the spec
/// examples (`X-RESUME-OFFSET=0`). Avoids `f64::fract()` (a std-only
/// intrinsic, and this crate is `no_std`); past [`EXACT_INT_LIMIT`] the
/// shortest exact spelling is used instead of a saturated integer.
fn seconds_text(v: f64) -> String {
    if v.abs() < EXACT_INT_LIMIT {
        let trunc = v as i64;
        if v == trunc as f64 {
            return format!("{trunc}");
        }
    }
    format!("{v}")
}

/// `#EXT-X-PROGRAM-DATE-TIME` (RFC 8216bis §4.4.4.6) — the tag an
/// `EXT-X-DATERANGE` playlist must contain at least one of (§4.4.5.1).
const PDT_TAG: &str = "#EXT-X-PROGRAM-DATE-TIME:";

/// Whether `base` carries an `EXT-X-PROGRAM-DATE-TIME` (a segment's
/// `pre_tags`, where [`MediaPlaylist::parse`] files it, or the
/// playlist-level `extra_tags`).
fn has_program_date_time(base: &MediaPlaylist) -> bool {
    base.extra_tags.iter().any(|t| t.starts_with(PDT_TAG))
        || base.segments.iter().any(|s| {
            s.program_date_time.is_some() || s.pre_tags.iter().any(|t| t.starts_with(PDT_TAG))
        })
}

/// Clone `base` and append `active`'s rendered tag line (if any) to
/// [`MediaPlaylist::extra_tags`] — the per-session playlist for one viewer.
/// `base` is otherwise untouched: SSAI needs no per-viewer copy of the media
/// itself (issue #929 design decision), only of this one tag line.
///
/// Fallible (issue #1140 / audit r14-SSAI-W1): an ad-decision-supplied value
/// that fails [`InterstitialDateRange::to_tag_line`]'s validation is an
/// error from this entry point, not a line silently dropped or injected.
/// Also [`Error::MissingProgramDateTime`] when `active` is `Some` but
/// `base` has no `EXT-X-PROGRAM-DATE-TIME` (RFC 8216bis §4.4.5.1; audit
/// r14-SSAI-W3, issue #1125).
///
/// This deep-clones every segment per call; a per-viewer hot path should
/// build one [`SessionPlaylistBase`] per base-playlist reload instead.
pub fn render_session_playlist(
    base: &MediaPlaylist,
    active: Option<&InterstitialDateRange>,
) -> Result<MediaPlaylist> {
    let mut out = base.clone();
    if let Some(dr) = active {
        if !has_program_date_time(base) {
            return Err(Error::MissingProgramDateTime);
        }
        out.extra_tags.push(dr.to_tag_line()?);
    }
    Ok(out)
}

/// A base playlist rendered **once**, so each viewer's per-session playlist
/// costs one tag line plus a copy of the text — not a deep clone of every
/// segment and a full re-serialisation per viewer per reload (audit
/// r14-SSAI-O1, issue #1125).
///
/// The tag line is spliced in immediately before the first `#EXT-X-PART:` or
/// `#EXTINF:` line, whichever comes first — i.e. before the first segment's
/// part/`EXTINF` group, never between a segment's parts and its `EXTINF` (an
/// `EXT-X-DATERANGE` is not positional within the playlist, RFC 8216bis
/// §4.4.5.1) — or before `#EXT-X-ENDLIST` / at the end when the base has
/// neither.
#[derive(Debug, Clone)]
pub struct SessionPlaylistBase {
    head: String,
    tail: String,
    has_pdt: bool,
}

impl SessionPlaylistBase {
    /// Render `base` once. Errors as [`MediaPlaylist::to_m3u8`].
    pub fn new(base: &MediaPlaylist) -> Result<Self> {
        let text = base.to_m3u8()?;
        // `#EXT-X-PART:` (not `#EXT-X-PART-INF:`) or `#EXTINF:`, first of either.
        let first_group = ["\n#EXT-X-PART:", "\n#EXTINF:"]
            .iter()
            .filter_map(|tag| text.find(tag))
            .min();
        let at = first_group
            .or_else(|| text.rfind("\n#EXT-X-ENDLIST"))
            .map_or(text.len(), |i| i + 1);
        let (head, tail) = text.split_at(at);
        Ok(SessionPlaylistBase {
            head: head.to_string(),
            tail: tail.to_string(),
            has_pdt: has_program_date_time(base),
        })
    }

    /// The viewer-independent playlist text (no break).
    #[cfg(test)]
    pub(crate) fn render_plain(&self) -> String {
        let mut out = String::with_capacity(self.head.len() + self.tail.len());
        out.push_str(&self.head);
        out.push_str(&self.tail);
        out
    }

    /// Append one viewer's playlist to `out`: the base text, with
    /// `active`'s tag line spliced in. Errors as [`render_session_playlist`];
    /// on error nothing is appended.
    pub fn render_into(
        &self,
        out: &mut String,
        active: Option<&InterstitialDateRange>,
    ) -> Result<()> {
        let line = match active {
            Some(dr) => {
                if !self.has_pdt {
                    return Err(Error::MissingProgramDateTime);
                }
                Some(dr.to_tag_line()?)
            }
            None => None,
        };
        out.push_str(&self.head);
        if let Some(line) = line {
            out.push_str(&line);
            out.push('\n');
        }
        out.push_str(&self.tail);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Error;
    use alloc::format;

    fn test_limits() -> broadcast_hls::limits::Limits {
        broadcast_hls::limits::Limits::for_profile(broadcast_core::Profile::Headend)
            .with_max_playlist_bytes(4 << 20)
            .with_max_segments(1_000_000)
            .with_max_segment_bytes(64 << 20)
    }

    const TAG: &str = "#EXT-X-DATERANGE:";
    use alloc::vec;
    use broadcast_hls::{DecimalSeconds, MediaSegment};

    fn sample() -> InterstitialDateRange {
        let mut decision = AdBreakDecision::single_asset("ad1", "http://example.com/ad1.m3u8");
        decision.resume_offset = Some(0.0);
        decision.restrict = vec![RestrictMode::Skip, RestrictMode::Jump];
        InterstitialDateRange::from_decision(&decision, "2020-01-02T21:55:44.000Z", Some(15.0))
    }

    #[test]
    fn tag_line_matches_the_spec_example_shape() {
        // Appendix D §D.6 example, reproduced with this crate's own types.
        let line = sample().to_tag_line().unwrap();
        assert!(line.starts_with(TAG));
        assert!(line.contains(r#"CLASS="com.apple.hls.interstitial""#));
        assert!(line.contains(r#"X-ASSET-URI="http://example.com/ad1.m3u8""#));
        assert!(line.contains("X-RESUME-OFFSET=0"));
        assert!(line.contains(r#"X-RESTRICT="SKIP,JUMP""#));
    }

    #[test]
    fn tag_line_round_trips() {
        let dr = sample();
        let line = dr.to_tag_line().unwrap();
        let back = InterstitialDateRange::parse_tag_line(&line).unwrap();
        assert_eq!(back, dr);
    }

    #[test]
    fn asset_list_variant_round_trips() {
        let mut decision = AdBreakDecision::single_asset("ad2", "http://example.com/adv.json");
        decision.asset = AssetSource::List("http://example.com/adv.json".to_string());
        decision.playout_limit = Some(20.0);
        decision.snap = vec![SnapMode::Out, SnapMode::In];
        let dr =
            InterstitialDateRange::from_decision(&decision, "2020-01-02T21:55:44.000Z", Some(30.0));
        let line = dr.to_tag_line().unwrap();
        assert!(line.contains(r#"X-ASSET-LIST="http://example.com/adv.json""#));
        assert!(line.contains(r#"X-SNAP="OUT,IN""#));
        let back = InterstitialDateRange::parse_tag_line(&line).unwrap();
        assert_eq!(back, dr);
    }

    /// Mutating any field must change the rendered output — the anti-cheat
    /// property a raw-passthrough (source-span-echoing) serializer cannot
    /// satisfy, since an echo can't reflect a mutation it didn't store.
    #[test]
    fn mutating_a_field_changes_the_output() {
        let base = sample();
        let base_line = base.to_tag_line().unwrap();

        let mut mutated = base.clone();
        mutated.id = "different-id".to_string();
        assert_ne!(mutated.to_tag_line().unwrap(), base_line);

        let mut mutated = base.clone();
        mutated.resume_offset = Some(5.0);
        assert_ne!(mutated.to_tag_line().unwrap(), base_line);

        let mut mutated = base.clone();
        mutated.restrict = vec![RestrictMode::Skip];
        assert_ne!(mutated.to_tag_line().unwrap(), base_line);

        let mut mutated = base;
        mutated.asset = AssetSource::Uri("http://example.com/different.m3u8".to_string());
        assert_ne!(mutated.to_tag_line().unwrap(), base_line);
    }

    /// Audit r14-SSAI-W1: a `"`, CR or LF in an ad-decision-supplied value
    /// (here `X-ASSET-URI`) must be rejected, not injected into the
    /// playlist as a broken attribute list or an extra tag line.
    #[test]
    fn to_tag_line_rejects_injection_in_asset_uri() {
        let mut dr = sample();
        dr.asset = AssetSource::Uri("http://example.com/ad1.m3u8\"\r\n#EXT-X-ENDLIST".to_string());
        assert!(matches!(
            dr.to_tag_line().unwrap_err(),
            Error::HlsAttrValue(_)
        ));
    }

    #[test]
    fn to_tag_line_rejects_injection_in_id() {
        let mut dr = sample();
        dr.id = "ad\"1".to_string();
        assert!(matches!(
            dr.to_tag_line().unwrap_err(),
            Error::HlsAttrValue(_)
        ));
    }

    /// Audit r14-SSAI-W4: NaN/infinite/negative durations must be rejected,
    /// never rendered as the bare token `NaN`/`inf`/a negative number.
    #[test]
    fn to_tag_line_rejects_non_finite_and_negative_durations() {
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0] {
            let mut dr = sample();
            dr.duration = Some(bad);
            let err = dr.to_tag_line().unwrap_err();
            assert!(
                matches!(err, Error::HlsAttrValue(_) | Error::InvalidDuration { .. }),
                "duration {bad} should be rejected, got {err:?}"
            );

            if bad != -1.0 {
                let mut dr = sample();
                dr.resume_offset = Some(bad);
                assert!(matches!(
                    dr.to_tag_line().unwrap_err(),
                    Error::InvalidDuration { .. }
                ));
            }

            let mut dr = sample();
            dr.playout_limit = Some(bad);
            assert!(matches!(
                dr.to_tag_line().unwrap_err(),
                Error::InvalidDuration { .. }
            ));
        }
    }

    #[test]
    fn to_tag_line_rejects_unsafe_other_list_tokens() {
        for bad in ["a\"b", "a,b", "a\rb", "a\nb"] {
            let mut dr = sample();
            dr.snap = vec![SnapMode::Other(bad.to_string())];
            assert!(
                matches!(
                    dr.to_tag_line().unwrap_err(),
                    Error::HlsAttrValue(_) | Error::TagParse(_)
                ),
                "snap {bad:?}"
            );
            let mut dr = sample();
            dr.restrict = vec![RestrictMode::Other(bad.to_string())];
            assert!(
                matches!(
                    dr.to_tag_line().unwrap_err(),
                    Error::HlsAttrValue(_) | Error::TagParse(_)
                ),
                "restrict {bad:?}"
            );
        }
        let mut dr = sample();
        dr.snap = vec![SnapMode::Other("X-CUSTOM".to_string())];
        assert!(dr.to_tag_line().is_ok());
    }

    #[test]
    fn snap_and_restrict_lists_trim_tokens_and_drop_empty_ones() {
        let line = sample().to_tag_line().unwrap();
        let with = |attr: &str| {
            let base = line.replace(",X-RESTRICT=\"SKIP,JUMP\"", "");
            format!("{base},{attr}")
        };
        let dr = InterstitialDateRange::parse_tag_line(&with("X-SNAP=\" OUT , IN \"")).unwrap();
        assert_eq!(dr.snap, vec![SnapMode::Out, SnapMode::In]);
        let dr = InterstitialDateRange::parse_tag_line(&with("X-SNAP=\"OUT,\"")).unwrap();
        assert_eq!(dr.snap, vec![SnapMode::Out]);
        let dr =
            InterstitialDateRange::parse_tag_line(&with("X-RESTRICT=\" SKIP , JUMP \"")).unwrap();
        assert_eq!(dr.restrict, vec![RestrictMode::Skip, RestrictMode::Jump]);
        let dr = InterstitialDateRange::parse_tag_line(&with("X-RESTRICT=\"SKIP,\"")).unwrap();
        assert_eq!(dr.restrict, vec![RestrictMode::Skip]);
    }

    #[test]
    fn negative_resume_offset_round_trips() {
        let mut dr = sample();
        dr.resume_offset = Some(-5.0);
        let line = dr.to_tag_line().unwrap();
        assert!(line.contains("X-RESUME-OFFSET=-5"), "{line}");
        let back = InterstitialDateRange::parse_tag_line(&line).unwrap();
        assert_eq!(back.resume_offset, Some(-5.0));
    }

    #[test]
    fn parse_accepts_negative_resume_offset() {
        let s = "#EXT-X-DATERANGE:ID=\"a\",CLASS=\"com.apple.hls.interstitial\",\
                 START-DATE=\"2020-01-02T21:55:44.000Z\",X-ASSET-URI=\"http://x/a\",\
                 X-RESUME-OFFSET=-3";
        let parsed = InterstitialDateRange::parse_tag_line(s).unwrap();
        assert_eq!(parsed.resume_offset, Some(-3.0));
    }

    #[test]
    fn negative_playout_limit_is_still_rejected() {
        let mut dr = sample();
        dr.playout_limit = Some(-1.0);
        assert!(matches!(
            dr.to_tag_line().unwrap_err(),
            Error::InvalidDuration { .. }
        ));
    }

    #[test]
    fn duration_beyond_exact_integer_range_renders_exactly() {
        let mut dr = sample();
        dr.duration = Some(9_223_372_036_854_775_808.0);
        let line = dr.to_tag_line().unwrap();
        assert!(!line.contains("DURATION=9223372036854775807"), "{line}");
        let back = InterstitialDateRange::parse_tag_line(&line).unwrap();
        assert_eq!(back.duration, Some(9_223_372_036_854_775_808.0));
    }

    #[test]
    fn parse_rejects_non_finite_duration() {
        let line = "#EXT-X-DATERANGE:ID=\"x\",CLASS=\"com.apple.hls.interstitial\",\
                     START-DATE=\"2020-01-01T00:00:00Z\",X-ASSET-URI=\"http://x/a.m3u8\",\
                     DURATION=nan";
        assert!(matches!(
            InterstitialDateRange::parse_tag_line(line).unwrap_err(),
            Error::HlsAttrValue(
                broadcast_hls::Error::InvalidDateRange {
                    reason: broadcast_hls::DateRangeError::InvalidDurationValue,
                    ..
                } | broadcast_hls::Error::InvalidDecimalSeconds(_)
            )
        ));
    }

    #[test]
    fn parse_rejects_wrong_or_missing_class() {
        let line = "#EXT-X-DATERANGE:ID=\"x\",START-DATE=\"2020-01-01T00:00:00Z\",\
                     X-ASSET-URI=\"http://x/a.m3u8\"";
        let err = InterstitialDateRange::parse_tag_line(line).unwrap_err();
        assert!(matches!(err, Error::TagParse(_)));
    }

    #[test]
    fn parse_rejects_both_or_neither_asset_source() {
        let both = "#EXT-X-DATERANGE:ID=\"x\",CLASS=\"com.apple.hls.interstitial\",\
                     START-DATE=\"2020-01-01T00:00:00Z\",X-ASSET-URI=\"http://x/a.m3u8\",\
                     X-ASSET-LIST=\"http://x/list.json\"";
        assert!(matches!(
            InterstitialDateRange::parse_tag_line(both).unwrap_err(),
            Error::InvalidAssetSource
        ));

        let neither = "#EXT-X-DATERANGE:ID=\"x\",CLASS=\"com.apple.hls.interstitial\",\
                        START-DATE=\"2020-01-01T00:00:00Z\"";
        assert!(matches!(
            InterstitialDateRange::parse_tag_line(neither).unwrap_err(),
            Error::InvalidAssetSource
        ));
    }

    #[test]
    fn render_session_playlist_appends_only_for_the_active_session() {
        let mut base = MediaPlaylist {
            target_duration: 6,
            ..Default::default()
        };
        base.segments.push(MediaSegment {
            duration: DecimalSeconds::new(6.0).unwrap(),
            uri: "main.ts".to_string(),
            ..Default::default()
        });

        base.segments[0].pre_tags = vec![PDT_LINE.to_string()];

        let dr = sample();
        let with_break = render_session_playlist(&base, Some(&dr)).unwrap();
        let without_break = render_session_playlist(&base, None).unwrap();

        assert!(with_break.to_m3u8().unwrap().contains("X-ASSET-URI"));
        assert!(!without_break.to_m3u8().unwrap().contains("X-ASSET-URI"));
        // The base playlist itself (what every other viewer renders from)
        // is untouched.
        assert!(base.extra_tags.is_empty());
        // Only the tag line differs; the segment list is byte-identical.
        assert_eq!(with_break.segments, without_break.segments);
    }

    const PDT_LINE: &str = "#EXT-X-PROGRAM-DATE-TIME:2020-01-02T21:55:40.000Z";

    fn base_with_segments(n: usize, pdt: bool) -> MediaPlaylist {
        let mut base = MediaPlaylist {
            target_duration: 6,
            ..Default::default()
        };
        for i in 0..n {
            base.segments.push(MediaSegment {
                duration: DecimalSeconds::new(6.0).unwrap(),
                uri: format!("main{i}.ts"),
                pre_tags: if pdt && i == 0 {
                    vec![PDT_LINE.to_string()]
                } else {
                    Vec::new()
                },
                ..Default::default()
            });
        }
        base
    }

    /// Audit r14-SSAI-W3: a DATERANGE needs a PDT in the playlist
    /// (RFC 8216bis §4.4.5.1); both render paths refuse without one, and
    /// accept the PDT wherever the base carries it.
    #[test]
    fn daterange_without_pdt_is_an_error_on_both_paths() {
        let dr = sample();
        let no_pdt = base_with_segments(2, false);
        assert!(matches!(
            render_session_playlist(&no_pdt, Some(&dr)).unwrap_err(),
            Error::MissingProgramDateTime
        ));
        let b = SessionPlaylistBase::new(&no_pdt).unwrap();
        let mut out = String::new();
        assert!(matches!(
            b.render_into(&mut out, Some(&dr)).unwrap_err(),
            Error::MissingProgramDateTime
        ));
        assert!(out.is_empty(), "nothing appended on error");
        // No break requested: no DATERANGE emitted, so no PDT needed.
        assert!(render_session_playlist(&no_pdt, None).is_ok());
        b.render_into(&mut out, None).unwrap();
        assert_eq!(out, no_pdt.to_m3u8().unwrap());

        // PDT as a playlist-level extra tag also satisfies the rule.
        let mut extra = base_with_segments(1, false);
        extra.extra_tags.push(PDT_LINE.to_string());
        assert!(render_session_playlist(&extra, Some(&dr)).is_ok());
        assert!(
            SessionPlaylistBase::new(&extra)
                .unwrap()
                .render_into(&mut String::new(), Some(&dr))
                .is_ok()
        );
    }

    /// The spliced render must contain exactly the base text plus one tag
    /// line, placed before the first EXTINF, and the result must reparse.
    #[test]
    fn session_playlist_base_splices_one_line_before_the_first_extinf() {
        let base = base_with_segments(3, true);
        let dr = sample();
        let plain = base.to_m3u8().unwrap();
        let b = SessionPlaylistBase::new(&base).unwrap();
        assert_eq!(b.render_plain(), plain);

        let mut out = String::new();
        b.render_into(&mut out, Some(&dr)).unwrap();
        let line = dr.to_tag_line().unwrap();
        let expected = plain.replacen("#EXTINF:", &format!("{line}\n#EXTINF:"), 1);
        assert_eq!(out, expected);
        assert_eq!(out.lines().filter(|l| l.starts_with(TAG)).count(), 1);
        let reparsed = MediaPlaylist::parse(&out, &test_limits()).unwrap();
        assert_eq!(reparsed.segments.len(), 3);

        // An injection attempt errors and appends nothing.
        let mut bad = sample();
        bad.asset = AssetSource::Uri("x\"\n#EXT-X-ENDLIST".to_string());
        let mut out2 = String::from("keep");
        assert!(b.render_into(&mut out2, Some(&bad)).is_err());
        assert_eq!(out2, "keep");
    }

    /// A segment-less base with `#EXT-X-ENDLIST` must get the tag before it.
    #[test]
    fn session_playlist_base_without_segments_inserts_before_endlist() {
        let mut base = MediaPlaylist {
            target_duration: 6,
            endlist: true,
            ..Default::default()
        };
        base.extra_tags.push(PDT_LINE.to_string());
        let b = SessionPlaylistBase::new(&base).unwrap();
        let mut out = String::new();
        b.render_into(&mut out, Some(&sample())).unwrap();
        let lines: Vec<&str> = out.lines().collect();
        let n = lines.len();
        assert_eq!(lines[n - 1], "#EXT-X-ENDLIST");
        assert!(lines[n - 2].starts_with(TAG));
    }

    /// An LL-HLS base: the first segment's `EXT-X-PART` lines precede its
    /// `EXTINF`, so the DATERANGE must land before the first PART, not between
    /// a segment's parts and its `EXTINF`.
    #[test]
    fn low_latency_base_gets_the_tag_before_the_first_part() {
        use broadcast_hls::{LowLatencyConfig, PartSpec};
        let mut base = base_with_segments(2, true);
        for seg in &mut base.segments {
            seg.parts = vec![
                PartSpec::new(
                    format!("{}.0.m4s", seg.uri),
                    DecimalSeconds::new(3.0).unwrap(),
                ),
                PartSpec::new(
                    format!("{}.1.m4s", seg.uri),
                    DecimalSeconds::new(3.0).unwrap(),
                ),
            ];
        }
        base.low_latency =
            Some(LowLatencyConfig::default().with_part_target(DecimalSeconds::new(3.0).unwrap()));
        let plain = base.to_m3u8().unwrap();
        let first_part = plain.find("#EXT-X-PART:").expect("the base has parts");
        let first_extinf = plain.find("#EXTINF:").unwrap();
        assert!(
            first_part < first_extinf,
            "premise: parts precede EXTINF\n{plain}"
        );

        let mut out = String::new();
        SessionPlaylistBase::new(&base)
            .unwrap()
            .render_into(&mut out, Some(&sample()))
            .unwrap();
        let tag = out.find(TAG).expect("tag present");
        let part = out.find("#EXT-X-PART:").unwrap();
        let extinf = out.find("#EXTINF:").unwrap();
        assert!(tag < part && part < extinf, "{out}");
        assert_eq!(out.matches(TAG).count(), 1);
        // The PART-INF header line is not mistaken for a part.
        assert!(out.find("#EXT-X-PART-INF").is_none_or(|i| i < tag), "{out}");
        MediaPlaylist::parse(&out, &test_limits()).expect("the spliced LL playlist parses");
    }

    #[test]
    fn parse_tag_line_rejects_malformed_attribute_list_unterminated_quote() {
        let line = "#EXT-X-DATERANGE:ID=\"x";
        assert!(matches!(
            InterstitialDateRange::parse_tag_line(line).unwrap_err(),
            Error::HlsAttrValue(
                broadcast_hls::Error::UnterminatedQuotedString { .. }
                    | broadcast_hls::Error::InvalidAttributeList {
                        reason: broadcast_hls::AttributeListError::UnterminatedQuote,
                        ..
                    }
            )
        ));
    }

    #[test]
    fn parse_tag_line_rejects_malformed_attribute_list_duplicate_key() {
        let line = "#EXT-X-DATERANGE:ID=\"x\",ID=\"y\",CLASS=\"com.apple.hls.interstitial\",START-DATE=\"2020-01-01T00:00:00Z\",X-ASSET-URI=\"http://x/a.m3u8\"";
        assert!(matches!(
            InterstitialDateRange::parse_tag_line(line).unwrap_err(),
            Error::HlsAttrValue(broadcast_hls::Error::DuplicateAttribute { name, .. }) if name == "ID"
        ));
    }

    const LINE_PREFIX: &str = "#EXT-X-DATERANGE:CLASS=\"com.apple.hls.interstitial\",START-DATE=\"2020-01-02T21:55:44.000Z\",X-ASSET-URI=\"https://x/a.m3u8\"";

    #[test]
    fn parse_rejects_an_unquoted_id_and_a_quoted_duration() {
        for extra in [",ID=ad1", ",ID=\"ad1\",DURATION=\"15\""] {
            let line = alloc::format!("{LINE_PREFIX}{extra}");
            assert!(
                matches!(
                    InterstitialDateRange::parse_tag_line(&line),
                    Err(Error::HlsAttrValue(
                        broadcast_hls::Error::InvalidDateRange {
                            reason: broadcast_hls::DateRangeError::WrongAttributeKind
                                | broadcast_hls::DateRangeError::InvalidDurationValue,
                            ..
                        }
                    ))
                ),
                "{line}"
            );
        }
        let ok = alloc::format!("{LINE_PREFIX},ID=\"ad1\",DURATION=15");
        assert!(InterstitialDateRange::parse_tag_line(&ok).is_ok());
    }

    #[test]
    fn unknown_snap_and_restrict_identifiers_round_trip_byte_identical() {
        let line = alloc::format!(
            "{LINE_PREFIX},ID=\"ad1\",X-SNAP=\"OUT,SIDEWAYS\",X-RESTRICT=\"SKIP,TELEPORT\""
        );
        let parsed = InterstitialDateRange::parse_tag_line(&line).unwrap();
        assert_eq!(parsed.snap[1], SnapMode::Other("SIDEWAYS".to_string()));
        let again = parsed.to_tag_line().unwrap();
        let reparsed = InterstitialDateRange::parse_tag_line(&again).unwrap();
        assert_eq!(reparsed, parsed);
        assert!(again.contains("X-SNAP=\"OUT,SIDEWAYS\""), "{again}");
        assert!(again.contains("X-RESTRICT=\"SKIP,TELEPORT\""), "{again}");
    }
}
