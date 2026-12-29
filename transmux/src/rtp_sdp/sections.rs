//! Reading the media sections of a parsed SDP once for every caller: which sections are served on
//! the ports the caller receives, up to the caller's track limit, and why the others are not
//! (RFC 4566 §5.14). The single interpretation shared by the raw RTP over UDP source, the RTSP
//! pull source and any other consumer of [`crate::rtp_sdp::sdp_track`].

use alloc::string::String;
use alloc::vec::Vec;
use broadcast_common::sdp::SdpMedia;
use broadcast_core::damage::{Damage, DamageKind, Severity};
use broadcast_core::ids::TrackId;
use broadcast_core::timescale::Timescale;

use super::track::{
    UnsupportedRtpMode, first_encoding_name, is_played_encoding, sdp_track, unsupported_rtp_mode,
};
use crate::pipeline::CodecConfig;
use crate::rtp::RtpMediaKind;

/// A media section served by the caller's ports: its 1-based position among all `m=` lines, its
/// track id, and the track its payload type declares.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServedSection {
    /// 1-based position among all `m=` lines.
    pub position: u32,
    /// Track id: the section's position.
    pub track_id: TrackId,
    /// Payload format.
    pub kind: RtpMediaKind,
    /// Codec configuration from the section's fmtp.
    pub config: CodecConfig,
    /// RTP clock rate.
    pub clock_rate: Timescale,
    /// The port the section is served on.
    pub port: u16,
    /// The payload type the section's chosen payload uses.
    pub payload_type: u8,
}

/// Why a media section is not served.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotServed {
    /// A codec or media type other than the played ones, or a played codec whose fmtp is unusable.
    UnsupportedCodec,
    /// A section in an RTP mode this crate does not read (only reported when the section names a
    /// played codec in that mode).
    UnsupportedMode,
    /// A section on a port the caller does not receive.
    PortNotReceived,
    /// A section left out because the caller's track limit was reached.
    OverLimit,
}

/// A section that is not served, by its 1-based position and why.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SkippedSection {
    /// 1-based position among all `m=` lines.
    pub position: u32,
    /// Why it is not served.
    pub why: NotServed,
}

/// The media sections of an SDP read for a caller: served in order, the first ones not served
/// itemised up to the caller's limit, the rest counted.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaSections {
    /// Served sections, in media order.
    pub served: Vec<ServedSection>,
    /// At most `max_tracks` sections not served, itemised.
    pub skipped: Vec<SkippedSection>,
    /// Sections not served past `max_tracks`, counted only.
    pub skipped_more: usize,
    /// The first RTP mode not read, if a section named a played codec in one.
    pub unsupported_mode: Option<UnsupportedRtpMode>,
}

const PORT_NOT_RECEIVED: &str = "SDP media section on a port this source does not receive";
const UNSERVED_NOT_ITEMISED: &str =
    "SDP media sections this source does not feed, not reported one by one";
const MODE_NOT_READ: &str = "SDP media section in an unsupported RTP mode";

impl NotServed {
    /// Spec label of the reason.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            NotServed::UnsupportedCodec => "unsupported-codec",
            NotServed::UnsupportedMode => "unsupported-mode",
            NotServed::PortNotReceived => "port-not-received",
            NotServed::OverLimit => "over-limit",
        }
    }
}

broadcast_core::impl_spec_display!(NotServed);

impl SkippedSection {
    /// The damage report for this skipped section (track dropped, degraded).
    #[must_use]
    pub fn damage(&self) -> Damage {
        let what = match self.why {
            NotServed::PortNotReceived => PORT_NOT_RECEIVED,
            NotServed::UnsupportedMode => MODE_NOT_READ,
            _ => UNSERVED_NOT_ITEMISED,
        };
        Damage::new(DamageKind::TrackDropped, Severity::Degraded, what)
            .with_ordinal(u64::from(self.position))
    }
}

impl MediaSections {
    /// The damage report for the sections skipped past the itemised limit, if any.
    #[must_use]
    pub fn skipped_more_damage(&self) -> Option<Damage> {
        (self.skipped_more > 0).then(|| {
            Damage::new(
                DamageKind::TrackDropped,
                Severity::Degraded,
                UNSERVED_NOT_ITEMISED,
            )
            .with_count(u64::try_from(self.skipped_more).unwrap_or(u64::MAX))
        })
    }
}

/// Read the media sections of a parsed description for the ports the caller receives, at most
/// `max_tracks` served.
///
/// A section whose port is `0` (no port stated, RFC 4566 §5.14) belongs to the first port the
/// caller receives. A section on any other port is not served and itemised as
/// [`NotServed::PortNotReceived`]. A section whose chosen payload type is not a number in
/// `0..=255` or that names a codec not played is skipped silently. Two served sections can share
/// a `(port, payload type)`; telling them apart is the caller's rule.
#[must_use]
pub fn media_sections(medias: &[SdpMedia], ports: &[u16], max_tracks: usize) -> MediaSections {
    let default_port = ports.first().copied().unwrap_or(0);
    let mut served = Vec::new();
    let mut skipped = Vec::new();
    let mut skipped_more = 0usize;
    let mut unsupported_mode = None;
    for (media_index, media) in medias.iter().enumerate() {
        let position = u32::try_from(media_index).map_or(u32::MAX, |i| i.saturating_add(1));
        let Some(track) = sdp_track(media) else {
            if let Some(mode) = unsupported_rtp_mode(media) {
                unsupported_mode.get_or_insert(mode);
                note_skipped(
                    &mut skipped,
                    &mut skipped_more,
                    max_tracks,
                    position,
                    NotServed::UnsupportedMode,
                );
            }
            continue;
        };
        let Some(payload_type) = track.payload_type else {
            continue;
        };
        let port = if media.port == 0 {
            default_port
        } else {
            media.port
        };
        if !ports.contains(&port) {
            note_skipped(
                &mut skipped,
                &mut skipped_more,
                max_tracks,
                position,
                NotServed::PortNotReceived,
            );
            continue;
        }
        if served.len() >= max_tracks {
            break;
        }
        served.push(ServedSection {
            position,
            track_id: TrackId::new(position),
            kind: track.kind,
            config: track.config,
            clock_rate: track.clock_rate,
            port,
            payload_type,
        });
    }
    MediaSections {
        served,
        skipped,
        skipped_more,
        unsupported_mode,
    }
}

fn note_skipped(
    skipped: &mut Vec<SkippedSection>,
    more: &mut usize,
    max_tracks: usize,
    position: u32,
    why: NotServed,
) {
    if skipped.len() < max_tracks {
        skipped.push(SkippedSection { position, why });
    } else {
        *more = more.saturating_add(1);
    }
}

/// The first listed payload's encoding name and whether it is a codec other than the played
/// ones, for reporting a section the caller cannot play (RFC 4566 §6).
#[must_use]
pub fn skipped_media_description(media: &SdpMedia) -> (Option<String>, bool) {
    let codec = first_encoding_name(media).map(String::from);
    let unsupported = codec
        .as_deref()
        .is_some_and(|name| !is_played_encoding(media.media_type.as_str(), name));
    (codec, unsupported)
}

#[cfg(test)]
mod tests {
    use super::*;
    use broadcast_common::sdp::SdpMediaType;

    fn section(
        port: u16,
        media_type: SdpMediaType,
        pt: &str,
        rtpmap: &str,
        fmtp: Option<&str>,
    ) -> SdpMedia {
        let mut media = SdpMedia::rtp_avp(media_type, pt);
        media.port = port;
        media.add_attribute_with_value("rtpmap", rtpmap);
        if let Some(fmtp) = fmtp {
            media.add_attribute_with_value("fmtp", fmtp);
        }
        media
    }

    const SPROP: &str = "Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA==";

    #[test]
    fn sections_on_unheard_ports_are_reported_and_over_the_limit_counted() {
        let mut medias = vec![
            section(
                5006,
                SdpMediaType::Video,
                "96",
                "96 H264/90000",
                Some(&format!(
                    "packetization-mode=1;sprop-parameter-sets={SPROP}"
                )),
            ),
            section(
                5004,
                SdpMediaType::Video,
                "96",
                "96 H264/90000",
                Some(&format!(
                    "packetization-mode=1;sprop-parameter-sets={SPROP}"
                )),
            ),
            section(
                5004,
                SdpMediaType::Video,
                "97",
                "97 H264/90000",
                Some(&format!(
                    "packetization-mode=1;sprop-parameter-sets={SPROP}"
                )),
            ),
        ];
        let sections = media_sections(&medias, &[5004], 1);
        assert_eq!(sections.served.len(), 1);
        assert_eq!(sections.served[0].port, 5004);
        assert_eq!(
            sections.skipped,
            vec![SkippedSection {
                position: 1,
                why: NotServed::PortNotReceived
            }]
        );
        assert_eq!(sections.skipped_more, 0);
        medias.push(section(0, SdpMediaType::Audio, "97", "97 mpeg4-generic/44100/2", Some("streamtype=5;profile-level-id=1;mode=AAC-hbr;sizelength=13;indexlength=3;indexdeltalength=3;config=1210")));
        let sections = media_sections(&medias, &[5004], 1);
        assert!(
            sections
                .skipped
                .iter()
                .any(|s| s.why == NotServed::PortNotReceived)
        );
    }

    #[test]
    fn a_port_zero_section_belongs_to_the_first_received_port() {
        let medias = [section(
            0,
            SdpMediaType::Video,
            "96",
            "96 H264/90000",
            Some(&format!(
                "packetization-mode=1;sprop-parameter-sets={SPROP}"
            )),
        )];
        let sections = media_sections(&medias, &[7000], 4);
        assert_eq!(sections.served.len(), 1);
        assert_eq!(sections.served[0].port, 7000);
        assert!(sections.skipped.is_empty());
    }

    #[test]
    fn a_section_in_an_unsupported_mode_is_itemised_once() {
        let mut media = section(5004, SdpMediaType::Video, "98", "98 H265/90000", None);
        media.add_attribute_with_value("fmtp", "98 tx-mode=something-else");
        let sections = media_sections(&[media], &[5004], 4);
        assert!(sections.served.is_empty());
        assert_eq!(sections.skipped.len(), 1);
        assert_eq!(sections.skipped[0].why, NotServed::UnsupportedMode);
        assert!(sections.unsupported_mode.is_some());
    }
}
