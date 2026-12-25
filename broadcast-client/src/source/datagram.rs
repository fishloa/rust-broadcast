//! Datagram ingest for the UDP and RTP sources: TS alignment checks, the RTP reorder buffer
//! (RFC 3550 5.1 sequence numbers, RFC 3551 payload type 33 for MP2T) and the loss counters.
//!
//! Everything here is a pure function of the datagrams and the caller's `now_us`.

use crate::ConnId;
use alloc::string::ToString;
use alloc::vec::Vec;
use core::net::{IpAddr, SocketAddr};
use core::time::Duration;

use broadcast_core::Parse;
use broadcast_core::stage::Instant;
use core::num::NonZeroU8;
use rtp_packet::payload::mp2t::{self, SyncCheck};
use rtp_packet::{Admit, ReorderBuffer, RtpPacket, SeqValidity, SeqVerdict, SourceSelector};

use url::{Host, Url};

use crate::source::srt::{Notice, SrtCaller};
use crate::srt::SrtCallerConfig;
use crate::udp::{DatagramStats, SSRC_PROBATION, UdpConfig};

const PROBATION: NonZeroU8 = NonZeroU8::MIN.saturating_add(SSRC_PROBATION.saturating_sub(1));
use crate::{Action, Error};
use broadcast_net::net::{JoinMismatch, MulticastJoin, UdpOptions};

struct Waiting {
    arrived: Instant,
    payload: Vec<u8>,
}

/// What [`Ingest`] keeps of a packet of a source on probation: its sequence number and payload.
type Held = (u16, Vec<u8>);

pub(crate) struct Ingest {
    rtp: bool,
    window: usize,
    window_bytes: usize,
    wait: Duration,
    source: SourceSelector<Held>,
    buffer: ReorderBuffer<Waiting>,
    held_bytes: usize,
    validity: SeqValidity,
    stats: DatagramStats,
    discontinuity: bool,
    damage: Vec<broadcast_core::damage::Damage>,
}

/// Sequence numbers are counted one per RTP packet (RFC 3550 §5.1), so the
/// time base a reported run is measured in is one tick per packet.
const RTP_TIMESCALE: broadcast_core::timescale::Timescale = broadcast_core::timescale!(1 << 16);

#[derive(Default)]
pub(crate) struct Released {
    pub payloads: Vec<Vec<u8>>,
    pub discontinuity: bool,
    /// What the transport gave up on: a run of packets the reorder buffer
    /// skipped, a datagram that is not TS, a packet the delivery engine
    /// dropped — the one `Damage` report per run.
    pub damage: Vec<broadcast_core::damage::Damage>,
}

impl Ingest {
    pub(crate) fn new(rtp: bool, config: &UdpConfig) -> Self {
        Self {
            rtp,
            window: config.reorder_packets,
            window_bytes: config.reorder_bytes,
            wait: config.reorder_wait,
            source: SourceSelector::new(PROBATION),
            buffer: ReorderBuffer::new(),
            held_bytes: 0,
            validity: SeqValidity::default(),
            stats: DatagramStats::default(),
            discontinuity: false,
            damage: Vec::new(),
        }
    }

    pub(crate) fn stats(&self) -> DatagramStats {
        self.stats
    }

    pub(crate) fn reset(&mut self) {
        self.source.reset();
        self.buffer.clear_held();
        self.held_bytes = 0;
        self.validity = SeqValidity::default();
        self.discontinuity = false;
    }

    pub(crate) fn push(&mut self, datagram: &[u8], now_us: u64) -> Released {
        self.stats.datagrams = self.stats.datagrams.saturating_add(1);
        let mut out = Vec::new();
        if self.rtp {
            self.push_rtp(datagram, now_us, &mut out);
        } else if mp2t::is_aligned_ts(datagram, SyncCheck::Every) {
            out.push(datagram.to_vec());
        } else {
            self.stats.malformed = self.stats.malformed.saturating_add(1);
            // Coalesced by cause: one report however long the run of
            // unaligned datagrams is.
            if !self
                .damage
                .iter()
                .any(|d| d.what() == "MPEG-2 TS datagram (not packet aligned)")
            {
                self.damage.push(
                    broadcast_core::damage::Damage::new(
                        broadcast_core::damage::DamageKind::MediaUnitDropped,
                        broadcast_core::damage::Severity::Degraded,
                        "MPEG-2 TS datagram (not packet aligned)",
                    )
                    .with_ordinal(self.stats.malformed),
                );
            }
        }
        self.finish(out)
    }

    pub(crate) fn poll(&mut self, now_us: u64) -> Released {
        let mut out = Vec::new();
        while let Some((ext, oldest)) = self.buffer.first_held() {
            let waited = Instant::from_micros(now_us).saturating_duration_since(oldest.arrived);
            if waited < self.wait {
                break;
            }
            self.skip_to(ext);
            self.drain(&mut out);
        }
        self.finish(out)
    }

    pub(crate) fn next_deadline(&self) -> Option<Instant> {
        let oldest = self.buffer.held().map(|h| h.arrived).min()?;
        oldest.checked_add(self.wait)
    }

    fn finish(&mut self, payloads: Vec<Vec<u8>>) -> Released {
        Released {
            payloads,
            discontinuity: core::mem::take(&mut self.discontinuity),
            damage: core::mem::take(&mut self.damage),
        }
    }

    fn push_rtp(&mut self, datagram: &[u8], now_us: u64, out: &mut Vec<Vec<u8>>) {
        let Ok(packet) = RtpPacket::parse(datagram) else {
            self.stats.malformed = self.stats.malformed.saturating_add(1);
            return;
        };
        if packet.payload_type != mp2t::PAYLOAD_TYPE
            || !mp2t::is_aligned_ts(packet.payload, SyncCheck::Every)
        {
            self.stats.malformed = self.stats.malformed.saturating_add(1);
            return;
        }
        let seq = packet.sequence_number.get();
        let ssrc = packet.ssrc.get();
        match self
            .source
            .admit(ssrc, seq, || (seq, packet.payload.to_vec()))
        {
            Admit::First => {
                self.buffer.set_expected(seq);
                self.validity.new_source(seq);
                self.sequenced(seq, packet.payload, now_us, out);
            }
            Admit::Current => self.sequenced(seq, packet.payload, now_us, out),
            Admit::Switch(held) => {
                self.resync();
                self.stats.late = self
                    .stats
                    .late
                    .saturating_sub(u64::try_from(held.len().saturating_sub(1)).unwrap_or(0));
                for (n, (held_seq, payload)) in held.iter().enumerate() {
                    if n == 0 {
                        self.buffer.set_expected(*held_seq);
                        self.validity.new_source(*held_seq);
                    }
                    self.sequenced(*held_seq, payload, now_us, out);
                }
            }
            _ => self.stats.late = self.stats.late.saturating_add(1),
        }
    }

    fn sequenced(&mut self, seq: u16, payload: &[u8], now_us: u64, out: &mut Vec<Vec<u8>>) {
        match self.validity.update_seq(seq) {
            SeqVerdict::WildJumpArmed => {
                self.stats.late = self.stats.late.saturating_add(1);
                return;
            }
            SeqVerdict::Valid { restarted: true } => {
                self.resync();
                self.buffer.set_expected(seq);
                self.validity.new_source(seq);
            }
            _ => {}
        }
        let delta = self.buffer.distance(seq);
        let window = i64::try_from(self.window).unwrap_or(i64::MAX);
        if delta < 0 {
            if -delta > window {
                self.resync();
                self.buffer.set_expected(seq);
                self.deliver(payload, out);
            } else {
                self.stats.late = self.stats.late.saturating_add(1);
            }
            return;
        }
        if delta == 0 {
            let filled_gap = self.buffer.held_len() != 0;
            self.deliver(payload, out);
            if filled_gap {
                self.stats.reordered = self.stats.reordered.saturating_add(1);
            }
            self.drain(out);
            return;
        }
        if delta > window {
            let target = self.buffer.ext_ahead(delta);
            self.give_up_all(out);
            self.skip_to(target);
            self.buffer.set_expected(seq);
            self.deliver(payload, out);
            return;
        }
        let ext = self.buffer.ext_ahead(delta);
        if self.buffer.holds(delta) {
            self.stats.duplicates = self.stats.duplicates.saturating_add(1);
            return;
        }
        if self.held_bytes.saturating_add(payload.len()) > self.window_bytes {
            self.give_up_all(out);
            self.skip_to(ext);
            self.buffer.set_expected(seq);
            self.deliver(payload, out);
            return;
        }
        self.held_bytes = self.held_bytes.saturating_add(payload.len());
        self.buffer.hold(
            delta,
            Waiting {
                arrived: Instant::from_micros(now_us),
                payload: payload.to_vec(),
            },
        );
    }

    fn deliver(&mut self, payload: &[u8], out: &mut Vec<Vec<u8>>) {
        out.push(payload.to_vec());
        self.buffer.advance();
    }

    fn drain(&mut self, out: &mut Vec<Vec<u8>>) {
        let held_bytes = &mut self.held_bytes;
        self.buffer.drain(|held| {
            *held_bytes = held_bytes.saturating_sub(held.payload.len());
            out.push(held.payload);
        });
    }

    fn skip_to(&mut self, ext: u64) {
        let skipped = self.buffer.skip_to(ext);
        let gap = skipped.lost();
        self.stats.lost = self.stats.lost.saturating_add(gap);
        if gap > 0 {
            // One report per skipped run, with the first sequence number and
            // how far the run reached.
            self.damage.push(
                broadcast_core::damage::Damage::new(
                    broadcast_core::damage::DamageKind::MediaUnitDropped,
                    broadcast_core::damage::Severity::Degraded,
                    "RTP packet run (reorder buffer skipped)",
                )
                .with_ordinal(skipped.from_ext)
                .with_media_time(broadcast_core::damage::MediaTimeRange::new(
                    RTP_TIMESCALE,
                    i64::try_from(skipped.from_ext).unwrap_or(i64::MAX),
                    i64::try_from(skipped.to_ext).unwrap_or(i64::MAX),
                )),
            );
        }
    }

    fn give_up_all(&mut self, out: &mut Vec<Vec<u8>>) {
        while let Some((first, _)) = self.buffer.first_held() {
            self.skip_to(first);
            self.drain(out);
        }
    }

    fn resync(&mut self) {
        self.buffer.restart(self.buffer.expected());
        self.held_bytes = 0;
        self.stats.resyncs = self.stats.resyncs.saturating_add(1);
        self.discontinuity = true;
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

    pub(crate) fn on_connected(&mut self, now_us: u64) -> Result<(), srt_runtime::Error> {
        match &mut self.kind {
            Kind::Srt(s) => {
                s.on_connected(now_us)?;
                self.collect();
            }
            Kind::Sdp(s) => s.announce(),
            Kind::Udp(_) => {}
        }
        Ok(())
    }

    pub(crate) fn on_datagram(&mut self, bytes: &[u8], now_us: u64) -> Released {
        match &mut self.kind {
            Kind::Udp(i) => i.push(bytes, now_us),
            Kind::Sdp(s) => {
                let port = match &self.address {
                    Address::Bind(addr) => addr.port(),
                    Address::Connect { port, .. } => *port,
                };
                s.push(port, bytes);
                Released::default()
            }
            Kind::Srt(s) => {
                s.on_datagram(bytes, now_us);
                self.collect()
            }
        }
    }

    pub(crate) fn poll(&mut self, now_us: u64) -> Released {
        match &mut self.kind {
            Kind::Udp(i) => i.poll(now_us),
            Kind::Sdp(_) => Released::default(),
            Kind::Srt(s) => {
                s.poll(now_us);
                self.collect()
            }
        }
    }

    fn collect(&mut self) -> Released {
        let Kind::Srt(s) = &mut self.kind else {
            return Released {
                payloads: Vec::new(),
                discontinuity: false,
                damage: Vec::new(),
            };
        };
        let out = s.take_out();
        self.sends.extend(out.sends);
        self.notices.extend(out.notices);
        Released {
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

    pub(crate) fn shutdown_datagram(&mut self, now_us: u64) -> Option<Vec<u8>> {
        match &mut self.kind {
            Kind::Srt(s) => s.shutdown_datagram(now_us),
            Kind::Udp(_) | Kind::Sdp(_) => None,
        }
    }

    pub(crate) fn next_deadline(&self, now_us: u64) -> Option<Instant> {
        match &self.kind {
            Kind::Udp(i) => i.next_deadline(),
            Kind::Sdp(_) => None,
            Kind::Srt(s) => s.next_deadline(now_us),
        }
    }

    pub(crate) fn stats(&self) -> DatagramStats {
        match &self.kind {
            Kind::Udp(i) => i.stats(),
            Kind::Sdp(s) => s.stats(),
            Kind::Srt(s) => s.stats(),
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
            last = ingest.push(&rtp(first.wrapping_add(i), ssrc, &body), 0);
        }
        last
    }

    #[test]
    fn a_rtp_sequence_restart_releases_the_new_run_without_a_loss() {
        let mut ingest = ingest(crate::test_support::udp_config().reorder_packets);
        push_run(&mut ingest, 100, 11, SSRC_A);
        let body = payload();
        let armed = ingest.push(&rtp(5_000, SSRC_A, &body), 0);
        assert!(armed.payloads.is_empty(), "the armed probe is dropped");
        let released = ingest.push(&rtp(5_001, SSRC_A, &body), 0);
        assert_eq!(released.payloads, vec![body.to_vec()]);
        assert!(released.discontinuity, "a restart is a discontinuity");
        assert_eq!(ingest.stats().lost, 0, "the restart is not a gap");
        ingest.push(&rtp(5_002, SSRC_A, &body), 0);
        assert_eq!(ingest.stats().lost, 0);
        assert_eq!(ingest.stats().resyncs, 1);
    }

    #[test]
    fn a_packet_exactly_the_window_behind_is_late_and_one_further_resyncs() {
        let mut ingest = ingest(8);
        push_run(&mut ingest, 100, 11, SSRC_A);
        assert_eq!(ingest.buffer.expected(), 111);
        let body = payload();
        let late = ingest.push(&rtp(103, SSRC_A, &body), 0);
        assert!(late.payloads.is_empty());
        assert_eq!(ingest.stats().late, 1, "exactly the window behind is late");
        assert_eq!(ingest.stats().resyncs, 0);
        let resynced = ingest.push(&rtp(102, SSRC_A, &body), 0);
        assert_eq!(resynced.payloads, vec![body.to_vec()]);
        assert_eq!(ingest.stats().resyncs, 1, "past the window resyncs");
    }

    #[test]
    fn a_second_ssrc_must_prove_consecutive_sequence_numbers_before_it_is_adopted() {
        let mut ingest = ingest(crate::test_support::udp_config().reorder_packets);
        push_run(&mut ingest, 100, 11, SSRC_A);
        let body = payload();
        for seq in [10u16, 20, 30] {
            let out = ingest.push(&rtp(seq, SSRC_B, &body), 0);
            assert!(out.payloads.is_empty());
        }
        assert_eq!(
            ingest.source.current(),
            Some(SSRC_A),
            "spoofed non-consecutive seqs"
        );
        assert_eq!(ingest.stats().resyncs, 0);
        let out = ingest.push(&rtp(200, SSRC_B, &body), 0);
        assert!(out.payloads.is_empty());
        let out = ingest.push(&rtp(201, SSRC_B, &body), 0);
        assert!(out.payloads.is_empty());
        assert_eq!(ingest.stats().late, 5, "five held, none delivered yet");
        let out = ingest.push(&rtp(202, SSRC_B, &body), 0);
        assert_eq!(
            out.payloads,
            vec![body.to_vec(); 3],
            "what was held comes with it"
        );
        assert!(out.discontinuity);
        assert_eq!(ingest.source.current(), Some(SSRC_B));
        assert_eq!(
            ingest.stats().late,
            3,
            "only the three that never proved anything"
        );
        assert_eq!(ingest.stats().resyncs, 1);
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
                    .push(&rtp(stray_seq, SSRC_B, &body), 0)
                    .payloads
                    .len();
            }
            delivered += ingest.push(&rtp(100 + n, SSRC_A, &body), 0).payloads.len();
        }
        assert_eq!(delivered, 300);
        assert_eq!(ingest.stats().resyncs, 0);
        assert_eq!(ingest.stats().lost, 0);
        let mut restarted = 0;
        for n in 0..50u16 {
            restarted += ingest
                .push(&rtp(9_000 + n, SSRC_B, &body), 0)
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
        ingest.push(&rtp(112, SSRC_A, &body), 0);
        assert!(ingest.buffer.held_len() != 0);
        ingest.reset();
        assert_eq!(ingest.source.current(), None);
        assert_eq!(ingest.source.on_probation(), 0);
        assert!(ingest.buffer.held_len() == 0);
        assert_eq!(ingest.held_bytes, 0);
        assert_eq!(ingest.validity, SeqValidity::default());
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
