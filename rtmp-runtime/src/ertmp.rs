//! Enhanced RTMP (E-RTMP v2) connection signalling: the `connect` command
//! object's capability properties (section "Enhancing NetConnection connect
//! Command") and the `NetConnection.Connect.ReconnectRequest` status
//! (section "Reconnect Request").
//!
//! Spec: `private/specs-verified/rtmp/enhanced/enhanced-rtmp-v2-normative.md`.
//!
//! A client states what it can carry in its `connect` command object
//! (`fourCcList`, `videoFourCcInfoMap`, `audioFourCcInfoMap`, `capsEx`); a
//! server states its own in the `_result` properties. [`EnhancedCaps`] is
//! that property set, read from and written to the AMF0 object, and
//! [`ReconnectRequest`] is the `onStatus` info object a server sends to move
//! a client.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::amf0::Amf0Value;

/// The `fourCcList` property name.
pub const FOURCC_LIST: &str = "fourCcList";
/// The `videoFourCcInfoMap` property name.
pub const VIDEO_FOURCC_INFO_MAP: &str = "videoFourCcInfoMap";
/// The `audioFourCcInfoMap` property name.
pub const AUDIO_FOURCC_INFO_MAP: &str = "audioFourCcInfoMap";
/// The `capsEx` property name.
pub const CAPS_EX: &str = "capsEx";
/// The `code` of a reconnect request ("Reconnect Request").
pub const RECONNECT_REQUEST_CODE: &str = "NetConnection.Connect.ReconnectRequest";
/// The `level` a reconnect request carries ("Reconnect Request").
pub const RECONNECT_REQUEST_LEVEL: &str = "status";
/// The wildcard FourCC: any codec ("Enhancing NetConnection connect
/// Command").
pub const ANY_CODEC: &str = "*";
/// Byte width of a FourCC.
const FOURCC_LEN: usize = 4;

/// A codec key of `fourCcList` or an info map: a FourCC, or the wildcard
/// `"*"` that stands for every codec.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum CodecKey {
    /// `"*"`: any codec.
    Any,
    /// One codec's FourCC.
    FourCc([u8; FOURCC_LEN]),
}

impl CodecKey {
    /// The key a property name or array entry spells, when it is `"*"` or
    /// four bytes.
    #[must_use]
    pub fn from_text(text: &str) -> Option<Self> {
        if text == ANY_CODEC {
            return Some(Self::Any);
        }
        <[u8; FOURCC_LEN]>::try_from(text.as_bytes())
            .ok()
            .map(Self::FourCc)
    }

    /// The text this key is written as.
    #[must_use]
    pub fn to_text(self) -> String {
        match self {
            Self::Any => ANY_CODEC.to_string(),
            Self::FourCc(bytes) => bytes.iter().map(|&b| char::from(b)).collect(),
        }
    }

    /// Whether this key covers `fourcc`: the wildcard covers every codec.
    #[must_use]
    pub fn covers(self, fourcc: [u8; FOURCC_LEN]) -> bool {
        match self {
            Self::Any => true,
            Self::FourCc(own) => own == fourcc,
        }
    }
}

/// `FourCcInfoMask`: what a peer can do with one codec ("Enhancing
/// NetConnection connect Command").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct FourCcInfo(u32);

impl FourCcInfo {
    /// `CanDecode`.
    pub const CAN_DECODE: Self = Self(0x01);
    /// `CanEncode`.
    pub const CAN_ENCODE: Self = Self(0x02);
    /// `CanForward`.
    pub const CAN_FORWARD: Self = Self(0x04);

    /// The flags a property value carries, every bit kept.
    #[must_use]
    pub const fn new(flags: u32) -> Self {
        Self(flags)
    }

    /// The flags as a number.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    /// Both sets of flags.
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Whether every flag of `other` is set.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}

/// `CapsExMask`: the extended capabilities a peer supports ("Enhancing
/// NetConnection connect Command").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct CapsEx(u32);

impl CapsEx {
    /// `Reconnect`: the peer handles a reconnect request.
    pub const RECONNECT: Self = Self(0x01);
    /// `Multitrack`: the peer handles multitrack messages.
    pub const MULTITRACK: Self = Self(0x02);
    /// `ModEx`: the peer can parse the `ModEx` signal.
    pub const MOD_EX: Self = Self(0x04);
    /// `TimestampNanoOffset`: the peer applies the nanosecond offset.
    pub const TIMESTAMP_NANO_OFFSET: Self = Self(0x08);

    /// The flags a `capsEx` number carries, every bit kept.
    #[must_use]
    pub const fn new(flags: u32) -> Self {
        Self(flags)
    }

    /// The flags as a number.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }

    /// Both sets of flags.
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Whether every flag of `other` is set.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}

/// The E-RTMP capability properties of a `connect` command object or its
/// `_result`. A property the peer did not state is `None`; one it stated
/// with an unreadable entry keeps the entries that read.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct EnhancedCaps {
    /// `fourCcList`: the codecs supported, in the order stated.
    pub fourcc_list: Option<Vec<CodecKey>>,
    /// `videoFourCcInfoMap`: per video codec, what the peer can do.
    pub video_fourcc_info: Option<Vec<(CodecKey, FourCcInfo)>>,
    /// `audioFourCcInfoMap`: per audio codec, what the peer can do.
    pub audio_fourcc_info: Option<Vec<(CodecKey, FourCcInfo)>>,
    /// `capsEx`.
    pub caps_ex: Option<CapsEx>,
}

impl EnhancedCaps {
    /// No property stated.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// These capabilities with `fourCcList`.
    #[must_use]
    pub fn with_fourcc_list(mut self, list: Vec<CodecKey>) -> Self {
        self.fourcc_list = Some(list);
        self
    }

    /// These capabilities with `videoFourCcInfoMap`.
    #[must_use]
    pub fn with_video_fourcc_info(mut self, map: Vec<(CodecKey, FourCcInfo)>) -> Self {
        self.video_fourcc_info = Some(map);
        self
    }

    /// These capabilities with `audioFourCcInfoMap`.
    #[must_use]
    pub fn with_audio_fourcc_info(mut self, map: Vec<(CodecKey, FourCcInfo)>) -> Self {
        self.audio_fourcc_info = Some(map);
        self
    }

    /// These capabilities with `capsEx`.
    #[must_use]
    pub fn with_caps_ex(mut self, caps_ex: CapsEx) -> Self {
        self.caps_ex = Some(caps_ex);
        self
    }

    /// Whether any E-RTMP property was stated.
    #[must_use]
    pub fn is_stated(&self) -> bool {
        self.fourcc_list.is_some()
            || self.video_fourcc_info.is_some()
            || self.audio_fourcc_info.is_some()
            || self.caps_ex.is_some()
    }

    /// The capability properties of a command object, read best effort:
    /// properties that are not E-RTMP are ignored, and an entry of the wrong
    /// AMF0 type or a key that is not a FourCC is left out.
    #[must_use]
    pub fn from_properties(properties: &[(String, Amf0Value)]) -> Self {
        let mut caps = Self::default();
        for (name, value) in properties {
            match (name.as_str(), value) {
                (FOURCC_LIST, Amf0Value::StrictArray(items)) => {
                    caps.fourcc_list = Some(
                        items
                            .iter()
                            .filter_map(|item| match item {
                                Amf0Value::String(text) => CodecKey::from_text(text),
                                _ => None,
                            })
                            .collect(),
                    );
                }
                (VIDEO_FOURCC_INFO_MAP, map) => caps.video_fourcc_info = info_map(map),
                (AUDIO_FOURCC_INFO_MAP, map) => caps.audio_fourcc_info = info_map(map),
                (CAPS_EX, Amf0Value::Number(flags)) => {
                    caps.caps_ex = flag_number(*flags).map(CapsEx);
                }
                _ => {}
            }
        }
        caps
    }

    /// The stated properties, in the order `fourCcList`,
    /// `videoFourCcInfoMap`, `audioFourCcInfoMap`, `capsEx`, ready to append
    /// to a command object.
    #[must_use]
    pub fn to_properties(&self) -> Vec<(String, Amf0Value)> {
        let mut out = Vec::new();
        if let Some(list) = &self.fourcc_list {
            out.push((
                FOURCC_LIST.to_string(),
                Amf0Value::StrictArray(
                    list.iter()
                        .map(|key| Amf0Value::String(key.to_text()))
                        .collect(),
                ),
            ));
        }
        for (name, map) in [
            (VIDEO_FOURCC_INFO_MAP, &self.video_fourcc_info),
            (AUDIO_FOURCC_INFO_MAP, &self.audio_fourcc_info),
        ] {
            if let Some(map) = map {
                out.push((
                    name.to_string(),
                    Amf0Value::Object(
                        map.iter()
                            .map(|(key, info)| {
                                (key.to_text(), Amf0Value::Number(f64::from(info.get())))
                            })
                            .collect(),
                    ),
                ));
            }
        }
        if let Some(caps_ex) = self.caps_ex {
            out.push((
                CAPS_EX.to_string(),
                Amf0Value::Number(f64::from(caps_ex.get())),
            ));
        }
        out
    }

    /// What the peer can do with the video codec `fourcc`: the codec's own
    /// flags and the wildcard entry's together (the specification's example:
    /// `"*": CanForward` plus `"vp09": CanDecode | CanEncode` means VP9 can be
    /// decoded, encoded and forwarded); `None` when the map covers it neither
    /// way.
    #[must_use]
    pub fn video_info(&self, fourcc: [u8; FOURCC_LEN]) -> Option<FourCcInfo> {
        lookup(self.video_fourcc_info.as_deref(), fourcc)
    }

    /// What the peer can do with the audio codec `fourcc` (see
    /// [`Self::video_info`]).
    #[must_use]
    pub fn audio_info(&self, fourcc: [u8; FOURCC_LEN]) -> Option<FourCcInfo> {
        lookup(self.audio_fourcc_info.as_deref(), fourcc)
    }

    /// Whether `fourCcList` names `fourcc` or the wildcard.
    #[must_use]
    pub fn lists(&self, fourcc: [u8; FOURCC_LEN]) -> bool {
        self.fourcc_list
            .as_deref()
            .is_some_and(|list| list.iter().any(|key| key.covers(fourcc)))
    }
}

/// What a server did not offer a publish ("Enhancing NetConnection connect
/// Command": a client sends only codecs the server supports).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotOffered {
    /// An E-RTMP codec the server neither lists nor maps.
    Codec([u8; FOURCC_LEN]),
    /// A further track of a media type, without `capsEx` `Multitrack`.
    Multitrack,
}

impl NotOffered {
    /// The specification token for the refusal.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Codec(_) => "codec not offered",
            Self::Multitrack => "multitrack not offered",
        }
    }
}

impl core::fmt::Display for NotOffered {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Codec(fourcc) => write!(
                f,
                "{} ({})",
                self.name(),
                CodecKey::FourCc(*fourcc).to_text()
            ),
            Self::Multitrack => f.write_str(self.name()),
        }
    }
}

impl EnhancedCaps {
    /// Whether a publish of `tracks` sends only what these server
    /// capabilities offer: the first AVC video and AAC audio track in the
    /// legacy layout always; an E-RTMP FourCC when the server lists it in
    /// `fourCcList` or flags it in its info map (directly or through `*`);
    /// and a further track of a media type (an E-RTMP multitrack message,
    /// [`crate::flv::track_ids`]) only with `capsEx` `Multitrack`.
    ///
    /// # Errors
    /// The first thing a publish of `tracks` would send that was not
    /// offered.
    pub fn check_publish(&self, tracks: &[crate::flv::PublishTrack]) -> Result<(), NotOffered> {
        let order = publish_order(tracks);
        let sorted: Vec<crate::flv::PublishTrack> = order
            .iter()
            .map(|&index| tracks[index].clone())
            .collect();
        for (track, track_id) in sorted.iter().zip(crate::flv::track_ids(&sorted)) {
            if let Some(refusal) = self.refusal(track, track_id != crate::flv::ExTrackId::DEFAULT) {
                return Err(refusal);
            }
        }
        Ok(())
    }

    /// The tracks of `tracks` a publish may send under these server
    /// capabilities, and what each other one was not offered. Tracks are
    /// ordered legacy-first internally, whatever order the caller handed
    /// them in, and numbered among the kept ones
    /// ([`crate::flv::track_ids`]), so a dropped track frees its slot: a
    /// server that states nothing keeps the first AVC and the first AAC (or
    /// MP3) track, the legacy layout. The indices name tracks in `tracks`.
    #[must_use]
    pub fn select_publish(&self, tracks: &[crate::flv::PublishTrack]) -> PublishSelection {
        let mut selection = PublishSelection::default();
        let mut video = 0usize;
        let mut audio = 0usize;
        for index in publish_order(tracks) {
            let track = &tracks[index];
            let slot = if track.is_video() {
                &mut video
            } else {
                &mut audio
            };
            match self.refusal(track, *slot > 0) {
                Some(refusal) => selection.dropped.push((index, refusal)),
                None => {
                    *slot += 1;
                    selection.kept.push(index);
                }
            }
        }
        selection
    }

    /// What a server with these capabilities did not offer for `track`,
    /// sent as track 0 of its media type or (`multitrack`) a further one.
    /// An info-map entry offers a codec for publishing only with `CanDecode`
    /// or `CanForward`; `CanEncode` alone says the server can send it to us.
    fn refusal(&self, track: &crate::flv::PublishTrack, multitrack: bool) -> Option<NotOffered> {
        if track.is_legacy() && !multitrack {
            return None;
        }
        let (fourcc, video) = track.fourcc_bytes();
        let mapped = if video {
            self.video_info(fourcc)
        } else {
            self.audio_info(fourcc)
        };
        let offered = mapped.map_or_else(
            || self.lists(fourcc),
            |info| info.contains(FourCcInfo::CAN_DECODE) || info.contains(FourCcInfo::CAN_FORWARD),
        );
        if !offered {
            return Some(NotOffered::Codec(fourcc));
        }
        if multitrack
            && !self
                .caps_ex
                .is_some_and(|caps| caps.contains(CapsEx::MULTITRACK))
        {
            return Some(NotOffered::Multitrack);
        }
        None
    }
}

/// Which tracks of a publish a server's capabilities let through
/// ([`EnhancedCaps::select_publish`]).
#[non_exhaustive]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PublishSelection {
    kept: Vec<usize>,
    dropped: Vec<(usize, NotOffered)>,
}

impl PublishSelection {
    /// The indices of the tracks the publish sends, in order.
    #[must_use]
    pub fn kept(&self) -> &[usize] {
        &self.kept
    }

    /// The index of each track left out, with what the server did not offer.
    #[must_use]
    pub fn dropped(&self) -> &[(usize, NotOffered)] {
        &self.dropped
    }
}

/// Publish indices in the order the wire carries them: legacy AVC/AAC/MP3
/// first, then the E-RTMP tracks. The sort is stable, so a caller's order is
/// kept within each group.
fn publish_order(tracks: &[crate::flv::PublishTrack]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..tracks.len()).collect();
    order.sort_by_key(|&index| !tracks[index].is_legacy());
    order
}

fn lookup(map: Option<&[(CodecKey, FourCcInfo)]>, fourcc: [u8; FOURCC_LEN]) -> Option<FourCcInfo> {
    map?.iter()
        .filter(|(key, _)| key.covers(fourcc))
        .map(|(_, info)| *info)
        .reduce(FourCcInfo::union)
}

fn info_map(value: &Amf0Value) -> Option<Vec<(CodecKey, FourCcInfo)>> {
    let (Amf0Value::Object(pairs) | Amf0Value::EcmaArray(pairs)) = value else {
        return None;
    };
    Some(
        pairs
            .iter()
            .filter_map(|(key, value)| {
                let key = CodecKey::from_text(key)?;
                let Amf0Value::Number(flags) = value else {
                    return None;
                };
                Some((key, FourCcInfo(flag_number(*flags)?)))
            })
            .collect(),
    )
}

/// A whole, non-negative number that fits 32 bits, as flags.
fn flag_number(value: f64) -> Option<u32> {
    crate::flv::whole_number(value).and_then(|n| u32::try_from(n).ok())
}

/// The info object of a `NetConnection.Connect.ReconnectRequest` status
/// ("Reconnect Request"): where to reconnect, and why.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ReconnectRequest {
    /// `tcUrl`: an absolute or relative URI reference of the server to
    /// reconnect to; `None` means the current connection's `tcUrl`.
    pub tc_url: Option<String>,
    /// `description`: human-readable information.
    pub description: Option<String>,
}

impl ReconnectRequest {
    /// A request to reconnect to the current server.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// This request naming the server to reconnect to.
    #[must_use]
    pub fn with_tc_url(mut self, tc_url: String) -> Self {
        self.tc_url = Some(tc_url);
        self
    }

    /// This request with a description.
    #[must_use]
    pub fn with_description(mut self, description: String) -> Self {
        self.description = Some(description);
        self
    }

    /// The `onStatus` info object: `code`, `level`, then `tcUrl` and
    /// `description` when stated.
    #[must_use]
    pub fn info_object(&self) -> Amf0Value {
        let mut pairs = alloc::vec![
            (
                "code".to_string(),
                Amf0Value::String(RECONNECT_REQUEST_CODE.to_string()),
            ),
            (
                "level".to_string(),
                Amf0Value::String(RECONNECT_REQUEST_LEVEL.to_string()),
            ),
        ];
        if let Some(tc_url) = &self.tc_url {
            pairs.push(("tcUrl".to_string(), Amf0Value::String(tc_url.clone())));
        }
        if let Some(description) = &self.description {
            pairs.push((
                "description".to_string(),
                Amf0Value::String(description.clone()),
            ));
        }
        Amf0Value::Object(pairs)
    }

    /// The reconnect request an `onStatus` info object carries, when its
    /// `code` is `NetConnection.Connect.ReconnectRequest` and its `level` is
    /// `status` (both MUST, "Reconnect Request").
    #[must_use]
    pub fn from_info_object(info: &Amf0Value) -> Option<Self> {
        let (Amf0Value::Object(pairs) | Amf0Value::EcmaArray(pairs)) = info else {
            return None;
        };
        let text = |name: &str| {
            pairs.iter().find_map(|(key, value)| match value {
                Amf0Value::String(s) | Amf0Value::LongString(s) if key == name => Some(s.clone()),
                _ => None,
            })
        };
        let is_request = text("code").as_deref() == Some(RECONNECT_REQUEST_CODE)
            && text("level").as_deref() == Some(RECONNECT_REQUEST_LEVEL);
        is_request.then(|| Self {
            tc_url: text("tcUrl"),
            description: text("description"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn caps() -> EnhancedCaps {
        EnhancedCaps::new()
            .with_fourcc_list(vec![
                CodecKey::FourCc(*b"av01"),
                CodecKey::FourCc(*b"hvc1"),
                CodecKey::FourCc(*b".mp3"),
            ])
            .with_video_fourcc_info(vec![
                (CodecKey::Any, FourCcInfo::CAN_FORWARD),
                (
                    CodecKey::FourCc(*b"vp09"),
                    FourCcInfo::CAN_DECODE.union(FourCcInfo::CAN_ENCODE),
                ),
            ])
            .with_audio_fourcc_info(vec![(CodecKey::FourCc(*b"Opus"), FourCcInfo::CAN_DECODE)])
            .with_caps_ex(CapsEx::RECONNECT.union(CapsEx::MULTITRACK))
    }

    /// The specification's examples: a codec list, the wildcard overriding a
    /// codec's own flags, and `CapsExMask.Reconnect | CapsExMask.Multitrack`.
    #[test]
    fn caps_round_trip_through_amf0_properties() {
        let caps = caps();
        let properties = caps.to_properties();
        assert_eq!(
            properties
                .iter()
                .map(|(k, _)| k.as_str())
                .collect::<Vec<_>>(),
            [
                FOURCC_LIST,
                VIDEO_FOURCC_INFO_MAP,
                AUDIO_FOURCC_INFO_MAP,
                CAPS_EX
            ]
        );
        assert_eq!(properties[3].1, Amf0Value::Number(3.0));
        let back = EnhancedCaps::from_properties(&properties);
        assert_eq!(back, caps);
        assert!(back.is_stated());
        assert!(back.lists(*b"hvc1"));
        assert!(!back.lists(*b"vp09"));
        assert_eq!(
            back.video_info(*b"vp09"),
            Some(
                FourCcInfo::CAN_FORWARD
                    .union(FourCcInfo::CAN_DECODE)
                    .union(FourCcInfo::CAN_ENCODE)
            ),
            "the spec's example: vp09 can decode, encode and forward (see \"*\")"
        );
        assert_eq!(back.video_info(*b"av01"), Some(FourCcInfo::CAN_FORWARD));
        assert_eq!(back.audio_info(*b"Opus"), Some(FourCcInfo::CAN_DECODE));
        assert_eq!(back.audio_info(*b"fLaC"), None);
        assert!(back.caps_ex.unwrap().contains(CapsEx::MULTITRACK));
        assert!(!back.caps_ex.unwrap().contains(CapsEx::MOD_EX));
    }

    #[test]
    fn unreadable_entries_are_left_out_and_legacy_properties_ignored() {
        let properties = vec![
            ("app".to_string(), Amf0Value::String("live".to_string())),
            (
                FOURCC_LIST.to_string(),
                Amf0Value::StrictArray(vec![
                    Amf0Value::String("*".to_string()),
                    Amf0Value::String("toolong".to_string()),
                    Amf0Value::Number(1.0),
                ]),
            ),
            (
                VIDEO_FOURCC_INFO_MAP.to_string(),
                Amf0Value::EcmaArray(vec![
                    ("av01".to_string(), Amf0Value::Number(1.5)),
                    ("hvc1".to_string(), Amf0Value::String("x".to_string())),
                    ("vvc1".to_string(), Amf0Value::Number(4.0)),
                ]),
            ),
            (AUDIO_FOURCC_INFO_MAP.to_string(), Amf0Value::Null),
            (CAPS_EX.to_string(), Amf0Value::Number(-1.0)),
        ];
        let caps = EnhancedCaps::from_properties(&properties);
        assert_eq!(caps.fourcc_list, Some(vec![CodecKey::Any]));
        assert!(caps.lists(*b"anyc"), "the wildcard lists every codec");
        assert_eq!(
            caps.video_fourcc_info,
            Some(vec![(CodecKey::FourCc(*b"vvc1"), FourCcInfo::CAN_FORWARD)])
        );
        assert_eq!(caps.audio_fourcc_info, None);
        assert_eq!(caps.caps_ex, None);
        assert!(!EnhancedCaps::from_properties(&properties[..1]).is_stated());
        assert!(EnhancedCaps::new().to_properties().is_empty());
    }

    /// A map entry without `CanDecode` or `CanForward` does not offer the
    /// codec for publishing: the server only says it can encode it.
    #[test]
    fn an_encode_only_info_entry_does_not_offer_a_codec_for_publishing() {
        let track = crate::flv::PublishTrack::EnhancedVideo {
            fourcc: crate::flv::VideoFourCc::Hevc,
            width: 1920,
            height: 1080,
            config: vec![],
        };
        for flags in [FourCcInfo::new(0), FourCcInfo::CAN_ENCODE] {
            let caps = EnhancedCaps::new().with_video_fourcc_info(vec![(
                CodecKey::FourCc(*b"hvc1"),
                flags,
            )]);
            assert_eq!(
                caps.check_publish(&[track.clone()]),
                Err(NotOffered::Codec(*b"hvc1"))
            );
        }
        let decoding = EnhancedCaps::new().with_video_fourcc_info(vec![(
            CodecKey::FourCc(*b"hvc1"),
            FourCcInfo::CAN_DECODE.union(FourCcInfo::CAN_FORWARD),
        )]);
        assert_eq!(decoding.check_publish(&[track]), Ok(()));
    }

    /// A direct caller may hand tracks in any order: legacy tracks still get
    /// track 0 of their media type, whatever the caller's order.
    #[test]
    fn select_publish_orders_legacy_tracks_first() {
        let hevc = crate::flv::PublishTrack::EnhancedVideo {
            fourcc: crate::flv::VideoFourCc::Hevc,
            width: 1920,
            height: 1080,
            config: vec![],
        };
        let avc = crate::flv::PublishTrack::Video {
            width: 1280,
            height: 720,
            avc_config: vec![],
        };
        let aac = crate::flv::PublishTrack::Audio {
            sample_rate: 48_000,
            channel_count: 2,
            asc: vec![],
        };
        let caps = EnhancedCaps::new()
            .with_fourcc_list(vec![
                CodecKey::FourCc(*b"hvc1"),
                CodecKey::FourCc(*b"avc1"),
            ])
            .with_caps_ex(CapsEx::MULTITRACK);
        let selection = caps.select_publish(&[hevc, avc, aac]);
        assert_eq!(selection.kept(), &[1, 2, 0], "AVC and AAC precede E-RTMP");
        assert!(selection.dropped().is_empty());
    }

    #[test]
    fn codec_keys_and_flags() {
        assert_eq!(CodecKey::from_text("*"), Some(CodecKey::Any));
        assert_eq!(
            CodecKey::from_text("Opus"),
            Some(CodecKey::FourCc(*b"Opus"))
        );
        assert_eq!(CodecKey::from_text("abc"), None);
        assert_eq!(CodecKey::Any.to_text(), "*");
        assert_eq!(CodecKey::FourCc(*b"fLaC").to_text(), "fLaC");
        assert!(CodecKey::Any.covers(*b"vp08"));
        assert!(!CodecKey::FourCc(*b"vp08").covers(*b"vp09"));
        assert_eq!(FourCcInfo::new(6).get(), 6);
        assert!(FourCcInfo::new(6).contains(FourCcInfo::CAN_FORWARD));
        assert_eq!(CapsEx::new(12).get(), 12);
        assert!(CapsEx::new(12).contains(CapsEx::TIMESTAMP_NANO_OFFSET));
    }

    /// The "Reconnect Request" info object: `code` and `level` always,
    /// `tcUrl` and `description` when stated.
    #[test]
    fn a_reconnect_request_round_trips_through_its_info_object() {
        let request = ReconnectRequest::new()
            .with_tc_url("rtmp://foo.mydomain.com:1935/realtimeapp".to_string())
            .with_description("The streaming server is undergoing updates.".to_string());
        let info = request.info_object();
        let Amf0Value::Object(pairs) = &info else {
            panic!("an object");
        };
        assert_eq!(pairs[0].0, "code");
        assert_eq!(
            pairs[1].1,
            Amf0Value::String(RECONNECT_REQUEST_LEVEL.to_string())
        );
        assert_eq!(ReconnectRequest::from_info_object(&info), Some(request));
        let bare = ReconnectRequest::new();
        assert_eq!(
            ReconnectRequest::from_info_object(&bare.info_object()),
            Some(bare)
        );
        let other = Amf0Value::Object(vec![(
            "code".to_string(),
            Amf0Value::String("NetConnection.Connect.Closed".to_string()),
        )]);
        assert_eq!(ReconnectRequest::from_info_object(&other), None);
        let wrong_level = Amf0Value::Object(vec![
            (
                "code".to_string(),
                Amf0Value::String(RECONNECT_REQUEST_CODE.to_string()),
            ),
            ("level".to_string(), Amf0Value::String("error".to_string())),
        ]);
        assert_eq!(
            ReconnectRequest::from_info_object(&wrong_level),
            None,
            "a reconnect request MUST carry level status"
        );
        assert_eq!(ReconnectRequest::from_info_object(&Amf0Value::Null), None);
    }
}
