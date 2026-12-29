//! Datagram ingest for the UDP and RTP sources: TS alignment checks, the RTP reorder buffer
//! (RFC 3550 5.1 sequence numbers, RFC 3551 payload type 33 for MP2T) and the loss counters.
//!
//! Everything here is a pure function of the datagrams and the caller's `now`.

use alloc::string::ToString;
use alloc::vec::Vec;
use core::net::{IpAddr, SocketAddr};

use broadcast_core::Parse;
use broadcast_core::stage::Instant;
use rtp_packet::payload::mp2t::{self, SyncCheck};
use rtp_packet::{Ingest as RtpIngest, IngestDamage, IngestLimits, RtpPacket};

use url::{Host, Url};

use crate::source::srt::{Notice, SrtCaller};
use crate::srt::SrtCallerConfig;
use crate::udp::{DatagramStats, UdpConfig};
use crate::{Action, ConnId, Error};
use broadcast_net::net::{JoinMismatch, MulticastJoin, UdpOptions};

/// The MPEG-2 TS datagram check and the RTP MP2T payload check of the plain UDP and RTP
/// sources, around the shared RTP reception of `rtp-packet`.
pub(crate) struct Ingest {
    is_rtp: bool,
    rtp: RtpIngest,
    datagrams: u64,
    malformed: u64,
    reset_damage: Vec<broadcast_core::damage::Damage>,
}

#[derive(Default)]
pub(crate) struct Released {
    /// Payloads from before the discontinuity, if there is one.
    pub tail: Vec<Vec<u8>>,
    pub payloads: Vec<Vec<u8>>,
    pub discontinuity: bool,
    /// What the transport gave up on: a run of packets the reorder buffer
    /// skipped, a datagram that is not TS, a packet the delivery engine
    /// dropped; the one `Damage` report per run.
    pub damage: Vec<broadcast_core::damage::Damage>,
}

impl Ingest {
    pub(crate) fn new(rtp: bool, config: &UdpConfig) -> Self {
        let limits = IngestLimits::with_reorder(
            config.reorder_packets,
            config.reorder_bytes,
            config.reorder_wait,
            config.source,
        );
        Self {
            is_rtp: rtp,
            rtp: RtpIngest::new(limits),
            datagrams: 0,
            malformed: 0,
            reset_damage: Vec::new(),
        }
    }

    pub(crate) fn stats(&self) -> DatagramStats {
        let shared = self.rtp.stats();
        DatagramStats {
            datagrams: self.datagrams,
            malformed: self.malformed,
            lost: shared.lost,
            reordered: shared.reordered,
            duplicates: shared.duplicates,
            late: shared.late,
            resyncs: shared.resyncs,
            ..DatagramStats::default()
        }
    }

    pub(crate) fn reset(&mut self) {
        let out = self.rtp.reset();
        let mut released = Released::default();
        self.released(out, &mut released);
        self.reset_damage = released.damage;
    }

    #[cfg(test)]
    pub(crate) fn take_reset_damage(&mut self) -> Vec<broadcast_core::damage::Damage> {
        core::mem::take(&mut self.reset_damage)
    }

    pub(crate) fn push(&mut self, datagram: &[u8], now: Instant) -> Released {
        self.datagrams = self.datagrams.saturating_add(1);
        if !self.is_rtp {
            let mut out = Released::default();
            self.push_ts(datagram, &mut out);
            return out;
        }
        let Ok(packet) = RtpPacket::parse(datagram) else {
            self.malformed = self.malformed.saturating_add(1);
            return Released::default();
        };
        if packet.payload_type != mp2t::PAYLOAD_TYPE
            || !mp2t::is_aligned_ts(packet.payload, SyncCheck::Every)
        {
            self.malformed = self.malformed.saturating_add(1);
            return Released::default();
        }
        let out = self.rtp.push(
            packet.sequence_number.get(),
            packet.ssrc.get(),
            packet.payload,
            now,
        );
        let mut released = Released::default();
        self.released(out, &mut released);
        released
    }

    pub(crate) fn poll(&mut self, now: Instant) -> Released {
        let out = self.rtp.poll(now);
        let mut released = Released::default();
        self.released(out, &mut released);
        released
    }

    pub(crate) fn next_deadline(&self) -> Option<Instant> {
        self.rtp.next_deadline()
    }

    #[cfg(test)]
    fn expected(&self) -> u16 {
        self.rtp.expected()
    }

    #[cfg(test)]
    fn source(&self) -> Option<u32> {
        self.rtp.source()
    }

    #[cfg(test)]
    fn held_packets(&self) -> usize {
        self.rtp.held_packets()
    }

    #[cfg(test)]
    fn held_source_packets(&self) -> usize {
        0
    }

    fn push_ts(&mut self, datagram: &[u8], out: &mut Released) {
        if mp2t::is_aligned_ts(datagram, SyncCheck::Every) {
            out.payloads.push(datagram.to_vec());
            return;
        }
        self.malformed = self.malformed.saturating_add(1);
        if !out
            .damage
            .iter()
            .any(|d| d.what() == "MPEG-2 TS datagram (not packet aligned)")
        {
            out.damage.push(
                broadcast_core::damage::Damage::new(
                    broadcast_core::damage::DamageKind::MediaUnitDropped,
                    broadcast_core::damage::Severity::Degraded,
                    "MPEG-2 TS datagram (not packet aligned)",
                )
                .with_ordinal(self.malformed),
            );
        }
    }

    fn released(&mut self, out: rtp_packet::PushOut, released: &mut Released) {
        released.tail = out.tail;
        released.payloads = out.payloads;
        released.discontinuity = out.discontinuity;
        if !self.reset_damage.is_empty() {
            released.damage.splice(0..0, self.reset_damage.drain(..));
        }
        for run in out.damage {
            released.damage.push(IngestDamage::of(run));
        }
    }
}

enum Kind {
    Udp(Box<Ingest>),
    Sdp(Box<crate::source::rtp_sdp::SdpRtp>),
    Srt(Box<SrtCaller>),
}

pub(crate) struct Effects {
    pub sends: Vec<Vec<u8>>,
    pub notices: Vec<Notice>,
}

/// Where a [`Datagram`] source binds or connects: a resolved local/multicast
/// [`SocketAddr`] (UDP/RTP receive) or a [`Host`] the host resolves (SRT caller).
enum Address {
    /// A literal address to bind.
    Bind(SocketAddr),
    /// A peer to resolve, then connect to.
    Connect { host: Host, port: u16 },
}

pub(crate) struct Datagram {
    address: Address,
    options: UdpOptions,
    kind: Kind,
    sends: Vec<Vec<u8>>,
    notices: Vec<Notice>,
}

impl Datagram {
    pub(crate) fn udp(
        url: &Url,
        config: &UdpConfig,
        rtp: bool,
        rtp_limits: transmux::RtpStreamLimits,
        max_sdp_tracks: usize,
        max_sdp_bytes: usize,
    ) -> Result<Self, Error> {
        let scheme = if rtp { "rtp" } else { "udp" };
        let ip = match url.host() {
            Some(Host::Ipv4(a)) => IpAddr::V4(a),
            Some(Host::Ipv6(a)) => IpAddr::V6(a),
            // A non-special URL scheme (udp/rtp) keeps a numeric host as an opaque
            // `Domain`, so `127.0.0.1` arrives here, not as `Host::Ipv4`: accept it
            // when it parses as an IP literal, and reject a real host name.
            Some(Host::Domain(name)) => match name.parse::<IpAddr>() {
                Ok(ip) => ip,
                Err(_) => {
                    return Err(Error::DatagramHostNotIp {
                        scheme,
                        host: name.to_string(),
                    });
                }
            },
            None => return Err(Error::InvalidUrl("missing host".to_string())),
        };
        let port = match url.port() {
            Some(p) if p != 0 => p,
            _ => return Err(Error::InvalidUrl("missing port".to_string())),
        };
        let mut options = config.options.clone();
        if ip.is_multicast() {
            let join = options
                .join
                .take()
                .unwrap_or_else(|| MulticastJoin::new(ip));
            options = options.with_join(join.with_group(ip));
        } else if options.join.is_some() {
            return Err(Error::InvalidConfig(crate::error::ConfigField::UdpJoin));
        }
        options.validate().map_err(|error| {
            Error::InvalidConfig(match error {
                JoinMismatch::Family => crate::error::ConfigField::UdpJoinInterface,
                JoinMismatch::SourceFamily => crate::error::ConfigField::UdpJoinSource,
                _ => crate::error::ConfigField::UdpJoinGroup,
            })
        })?;
        let kind = match config.sdp.as_deref() {
            Some(sdp) if rtp => Kind::Sdp(Box::new(crate::source::rtp_sdp::SdpRtp::new(
                sdp,
                rtp_limits,
                max_sdp_tracks,
                max_sdp_bytes,
                &[port],
            )?)),
            Some(_) => return Err(Error::InvalidConfig(crate::error::ConfigField::UdpSdp)),
            None => Kind::Udp(Box::new(Ingest::new(rtp, config))),
        };
        Ok(Self {
            address: Address::Bind(SocketAddr::new(ip, port)),
            options,
            kind,
            sends: Vec::new(),
            notices: Vec::new(),
        })
    }

    pub(crate) fn srt(
        url: &Url,
        config: &SrtCallerConfig,
        profile: broadcast_core::Profile,
    ) -> Result<Self, Error> {
        let Some(host) = url.host() else {
            return Err(Error::InvalidUrl("missing host".to_string()));
        };
        let host = host.to_owned();
        let port = match url.port() {
            Some(p) if p != 0 => p,
            _ => return Err(Error::InvalidUrl("missing port".to_string())),
        };
        Ok(Self {
            address: Address::Connect { host, port },
            options: config.udp.clone(),
            kind: Kind::Srt(Box::new(SrtCaller::new(config, profile)?)),
            sends: Vec::new(),
            notices: Vec::new(),
        })
    }

    pub(crate) fn bind_action(&mut self, conn: ConnId) -> Action {
        match &mut self.kind {
            Kind::Udp(i) => i.reset(),
            Kind::Sdp(s) => s.reset(),
            Kind::Srt(s) => s.reset(),
        }
        match &self.address {
            Address::Bind(addr) => Action::UdpBind {
                conn,
                addr: *addr,
                options: self.options.clone(),
            },
            Address::Connect { host, port } => Action::UdpConnect {
                conn,
                host: host.clone(),
                port: *port,
                options: self.options.clone(),
            },
        }
    }

    pub(crate) fn on_connected(&mut self, now: Instant) -> Result<(), srt_runtime::Error> {
        match &mut self.kind {
            Kind::Srt(s) => {
                s.on_connected(now)?;
                self.collect();
            }
            Kind::Sdp(s) => s.announce(),
            Kind::Udp(_) => {}
        }
        Ok(())
    }

    pub(crate) fn on_datagram(&mut self, bytes: &[u8], now: Instant) -> Released {
        match &mut self.kind {
            Kind::Udp(i) => i.push(bytes, now),
            Kind::Sdp(s) => {
                let port = match &self.address {
                    Address::Bind(addr) => addr.port(),
                    Address::Connect { port, .. } => *port,
                };
                s.push(port, bytes);
                Released::default()
            }
            Kind::Srt(s) => {
                s.on_datagram(bytes, now);
                self.collect()
            }
        }
    }

    pub(crate) fn poll(&mut self, now: Instant) -> Released {
        match &mut self.kind {
            Kind::Udp(i) => i.poll(now),
            Kind::Sdp(_) => Released::default(),
            Kind::Srt(s) => {
                s.poll(now);
                self.collect()
            }
        }
    }

    fn collect(&mut self) -> Released {
        let Kind::Srt(s) = &mut self.kind else {
            return Released::default();
        };
        let out = s.take_out();
        self.sends.extend(out.sends);
        self.notices.extend(out.notices);
        Released {
            tail: Vec::new(),
            payloads: out.payloads,
            discontinuity: false,
            damage: out.damage,
        }
    }

    pub(crate) fn take_effects(&mut self) -> Effects {
        Effects {
            sends: core::mem::take(&mut self.sends),
            notices: core::mem::take(&mut self.notices),
        }
    }

    pub(crate) fn shutdown_datagram(&mut self, now: Instant) -> Option<Vec<u8>> {
        match &mut self.kind {
            Kind::Srt(s) => s.shutdown_datagram(now),
            Kind::Udp(_) | Kind::Sdp(_) => None,
        }
    }

    pub(crate) fn next_deadline(&self, now: Instant) -> Option<Instant> {
        match &self.kind {
            Kind::Udp(i) => i.next_deadline(),
            Kind::Sdp(_) => None,
            Kind::Srt(s) => s.next_deadline(now),
        }
    }

    pub(crate) fn stats(&self) -> DatagramStats {
        match &self.kind {
            Kind::Udp(i) => i.stats(),
            Kind::Sdp(s) => s.stats(),
            Kind::Srt(s) => s.stats(),
        }
    }

    /// Ends every unit an SDP-described RTP session still holds, for
    /// [`Self::take_sdp_output`]. Returns whether that completed a sample.
    pub(crate) fn flush_sdp(&mut self) -> bool {
        match &mut self.kind {
            Kind::Sdp(s) => s.flush(),
            Kind::Udp(_) | Kind::Srt(_) => {}
        }
        self.has_sdp_sample()
    }

    /// Whether the next [`Self::take_sdp_output`] holds a sample.
    pub(crate) fn has_sdp_sample(&self) -> bool {
        match &self.kind {
            Kind::Sdp(s) => s.has_sample(),
            Kind::Udp(_) | Kind::Srt(_) => false,
        }
    }

    /// The events an SDP-described RTP session produced since the last call, and the payload
    /// bytes it accepted; both empty for every other kind.
    pub(crate) fn take_sdp_output(&mut self) -> (Vec<crate::Event>, u64) {
        match &mut self.kind {
            Kind::Sdp(s) => (s.take_events(), s.take_accepted_bytes()),
            Kind::Udp(_) | Kind::Srt(_) => (Vec::new(), 0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use broadcast_core::Serialize;
    use mpeg_ts::ts::{TS_PACKET_SIZE, TS_SYNC_BYTE};
    use rtp_packet::Ssrc;

    const SSRC_A: u32 = 0xA1A1_A1A1;
    const SSRC_B: u32 = 0xB2B2_B2B2;

    fn at(us: u64) -> Instant {
        Instant::from_micros(us)
    }

    fn payload() -> [u8; TS_PACKET_SIZE] {
        let mut bytes = [0u8; TS_PACKET_SIZE];
        bytes[0] = TS_SYNC_BYTE;
        bytes
    }

    fn rtp(seq: u16, ssrc: u32, payload: &[u8]) -> Vec<u8> {
        let packet = RtpPacket {
            marker: false,
            payload_type: mp2t::PAYLOAD_TYPE,
            sequence_number: seq.into(),
            timestamp: u32::from(seq) * 90,
            ssrc: Ssrc::new(ssrc),
            csrc: Vec::new(),
            extension: None,
            padding: None,
            payload,
        };
        let mut buf = vec![0u8; packet.serialized_len()];
        packet.serialize_into(&mut buf).expect("serialize");
        buf
    }

    fn ingest(window: usize) -> Ingest {
        let config = UdpConfig {
            reorder_packets: window,
            ..crate::test_support::udp_config()
        };
        Ingest::new(true, &config)
    }

    fn push_run(ingest: &mut Ingest, first: u16, count: u16, ssrc: u32) -> Released {
        let body = payload();
        let mut last = Released::default();
        for i in 0..count {
            last = ingest.push(&rtp(first.wrapping_add(i), ssrc, &body), at(0));
        }
        last
    }

    #[test]
    fn a_rtp_sequence_restart_releases_the_new_run_without_a_loss() {
        let mut ingest = ingest(crate::test_support::udp_config().reorder_packets);
        push_run(&mut ingest, 100, 11, SSRC_A);
        let body = payload();
        let armed = ingest.push(&rtp(5_000, SSRC_A, &body), at(0));
        assert!(armed.payloads.is_empty(), "the armed probe is dropped");
        let released = ingest.push(&rtp(5_001, SSRC_A, &body), at(0));
        assert_eq!(released.payloads, vec![body.to_vec()]);
        assert!(released.discontinuity, "a restart is a discontinuity");
        assert_eq!(ingest.stats().lost, 0, "the restart is not a gap");
        ingest.push(&rtp(5_002, SSRC_A, &body), at(0));
        assert_eq!(ingest.stats().lost, 0);
        assert_eq!(ingest.stats().resyncs, 1);
    }

    #[test]
    fn a_packet_exactly_the_window_behind_is_late_and_one_further_resyncs() {
        let mut ingest = ingest(8);
        push_run(&mut ingest, 100, 11, SSRC_A);
        assert_eq!(ingest.expected(), 111);
        let body = payload();
        let late = ingest.push(&rtp(103, SSRC_A, &body), at(0));
        assert!(late.payloads.is_empty());
        assert_eq!(ingest.stats().late, 1, "exactly the window behind is late");
        assert_eq!(ingest.stats().resyncs, 0);
        let resynced = ingest.push(&rtp(102, SSRC_A, &body), at(0));
        assert_eq!(resynced.payloads, vec![body.to_vec()]);
        assert_eq!(ingest.stats().resyncs, 1, "past the window resyncs");
    }

    #[test]
    fn a_second_ssrc_must_send_a_run_of_packets_before_it_is_adopted() {
        let mut ingest = ingest(crate::test_support::udp_config().reorder_packets);
        push_run(&mut ingest, 100, 11, SSRC_A);
        let body = payload();
        for seq in [10u16, 20, 30] {
            let out = ingest.push(&rtp(seq, SSRC_B, &body), at(0));
            assert!(out.payloads.is_empty());
        }
        assert_eq!(
            ingest.source(),
            Some(SSRC_A),
            "sequence numbers too far apart to be one run"
        );
        assert_eq!(ingest.stats().resyncs, 0);
        let out = ingest.push(&rtp(200, SSRC_B, &body), at(0));
        assert!(out.payloads.is_empty());
        let out = ingest.push(&rtp(201, SSRC_B, &body), at(0));
        assert!(out.payloads.is_empty());
        assert_eq!(ingest.stats().late, 5, "five held, none delivered yet");
        let out = ingest.push(&rtp(202, SSRC_B, &body), at(0));
        assert_eq!(
            out.payloads,
            vec![body.to_vec(); 6],
            "everything held of it comes with it"
        );
        assert!(out.discontinuity);
        assert_eq!(ingest.source(), Some(SSRC_B));
        assert_eq!(ingest.stats().late, 0, "all six were delivered");
        assert_eq!(ingest.stats().resyncs, 1);
    }

    /// A packet whose payload names its source and number.
    fn numbered(ssrc: u32, number: u16) -> (u16, u32, Vec<u8>) {
        let mut body = payload().to_vec();
        body[4..8].copy_from_slice(&ssrc.to_be_bytes());
        body[8..10].copy_from_slice(&number.to_be_bytes());
        (number, ssrc, body)
    }

    #[derive(Default)]
    struct Played {
        delivered: Vec<(u32, u16)>,
        discarded: u64,
        longest_wait: usize,
        stats: DatagramStats,
    }

    fn play(packets: &[(u16, u32, Vec<u8>)]) -> Played {
        let mut ingest = ingest(8);
        let mut played = Played::default();
        let mut waiting = 0;
        let take = |released: Released, played: &mut Played| {
            for damage in &released.damage {
                if damage.what() == "RTP packets of a source that is not followed" {
                    played.discarded += damage.location().ordinal().unwrap();
                }
            }
            let before = played.delivered.len();
            for payload in released.tail.iter().chain(&released.payloads) {
                played.delivered.push((
                    u32::from_be_bytes(payload[4..8].try_into().unwrap()),
                    u16::from_be_bytes(payload[8..10].try_into().unwrap()),
                ));
            }
            played.delivered.len() > before
        };
        for (seq, ssrc, body) in packets {
            waiting += 1;
            if take(ingest.push(&rtp(*seq, *ssrc, body), at(0)), &mut played) {
                waiting = 0;
            }
            played.longest_wait = played.longest_wait.max(waiting);
        }
        take(ingest.poll(at(u64::MAX / 2)), &mut played);
        ingest.reset();
        let reset = Released {
            damage: ingest.take_reset_damage(),
            ..Released::default()
        };
        take(reset, &mut played);
        played.stats = ingest.stats();
        played
    }

    fn run_of(ssrc: u32, numbers: core::ops::Range<u16>) -> Vec<(u16, u32, Vec<u8>)> {
        numbers.map(|n| numbered(ssrc, n)).collect()
    }

    /// What never recovered: a new source with every packet repeated or every pair swapped, and
    /// two new sources in turn.
    #[test]
    fn a_dead_source_never_stalls_the_stream() {
        let old = run_of(SSRC_A, 0..20);
        let repeated = run_of(SSRC_B, 500..700)
            .into_iter()
            .flat_map(|p| [p.clone(), p]);
        let mut swapped = run_of(SSRC_B, 500..700);
        for pair in swapped.chunks_mut(2) {
            pair.reverse();
        }
        let in_turn = run_of(SSRC_B, 500..700)
            .into_iter()
            .zip(run_of(0xC3, 9_000..9_200))
            .flat_map(|(b, c)| [b, c]);
        for (name, new) in [
            ("repeated", repeated.collect::<Vec<_>>()),
            ("swapped", swapped),
            ("in turn", in_turn.collect()),
        ] {
            let mut wire = old.clone();
            wire.extend(new);
            let played = play(&wire);
            let of_new = played.delivered.iter().filter(|d| d.0 == SSRC_B).count();
            assert_eq!(of_new, 200, "{name}");
            assert!(played.longest_wait <= 5, "{name}: {}", played.longest_wait);
        }
    }

    /// Restarts, overlaps, strays, a second stream, loss, swaps and duplicates from a seed: each
    /// packet comes out once and in order, or is counted, and nothing waits beyond the bound.
    #[test]
    fn whatever_is_mixed_every_packet_is_delivered_or_reported_and_nothing_stalls() {
        let silence = crate::test_support::udp_config().source.silence.get() as usize;
        for seed in 1..=600u64 {
            let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
            let mut below = |limit: usize| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                usize::try_from(state >> 11).unwrap() % limit
            };
            let mut wire: Vec<(u16, u32, Vec<u8>)> = Vec::new();
            for life in 0..4u32 {
                let first = u16::try_from(below(50_000)).unwrap();
                let run = run_of(
                    life + 1,
                    first..first + 100 + u16::try_from(below(200)).unwrap(),
                );
                let overlap = [0, 0, 2, 40, 200][below(5)].min(wire.len());
                let mut tail = wire.split_off(wire.len() - overlap).into_iter();
                for packet in run {
                    wire.push(packet);
                    wire.extend(tail.next());
                }
                wire.extend(tail);
            }
            let (lost, swapped, repeated, strays) = (
                [0, 0, 5][below(3)],
                [0, 10, 100][below(3)],
                [0, 10, 100][below(3)],
                [0, 0, 5][below(3)],
            );
            let mut sent = Vec::new();
            for packet in wire {
                if below(100) < strays {
                    let number = u16::try_from(below(1 << 16)).unwrap();
                    sent.push(numbered(90 + u32::from(number % 3), number));
                }
                if below(100) < lost {
                    continue;
                }
                if below(100) < repeated {
                    sent.push(packet.clone());
                }
                sent.push(packet);
            }
            let mut at = 1;
            while at < sent.len() {
                if below(100) < swapped {
                    sent.swap(at - 1, at);
                    at += 1;
                }
                at += 1;
            }
            let played = play(&sent);
            let mut once = played.delivered.clone();
            once.sort_unstable();
            once.dedup();
            assert_eq!(once.len(), played.delivered.len(), "seed {seed}: once each");
            let mut arrived: Vec<(u32, u16)> = sent.iter().map(|p| (p.1, p.0)).collect();
            arrived.sort_unstable();
            arrived.dedup();
            let gone = arrived.len() - once.len();
            let told = played.discarded + played.stats.late;
            assert!(gone as u64 <= told, "seed {seed}: {gone} gone, {told} told");
            if lost == 0 && swapped == 0 && repeated == 0 {
                assert_eq!(
                    gone as u64, played.discarded,
                    "seed {seed}: every packet not delivered is in one report"
                );
                assert!(played.stats.late >= played.discarded, "seed {seed}");
            }
            let bound = 2 * (silence + 8);
            assert!(
                played.longest_wait <= bound,
                "seed {seed}: nothing for {} packets",
                played.longest_wait
            );
        }
    }

    #[test]
    fn a_second_stream_on_the_port_is_reported_packet_for_packet() {
        let wire: Vec<_> = run_of(SSRC_A, 0..1000)
            .into_iter()
            .zip(run_of(SSRC_B, 0..1000))
            .flat_map(|(a, b)| [a, b])
            .collect();
        let played = play(&wire);
        assert_eq!(
            played.delivered,
            (0..1000).map(|n| (SSRC_A, n)).collect::<Vec<_>>()
        );
        assert_eq!(played.discarded, 1000);
    }

    /// What the reorder buffer held of the old source comes out before the discontinuity.
    #[test]
    fn a_restart_delivers_what_waited_behind_a_hole() {
        let mut wire = run_of(SSRC_A, 0..20);
        wire.remove(17);
        wire.extend(run_of(SSRC_B, 500..510));
        let played = play(&wire);
        assert_eq!(played.delivered.len(), 29);
        assert_eq!(played.delivered[18], (SSRC_A, 19));
        assert_eq!(played.stats.lost, 1);
    }

    #[test]
    fn strays_mixed_into_a_stream_cost_it_nothing_and_a_restart_loses_no_packet() {
        let mut ingest = ingest(crate::test_support::udp_config().reorder_packets);
        let body = payload();
        let mut delivered = 0;
        let mut stray_seq = 40_000u16;
        for n in 0..300u16 {
            if n % 7 == 3 {
                stray_seq = stray_seq.wrapping_mul(31).wrapping_add(17);
                delivered += ingest
                    .push(&rtp(stray_seq, SSRC_B, &body), at(0))
                    .payloads
                    .len();
            }
            delivered += ingest
                .push(&rtp(100 + n, SSRC_A, &body), at(0))
                .payloads
                .len();
        }
        assert_eq!(delivered, 300);
        assert_eq!(ingest.stats().resyncs, 0);
        assert_eq!(ingest.stats().lost, 0);
        let mut restarted = 0;
        for n in 0..50u16 {
            restarted += ingest
                .push(&rtp(9_000 + n, SSRC_B, &body), at(0))
                .payloads
                .len();
        }
        assert_eq!(
            restarted, 50,
            "the packets held while it proved itself come out"
        );
        assert_eq!(ingest.stats().resyncs, 1);
        assert_eq!(ingest.stats().lost, 0);
    }

    #[test]
    fn reset_forgets_the_source_the_held_packets_and_the_validity_state() {
        let mut ingest = ingest(crate::test_support::udp_config().reorder_packets);
        push_run(&mut ingest, 100, 11, SSRC_A);
        let body = payload();
        ingest.push(&rtp(112, SSRC_A, &body), at(0));
        assert!(ingest.held_packets() != 0);
        ingest.reset();
        assert_eq!(ingest.source(), None);
        assert_eq!(ingest.held_source_packets(), 0);
        assert!(ingest.held_packets() == 0);
        assert_eq!(ingest.held_source_packets(), 0);
    }

    #[test]
    fn an_srt_url_with_port_zero_is_refused() {
        let url = Url::parse("srt://example.test:0/").expect("url");
        assert!(matches!(
            Datagram::srt(
                &url,
                &crate::test_support::srt_caller_config(),
                broadcast_core::Profile::Headend,
            ),
            Err(Error::InvalidUrl(_))
        ));
    }
}
