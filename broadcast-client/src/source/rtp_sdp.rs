//! SDP-described RTP over datagrams (RFC 3550 §5.1, RFC 4566): the streams an out-of-band SDP
//! declares are played by the media section they belong to, then by RTP payload type within it
//! (a payload type is scoped to its `m=` section, so two sections may both use 96),
//! depayloaded with [`RtpStreamDepacketiser`] (RFC 6184 H.264, RFC 7798 H.265, RFC 3640 AAC) and
//! announced as one [`Event::Tracks`] before any packet, except a video section without
//! out-of-band parameter sets, which is announced when they arrive in band.
//!
//! A section is identified by its transport port. A source feeds the ports it is given: a
//! section on any other port can never receive a packet here, so it is not announced and is
//! reported as a dropped track. A section whose port is `0` (no port stated) belongs to the
//! first port the source feeds. Two sections that would be fed on one port with one payload
//! type cannot be told apart and are refused as an invalid SDP.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;

use broadcast_core::Parse;
use broadcast_core::damage::{Damage, DamageKind, MediaTimeRange, Severity};
use broadcast_core::ids::TrackId;
use broadcast_core::timescale::Timescale;
use rtp_packet::RtpPacket;
use transmux::pipeline::CodecConfig;
use transmux::rtp::RtpMediaKind;
use transmux::{
    RtpLossEvent, RtpStreamDepacketiser, RtpStreamLimits, RtpStreamTrack,
    avc_access_unit_dimensions, complete_avc_config, complete_hevc_config, sdp_track,
    unsupported_rtp_mode, video_config_is_complete,
};

use crate::{Error, Event};

#[derive(Clone)]
struct Declared {
    track_id: TrackId,
    kind: RtpMediaKind,
    config: CodecConfig,
    clock_rate: Timescale,
    port: u16,
    payload_type: u8,
}

struct Sections {
    fed: Vec<Declared>,
    skipped: Vec<Skipped>,
    skipped_more: usize,
}

/// A media section that is not fed: its 1-based position and why.
#[derive(Clone, Copy)]
struct Skipped {
    position: u64,
    why: &'static str,
}

const SKIPPED_NOT_ITEMISED: &str =
    "SDP media sections this source does not feed, not reported one by one";
const PORT_NOT_RECEIVED: &str = "SDP media section on a port this source does not receive";
/// Reported once per track until its parameter sets arrive: what it drops meanwhile.
const WAITING_FOR_PARAMETER_SETS: &str =
    "video access units dropped until the parameter sets a decoder needs arrive";
const MODE_NOT_READ: &str = "SDP media section in an unsupported RTP mode";

pub(crate) struct SdpRtp {
    declared: Vec<Declared>,
    depa: RtpStreamDepacketiser,
    /// The caller's depacketiser bounds, kept for a reset.
    limits: RtpStreamLimits,
    by_section: BTreeMap<(u16, u8), TrackId>,
    skipped: Vec<Skipped>,
    /// Skipped sections past `max_tracks`, reported as one count.
    skipped_more: usize,
    /// Video tracks whose parameter sets have not arrived.
    without_config: BTreeSet<TrackId>,
    /// Tracks whose waiting for parameter sets has been reported since the last reset.
    waiting_reported: BTreeSet<TrackId>,
    unknown_reported: BTreeSet<(u16, u8)>,
    announced: bool,
    events: Vec<Event>,
    accepted_bytes: u64,
    datagrams: u64,
    dropped: u64,
}

fn note_skipped(
    skipped: &mut Vec<Skipped>,
    more: &mut usize,
    max_tracks: usize,
    position: u32,
    why: &'static str,
) {
    if skipped.len() < max_tracks {
        skipped.push(Skipped {
            position: u64::from(position),
            why,
        });
    } else {
        *more = more.saturating_add(1);
    }
}

fn declared(
    sdp: &str,
    max_tracks: usize,
    max_sdp_bytes: usize,
    ports: &[u16],
) -> Result<Sections, Error> {
    let invalid = Error::InvalidConfig(crate::error::ConfigField::UdpSdp);
    let session = rtsp_runtime::sdp::SdpDescription::parse_limited(sdp, max_sdp_bytes)
        .map_err(|_| invalid.clone())?;
    let Some(&default_port) = ports.first() else {
        return Err(invalid);
    };
    let mut fed = Vec::new();
    let mut skipped: Vec<Skipped> = Vec::new();
    let mut skipped_more = 0usize;
    let mut seen = BTreeSet::new();
    let mut unsupported_mode = None;
    for (media_index, media) in session.medias.iter().enumerate() {
        let position = u32::try_from(media_index).map_or(u32::MAX, |i| i.saturating_add(1));
        let Some(track) = sdp_track(media) else {
            if let Some(mode) = unsupported_rtp_mode(media) {
                unsupported_mode.get_or_insert(mode);
                note_skipped(
                    &mut skipped,
                    &mut skipped_more,
                    max_tracks,
                    position,
                    MODE_NOT_READ,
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
                PORT_NOT_RECEIVED,
            );
            continue;
        }
        if fed.len() >= max_tracks {
            break;
        }
        if !seen.insert((port, payload_type)) {
            return Err(invalid);
        }
        fed.push(Declared {
            track_id: TrackId::new(position),
            kind: track.kind,
            config: track.config,
            clock_rate: track.clock_rate,
            port,
            payload_type,
        });
    }
    if fed.is_empty() {
        return Err(unsupported_mode.map_or(invalid, Error::UnsupportedRtpMode));
    }
    Ok(Sections {
        fed,
        skipped,
        skipped_more,
    })
}

fn without_config(tracks: &[Declared]) -> BTreeSet<TrackId> {
    tracks
        .iter()
        .filter(|t| !video_config_is_complete(&t.config))
        .map(|t| t.track_id)
        .collect()
}

fn depacketiser(tracks: &[Declared], limits: RtpStreamLimits) -> RtpStreamDepacketiser {
    RtpStreamDepacketiser::new(
        tracks
            .iter()
            .map(|t| RtpStreamTrack::new(t.track_id, t.kind, t.config.clone(), t.clock_rate))
            .collect(),
        limits,
    )
}

/// The report of one loss `depa` recorded, for every source that reads RTP through an SDP.
pub(crate) fn loss_damage(depa: &RtpStreamDepacketiser, loss: RtpLossEvent) -> Option<Damage> {
    let at_time = |damage: Damage, track: TrackId, pts: i64| {
        let damage = damage.with_track(track);
        match depa.track_specs().iter().find(|s| s.track_id == track) {
            Some(spec) => damage.with_media_time(MediaTimeRange::at(spec.timescale, pts)),
            None => damage,
        }
    };
    Some(match loss {
        RtpLossEvent::SequenceGap { expected, .. } => Damage::new(
            DamageKind::MediaUnitDropped,
            Severity::Degraded,
            "RTP packet run (lost)",
        )
        .with_ordinal(u64::from(expected)),
        RtpLossEvent::DamagedAccessUnit { .. } => Damage::new(
            DamageKind::MediaUnitDropped,
            Severity::Degraded,
            "access unit (lost after a sequence gap)",
        ),
        RtpLossEvent::DroppedAccessUnit { track_id, pts } => at_time(
            Damage::new(
                DamageKind::MediaUnitDropped,
                Severity::Degraded,
                "access unit (incomplete)",
            ),
            track_id,
            pts,
        ),
        RtpLossEvent::UnprovenAccessUnitStart { track_id, pts } => at_time(
            Damage::new(
                DamageKind::MediaUnitDamaged,
                Severity::Informational,
                "access unit (what precedes its first slice may be lost)",
            ),
            track_id,
            pts,
        ),
        RtpLossEvent::SourcePacketsDiscarded {
            track_id, packets, ..
        } => Damage::new(
            DamageKind::MediaUnitDropped,
            Severity::Informational,
            "RTP packets of a source that is not followed",
        )
        .with_track(track_id)
        .with_ordinal(u64::from(packets)),
        _ => return None,
    })
}

impl SdpRtp {
    pub(crate) fn new(
        sdp: &str,
        limits: RtpStreamLimits,
        max_tracks: usize,
        max_sdp_bytes: usize,
        ports: &[u16],
    ) -> Result<Self, Error> {
        let Sections {
            fed: tracks,
            skipped,
            skipped_more,
        } = declared(sdp, max_tracks, max_sdp_bytes, ports)?;
        Ok(Self {
            depa: depacketiser(&tracks, limits),
            limits,
            by_section: tracks
                .iter()
                .map(|t| ((t.port, t.payload_type), t.track_id))
                .collect(),
            without_config: without_config(&tracks),
            waiting_reported: BTreeSet::new(),
            declared: tracks,
            skipped,
            skipped_more,
            unknown_reported: BTreeSet::new(),
            announced: false,
            events: Vec::new(),
            accepted_bytes: 0,
            datagrams: 0,
            dropped: 0,
        })
    }

    pub(crate) fn announce(&mut self) {
        if !self.announced {
            self.announced = true;
            self.announce_tracks();
            for section in &self.skipped {
                self.events.push(Event::Damage(
                    Damage::new(DamageKind::TrackDropped, Severity::Degraded, section.why)
                        .with_ordinal(section.position),
                ));
            }
            if self.skipped_more > 0 {
                self.events.push(Event::Damage(
                    Damage::new(
                        DamageKind::TrackDropped,
                        Severity::Degraded,
                        SKIPPED_NOT_ITEMISED,
                    )
                    .with_count(u64::try_from(self.skipped_more).unwrap_or(u64::MAX)),
                ));
            }
        }
    }

    /// Announces the tracks whose configuration a decoder can use: a video section without
    /// out-of-band parameter sets joins once they arrive in band.
    fn announce_tracks(&mut self) {
        let mut specs = self.depa.track_specs();
        specs.retain(|spec| video_config_is_complete(&spec.config));
        if !specs.is_empty() {
            self.events.push(Event::Tracks(specs));
        }
    }

    /// Whether `track` has the parameter sets a decoder needs, taken from `sample` when it lacks
    /// them.
    fn complete_config(&mut self, track: TrackId, sample: &transmux::Sample) -> bool {
        if !self.without_config.contains(&track) {
            return true;
        }
        let Some(mut config) = self
            .declared
            .iter()
            .find(|t| t.track_id == track)
            .map(|t| t.config.clone())
        else {
            return true;
        };
        if !complete_avc_config(&mut config, sample) || !complete_hevc_config(&mut config, sample) {
            return false;
        }
        if let CodecConfig::Avc { width, height, .. } = &mut config
            && let Some(dimensions) = avc_access_unit_dimensions(&sample.data)
        {
            (*width, *height) = dimensions;
        }
        self.without_config.remove(&track);
        self.depa.set_track_config(track, config);
        self.announce_tracks();
        true
    }

    pub(crate) fn push(&mut self, port: u16, datagram: &[u8]) {
        self.announce();
        self.datagrams = self.datagrams.saturating_add(1);
        let Ok(packet) = RtpPacket::parse(datagram) else {
            self.dropped = self.dropped.saturating_add(1);
            return;
        };
        let section = (port, packet.payload_type);
        let Some(&track) = self.by_section.get(&section) else {
            self.dropped = self.dropped.saturating_add(1);
            if self.unknown_reported.insert(section) {
                self.events.push(Event::Damage(
                    Damage::new(
                        DamageKind::MediaUnitDropped,
                        Severity::Degraded,
                        "RTP packet of a payload type no SDP media section declares on its port",
                    )
                    .with_ordinal(u64::from(packet.payload_type)),
                ));
            }
            return;
        };
        self.accepted_bytes = self.accepted_bytes.saturating_add(datagram.len() as u64);
        match self.depa.push(track, datagram) {
            Ok(samples) => self.emit(track, samples),
            Err(_) => self.dropped = self.dropped.saturating_add(1),
        }
        self.take_losses();
    }

    /// The depacketiser's own loss record, one report per loss: nothing else
    /// says a sequence number never arrived.
    fn take_losses(&mut self) {
        while let Some(loss) = self.depa.poll_loss_event() {
            if let Some(damage) = loss_damage(&self.depa, loss) {
                self.events.push(Event::Damage(damage));
            }
        }
    }

    /// Emits the access units still held in every track's depacketiser: a partially assembled
    /// unit and the one held back to measure its duration are complete when the stream ends.
    pub(crate) fn flush(&mut self) {
        let tracks: Vec<TrackId> = self.depa.track_specs().iter().map(|s| s.track_id).collect();
        for track in tracks {
            match self.depa.flush(track) {
                Ok(samples) => self.emit(track, samples),
                Err(_) => self.dropped = self.dropped.saturating_add(1),
            }
        }
        self.take_losses();
    }

    fn emit(&mut self, track: TrackId, samples: Vec<transmux::Sample>) {
        for sample in samples {
            if !self.complete_config(track, &sample) {
                if self.waiting_reported.insert(track) {
                    self.events.push(Event::Damage(
                        Damage::new(
                            DamageKind::MediaUnitDropped,
                            Severity::Degraded,
                            WAITING_FOR_PARAMETER_SETS,
                        )
                        .with_ordinal(u64::from(track.value())),
                    ));
                }
                continue;
            }
            self.events.push(Event::Sample {
                track,
                sample,
                join: None,
            });
        }
    }

    pub(crate) fn reset(&mut self) {
        self.flush();
        self.depa = depacketiser(&self.declared, self.limits);
        self.without_config = without_config(&self.declared);
        self.waiting_reported.clear();
        self.announced = false;
    }

    /// Whether the events not taken yet hold a sample.
    pub(crate) fn has_sample(&self) -> bool {
        self.events
            .iter()
            .any(|e| matches!(e, Event::Sample { .. }))
    }

    pub(crate) fn take_events(&mut self) -> Vec<Event> {
        core::mem::take(&mut self.events)
    }

    pub(crate) fn take_accepted_bytes(&mut self) -> u64 {
        core::mem::take(&mut self.accepted_bytes)
    }

    pub(crate) fn stats(&self) -> crate::udp::DatagramStats {
        crate::udp::DatagramStats {
            datagrams: self.datagrams,
            malformed: self.dropped,
            ..crate::udp::DatagramStats::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use broadcast_core::Serialize;
    use rtp_packet::Ssrc;

    const SPROP: &str = "Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA==";
    const MAX_SDP_BYTES: usize = crate::test_support::DEFAULT_RTSP_LIMITS.max_sdp_bytes;
    const VIDEO_PORT: u16 = 5004;
    const AUDIO_PORT: u16 = 5006;

    fn limits() -> RtpStreamLimits {
        test_harness::client::DEFAULT_RTP
    }

    fn sdp(audio_port: u16) -> String {
        format!(
            "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\n\
             m=video {VIDEO_PORT} RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\n\
             a=fmtp:96 packetization-mode=1;sprop-parameter-sets={SPROP}\r\n\
             m=audio {audio_port} RTP/AVP 96\r\na=rtpmap:96 MPEG4-GENERIC/44100/2\r\n\
             a=fmtp:96 streamtype=5;profile-level-id=1;mode=AAC-hbr;sizelength=13;indexlength=3;\
             indexdeltalength=3;config=1210\r\n"
        )
    }

    #[test]
    fn sections_skipped_past_the_track_limit_are_reported_as_one_count() {
        const OTHER_PORT: u16 = 9999;
        const SKIPPED: usize = 20_000;
        const MAX_TRACKS: usize = 4;
        let mut text = String::from("v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\n");
        for _ in 0..SKIPPED {
            text.push_str(&format!(
                "m=video {OTHER_PORT} RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\n"
            ));
        }
        text.push_str(&format!(
            "m=video {VIDEO_PORT} RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\n"
        ));
        let mut sdp_rtp =
            SdpRtp::new(&text, limits(), MAX_TRACKS, MAX_SDP_BYTES, &[VIDEO_PORT]).expect("sdp");
        sdp_rtp.announce();
        let counts: Vec<Option<u64>> = sdp_rtp
            .take_events()
            .into_iter()
            .filter_map(|event| match event {
                Event::Damage(damage) => Some(damage.location().count()),
                _ => None,
            })
            .collect();
        assert_eq!(counts.len(), MAX_TRACKS + 1);
        assert_eq!(counts.last(), Some(&Some((SKIPPED - MAX_TRACKS) as u64)));
    }

    #[test]
    fn an_sdp_over_the_limit_is_an_invalid_configuration() {
        let text = sdp(AUDIO_PORT);
        let result = SdpRtp::new(
            &text,
            limits(),
            8,
            text.len() - 1,
            &[VIDEO_PORT, AUDIO_PORT],
        );
        assert!(matches!(
            result,
            Err(Error::InvalidConfig(crate::error::ConfigField::UdpSdp))
        ));
        assert!(SdpRtp::new(&text, limits(), 8, text.len(), &[VIDEO_PORT, AUDIO_PORT]).is_ok());
    }

    fn packet(seq: u16, timestamp: u32, payload_type: u8, payload: &[u8]) -> Vec<u8> {
        let wire = RtpPacket {
            marker: true,
            payload_type,
            sequence_number: seq.into(),
            timestamp,
            ssrc: Ssrc::new(7),
            csrc: Vec::new(),
            extension: None,
            padding: None,
            payload,
        };
        let mut bytes = vec![0u8; wire.serialized_len()];
        wire.serialize_into(&mut bytes).expect("serialize");
        bytes
    }

    fn aac(seq: u16, timestamp: u32) -> Vec<u8> {
        let frame = [0x21u8, 0x10, 0x04];
        let size_bits = (frame.len() as u16) << 3;
        let mut payload = vec![0x00, 0x10];
        payload.extend_from_slice(&size_bits.to_be_bytes());
        payload.extend_from_slice(&frame);
        packet(seq, timestamp, 96, &payload)
    }

    fn samples_per_track(events: &[Event]) -> BTreeMap<u32, usize> {
        let mut out = BTreeMap::new();
        for event in events {
            if let Event::Sample { track, .. } = event {
                *out.entry(track.value()).or_insert(0) += 1;
            }
        }
        out
    }

    #[test]
    fn two_sections_sharing_a_payload_type_on_different_ports_each_reach_their_own_track() {
        let mut sdp_rtp = SdpRtp::new(
            &sdp(AUDIO_PORT),
            limits(),
            8,
            MAX_SDP_BYTES,
            &[VIDEO_PORT, AUDIO_PORT],
        )
        .expect("sdp");
        sdp_rtp.announce();
        for i in 0..4u16 {
            sdp_rtp.push(
                VIDEO_PORT,
                &packet(i, u32::from(i) * 3000, 96, &[0x65, 0xAA, 0xBB]),
            );
            sdp_rtp.push(AUDIO_PORT, &aac(i, u32::from(i) * 1024));
        }
        sdp_rtp.flush();
        let events = sdp_rtp.take_events();
        let per_track = samples_per_track(&events);
        assert_eq!(per_track.len(), 2, "{per_track:?}");
        assert!(per_track.values().all(|&n| n >= 3), "{per_track:?}");
        assert!(
            !events.iter().any(|e| matches!(e, Event::Damage(_))),
            "no packet was misrouted or unknown"
        );
    }

    #[test]
    fn a_packet_for_an_undeclared_section_is_reported_once() {
        let mut sdp_rtp = SdpRtp::new(
            &sdp(AUDIO_PORT),
            limits(),
            8,
            MAX_SDP_BYTES,
            &[VIDEO_PORT, AUDIO_PORT],
        )
        .expect("sdp");
        sdp_rtp.announce();
        let _ = sdp_rtp.take_events();
        sdp_rtp.push(9000, &packet(1, 0, 96, &[0x65]));
        sdp_rtp.push(9000, &packet(2, 3000, 96, &[0x65]));
        sdp_rtp.push(VIDEO_PORT, &packet(3, 3000, 111, &[0x65]));
        let damage: Vec<_> = sdp_rtp
            .take_events()
            .into_iter()
            .filter(|e| matches!(e, Event::Damage(_)))
            .collect();
        assert_eq!(damage.len(), 2, "one per distinct (port, payload type)");
    }

    #[test]
    fn a_section_on_a_port_not_received_is_not_announced_and_is_reported() {
        let mut sdp_rtp =
            SdpRtp::new(&sdp(AUDIO_PORT), limits(), 8, MAX_SDP_BYTES, &[VIDEO_PORT]).expect("sdp");
        sdp_rtp.announce();
        let events = sdp_rtp.take_events();
        let Some(Event::Tracks(specs)) = events.first() else {
            panic!("tracks first: {events:?}");
        };
        assert_eq!(specs.len(), 1);
        let damage: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                Event::Damage(d) => Some(d),
                _ => None,
            })
            .collect();
        assert_eq!(damage.len(), 1);
        assert_eq!(damage[0].kind(), DamageKind::TrackDropped);
        assert_eq!(damage[0].location().ordinal(), Some(2));
    }

    #[test]
    fn two_sections_that_cannot_be_told_apart_on_one_port_are_refused() {
        let same_port = sdp(VIDEO_PORT);
        assert!(matches!(
            SdpRtp::new(&same_port, limits(), 8, MAX_SDP_BYTES, &[VIDEO_PORT]),
            Err(Error::InvalidConfig(crate::error::ConfigField::UdpSdp))
        ));
    }
}
