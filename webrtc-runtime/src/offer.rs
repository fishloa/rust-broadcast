//! Reading a WHIP publisher's or WHEP viewer's SDP offer for the one case
//! both routes support: a single `m=video` section naming an H.264 payload
//! type, beside any other sections, which the answer declines in place. [`ParsedOffer::parse`] returns the ICE credentials, DTLS
//! fingerprint, candidates and codec payload the answer is built from, and
//! [`negotiate_setup`] picks this side's DTLS role (RFC 8842 §4.1).

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use broadcast_common::sdp::{SdpAttribute, SdpMedia, SdpMediaType};
use sdp_types::{Media, Session};

use crate::media::SetupRole;
use crate::media::parse_remote_fingerprint;
use crate::sdp::{DeclinedMedia, offer_allows_pli, offer_mid};

/// Bytes of the ICE ufrag an answer advertises (RFC 8445 §5.3, RFC 8839 §5.1).
pub const ICE_UFRAG_BYTES: usize = 8;

/// Bytes of the ICE password an answer advertises.
pub const ICE_PASSWORD_BYTES: usize = 24;

/// Bytes of the `ETag` token identifying one signalling response.
pub const ETAG_BYTES: usize = 16;

const ICE_UFRAG: &str = "ice-ufrag";
const ICE_PWD: &str = "ice-pwd";
const SETUP: &str = "setup";
const RTPMAP: &str = "rtpmap";
const CANDIDATE: &str = "candidate";
const SSRC: &str = "ssrc";
const VIDEO: &str = "video";
const H264_ENCODING_NAME: &str = "H264";

/// Why an offer could not be read.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The text is not a session description.
    #[error("parse offer: {0}")]
    Parse(String),
    /// The offer has something other than exactly one `m=video` section.
    #[error(
        "this route carries exactly one video media section; offer had \
         {sections} total section(s), {video} of them video"
    )]
    #[non_exhaustive]
    Sections {
        /// Media sections in the offer.
        sections: usize,
        /// Of those, `m=video` ones.
        video: usize,
    },
    /// No `a=ice-ufrag` at media or session level.
    #[error("offer has no a=ice-ufrag")]
    NoIceUfrag,
    /// No `a=ice-pwd` at media or session level.
    #[error("offer has no a=ice-pwd")]
    NoIcePwd,
    /// No parseable `a=fingerprint`: there would be nothing to authenticate
    /// the peer's DTLS certificate against (RFC 5764 §5).
    #[error("offer has no a=fingerprint")]
    NoFingerprint,
    /// No payload type of the `m=video` section is named H.264 by an
    /// `a=rtpmap`.
    #[error("the video media section has no H.264 (a=rtpmap naming H264) payload type")]
    NoH264,
}

impl Error {
    /// Builds [`Self::Sections`].
    #[must_use]
    pub fn sections(sections: usize, video: usize) -> Self {
        Self::Sections { sections, video }
    }
}

/// One parsed offer: what a WHIP or WHEP answer is built from.
#[derive(Clone)]
#[non_exhaustive]
pub struct ParsedOffer {
    /// The offer's `a=ice-ufrag`, from the media section or else the session.
    pub remote_ufrag: String,
    /// The offer's `a=ice-pwd`, from the media section or else the session.
    pub remote_pwd: String,
    /// The offer's `a=fingerprint` value (RFC 8122 §5), normalised.
    pub remote_fingerprint: String,
    /// The `a=mid` the answer echoes.
    pub mid: String,
    /// Every `a=candidate` body of the media section.
    pub candidates: Vec<String>,
    /// The offer's `a=setup` value (`active`, `passive`, `actpass`), if any.
    pub setup: Option<String>,
    /// The first payload type whose `a=rtpmap` names H.264.
    pub payload_type: u8,
    /// That payload type's `a=rtpmap` value (`"96 H264/90000"`).
    pub rtpmap: String,
    /// The chosen `m=video` media section, so the answer reconstructs
    /// `m=`/`c=`/codec attributes from the typed offer.
    pub media: SdpMedia,
    /// Every other media section of the offer (typically `audio`), which the
    /// answer declines in place (RFC 3264 §6).
    pub declined: Vec<DeclinedMedia>,
    /// The SSRCs the video section says its sender uses (`a=ssrc`, RFC 5576
    /// §4.1), in its order, each as often as a line names it.
    pub ssrcs: Vec<u32>,
    /// The H.264 clock rate the chosen payload type's `a=rtpmap` names, in
    /// ticks per second.
    pub clock_rate: u32,
    /// Whether the offer offers the Picture Loss Indication for the chosen
    /// payload type (`a=rtcp-fb:<pt> nack pli`, or the wildcard `*`;
    /// RFC 4585 §4.2). Nothing may be sent when the offer did not.
    pub pli_negotiated: bool,
}

/// Manual `Debug`: the ICE password is a secret and never renders.
impl core::fmt::Debug for ParsedOffer {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ParsedOffer")
            .field("remote_ufrag", &self.remote_ufrag)
            .field("remote_pwd", &"<redacted>")
            .field("remote_fingerprint", &self.remote_fingerprint)
            .field("mid", &self.mid)
            .field("candidates", &self.candidates)
            .field("setup", &self.setup)
            .field("payload_type", &self.payload_type)
            .field("rtpmap", &self.rtpmap)
            .field("ssrcs", &self.ssrcs)
            .field("clock_rate", &self.clock_rate)
            .field("pli_negotiated", &self.pli_negotiated)
            .finish_non_exhaustive()
    }
}

impl ParsedOffer {
    /// Read `offer`.
    ///
    /// ICE credentials are read at media level first, falling back to session
    /// level (RFC 8839 §5.4): a bundled offer may signal them once, and a
    /// media section's own pair beats a stale session-level one.
    ///
    /// # Errors
    ///
    /// An [`Error`] naming what the offer lacks or carries too many of.
    pub fn parse(offer: &str) -> Result<Self, Error> {
        let session =
            Session::parse(offer.as_bytes()).map_err(|error| Error::Parse(error.to_string()))?;
        let video = session.medias.iter().filter(|m| m.media == VIDEO).count();
        let sections = session.medias.len();
        let (1, Some((video_position, media))) = (
            video,
            session
                .medias
                .iter()
                .enumerate()
                .find(|(_, m)| m.media == VIDEO),
        ) else {
            return Err(Error::Sections { sections, video });
        };
        let remote_ufrag = ice_attribute(&session, media, ICE_UFRAG)
            .ok_or(Error::NoIceUfrag)?
            .to_string();
        let remote_pwd = ice_attribute(&session, media, ICE_PWD)
            .ok_or(Error::NoIcePwd)?
            .to_string();
        let remote_fingerprint = parse_remote_fingerprint(offer).ok_or(Error::NoFingerprint)?;
        let (payload_type, rtpmap) = h264_payload(media).ok_or(Error::NoH264)?;
        let section = media_from_wire(media);
        let clock_rate = clock_rate_of(rtpmap);
        let ssrcs = announced_ssrcs(&section).collect();
        let pli_negotiated = offer_allows_pli(&section, payload_type);
        Ok(Self {
            remote_ufrag,
            remote_pwd,
            remote_fingerprint,
            mid: offer_mid(&section),
            candidates: media
                .attributes
                .iter()
                .filter(|a| a.attribute == CANDIDATE)
                .filter_map(|a| a.value.clone())
                .collect(),
            setup: media
                .get_first_attribute_value(SETUP)
                .flatten()
                .map(str::to_string),
            payload_type,
            rtpmap: rtpmap.to_string(),
            media: section,
            declined: session
                .medias
                .iter()
                .enumerate()
                .filter(|(position, _)| *position != video_position)
                .map(|(position, other)| declined_media(position, other))
                .collect(),
            ssrcs,
            clock_rate,
            pli_negotiated,
        })
    }

    /// The SSRCs the video section says its sender uses (`a=ssrc`, RFC 5576
    /// §4.1), in its order, each as often as a line names it: what
    /// [`MediaTransport::announce_ssrcs`](crate::media::MediaTransport::announce_ssrcs)
    /// keeps a place for.
    pub fn announced_ssrcs(&self) -> impl Iterator<Item = u32> + '_ {
        announced_ssrcs(&self.media)
    }
}

/// The `a=ssrc` values of a media section, in order.
fn announced_ssrcs(media: &SdpMedia) -> impl Iterator<Item = u32> + '_ {
    media
        .attributes
        .iter()
        .filter(|a| a.name == SSRC)
        .filter_map(|a| a.value.as_deref()?.split_whitespace().next()?.parse().ok())
}

/// The clock rate an `a=rtpmap` value names (`"96 H264/90000"` -> 90000).
fn clock_rate_of(rtpmap: &str) -> u32 {
    rtpmap
        .split_whitespace()
        .nth(1)
        .and_then(|encoding| encoding.split('/').nth(1))
        .and_then(|rate| rate.parse().ok())
        .unwrap_or(0)
}

/// This side's DTLS role for an offer whose `a=setup` is `offer_setup`
/// (RFC 8842 §4.1): the complement of an explicit `active`/`passive`, and
/// [`SetupRole::Passive`] (the DTLS server) for `actpass` or a missing
/// attribute, which is what an ordinary `RTCPeerConnection` offer sends.
#[must_use]
pub fn negotiate_setup(offer_setup: Option<&str>) -> SetupRole {
    match offer_setup {
        Some("passive") => SetupRole::Active,
        _ => SetupRole::Passive,
    }
}

fn declined_media(position: usize, media: &Media) -> DeclinedMedia {
    let format = media
        .fmt
        .split_whitespace()
        .next()
        .map_or_else(|| media.fmt.clone(), str::to_string);
    let rtpmap = media.attributes.iter().find_map(|a| {
        let value = a.value.as_deref()?;
        (a.attribute == RTPMAP && value.split_whitespace().next() == Some(format.as_str()))
            .then(|| value.to_string())
    });
    DeclinedMedia::new(
        position,
        media.media.clone(),
        media.proto.clone(),
        format,
        rtpmap,
        media
            .get_first_attribute_value("mid")
            .flatten()
            .map(str::to_string),
    )
}

fn ice_attribute<'a>(session: &'a Session, media: &'a Media, name: &'a str) -> Option<&'a str> {
    media
        .get_first_attribute_value(name)
        .flatten()
        .or_else(|| session.get_first_attribute_value(name).flatten())
}

/// The payload types an `m=` line token is read as: any `u8`.
const PAYLOAD_TYPES: usize = 1 << u8::BITS;

/// The first payload type in the `fmt` list whose `a=rtpmap` names H.264,
/// with that rtpmap value; skips a paired `rtx` payload type (RFC 4588).
///
/// One pass over the attributes and one over the `fmt` list: an offer is read
/// before anything is known of its sender.
fn h264_payload(media: &Media) -> Option<(u8, &str)> {
    let mut h264: [Option<Option<&str>>; PAYLOAD_TYPES] = [None; PAYLOAD_TYPES];
    for attribute in media.attributes.iter().filter(|a| a.attribute == RTPMAP) {
        let Some(value) = attribute.value.as_deref() else {
            continue;
        };
        let Some(named) = value
            .split_whitespace()
            .next()
            .and_then(|t| t.parse::<u8>().ok())
        else {
            continue;
        };
        h264[usize::from(named)].get_or_insert_with(|| names_h264(value).then_some(value));
    }
    media.fmt.split_whitespace().find_map(|token| {
        let payload_type = token.parse::<u8>().ok()?;
        h264[usize::from(payload_type)]
            .flatten()
            .map(|value| (payload_type, value))
    })
}

fn names_h264(rtpmap: &str) -> bool {
    rtpmap.to_ascii_uppercase().contains(H264_ENCODING_NAME)
}

/// The section `media` as this crate's own model.
fn media_from_wire(media: &Media) -> SdpMedia {
    let mut out = SdpMedia::rtp_avp(SdpMediaType::Video, media.fmt.clone());
    out.port = media.port;
    out.protocol = media.proto.clone();
    out.attributes = media
        .attributes
        .iter()
        .map(|attribute| match &attribute.value {
            Some(value) => SdpAttribute::with_value(attribute.attribute.clone(), value.clone()),
            None => SdpAttribute::property(attribute.attribute.clone()),
        })
        .collect();
    out
}
