//! Recorded sessions of the UDP, RTP and RTP-with-SDP sources: for each situation a host drives a
//! real [`Session`] on a simulated clock and logs what comes out of it: every action the session
//! surfaces, every event with the time it was read, and the session's counters at the end.
//! The recording lives in `golden/client/rtp-sessions.txt`. `REGENERATE_RTP_SESSIONS=1` rewrites
//! the file (never in CI).

use core::num::NonZeroU32;
use core::time::Duration;
use std::fmt::Write as _;

use broadcast_client::bounds::UdpReorderLimits;
use broadcast_client::{Action, Config, ConnId, Error, Event, Session, SourceKind, UdpConfig};
use broadcast_core::Serialize;
use broadcast_core::damage::DamagePolicy;
use broadcast_core::stage::Instant;
use rtp_packet::payload::mp2t;
use rtp_packet::{RtpPacket, Ssrc};
use url::Url;

const GOLDEN: &str = "golden/client/rtp-sessions.txt";
const REGENERATE_ENV: &str = "REGENERATE_RTP_SESSIONS";
const AUDIO_TRACK: u32 = 2;
const SSRC_A: u32 = 0xA1A1_A1A1;
const SSRC_B: u32 = 0xB2B2_B2B2;
const SSRC_C: u32 = 0xC3C3_C3C3;
const TS_LEN: usize = 188;
const H264_PT: u8 = 96;
const AAC_PT: u8 = 97;

fn at(us: u64) -> Instant {
    Instant::from_micros(us)
}

fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
    })
}

fn mask_bytes(bytes: &[u8]) -> String {
    const KEYS: [&[u8]; 4] = [b"nonce=\"", b"cnonce=\"", b"response=\"", b"opaque=\""];
    let mut out = Vec::new();
    let mut rest = bytes;
    while let Some(at) = KEYS
        .iter()
        .filter_map(|key| Some(rest.windows(key.len()).position(|w| w == *key)? + key.len()))
        .min()
    {
        out.extend_from_slice(&rest[..at]);
        out.push(b'*');
        rest = &rest[at..];
        if let Some(close) = rest.iter().position(|b| *b == b'"') {
            rest = &rest[close..];
        }
    }
    out.extend_from_slice(rest);
    String::from_utf8_lossy(&out)
        .replace('\r', "\\r")
        .replace('\n', "\\n")
}

enum Open {
    Live(Box<Sim>),
    Failed(String),
}

impl Open {
    fn live(self) -> Sim {
        match self {
            Open::Live(sim) => *sim,
            Open::Failed(out) => panic!("session did not open:\n{out}"),
        }
    }
}

struct Sim {
    session: Session,
    now: u64,
    out: String,
    conn: Option<ConnId>,
    wake: Option<u64>,
}

impl Sim {
    fn open(name: &str, url: &str, config: Config) -> Open {
        match Session::open(Url::parse(url).expect("url"), config, at(0)) {
            Ok(session) => {
                let mut sim = Self {
                    session,
                    now: 0,
                    out: String::new(),
                    conn: None,
                    wake: None,
                };
                let _ = writeln!(sim.out, "## {name}");
                sim.settle();
                Open::Live(Box::new(sim))
            }
            Err(error) => {
                let mut out = String::new();
                let _ = writeln!(out, "## {name}");
                let _ = writeln!(out, "open-error {}", error_line(&error));
                out.push_str("## end\n\n");
                Open::Failed(out)
            }
        }
    }

    fn render_action(&mut self, action: &Action) {
        let now = self.now;
        match action {
            Action::WakeAt(when) => {
                let us = when.as_micros();
                let _ = writeln!(
                    self.out,
                    "@{now} wake_at +{}",
                    us.saturating_sub(now).wrapping_add(1)
                );
                self.wake = Some(us);
            }
            Action::UdpBind { addr, options, .. } => {
                let _ = writeln!(self.out, "@{now} bind {addr} options={options:?}");
            }
            Action::UdpConnect {
                host,
                port,
                options,
                ..
            } => {
                let _ = writeln!(self.out, "@{now} connect {host}:{port} options={options:?}");
            }
            Action::Send { bytes, .. } => {
                let _ = writeln!(
                    self.out,
                    "@{now} send len={} fnv={:016x} {}",
                    bytes.len(),
                    fnv(bytes),
                    mask_bytes(bytes)
                );
            }
            other => {
                let _ = writeln!(self.out, "@{now} {other:?}");
            }
        }
    }

    fn settle(&mut self) {
        let mut steps = 0usize;
        loop {
            steps += 1;
            assert!(steps < 100_000, "runaway at {}", self.now);
            let mut progress = false;
            let mut actions = Vec::new();
            while let Some(action) = self.session.poll(at(self.now)) {
                progress = true;
                self.render_action(&action);
                actions.push(action);
            }
            let now = self.now;
            while let Some(event) = self.session.next_event() {
                progress = true;
                self.render_event(now, &event);
            }
            for action in actions {
                progress |= self.apply(action);
            }
            if !progress {
                break;
            }
        }
    }

    fn apply(&mut self, action: Action) -> bool {
        match action {
            Action::UdpBind { conn, .. } | Action::UdpConnect { conn, .. } => {
                self.conn = Some(conn);
                self.session.on_connected(conn, at(self.now));
                true
            }
            Action::TcpConnect { conn, .. } => {
                self.conn = Some(conn);
                true
            }
            Action::Close { conn } => {
                self.conn == Some(conn) && {
                    self.conn = None;
                    true
                }
            }
            _ => false,
        }
    }

    fn render_event(&mut self, now: u64, event: &Event) {
        match event {
            Event::Sample { track, sample, .. } => {
                let identity = if track.value() <= AUDIO_TRACK {
                    format!("fnv={:016x}", fnv(&sample.data))
                } else {
                    format!("len={}", sample.data.len())
                };
                let _ = writeln!(
                    self.out,
                    "@{now} sample track={} dts={:?} pts={:?} {identity} sync={}",
                    track.value(),
                    sample.timing.and_then(|t| t.dts()),
                    sample.timing.and_then(|t| t.pts()),
                    sample.flags.is_sync
                );
            }
            Event::Tracks(specs) => {
                let shown: Vec<String> = specs
                    .iter()
                    .map(|s| {
                        format!(
                            "{}:{}:{:?}",
                            s.track_id.value(),
                            s.timescale,
                            test_fixtures::without_default_reserved_debug(&format!(
                                "{:?}",
                                s.config
                            ))
                        )
                    })
                    .collect();
                let _ = writeln!(self.out, "@{now} tracks {shown:?}");
            }
            Event::Damage(damage) => {
                let _ = writeln!(
                    self.out,
                    "@{now} damage kind={:?} severity={:?} what={:?} location={:?}",
                    damage.kind(),
                    damage.severity(),
                    damage.what(),
                    damage.location()
                );
            }
            Event::Error { kind, fatal } => {
                let _ = writeln!(
                    self.out,
                    "@{now} error kind={} fatal={fatal} detail={:?}",
                    error_kind_name(kind),
                    mask_bytes(format!("{kind:?}").as_bytes())
                );
            }
            other => {
                let _ = writeln!(
                    self.out,
                    "@{now} event {}",
                    mask_bytes(format!("{other:?}").as_bytes())
                );
            }
        }
    }

    fn datagram(&mut self, bytes: &[u8]) {
        self.now += 1_000;
        if let Some(conn) = self.conn {
            self.session.on_data(conn, bytes, at(self.now));
        }
        self.settle();
    }

    fn advance_to(&mut self, us: u64) {
        if us < self.now {
            return;
        }
        self.now = us;
        self.settle();
    }

    fn wake_due(&mut self) {
        while let Some(wake) = self.wake {
            if wake > self.now {
                break;
            }
            self.advance_to(wake);
            if self.wake == Some(wake) {
                self.advance_to(wake.saturating_add(1));
            }
        }
    }

    fn failure(&mut self, error: bool) {
        self.now += 1_000;
        if let Some(conn) = self.conn.take() {
            let err =
                error.then(|| broadcast_client::TransportError::other("link lost".to_owned()));
            self.session.on_closed(conn, err, at(self.now));
        }
        self.settle();
    }

    fn reconnect(&mut self) {
        self.now += 1_000;
        self.session.reconnect(at(self.now));
        self.settle();
    }

    fn counters(&mut self, label: &str) {
        let _ = writeln!(
            self.out,
            "@{} {label} stats={:?} payload_bytes={} rtp_loss={} rtp_malformed={} rtcp={} rtcp_rejected={}",
            self.now,
            self.session.datagram_stats(),
            self.session.payload_bytes(),
            self.session.rtp_loss_count(),
            self.session.rtp_malformed_count(),
            self.session.rtcp_packet_count(),
            self.session.rtcp_rejected_count()
        );
    }

    fn finish(mut self) -> String {
        self.counters("final");
        self.out.push_str("## end\n\n");
        self.out
    }
}

fn close_out(z: Open) -> String {
    match z {
        Open::Live(sim) => (*sim).finish(),
        Open::Failed(out) => out,
    }
}

fn error_kind_name(kind: &broadcast_client::ErrorKind) -> &'static str {
    kind.name()
}

fn error_line(error: &Error) -> String {
    format!("{error:?}")
}

fn payload() -> [u8; TS_LEN] {
    let mut bytes = [0u8; TS_LEN];
    bytes[0] = mpeg_ts::ts::TS_SYNC_BYTE;
    bytes
}

fn numbered(ssrc: u32, number: u16) -> [u8; TS_LEN] {
    let mut body = payload();
    body[4..8].copy_from_slice(&ssrc.to_be_bytes());
    body[8..10].copy_from_slice(&number.to_be_bytes());
    body
}

fn rtp(
    seq: u16,
    ssrc: u32,
    payload_type: u8,
    marker: bool,
    timestamp: u32,
    payload: &[u8],
) -> Vec<u8> {
    let packet = RtpPacket {
        marker,
        payload_type,
        sequence_number: seq.into(),
        timestamp,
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

fn ts_rtp(seq: u16, ssrc: u32) -> Vec<u8> {
    let body = numbered(ssrc, seq);
    rtp(
        seq,
        ssrc,
        mp2t::PAYLOAD_TYPE,
        false,
        u32::from(seq) * 90,
        &body,
    )
}

fn config(udp: UdpConfig, policy: DamagePolicy) -> Config {
    let mut config = test_harness::client::config().into_relay();
    config.kind = SourceKind::Auto;
    config.udp = udp;
    config.damage_policy = policy;
    config
}

fn udp_config() -> UdpConfig {
    UdpConfig::new(
        broadcast_net::net::UdpOptions::default(),
        UdpReorderLimits::for_profile(broadcast_core::Profile::Headend)
            .with_reorder_packets(8)
            .with_reorder_bytes(4 * TS_LEN)
            .with_reorder_wait(Duration::from_millis(50))
            .with_source(
                rtp_packet::SourceLimits::for_profile(broadcast_core::Profile::Headend)
                    .with_probation(core::num::NonZeroU8::new(3).expect("non-zero"))
                    .with_silence(NonZeroU32::new(24).expect("non-zero")),
            ),
    )
}

fn sdp_config() -> UdpConfig {
    let mut udp = udp_config();
    udp.sdp = Some(SDP.to_owned());
    udp
}

const SDP: &str = "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\n\
m=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\n\
a=fmtp:96 packetization-mode=1;sprop-parameter-sets=Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA==\r\n\
m=audio 0 RTP/AVP 97\r\na=rtpmap:97 MPEG4-GENERIC/44100/2\r\n\
a=fmtp:97 streamtype=5;profile-level-id=1;mode=AAC-hbr;sizelength=13;indexlength=3;indexdeltalength=3;config=1210\r\n";

fn aac(seq: u16, timestamp: u32, ssrc: u32, payload_type: u8) -> Vec<u8> {
    let frame = [0x21u8, 0x10, 0x04];
    let size_bits = (frame.len() as u16) << 3;
    let mut payload = vec![0x00, 0x10];
    payload.extend_from_slice(&size_bits.to_be_bytes());
    payload.extend_from_slice(&frame);
    rtp(seq, ssrc, payload_type, true, timestamp, &payload)
}

fn udp_ts() -> String {
    let mut out = String::new();
    let url = "udp://239.1.1.1:6000";
    {
        match Sim::open(
            "udp-clean",
            url,
            config(udp_config(), DamagePolicy::default()),
        ) {
            Open::Live(sim) => {
                let mut sim = *sim;
                for n in 0..4u16 {
                    sim.datagram(&numbered(SSRC_A, n));
                }
                out.push_str(&sim.finish());
            }
            open => out.push_str(&close_out(open)),
        }
    }
    {
        match Sim::open(
            "udp-unaligned",
            url,
            config(udp_config(), DamagePolicy::default()),
        ) {
            Open::Live(sim) => {
                let mut sim = *sim;
                let mut short = payload().to_vec();
                short.pop();
                sim.datagram(&short);
                sim.datagram(&short);
                sim.datagram(&numbered(SSRC_A, 1));
                sim.datagram(&short);
                out.push_str(&sim.finish());
            }
            open => out.push_str(&close_out(open)),
        }
    }
    {
        match Sim::open(
            "udp-fail-policy",
            url,
            config(
                udp_config(),
                DamagePolicy::default().fail_on(broadcast_core::damage::Severity::Degraded),
            ),
        ) {
            Open::Live(sim) => {
                let mut sim = *sim;
                let mut short = payload().to_vec();
                short.pop();
                sim.datagram(&short);
                sim.datagram(&numbered(SSRC_A, 1));
                out.push_str(&sim.finish());
            }
            open => out.push_str(&close_out(open)),
        }
    }
    {
        match Sim::open(
            "udp-silence-rebind",
            url,
            config(udp_config(), DamagePolicy::default()),
        ) {
            Open::Live(sim) => {
                let mut sim = *sim;
                for n in 0..6u16 {
                    sim.datagram(&numbered(SSRC_A, n));
                }
                sim.wake_due();
                sim.datagram(&numbered(SSRC_A, 6));
                sim.failure(true);
                sim.wake_due();
                sim.advance_to(sim.now + 2_000_000);
                sim.wake_due();
                for n in 10..13u16 {
                    sim.datagram(&numbered(SSRC_A, n));
                }
                out.push_str(&sim.finish());
            }
            open => out.push_str(&close_out(open)),
        }
    }
    {
        match Sim::open(
            "udp-reconnect-and-close",
            url,
            config(udp_config(), DamagePolicy::default()),
        ) {
            Open::Live(sim) => {
                let mut sim = *sim;
                sim.datagram(&numbered(SSRC_A, 0));
                sim.reconnect();
                sim.datagram(&numbered(SSRC_A, 1));
                sim.session.close(at(sim.now));
                sim.settle();
                sim.datagram(&numbered(SSRC_A, 2));
                out.push_str(&sim.finish());
            }
            open => out.push_str(&close_out(open)),
        }
    }
    out
}

fn rtp_ts() -> String {
    let mut out = String::new();
    let url = "rtp://127.0.0.1:5004";
    let open = |name: &str, udp: UdpConfig, policy: DamagePolicy| {
        Sim::open(name, url, config(udp, policy)).live()
    };
    {
        let mut sim = open("rtp-clean", udp_config(), DamagePolicy::default());
        for n in 0..4u16 {
            sim.datagram(&ts_rtp(n, SSRC_A));
        }
        out.push_str(&sim.finish());
    }
    {
        let mut sim = open("rtp-loss", udp_config(), DamagePolicy::default());
        for n in [0u16, 1, 2, 5, 6, 7] {
            sim.datagram(&ts_rtp(n, SSRC_A));
        }
        sim.wake_due();
        sim.datagram(&ts_rtp(8, SSRC_A));
        out.push_str(&sim.finish());
    }
    {
        let mut sim = open(
            "rtp-reorder-in-window",
            udp_config(),
            DamagePolicy::default(),
        );
        for n in [10u16, 12, 11, 13] {
            sim.datagram(&ts_rtp(n, SSRC_A));
        }
        sim.wake_due();
        out.push_str(&sim.finish());
    }
    {
        let mut sim = open(
            "rtp-reorder-beyond-window",
            udp_config(),
            DamagePolicy::default(),
        );
        for n in [10u16, 20, 11, 21] {
            sim.datagram(&ts_rtp(n, SSRC_A));
        }
        sim.wake_due();
        out.push_str(&sim.finish());
    }
    {
        let mut sim = open("rtp-repeated", udp_config(), DamagePolicy::default());
        for n in [0u16, 1, 1, 2, 0] {
            sim.datagram(&ts_rtp(n, SSRC_A));
        }
        sim.datagram(&ts_rtp(4, SSRC_A));
        sim.datagram(&ts_rtp(4, SSRC_A));
        for n in [5u16, 6] {
            sim.datagram(&ts_rtp(n, SSRC_A));
        }
        out.push_str(&sim.finish());
    }
    {
        let mut sim = open("rtp-late", udp_config(), DamagePolicy::default());
        for n in 10..18u16 {
            sim.datagram(&ts_rtp(n, SSRC_A));
        }
        sim.datagram(&ts_rtp(3, SSRC_A));
        sim.datagram(&ts_rtp(9, SSRC_A));
        sim.datagram(&ts_rtp(17, SSRC_A));
        sim.datagram(&ts_rtp(0, SSRC_A));
        out.push_str(&sim.finish());
    }
    {
        let mut sim = open("rtp-wrap", udp_config(), DamagePolicy::default());
        for n in (0..10u32).map(|i| 65530u32.wrapping_add(i) as u16) {
            sim.datagram(&ts_rtp(n, SSRC_A));
        }
        for n in [2u32, 3, 65532, 65538, 65539].map(|n| n as u16) {
            sim.datagram(&ts_rtp(n, SSRC_A));
        }
        sim.wake_due();
        out.push_str(&sim.finish());
    }
    {
        let mut sim = open(
            "rtp-restart-same-ssrc",
            udp_config(),
            DamagePolicy::default(),
        );
        for n in 100..105u16 {
            sim.datagram(&ts_rtp(n, SSRC_A));
        }
        for n in [5_000u16, 5_001, 5_002] {
            sim.datagram(&ts_rtp(n, SSRC_A));
        }
        out.push_str(&sim.finish());
    }
    {
        let mut sim = open(
            "rtp-restart-new-ssrc",
            udp_config(),
            DamagePolicy::default(),
        );
        for n in 0..10u16 {
            sim.datagram(&ts_rtp(n, SSRC_A));
        }
        for n in 500..510u16 {
            sim.datagram(&ts_rtp(n, SSRC_B));
        }
        for n in 510..513u16 {
            sim.datagram(&ts_rtp(n, SSRC_B));
        }
        out.push_str(&sim.finish());
    }
    {
        let mut sim = open(
            "rtp-restart-delivers-waited",
            udp_config(),
            DamagePolicy::default(),
        );
        for n in 0..20u16 {
            if n != 17 {
                sim.datagram(&ts_rtp(n, SSRC_A));
            }
        }
        for n in 500..510u16 {
            sim.datagram(&ts_rtp(n, SSRC_B));
        }
        sim.wake_due();
        out.push_str(&sim.finish());
    }
    {
        let mut sim = open("rtp-two-senders", udp_config(), DamagePolicy::default());
        for n in 0..12u16 {
            sim.datagram(&ts_rtp(n, SSRC_A));
            sim.datagram(&ts_rtp(n, SSRC_B));
        }
        for n in 12..16u16 {
            sim.datagram(&ts_rtp(n, SSRC_A));
        }
        out.push_str(&sim.finish());
    }
    {
        let mut sim = open("rtp-stray-packets", udp_config(), DamagePolicy::default());
        let mut stray = 40_000u16;
        for n in 0..20u16 {
            if n % 5 == 3 {
                stray = stray.wrapping_mul(31).wrapping_add(17);
                sim.datagram(&ts_rtp(stray, SSRC_B));
            }
            sim.datagram(&ts_rtp(100 + n, SSRC_A));
        }
        for n in 0..12u16 {
            sim.datagram(&ts_rtp(9_000 + n, SSRC_C));
        }
        sim.wake_due();
        out.push_str(&sim.finish());
    }
    {
        let mut sim = open("rtp-damage", udp_config(), DamagePolicy::default());
        for n in 0..3u16 {
            sim.datagram(&ts_rtp(n, SSRC_A));
        }
        sim.datagram(&[0x80, 0x60]);
        sim.datagram(&rtp(3, SSRC_A, 96, false, 0, &payload()));
        let aligned = numbered(SSRC_A, 4);
        sim.datagram(&rtp(
            4,
            SSRC_A,
            mp2t::PAYLOAD_TYPE,
            false,
            0,
            &aligned[..100],
        ));
        let mut misaligned = vec![0u8; 2 * TS_LEN];
        misaligned[0] = mpeg_ts::ts::TS_SYNC_BYTE;
        sim.datagram(&rtp(5, SSRC_A, mp2t::PAYLOAD_TYPE, false, 0, &misaligned));
        for n in 5..7u16 {
            sim.datagram(&ts_rtp(n, SSRC_A));
        }
        out.push_str(&sim.finish());
    }
    {
        let mut sim = open("rtp-byte-bound", udp_config(), DamagePolicy::default());
        sim.datagram(&ts_rtp(0, SSRC_A));
        for n in [2u16, 3, 4, 5] {
            sim.datagram(&ts_rtp(n, SSRC_A));
        }
        sim.datagram(&ts_rtp(1, SSRC_A));
        sim.wake_due();
        out.push_str(&sim.finish());
    }
    {
        let mut sim = open("rtp-time-bound", udp_config(), DamagePolicy::default());
        sim.datagram(&ts_rtp(0, SSRC_A));
        sim.datagram(&ts_rtp(2, SSRC_A));
        sim.datagram(&ts_rtp(3, SSRC_A));
        sim.wake_due();
        sim.datagram(&ts_rtp(1, SSRC_A));
        out.push_str(&sim.finish());
    }
    {
        let mut sim = open("rtp-socket-replaced", udp_config(), DamagePolicy::default());
        for n in [0u16, 2, 3] {
            sim.datagram(&ts_rtp(n, SSRC_A));
        }
        sim.reconnect();
        sim.wake_due();
        for n in 10..14u16 {
            sim.datagram(&ts_rtp(n, SSRC_A));
        }
        sim.failure(false);
        sim.wake_due();
        sim.advance_to(sim.now + 2_000_000);
        sim.wake_due();
        for n in 20..23u16 {
            sim.datagram(&ts_rtp(n, SSRC_A));
        }
        out.push_str(&sim.finish());
    }
    {
        let mut sim = open(
            "rtp-fail-policy",
            udp_config(),
            DamagePolicy::default().fail_on(broadcast_core::damage::Severity::Degraded),
        );
        for n in [0u16, 1, 4] {
            sim.datagram(&ts_rtp(n, SSRC_A));
        }
        sim.wake_due();
        sim.datagram(&ts_rtp(6, SSRC_A));
        out.push_str(&sim.finish());
    }
    out
}

fn rtp_sdp() -> String {
    let mut out = String::new();
    let open = |name: &str, sdp: &str| {
        let mut udp = sdp_config();
        udp.sdp = Some(sdp.to_owned());
        Sim::open(
            name,
            "rtp://127.0.0.1:5004",
            config(udp, DamagePolicy::default()),
        )
        .live()
    };
    let try_open = |name: &str, sdp: &str| match Sim::open(
        name,
        "rtp://127.0.0.1:5004",
        config(
            {
                let mut udp = sdp_config();
                udp.sdp = Some(sdp.to_owned());
                udp
            },
            DamagePolicy::default(),
        ),
    ) {
        Open::Live(sim) => Ok(sim),
        Open::Failed(out) => Err(out),
    };
    {
        let mut sim = open("sdp-h264-aac", SDP);
        sim.datagram(&rtp(1, 1000, H264_PT, false, 1000, &[0x67, 0xAA]));
        sim.datagram(&rtp(2, 1000, H264_PT, false, 1000, &[0x68, 0xBB]));
        for n in 0..4u16 {
            sim.datagram(&rtp(
                3 + n,
                0xCAFE,
                H264_PT,
                true,
                1000 + u32::from(n) * 3000,
                &[0x65, 0xAA, 0xBB],
            ));
            sim.datagram(&aac(n, 1024 * u32::from(n), 0xCAFE, AAC_PT));
        }
        sim.failure(true);
        out.push_str(&sim.finish());
    }
    {
        let h265 = "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\n\
m=video 0 RTP/AVP 98\r\na=rtpmap:98 H265/90000\r\n\
a=fmtp:98 sprop-vps=QAEMAf//AWAAAAMAgAAAAwAAAwB4LAUg; sprop-sps=QgEBAWAAAAMAgAAAAwAAAwB4oAMAgAECRUA=; sprop-pps=RAHBcrRiQA==\r\n";
        let mut sim = open("sdp-h265", h265);
        sim.datagram(&rtp(1, 0x1111, 98, false, 1000, &[0x40, 0x01, 0x0c]));
        sim.datagram(&rtp(2, 0x1111, 98, false, 1000, &[0x42, 0x01, 0x01]));
        sim.datagram(&rtp(3, 0x1111, 98, false, 1000, &[0x44, 0x01, 0xc1]));
        for n in 0..3u16 {
            sim.datagram(&rtp(
                4 + n,
                0x1111,
                98,
                true,
                1000 + u32::from(n) * 3000,
                &[0x26, 0x01, 0xAA, 0xBB],
            ));
        }
        sim.failure(true);
        out.push_str(&sim.finish());
    }
    {
        let mut sim = open(
            "sdp-unsupported-and-other-port",
            "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\n\
m=audio 5006 RTP/AVP 97\r\na=rtpmap:97 MPEG4-GENERIC/44100/1\r\n\
a=fmtp:97 streamtype=5;profile-level-id=1;mode=AAC-hbr;sizelength=13;indexlength=3;indexdeltalength=3;config=1208\r\n\
m=text 0 RTP/AVP 99\r\na=rtpmap:99 t140/1000\r\n\
m=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\n\
a=fmtp:96 packetization-mode=1;sprop-parameter-sets=Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA==\r\n\
m=video 0 RTP/AVP 97\r\na=rtpmap:97 raw/90000\r\n",
        );
        for n in 0..3u16 {
            sim.datagram(&rtp(
                1 + n,
                1,
                H264_PT,
                true,
                3000 + u32::from(n) * 3000,
                &[0x41, 0xAA, 0xBB],
            ));
        }
        sim.datagram(&rtp(5, 1, 99, true, 0, &[0x41, 0x01]));
        sim.failure(true);
        out.push_str(&sim.finish());
    }
    {
        let opened = try_open(
            "sdp-two-sections-one-port",
            "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\n\
m=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\n\
a=fmtp:96 packetization-mode=1;sprop-parameter-sets=Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA==\r\n\
m=audio 0 RTP/AVP 96\r\na=rtpmap:96 MPEG4-GENERIC/44100/2\r\n\
a=fmtp:96 streamtype=5;profile-level-id=1;mode=AAC-hbr;sizelength=13;indexlength=3;indexdeltalength=3;config=1210\r\n",
        );
        out.push_str(&match opened {
            Ok(mut sim) => {
                sim.datagram(&rtp(1, 1, H264_PT, true, 3000, &[0x65, 0x01, 0x02]));
                sim.failure(true);
                sim.finish()
            }
            Err(out) => out,
        });
    }
    {
        let mut text = String::from("v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\n");
        for i in 0..6 {
            let _ = write!(
                text,
                "m=video 0 RTP/AVP 9{i}\r\na=rtpmap:9{i} H264/90000\r\n\
a=fmtp:9{i} packetization-mode=1;sprop-parameter-sets=Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA==\r\n"
            );
        }
        let opened = Sim::open("sdp-over-limit", "rtp://127.0.0.1:5004", {
            let mut config = config(sdp_config(), DamagePolicy::default());
            config.udp.sdp = Some(text);
            config.max_sdp_tracks = 4;
            config
        });
        out.push_str(&match opened {
            Open::Live(sim) => {
                let mut sim = *sim;
                sim.datagram(&rtp(1, 1, 96, true, 3000, &[0x65, 0x01, 0x02]));
                sim.failure(true);
                sim.finish()
            }
            failed => close_out(failed),
        });
    }
    {
        let opened = Sim::open("sdp-too-large", "rtp://127.0.0.1:5004", {
            let mut udp = sdp_config();
            udp.sdp = Some(SDP.to_owned());
            let mut config = config(udp, DamagePolicy::default());
            config.rtsp_limits = config.rtsp_limits.with_max_sdp_bytes(SDP.len() - 1);
            config
        });
        out.push_str(&match opened {
            Open::Live(sim) => {
                let mut sim = *sim;
                sim.datagram(&rtp(1, 1, 96, true, 3000, &[0x65, 0x01, 0x02]));
                sim.failure(true);
                sim.finish()
            }
            failed => close_out(failed),
        });
    }
    {
        let in_band = "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\n\
m=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\n\
a=fmtp:96 packetization-mode=1\r\n";
        let mut sim = open("sdp-parameter-sets-in-band", in_band);
        sim.datagram(&rtp(1, 0xCAFE, H264_PT, false, 1000, &[0x67, 0xAA]));
        sim.datagram(&rtp(2, 0xCAFE, H264_PT, false, 1000, &[0x68, 0xBB]));
        for n in 0..3u16 {
            sim.datagram(&rtp(
                3 + n,
                0xCAFE,
                H264_PT,
                true,
                1000 + u32::from(n) * 3000,
                &[0x65, 0xAA, 0xBB],
            ));
        }
        sim.failure(true);
        out.push_str(&sim.finish());
    }
    {
        let mut sim = open("sdp-loss-and-undeclared", SDP);
        for seq in [0u16, 1, 4, 5] {
            sim.datagram(&rtp(
                seq,
                0xCAFE,
                H264_PT,
                true,
                1000 + u32::from(seq) * 3000,
                &[0x41, 0xAA, 0xBB],
            ));
        }
        sim.datagram(&rtp(6, 0xCAFE, 111, true, 0, &[0x41]));
        sim.datagram(&rtp(6, 0xCAFE, 111, true, 0, &[0x41]));
        sim.datagram(&[0x80, 0x60]);
        sim.datagram(&rtp(7, 0xCAFE, H264_PT, true, 0, &[0x41, 0xAA, 0xBB]));
        sim.reconnect();
        sim.datagram(&rtp(1, 0xCAFE, H264_PT, true, 3000, &[0x65, 0x01, 0x02]));
        sim.failure(true);
        out.push_str(&sim.finish());
    }
    out
}

fn rtsp_sdp() -> String {
    let fixture = crate::support::rtsp_host::MediaFixture::load();
    let mut host = crate::support::rtsp_host::Host::new(
        "rtsp://cam.test/live/trackID=0",
        test_harness::client::config().into_relay(),
        crate::support::rtsp_host::Server::new(&fixture.sdp),
    );
    host.connect();
    host.deliver_all(&fixture.frames()[..8]);
    let events = host.events();
    let mut out = String::from("## rtsp-h264-aac\n");
    for action in &host.actions {
        match action {
            Action::TcpConnect {
                conn, host, port, ..
            } => {
                let _ = writeln!(out, "tcp {conn:?} {host}:{port}");
            }
            Action::Send { bytes, .. } => {
                let first = String::from_utf8_lossy(bytes);
                let line = first.lines().next().unwrap_or("").to_owned();
                let _ = writeln!(out, "send {}", mask_bytes(line.as_bytes()));
            }
            other => {
                let _ = writeln!(out, "{other:?}");
            }
        }
    }
    for event in &events {
        match event {
            Event::Sample { track, sample, .. } => {
                let _ = writeln!(
                    out,
                    "sample track={} pts={:?} dts={:?} fnv={:016x} sync={}",
                    track.value(),
                    sample.timing.and_then(|t| t.pts()),
                    sample.timing.and_then(|t| t.dts()),
                    fnv(&sample.data),
                    sample.flags.is_sync
                );
            }
            Event::Tracks(specs) => {
                let _ = writeln!(out, "tracks {}", specs.len());
            }
            Event::Damage(d) => {
                let _ = writeln!(out, "damage {:?} {:?}", d.kind(), d.what());
            }
            other => {
                let _ = writeln!(out, "event {}", mask_bytes(format!("{other:?}").as_bytes()));
            }
        }
    }
    out.push_str("## end\n\n");
    out
}

fn scenarios() -> String {
    let mut out = String::new();
    out.push_str(&udp_ts());
    out.push_str(&rtp_ts());
    out.push_str(&rtp_sdp());
    out.push_str(&rtsp_sdp());
    out
}

#[test]
fn recorded() {
    let rendered = scenarios();
    let path = test_fixtures::path(GOLDEN);
    if std::env::var(REGENERATE_ENV).ok().as_deref() == Some("1") {
        assert!(
            std::env::var("CI").is_err(),
            "refuse to regenerate a recording in CI"
        );
        std::fs::write(&path, &rendered).expect("write the recording");
        return;
    }
    let expected = std::fs::read_to_string(&path).expect("read the recording");
    assert_eq!(rendered, expected, "{GOLDEN} differs");
}
