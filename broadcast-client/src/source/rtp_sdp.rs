//! SDP-described RTP over datagrams (RFC 3550 §5.1, RFC 4566): the streams an out-of-band SDP
//! declares are played by the media section they belong to, then by RTP payload type within it
//! (a payload type is scoped to its `m=` section, so two sections may both use 96),
//! depayloaded with [`RtpStreamDepacketiser`] (RFC 6184 H.264, RFC 3640 AAC) and announced as
//! one [`Event::Tracks`] before any packet.
//!
//! A section is identified by its transport port. A source feeds the ports it is given: a
//! section on any other port can never receive a packet here, so it is not announced and is
//! reported as a dropped track. A section whose port is `0` (no port stated) belongs to the
//! first port the source feeds. Two sections that would be fed on one port with one payload
//! type cannot be told apart and are refused as an invalid SDP.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;

use broadcast_core::Parse;
use broadcast_core::damage::{Damage, DamageKind, Severity};
use broadcast_core::ids::TrackId;
use broadcast_core::timescale::Timescale;
use rtp_packet::RtpPacket;
use transmux::pipeline::CodecConfig;
use transmux::rtp::RtpMediaKind;
use transmux::{RtpLossEvent, RtpStreamDepacketiser, RtpStreamLimits, RtpStreamTrack, sdp_track};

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
    skipped: Vec<u64>,
}

pub(crate) struct SdpRtp {
    declared: Vec<Declared>,
    depa: RtpStreamDepacketiser,
    /// The caller's depacketiser bounds, kept for a reset.
    limits: RtpStreamLimits,
    by_section: BTreeMap<(u16, u8), TrackId>,
    skipped: Vec<u64>,
    unknown_reported: BTreeSet<(u16, u8)>,
    announced: bool,
    events: Vec<Event>,
    accepted_bytes: u64,
    datagrams: u64,
    dropped: u64,
}

fn declared(sdp: &str, max_tracks: usize, ports: &[u16]) -> Result<Sections, Error> {
    let invalid = Error::InvalidConfig(crate::error::ConfigField::UdpSdp);
    let session = rtsp_runtime::sdp::SdpDescription::parse(sdp).map_err(|_| invalid.clone())?;
    let Some(&default_port) = ports.first() else {
        return Err(invalid);
    };
    let mut fed = Vec::new();
    let mut skipped = Vec::new();
    let mut seen = BTreeSet::new();
    for (media_index, media) in session.medias.iter().enumerate() {
        let Some(track) = sdp_track(media) else {
            continue;
        };
        let Some(payload_type) = track.payload_type else {
            continue;
        };
        let position = u32::try_from(media_index).map_or(u32::MAX, |i| i.saturating_add(1));
        let port = if media.port == 0 {
            default_port
        } else {
            media.port
        };
        if !ports.contains(&port) {
            skipped.push(u64::from(position));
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
        return Err(invalid);
    }
    Ok(Sections { fed, skipped })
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

impl SdpRtp {
    pub(crate) fn new(
        sdp: &str,
        limits: RtpStreamLimits,
        max_tracks: usize,
        ports: &[u16],
    ) -> Result<Self, Error> {
        let Sections {
            fed: tracks,
            skipped,
        } = declared(sdp, max_tracks, ports)?;
        Ok(Self {
            depa: depacketiser(&tracks, limits),
            limits,
            by_section: tracks
                .iter()
                .map(|t| ((t.port, t.payload_type), t.track_id))
                .collect(),
            declared: tracks,
            skipped,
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
            self.events.push(Event::Tracks(self.depa.track_specs()));
            for &section in &self.skipped {
                self.events.push(Event::Damage(
                    Damage::new(
                        DamageKind::TrackDropped,
                        Severity::Degraded,
                        "SDP media section on a port this source does not receive",
                    )
                    .with_ordinal(section),
                ));
            }
        }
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
            let damage = match loss {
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
                _ => continue,
            };
            self.events.push(Event::Damage(damage));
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
        self.announced = false;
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
        let mut sdp_rtp =
            SdpRtp::new(&sdp(AUDIO_PORT), limits(), 8, &[VIDEO_PORT, AUDIO_PORT]).expect("sdp");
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
        let mut sdp_rtp =
            SdpRtp::new(&sdp(AUDIO_PORT), limits(), 8, &[VIDEO_PORT, AUDIO_PORT]).expect("sdp");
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
        let mut sdp_rtp = SdpRtp::new(&sdp(AUDIO_PORT), limits(), 8, &[VIDEO_PORT]).expect("sdp");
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
            SdpRtp::new(&same_port, limits(), 8, &[VIDEO_PORT]),
            Err(Error::InvalidConfig(crate::error::ConfigField::UdpSdp))
        ));
    }
}
