//! CPIX → CENC stage facts (DASH-IF CPIX 2.3 §5.2.13.1).
//!
//! This module converts a document whose content keys are already decrypted
//! (or one plus a document key and recipient index) into the per-track values
//! [`CencEncryptStage::new`](crate::CencEncryptStage::new) needs, a [`KeyMap`]
//! for decryption, and the `pssh` boxes the document's DRM systems carry.
//!
//! Filters of the same type on one rule are OR'd; different filter types on
//! one rule are AND'd. `ContentKeyUsageRule@intendedTrackType` is descriptive
//! only and never matches a track. A rule with an unevaluable constraint does
//! not map its key.
//!
//! `ContentKeyPeriod` filters are not carried: a track that needs one is
//! refused with [`Error::CpixKeyRotationNotCarried`], while the key map still
//! holds every content key.

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

use broadcast_core::cenc::CencScheme;
use broadcast_cpix::model::{
    AudioFilter, BitrateFilter, CpixDocument, DecryptedKey, SecretValue, UsageRule, VideoFilter,
};
use isobmff::cenc::ProtectionSystemSpecificHeaderBox;
use quick_xml::Reader;
use quick_xml::events::{BytesStart, Event};

use crate::cenc_decrypt::KeyMap;
use crate::error::Error;
use crate::{CodecConfig, TrackSpec};

const KEY_LEN: usize = isobmff::cenc::KEY_LEN;
const DOCUMENT_KEY_LEN: usize = 32;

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
    /// The protection scheme named by `ContentKey@commonEncryptionScheme`.
    pub scheme: CencScheme,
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
            scheme: content.common_encryption_scheme.unwrap_or(CencScheme::Cenc),
            iv: content.explicit_iv,
            pssh: pssh_for_kid(doc, &kid)?,
        });
    }
    Ok(CpixCencPlan { tracks, keys: map })
}

/// Decrypt the document's content keys for one recipient and select one key
/// per track.
///
/// `document_key` is the key the caller unwrapped from
/// `DeliveryData/DocumentKey`; `recipient_index` selects the recipient whose
/// MAC key is used. A document with `DeliveryData` and encrypted content keys
/// has an RSA-wrapped MAC key this function cannot unwrap: use
/// [`plan_with_mac_key`] with the real document and MAC keys instead. Passing
/// placeholder keys is refused with
/// [`Error::CpixEncryptedKeysNeedMacKey`] rather than producing invalid keys.
///
/// # Errors
/// [`Error::CpixEncryptedKeysNeedMacKey`],
/// [`Error::CpixDecryptionFailed`], or errors from [`plan_from_keys`].
pub fn plan(
    doc: &CpixDocument,
    recipient_index: usize,
    document_key: &[u8; DOCUMENT_KEY_LEN],
    facts: &[TrackFacts],
) -> Result<CpixCencPlan, Error> {
    if !doc.delivery_data().is_empty()
        && doc
            .content_keys()
            .iter()
            .any(|key| matches!(key.data.secret, Some(SecretValue::Encrypted { .. })))
    {
        return Err(Error::CpixEncryptedKeysNeedMacKey);
    }
    plan_with_mac_key(doc, recipient_index, document_key, None, facts)
}

/// Like [`plan`], with the recipient's MAC key already unwrapped from its
/// RSA-OAEP `MACMethod/Key` by the caller.
///
/// # Errors
/// [`Error::CpixDecryptionFailed`] or errors from [`plan_from_keys`].
pub fn plan_with_mac_key(
    doc: &CpixDocument,
    recipient_index: usize,
    document_key: &[u8; DOCUMENT_KEY_LEN],
    mac_key: Option<&[u8]>,
    facts: &[TrackFacts],
) -> Result<CpixCencPlan, Error> {
    let keys =
        broadcast_cpix::crypto::decrypt_content_key(doc, recipient_index, document_key, mac_key)
            .map_err(|err| Error::CpixDecryptionFailed {
                detail: err.to_string(),
            })?;
    plan_from_keys(doc, &keys, facts)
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
        if found.is_some() {
            return Err(Error::CpixAmbiguousKey);
        }
        found = Some(kid);
    }
    found.ok_or(Error::CpixNoKeyForTrack { track: track_index })
}

fn rule_matches(rule: &UsageRule, facts: &TrackFacts) -> Result<bool, Error> {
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
            && let Some(bytes) = pssh_from_protection_data(data)
        {
            out.push(
                ProtectionSystemSpecificHeaderBox::parse_box(&bytes)
                    .map_err(|_| Error::CpixPssh)?,
            );
        }
    }
    Ok(out)
}

/// Extract a base64 `pssh` from a `ContentProtectionData` XML fragment with a
/// bounded quick-xml event parser (no DOM tree, no string scanning).
fn pssh_from_protection_data(xml: &[u8]) -> Option<Vec<u8>> {
    let mut reader = Reader::from_reader(xml);
    reader.config_mut().expand_empty_elements = true;
    // Namespaces declared on any start tag are recorded, so a prefixed `pssh`
    // is only accepted when its prefix is actually bound in the fragment.
    let mut namespaces: Vec<String> = Vec::new();
    let mut in_pssh = false;
    let mut text = String::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(start)) => {
                collect_namespaces(&start, &mut namespaces);
                if !in_pssh && is_pssh(&start, &namespaces) {
                    in_pssh = true;
                }
            }
            Ok(Event::Text(bytes)) if in_pssh => {
                text.push_str(bytes.as_ref());
            }
            Ok(Event::CData(bytes)) if in_pssh => {
                text.push_str(bytes.as_ref());
            }
            Ok(Event::End(end)) if in_pssh && end.local_name().as_ref() == "pssh" => break,
            Ok(Event::Eof) | Err(_) => return None,
            _ => {}
        }
    }
    broadcast_common::base64::base64_decode_strict(text.trim()).ok()
}

fn collect_namespaces(start: &BytesStart<'_>, namespaces: &mut Vec<String>) {
    for attr in start.attributes().flatten() {
        let key = attr.key.into_inner();
        let prefix: &str = if key == "xmlns" {
            ""
        } else if let Some(rest) = key.strip_prefix("xmlns:") {
            rest
        } else {
            continue;
        };
        if !namespaces.iter().any(|bound| bound == prefix) {
            namespaces.push(prefix.to_string());
        }
    }
}

/// Match `pssh` by local name, honouring any declared namespace prefix.
fn is_pssh(start: &BytesStart<'_>, namespaces: &[String]) -> bool {
    start.local_name().as_ref() == "pssh"
        && start.name().prefix().is_none_or(|prefix| {
            namespaces
                .iter()
                .any(|bound| bound.as_str() == prefix.as_ref())
        })
}
