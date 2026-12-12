//! The objects of an Interface-2 ingest: file extension to MIME type.
//!
//! DASH-IF Live Media Ingest v1.3 §7.1.2 items 6-7 and Table 6
//! (`private/specs-verified/dash/dashif-ingest/dashif-live-media-ingest-v1.3.md`),
//! §7.2.1 (DASH) and §7.3.1 (HLS); the HLS playlist media types are also
//! those of RFC 8216 §4 (`private/specs-verified/ietf/specs/ietf_rfc8216_hls.txt`).

use broadcast_core::impl_spec_display;

/// Table 6: `application/x-mpegURL`, the first media type of `.m3u8`.
pub const MIME_M3U8: &str = "application/x-mpegURL";
/// Table 6: `vnd.apple.mpegURL`, the second media type of `.m3u8`, as the
/// table spells it.
const MIME_M3U8_TABLE6_ALT: &str = "vnd.apple.mpegURL";
/// RFC 8216 §4: `application/vnd.apple.mpegurl`.
const MIME_M3U8_RFC8216: &str = "application/vnd.apple.mpegurl";
/// RFC 8216 §4: `audio/mpegurl`.
const MIME_M3U8_RFC8216_AUDIO: &str = "audio/mpegurl";
/// Table 6: `.mpd`.
pub const MIME_MPD: &str = "application/dash+xml";
/// Table 6: `.cmfv`, `.mp4`, `.m4v`, `.init`, `.header`.
pub const MIME_VIDEO_MP4: &str = "video/mp4";
/// Table 6: `.cmfa`, `.m4a`.
pub const MIME_AUDIO_MP4: &str = "audio/mp4";
/// Table 6: `.cmft`, `.cmfm`, `.mp4`.
pub const MIME_APPLICATION_MP4: &str = "application/mp4";
/// Table 6: `.m4s`.
pub const MIME_ISO_SEGMENT: &str = "video/iso.segment";
/// Table 6: `.key`.
pub const MIME_KEY: &str = "application/octet-stream";
/// `.ts`: Table 6 names no media type; the Apple HLS Authoring
/// Specification item 10.4 recommends `video/mp2t`
/// (`private/specs-verified/hls/apple/hls-authoring-spec.md`).
pub const MIME_MP2T: &str = "video/mp2t";

const M3U8_TYPES: [&str; 4] = [
    MIME_M3U8,
    MIME_M3U8_TABLE6_ALT,
    MIME_M3U8_RFC8216,
    MIME_M3U8_RFC8216_AUDIO,
];
const MPD_TYPES: [&str; 1] = [MIME_MPD];
const VIDEO_MP4_TYPES: [&str; 1] = [MIME_VIDEO_MP4];
const AUDIO_MP4_TYPES: [&str; 1] = [MIME_AUDIO_MP4];
const APPLICATION_MP4_TYPES: [&str; 1] = [MIME_APPLICATION_MP4];
const MP4_TYPES: [&str; 2] = [MIME_VIDEO_MP4, MIME_APPLICATION_MP4];
const ISO_SEGMENT_TYPES: [&str; 1] = [MIME_ISO_SEGMENT];
const KEY_TYPES: [&str; 1] = [MIME_KEY];
const TS_TYPES: [&str; 1] = [MIME_MP2T];

/// The file extension of an Interface-2 object (Table 6, §7.3.1 item 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Extension {
    /// `.m3u8`, an HLS playlist (§7.3.1 item 1).
    M3u8,
    /// `.mpd`, a DASH manifest (§7.2.1 item 1).
    Mpd,
    /// `.cmfv`, a CMAF video object.
    Cmfv,
    /// `.cmfa`, a CMAF audio object.
    Cmfa,
    /// `.cmft`, a CMAF text object.
    Cmft,
    /// `.cmfm`, a CMAF metadata object.
    Cmfm,
    /// `.mp4`, an ISOBMFF object.
    Mp4,
    /// `.m4v`, an ISOBMFF video object.
    M4v,
    /// `.m4a`, an ISOBMFF audio object.
    M4a,
    /// `.m4s`, an ISOBMFF media segment.
    M4s,
    /// `.init`, an initialization segment (§7.1.2 item 6).
    Init,
    /// `.header`, an ISOBMFF header.
    Header,
    /// `.key`, an HLS key file (§7.3.1 item 2).
    Key,
    /// `.ts`, an MPEG-2 TS segment, HLS only (§7.3.1 item 3), typed
    /// [`MIME_MP2T`].
    Ts,
}

impl Extension {
    /// The extension of the last path segment of `path`, compared without
    /// regard to ASCII case; `None` when it is not one Table 6 or §7.3.1
    /// names.
    #[must_use]
    pub fn of_path(path: &str) -> Option<Self> {
        let file = path.rsplit('/').next()?;
        let (_, ext) = file.rsplit_once('.')?;
        Self::ALL
            .iter()
            .copied()
            .find(|candidate| candidate.name().eq_ignore_ascii_case(ext))
    }

    const ALL: [Extension; 14] = [
        Extension::M3u8,
        Extension::Mpd,
        Extension::Cmfv,
        Extension::Cmfa,
        Extension::Cmft,
        Extension::Cmfm,
        Extension::Mp4,
        Extension::M4v,
        Extension::M4a,
        Extension::M4s,
        Extension::Init,
        Extension::Header,
        Extension::Key,
        Extension::Ts,
    ];

    /// The extension without its dot.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Extension::M3u8 => "m3u8",
            Extension::Mpd => "mpd",
            Extension::Cmfv => "cmfv",
            Extension::Cmfa => "cmfa",
            Extension::Cmft => "cmft",
            Extension::Cmfm => "cmfm",
            Extension::Mp4 => "mp4",
            Extension::M4v => "m4v",
            Extension::M4a => "m4a",
            Extension::M4s => "m4s",
            Extension::Init => "init",
            Extension::Header => "header",
            Extension::Key => "key",
            Extension::Ts => "ts",
        }
    }

    /// The media types permitted with this extension: Table 6's, for
    /// `.m3u8` also RFC 8216 §4's, for `.ts` [`MIME_MP2T`].
    #[must_use]
    pub fn media_types(&self) -> &'static [&'static str] {
        match self {
            Extension::M3u8 => &M3U8_TYPES,
            Extension::Mpd => &MPD_TYPES,
            Extension::Cmfv | Extension::M4v | Extension::Init | Extension::Header => {
                &VIDEO_MP4_TYPES
            }
            Extension::Cmfa | Extension::M4a => &AUDIO_MP4_TYPES,
            Extension::Cmft | Extension::Cmfm => &APPLICATION_MP4_TYPES,
            Extension::Mp4 => &MP4_TYPES,
            Extension::M4s => &ISO_SEGMENT_TYPES,
            Extension::Key => &KEY_TYPES,
            Extension::Ts => &TS_TYPES,
        }
    }

    /// Whether `content_type` (parameters after `;` ignored, compared
    /// without regard to ASCII case) is one this extension permits.
    #[must_use]
    pub fn permits(&self, content_type: &str) -> bool {
        self.served_type(content_type).is_some()
    }

    /// The media type an object sent as `content_type` is served with, or
    /// `None` when the type is not permitted. The served type is always this
    /// crate's own spelling, never the client's: a playlist is served as
    /// RFC 8216 §4's `application/vnd.apple.mpegurl` whichever permitted
    /// spelling it was sent with.
    #[must_use]
    pub fn served_type(&self, content_type: &str) -> Option<&'static str> {
        let essence = content_type
            .split(';')
            .next()
            .unwrap_or(content_type)
            .trim();
        let matched = self
            .media_types()
            .iter()
            .copied()
            .find(|t| t.eq_ignore_ascii_case(essence))?;
        Some(match self {
            Extension::M3u8 => self.default_type(),
            _ => matched,
        })
    }

    /// The media type an object sent without `Content-Type` is served with.
    #[must_use]
    pub fn default_type(&self) -> &'static str {
        match self {
            Extension::M3u8 => MIME_M3U8_RFC8216,
            Extension::Mpd => MIME_MPD,
            Extension::Cmfv
            | Extension::M4v
            | Extension::Init
            | Extension::Header
            | Extension::Mp4 => MIME_VIDEO_MP4,
            Extension::Cmfa | Extension::M4a => MIME_AUDIO_MP4,
            Extension::Cmft | Extension::Cmfm => MIME_APPLICATION_MP4,
            Extension::M4s => MIME_ISO_SEGMENT,
            Extension::Key => MIME_KEY,
            Extension::Ts => MIME_MP2T,
        }
    }

    /// What the object is to the presentation.
    #[must_use]
    pub fn role(&self) -> ObjectRole {
        match self {
            Extension::M3u8 | Extension::Mpd => ObjectRole::Manifest,
            Extension::Key => ObjectRole::Key,
            _ => ObjectRole::Media,
        }
    }
}

impl_spec_display!(Extension);

/// The role of an Interface-2 object (§3 terminology: manifest objects and
/// media objects; §7.3.3 key files).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ObjectRole {
    /// A DASH MPD or an HLS playlist.
    Manifest,
    /// A segment or initialization segment.
    Media,
    /// An HLS key file.
    Key,
}

impl ObjectRole {
    /// The lowercase role label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            ObjectRole::Manifest => "manifest",
            ObjectRole::Media => "media",
            ObjectRole::Key => "key",
        }
    }
}

impl_spec_display!(ObjectRole);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_table6_extension_is_recognised_without_regard_to_case() {
        for ext in Extension::ALL {
            let path = format!("/live/a.{}", ext.name().to_ascii_uppercase());
            assert_eq!(Extension::of_path(&path), Some(ext));
        }
        assert_eq!(Extension::of_path("/live/a.webm"), None);
        assert_eq!(Extension::of_path("/live/noext"), None);
        assert_eq!(Extension::of_path("/live.d/noext"), None);
    }

    #[test]
    fn table6_media_types_are_enforced_per_extension() {
        assert!(Extension::M4s.permits("video/iso.segment"));
        assert!(!Extension::M4s.permits("video/mp4"));
        assert!(Extension::Mp4.permits("application/mp4"));
        assert!(Extension::Mp4.permits("Video/MP4; codecs=\"avc1\""));
        assert!(!Extension::Cmfa.permits("video/mp4"));
        assert!(Extension::Init.permits("video/mp4"));
        assert!(Extension::Mpd.permits("application/dash+xml"));
        assert!(!Extension::Mpd.permits("text/xml"));
        assert!(Extension::M3u8.permits("application/x-mpegURL"));
        assert!(Extension::M3u8.permits("application/vnd.apple.mpegurl"));
        assert!(Extension::M3u8.permits("vnd.apple.mpegURL"));
        assert!(!Extension::M3u8.permits("text/plain"));
        assert!(Extension::Key.permits("application/octet-stream"));
        assert!(Extension::Ts.permits("video/mp2t"));
        assert!(!Extension::Ts.permits("text/html"));
        assert_eq!(
            Extension::M3u8.served_type("vnd.apple.mpegURL"),
            Some("application/vnd.apple.mpegurl")
        );
        assert_eq!(
            Extension::Mp4.served_type("application/mp4"),
            Some("application/mp4")
        );
        for ext in Extension::ALL {
            assert!(ext.media_types().contains(&ext.default_type()), "{ext}");
        }
    }

    #[test]
    fn roles_follow_the_object_kinds() {
        assert_eq!(Extension::Mpd.role(), ObjectRole::Manifest);
        assert_eq!(Extension::M3u8.role(), ObjectRole::Manifest);
        assert_eq!(Extension::Key.role(), ObjectRole::Key);
        assert_eq!(Extension::Init.role(), ObjectRole::Media);
        assert_eq!(Extension::Ts.role(), ObjectRole::Media);
    }
}
