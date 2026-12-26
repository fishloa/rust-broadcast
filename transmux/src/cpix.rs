//! CPIX → CENC stage facts (DASH-IF CPIX 2.3 §5.2.13.1).
//!
//! This module converts a document whose content keys are already decrypted
//! (or one plus `Option<&DeliveryKeys>` for one recipient — `None` only for a
//! clear document) into the
//! per-track values [`CencEncryptStage::new`](crate::CencEncryptStage::new)
//! needs, a [`KeyMap`] for decryption, and the `pssh` boxes the document's DRM
//! systems carry.
//!
//! Filters of the same type on one rule are OR'd; different filter types on
//! one rule are AND'd (DASH-IF CPIX 2.3 §5.2.13.1). Multiple rules naming the
//! same key also OR. `ContentKeyUsageRule@intendedTrackType` is descriptive
//! only and never matches a track. A rule with an unrecognised child filter or
//! an unevaluable constraint does not map its key.
//!
//! `ContentKeyPeriod` filters are not carried: a track that needs one is
//! refused with [`Error::CpixKeyRotationNotCarried`], while the key map still
//! holds every content key.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use broadcast_common::xml::{Elem, Namespace, read_tree};
use broadcast_common::xml_chars::XmlLimits;
use broadcast_core::cenc::CencScheme;
use broadcast_cpix::model::{
    AudioFilter, BitrateFilter, CpixDocument, DecryptedKey, UsageRule, VideoFilter,
};
use broadcast_cpix::{DeliveryKeys, TrustedTransport};
use isobmff::cenc::ProtectionSystemSpecificHeaderBox;

use crate::cenc_decrypt::KeyMap;
use crate::error::Error;
use crate::{CodecConfig, TrackSpec};

const KEY_LEN: usize = isobmff::cenc::KEY_LEN;
const SYNTHETIC_PSSH_WRAPPER_LEN: usize = 64;

/// Namespaces relevant to the `ContentProtectionData` fragment: only the CENC
/// namespace is accepted for the embedded `pssh` element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
enum Ns {
    None,
    Cenc,
    Other,
}

impl Namespace for Ns {
    const TARGET: Self = Self::Cenc;
    const NONE: Self = Self::None;

    fn classify(uri: &str) -> Self {
        if uri == "urn:mpeg:cenc:2013" {
            Self::Cenc
        } else {
            Self::Other
        }
    }

    fn keeps_uri(self) -> bool {
        false
    }
}

/// Media-kind and codec facts a CPIX usage rule matches against.
///
/// A caller with a [`TrackSpec`] uses [`TrackFacts::from_track`]; a caller with
/// an explicit bitrate or label uses [`TrackFacts::new`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct TrackFacts {
    /// `true` for a video track, `false` for an audio track.
    pub video: bool,
    /// Coded width × coded height for video, or `None` when unknown.
    pub pixels: Option<u64>,
    /// Whether the video is HDR, when known.
    pub hdr: Option<bool>,
    /// Whether the video is WCG, when known.
    pub wcg: Option<bool>,
    /// Nominal frame rate, when known (exclusive minimum, inclusive maximum).
    pub fps: Option<u64>,
    /// Channel count for audio, when known.
    pub channels: Option<u64>,
    /// Nominal bitrate in bits per second, when known.
    pub bitrate: Option<u64>,
    /// Pre-agreed labels carried by the samples, matched by `LabelFilter`.
    pub labels: Vec<String>,
}

impl TrackFacts {
    /// Build explicit track facts. Every unknown field stays `None`.
    #[must_use]
    pub fn new(video: bool) -> Self {
        Self {
            video,
            pixels: None,
            hdr: None,
            wcg: None,
            fps: None,
            channels: None,
            bitrate: None,
            labels: Vec::new(),
        }
    }

    /// Derive the facts a CPIX filter can evaluate from a track's codec config.
    /// `TrackSpec` carries neither a bitrate nor a label; the caller supplies
    /// those through the `with_*` setters when the rule set needs them.
    #[must_use]
    pub fn from_track(track: &TrackSpec) -> Self {
        let mut facts = Self::new(matches!(
            track.config,
            CodecConfig::Avc { .. }
                | CodecConfig::Hevc { .. }
                | CodecConfig::Vvc { .. }
                | CodecConfig::Av1 { .. }
                | CodecConfig::Vp9 { .. }
                | CodecConfig::Mpeg2Video { .. }
        ));
        match &track.config {
            CodecConfig::Avc { width, height, .. }
            | CodecConfig::Hevc { width, height, .. }
            | CodecConfig::Vvc { width, height, .. }
            | CodecConfig::Av1 { width, height, .. }
            | CodecConfig::Vp9 { width, height, .. } => {
                facts.pixels = u64::from(*width).checked_mul(u64::from(*height));
            }
            _ => {}
        }
        facts.channels = track.config.channels_with_lfe().map(u64::from);
        facts.bitrate = track.config.nominal_bitrate().map(u64::from);
        facts
    }

    /// Replace the nominal bitrate in bits per second.
    #[must_use]
    pub fn with_bitrate(mut self, bitrate: u64) -> Self {
        self.bitrate = Some(bitrate);
        self
    }

    /// Replace the frame rate.
    #[must_use]
    pub fn with_fps(mut self, fps: u64) -> Self {
        self.fps = Some(fps);
        self
    }

    /// Replace the coded pixel count (width × height) for video.
    #[must_use]
    pub fn with_pixels(mut self, pixels: u64) -> Self {
        self.pixels = Some(pixels);
        self
    }

    /// Replace the HDR flag.
    #[must_use]
    pub fn with_hdr(mut self, hdr: bool) -> Self {
        self.hdr = Some(hdr);
        self
    }

    /// Replace the WCG flag.
    #[must_use]
    pub fn with_wcg(mut self, wcg: bool) -> Self {
        self.wcg = Some(wcg);
        self
    }

    /// Replace the pre-agreed sample labels.
    #[must_use]
    pub fn with_labels(mut self, labels: Vec<String>) -> Self {
        self.labels = labels;
        self
    }

    /// Replace the audio channel count.
    #[must_use]
    pub fn with_channels(mut self, channels: u64) -> Self {
        self.channels = Some(channels);
        self
    }
}

/// One content key selected for a track, ready to configure CENC stages.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CpixTrackKey {
    /// The key identifier naming this key in samples and `pssh` boxes.
    pub kid: [u8; KEY_LEN],
    /// The clear 16-byte AES-128 content key for `CencEncryptStage::new`.
    pub key: [u8; KEY_LEN],
    /// The protection scheme named by `ContentKey@commonEncryptionScheme`;
    /// `None` when the document leaves the choice to the caller.
    pub scheme: Option<CencScheme>,
    /// The constant IV from `ContentKey@explicitIV`, if the document states one.
    pub iv: Option<[u8; KEY_LEN]>,
    /// The `pssh` boxes signalled for this key by the document's DRMSystems.
    pub pssh: Vec<ProtectionSystemSpecificHeaderBox>,
}

/// The result of a CPIX → CENC conversion.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CpixCencPlan {
    /// Per-track selections, in the same order as the supplied track facts.
    pub tracks: Vec<CpixTrackKey>,
    /// Every content key in the document, keyed by KID, for decryption.
    pub keys: KeyMap,
}

impl fmt::Debug for CpixTrackKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CpixTrackKey")
            .field("kid", &self.kid)
            .field("key", &"<redacted>")
            .field("scheme", &self.scheme)
            .field("iv", &self.iv)
            .field("pssh_count", &self.pssh.len())
            .finish()
    }
}

impl fmt::Debug for CpixCencPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CpixCencPlan")
            .field("tracks", &self.tracks)
            .field("keys", &self.keys)
            .finish()
    }
}

/// Build a [`KeyMap`] from keys already decrypted by the caller.
///
/// # Errors
/// [`Error::CpixKeyLength`] when a content key has the wrong length.
pub fn key_map(keys: &[DecryptedKey]) -> Result<KeyMap, Error> {
    let mut map = KeyMap::new();
    for entry in keys {
        let kid = *entry.kid.as_bytes();
        let bytes = entry.key.as_bytes();
        let key: [u8; KEY_LEN] = bytes
            .try_into()
            .map_err(|_| Error::CpixKeyLength { len: bytes.len() })?;
        map.insert(kid, key);
    }
    Ok(map)
}

/// Select one key per track and build the full result from already-decrypted
/// keys.
///
/// A rule that references `ContentKeyPeriod` filters is not carried; the
/// conversion refuses with [`Error::CpixKeyRotationNotCarried`]. A track whose
/// rule set matches no key, or more than one key, is also refused.
///
/// # Errors
/// Typed errors for ambiguous or missing selections, key rotation, malformed
/// key material, and malformed `pssh` bytes.
pub fn plan_from_keys(
    doc: &CpixDocument,
    keys: &[DecryptedKey],
    facts: &[TrackFacts],
    xml_limits: &XmlLimits,
) -> Result<CpixCencPlan, Error> {
    let map = key_map(keys)?;
    let mut tracks = Vec::with_capacity(facts.len());
    for (track_index, track) in facts.iter().enumerate() {
        let kid = select_kid(doc, track, track_index)?;
        let content_key = keys
            .iter()
            .find(|entry| entry.kid.as_bytes() == &kid)
            .ok_or(Error::CpixNoKeyForTrack { track: track_index })?;
        let key_bytes: [u8; KEY_LEN] =
            content_key
                .key
                .as_bytes()
                .try_into()
                .map_err(|_| Error::CpixKeyLength {
                    len: content_key.key.as_bytes().len(),
                })?;
        let content = doc
            .content_keys()
            .iter()
            .find(|entry| entry.kid == content_key.kid)
            .ok_or(Error::CpixNoKeyForTrack { track: track_index })?;
        tracks.push(CpixTrackKey {
            kid,
            key: key_bytes,
            scheme: content.common_encryption_scheme,
            iv: content.explicit_iv,
            pssh: pssh_for_kid(doc, &kid, xml_limits)?,
        });
    }
    Ok(CpixCencPlan { tracks, keys: map })
}

/// Decrypt the document's content keys for one recipient and select one key
/// per track.
///
/// `keys` is `Some` with the caller's unwrapped [`DeliveryKeys`] for an
/// encrypted document, and `None` for a clear `PlainValue`-only document when
/// the caller has no keys. [`DeliveryKeys`] holds the *real* document and MAC
/// keys already unwrapped by the caller from the recipient's RSA-OAEP
/// `DocumentKey` and `MACMethod/Key`. No dummy or placeholder key is ever used:
/// a document whose encrypted keys fail MAC or AES checks returns a typed
/// decryption error. `transport` attests an authenticated channel for an
/// required for every document; a recorded signature is not verified here.
///
/// # Errors
/// [`Error::CpixDecryptionFailed`] or errors from [`plan_from_keys`].
pub fn plan(
    doc: &CpixDocument,
    recipient_index: usize,
    keys: Option<&DeliveryKeys>,
    transport: TrustedTransport,
    facts: &[TrackFacts],
    xml_limits: &XmlLimits,
) -> Result<CpixCencPlan, Error> {
    let decrypted =
        broadcast_cpix::crypto::decrypt_content_key(doc, recipient_index, keys, transport)
            .map_err(|err| Error::CpixDecryptionFailed {
                source: crate::error::CpixCryptoSource::new(err),
            })?;
    plan_from_keys(doc, &decrypted, facts, xml_limits)
}

fn select_kid(
    doc: &CpixDocument,
    facts: &TrackFacts,
    track_index: usize,
) -> Result<[u8; KEY_LEN], Error> {
    let mut found: Option<[u8; KEY_LEN]> = None;
    for rule in doc.usage_rules() {
        if !rule_matches(rule, facts)? {
            continue;
        }
        let kid = *rule.kid.as_bytes();
        match found {
            None => found = Some(kid),
            Some(first) if first == kid => {}
            Some(first) => {
                // CPIX 2.3 §5.2.13.1: the document is invalid only when the
                // context matches more than one *different* content key.
                return Err(Error::CpixAmbiguousKey {
                    track: track_index,
                    first,
                    conflicting: kid,
                });
            }
        }
    }
    found.ok_or(Error::CpixNoKeyForTrack { track: track_index })
}

fn rule_matches(rule: &UsageRule, facts: &TrackFacts) -> Result<bool, Error> {
    // CPIX 2.3 §5.2.13.1: an unrecognised filter child makes the whole rule
    // unusable. It must neither map its own key nor broaden another rule.
    if !rule.unknown_filters.is_empty() {
        return Ok(false);
    }
    if !rule.label_filters.is_empty()
        && !rule
            .label_filters
            .iter()
            .any(|filter| facts.labels.iter().any(|label| label == &filter.label))
    {
        return Ok(false);
    }
    if !rule.video_filters.is_empty() || !rule.audio_filters.is_empty() {
        let media_matches = if facts.video {
            rule.audio_filters.is_empty()
                && rule
                    .video_filters
                    .iter()
                    .any(|filter| video_matches(filter, facts))
        } else {
            rule.video_filters.is_empty()
                && rule
                    .audio_filters
                    .iter()
                    .any(|filter| audio_matches(filter, facts))
        };
        if !media_matches {
            return Ok(false);
        }
    }
    if !rule.bitrate_filters.is_empty() {
        let Some(bitrate) = facts.bitrate else {
            return Ok(false);
        };
        if !rule
            .bitrate_filters
            .iter()
            .any(|filter| bitrate_matches(filter, bitrate))
        {
            return Ok(false);
        }
    }
    // Only refuse once every other filter group matched: a rotation rule that
    // does not apply to this track must not block a valid key.
    if !rule.key_period_filters.is_empty() {
        return Err(Error::CpixKeyRotationNotCarried);
    }
    Ok(true)
}

fn video_matches(filter: &VideoFilter, facts: &TrackFacts) -> bool {
    let Some(pixels) = facts.pixels else {
        return false;
    };
    if filter.min_pixels.is_some_and(|min| pixels < min)
        || filter.max_pixels.is_some_and(|max| pixels > max)
        || filter.hdr.is_some_and(|hdr| Some(hdr) != facts.hdr)
        || filter.wcg.is_some_and(|wcg| Some(wcg) != facts.wcg)
    {
        return false;
    }
    match (filter.min_fps, filter.max_fps, facts.fps) {
        (_, Some(max), Some(fps)) if fps > max => false,
        (Some(min), _, Some(fps)) if fps <= min => false,
        (None, None, None) => true,
        (_, _, None) => false,
        _ => true,
    }
}

fn audio_matches(filter: &AudioFilter, facts: &TrackFacts) -> bool {
    let Some(channels) = facts.channels else {
        return false;
    };
    filter.min_channels.is_none_or(|min| channels >= min)
        && filter.max_channels.is_none_or(|max| channels <= max)
}

fn bitrate_matches(filter: &BitrateFilter, bitrate: u64) -> bool {
    filter.min_bitrate.is_none_or(|min| bitrate >= min)
        && filter.max_bitrate.is_none_or(|max| bitrate <= max)
}

fn pssh_for_kid(
    doc: &CpixDocument,
    kid: &[u8; KEY_LEN],
    xml_limits: &XmlLimits,
) -> Result<Vec<ProtectionSystemSpecificHeaderBox>, Error> {
    let mut out = Vec::new();
    for system in doc
        .drm_systems()
        .iter()
        .filter(|system| system.kid.as_bytes() == kid)
    {
        if let Some(bytes) = system.pssh.as_deref() {
            out.push(
                ProtectionSystemSpecificHeaderBox::parse_box(bytes).map_err(|_| Error::CpixPssh)?,
            );
        } else if let Some(data) = system.content_protection_data.as_deref()
            && let Some(bytes) = pssh_from_protection_data(data, xml_limits)
        {
            out.push(
                ProtectionSystemSpecificHeaderBox::parse_box(&bytes)
                    .map_err(|_| Error::CpixPssh)?,
            );
        }
    }
    Ok(out)
}

/// Extract a base64 `pssh` from a `ContentProtectionData` XML fragment using
/// the shared bounded namespace-aware reader. The element may be nested at any
/// depth, but must be in the CENC namespace `urn:mpeg:cenc:2013` exactly: a
/// local-name match with any prefix (or no namespace) is not accepted.
///
/// `read_tree` requires its document root to be a target-namespace element
/// with a known local name, so the fragment is placed under a synthetic CENC
/// `pssh` root and only its descendants are searched.
fn pssh_from_protection_data(xml: &[u8], xml_limits: &XmlLimits) -> Option<Vec<u8>> {
    fn find_pssh(elem: &Elem<Ns>) -> Option<&Elem<Ns>> {
        if elem.ns == Ns::Cenc && elem.name == "pssh" {
            return Some(elem);
        }
        elem.children.iter().find_map(find_pssh)
    }
    let mut framed = Vec::with_capacity(xml.len() + SYNTHETIC_PSSH_WRAPPER_LEN);
    framed.extend_from_slice(br#"<pssh xmlns="urn:mpeg:cenc:2013">"#);
    framed.extend_from_slice(xml);
    framed.extend_from_slice(b"</pssh>");
    let root = read_tree::<Ns>(&framed, "pssh", xml_limits).ok()?;
    let pssh = root.children.iter().find_map(find_pssh)?;
    broadcast_common::base64::base64_decode_strict(pssh.text().trim()).ok()
}
