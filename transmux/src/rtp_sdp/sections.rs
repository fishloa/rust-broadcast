//! Reading the media sections of a parsed SDP once for every caller: which sections are served on
//! the ports the caller receives, up to the caller's track limit, and why the others are not
//! (RFC 4566 §5.14). The single interpretation shared by the raw RTP over UDP source, the RTSP
//! pull source and any other consumer of [`crate::rtp_sdp::sdp_track`].

use alloc::vec::Vec;
use broadcast_common::sdp::SdpMedia;
use broadcast_core::damage::{Damage, DamageKind, Severity};
use broadcast_core::ids::TrackId;
use broadcast_core::timescale::Timescale;

use super::track::{UnsupportedRtpMode, sdp_track, unsupported_rtp_mode};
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
    /// A section in an RTP mode this crate does not read (only reported when the section names a
    /// played codec in that mode).
    UnsupportedMode,
    /// A section on a port the caller does not receive.
    PortNotReceived,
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
/// itemised up to the caller's limit, the rest counted. A section naming a codec not played, or
/// a payload type that is not in `0..=255`, is left out silently (as before); a section over the
/// track limit is left out and counted, not itemised.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaSections {
    /// Served sections, in media order.
    pub served: Vec<ServedSection>,
    /// At most `max_tracks` sections not served (a port not received or an RTP mode not read),
    /// itemised.
    pub skipped: Vec<SkippedSection>,
    /// Sections not served past `max_tracks` (and further `UnsupportedMode` sections), counted
    /// only.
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
            NotServed::UnsupportedMode => "unsupported-mode",
            NotServed::PortNotReceived => "port-not-received",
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
/// `0..=255` or that names a codec not played is left out silently. A section past `max_tracks`
/// is left out; a further one in an unread RTP mode only counts in `skipped_more`. Two served
/// sections can share a `(port, payload type)`; telling them apart is the caller's rule.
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
