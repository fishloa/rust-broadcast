//! #5184: what a WHIP or WHEP peer that does not play fair costs, against the real routes over
//! loopback: where media goes, and how long a session slot is held.

use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use broadcast_core::Profile;
use broadcast_core::ids::TrackId;
use media_plane::{RetentionClass, Trunk};
use rtc_dtls::crypto::Certificate;
use rtc_dtls::crypto_provider::default_provider;
use rtc_stun::attributes::{ATTR_USE_CANDIDATE, ATTR_USERNAME, RawAttribute};
use rtc_stun::fingerprint::FINGERPRINT;
use rtc_stun::integrity::MessageIntegrity;
use rtc_stun::message::{
    BINDING_REQUEST, BINDING_SUCCESS, CLASS_REQUEST, Message, Setter, TransactionId,
};
use rtc_stun::textattrs::TextAttribute;
use tokio::net::UdpSocket;
use tokio_util::sync::CancellationToken;
use transmux::avc_config_from_sprop;
use transmux::pipeline::{CodecConfig, Sample, TrackSpec};
use webrtc_runtime::media::{
    MediaEvent, MediaTransport, MediaTransportConfig, SetupRole, certificate_fingerprint,
};

use crate::config::SignallingLimits;
use crate::output::whep::{WhepLimits, WhepProbes, run_whep_on_probed_with_limits};
use crate::source::whip::{
    WhipRouteShared, serve_for_test_with_read_load, serve_for_test_with_signalling,
};
use crate::support::raw_http::http;

const SPROP: &str = "Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA==";
const FINGERPRINT_TEXT: &str = "00:11:22:33:44:55:66:77:88:99:aa:bb:cc:dd:ee:ff:00:11:22:33:44:55:66:77:88:99:aa:bb:cc:dd:ee:ff";
const TRACK: TrackId = TrackId::new(1);
/// Far below the 30 s a silent session is given, so only the fix under test meets it.
const PROMPT: Duration = Duration::from_secs(10);
const SRTP_FIRST_BYTE: u8 = 128;

fn offer(ufrag: &str, pwd: &str, fingerprint: &str, candidate: &str) -> String {
    format!(
        "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\n\
         m=video 9 UDP/TLS/RTP/SAVPF 96\r\nc=IN IP4 0.0.0.0\r\n\
         a=ice-ufrag:{ufrag}\r\na=ice-pwd:{pwd}\r\na=fingerprint:sha-256 {fingerprint}\r\n\
         a=setup:actpass\r\na=mid:0\r\na=rtcp-mux\r\na=rtpmap:96 H264/90000\r\n\
         a=fmtp:96 packetization-mode=1;profile-level-id=42e01f\r\n{candidate}"
    )
}

fn bare_offer() -> String {
    offer("abcd", "abcdefghijklmnopqrstuvwx", FINGERPRINT_TEXT, "")
}

struct WhepRig {
    addr: SocketAddr,
    writer: media_plane::trunk::TrunkWriter,
    probes: WhepProbes,
    cancel: CancellationToken,
    published: std::cell::Cell<u32>,
}

impl WhepRig {
    async fn new(max_sessions: usize, signalling: SignallingLimits) -> Self {
        let trunk = Trunk::new(
            test_harness::plane::trunk_config()
                .with_timed_capacity(NonZeroUsize::new(1024).unwrap()),
        );
        let writer = trunk.writer().expect("writer");
        writer.set_tracks(vec![TrackSpec::new(
            TRACK,
            transmux::VIDEO_CLOCK_TIMESCALE,
            CodecConfig::Avc {
                config: avc_config_from_sprop(SPROP).expect("sprop"),
                width: 0,
                height: 0,
            },
        )]);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let cancel = CancellationToken::new();
        let probes = WhepProbes::default();
        tokio::spawn(run_whep_on_probed_with_limits(
            listener,
            trunk,
            cancel.clone(),
            None,
            WhepLimits {
                max_sessions,
                media_sockets_per_ip: 1,
                signalling,
            },
            tokio_util::task::TaskTracker::new(),
            probes.clone(),
        ));
        Self {
            addr,
            writer,
            probes,
            cancel,
            published: std::cell::Cell::new(0),
        }
    }

    fn publish(&self) {
        let n = self.published.replace(self.published.get() + 1);
        let mut data = 5u32.to_be_bytes().to_vec();
        data.extend_from_slice(&[0x65, 1, 2, 3, 4]);
        let pts = i64::from(n) * 3000;
        let sample = Sample::new(data, Some(pts), Some(pts), None, true).unwrap();
        self.writer.publish(TRACK, RetentionClass::Timed, sample);
    }

    fn sessions(&self) -> usize {
        self.probes.active_sessions.load(Ordering::SeqCst)
    }
}

fn server_limits() -> SignallingLimits {
    SignallingLimits::for_profile(Profile::Server)
}

fn attribute(sdp: &str, name: &str) -> String {
    sdp.lines()
        .find_map(|l| l.strip_prefix(name))
        .unwrap_or_else(|| panic!("no {name}: {sdp}"))
        .trim_end()
        .to_string()
}

/// A peer with a real transport: the ICE controlling side and the DTLS client.
struct Peer {
    media: MediaTransport,
    socket: UdpSocket,
    server: SocketAddr,
    ufrag: String,
    pwd: String,
    remote_ufrag: String,
    remote_pwd: String,
    rtp: u64,
}

impl Peer {
    async fn connect(addr: SocketAddr, path: &str) -> Peer {
        Self::connect_naming(addr, path, &[]).await
    }

    /// The offer names `ssrcs` as its sender's (`a=ssrc`).
    async fn connect_naming(addr: SocketAddr, path: &str, ssrcs: &[u32]) -> Peer {
        let provider = default_provider().unwrap();
        let certificate =
            Certificate::generate_self_signed(vec!["localhost".into()], provider.crypto()).unwrap();
        let fingerprint = certificate_fingerprint(&certificate);
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let local = socket.local_addr().unwrap();
        let (ufrag, pwd) = ("peer0000", "peer-ice-password-0000000");
        let mut lines = format!(
            "a=candidate:1 1 udp 2130706431 127.0.0.1 {} typ host\r\n",
            local.port()
        );
        for ssrc in ssrcs {
            lines.push_str(&format!("a=ssrc:{ssrc} cname:peer\r\n"));
        }
        let response = http(
            addr,
            "POST",
            path,
            &[("Content-Type", "application/sdp")],
            &offer(ufrag, pwd, &fingerprint, &lines),
        )
        .await;
        assert_eq!(response.status, 201, "{}", response.body);
        let candidate = attribute(&response.body, "a=candidate:");
        let port: u16 = candidate
            .split_whitespace()
            .nth(5)
            .unwrap()
            .parse()
            .unwrap();
        let remote_ufrag = attribute(&response.body, "a=ice-ufrag:");
        let remote_pwd = attribute(&response.body, "a=ice-pwd:");
        let mut media = MediaTransport::with_certificate_for_test(
            MediaTransportConfig::new(
                local,
                ufrag.into(),
                pwd.into(),
                remote_ufrag.clone(),
                remote_pwd.clone(),
                SetupRole::Active,
                attribute(&response.body, "a=fingerprint:"),
            )
            .with_is_controlling(true),
            certificate,
            broadcast_core::stage::Instant::ZERO,
            crate::webrtc_session::transport_bounds(),
        )
        .unwrap();
        media.add_remote_candidate(&candidate).unwrap();
        let mut peer = Peer {
            media,
            socket,
            server: SocketAddr::from(([127, 0, 0, 1], port)),
            ufrag: ufrag.into(),
            pwd: pwd.into(),
            remote_ufrag,
            remote_pwd,
            rtp: 0,
        };
        let budget = Instant::now() + Duration::from_secs(20);
        while !peer.step().await {
            assert!(Instant::now() < budget, "handshake");
        }
        peer
    }

    async fn flush(&mut self) {
        while let Some(d) = self.media.poll_transmit() {
            let _ = self.socket.send_to(&d.bytes, d.peer).await;
        }
    }

    /// One datagram or timer; true when the handshake completed in it.
    async fn step(&mut self) -> bool {
        self.flush().await;
        let mut buf = [0u8; 2048];
        let now = self.media.stamp_of(Instant::now());
        let events = tokio::select! {
            r = self.socket.recv_from(&mut buf) => {
                let (n, from) = r.unwrap();
                self.media.handle_datagram(from, &buf[..n], now).unwrap_or_default()
            }
            () = tokio::time::sleep(Duration::from_millis(10)) => self.media.on_deadline(now),
        };
        self.rtp += events
            .iter()
            .filter(|e| matches!(e, MediaEvent::Rtp(_)))
            .count() as u64;
        self.flush().await;
        events
            .iter()
            .any(|e| matches!(e, MediaEvent::DtlsHandshakeComplete))
    }

    async fn send_rtp(&mut self, ssrc: u32) {
        let packet = rtp_packet::RtpPacket {
            marker: false,
            payload_type: 96,
            sequence_number: rtp_packet::SeqNo::new(1),
            timestamp: 0,
            ssrc: rtp_packet::Ssrc::new(ssrc),
            csrc: Vec::new(),
            extension: None,
            padding: None,
            payload: &[0x65; 8],
        };
        let sealed = self.media.encrypt_rtp(&packet).unwrap();
        self.socket.send_to(&sealed, self.server).await.unwrap();
        tokio::time::sleep(Duration::from_millis(1)).await;
    }

    async fn close(&mut self) {
        let now = self.media.stamp_of(Instant::now());
        self.media.close(now);
        self.flush().await;
    }

    /// A check with this peer's valid credentials.
    fn check(&self, nominates: bool) -> Vec<u8> {
        let mut attributes: Vec<Box<dyn Setter>> = vec![
            Box::new(BINDING_REQUEST),
            Box::new(TransactionId::new()),
            Box::new(TextAttribute::new(
                ATTR_USERNAME,
                format!("{}:{}", self.remote_ufrag, self.ufrag),
            )),
        ];
        if nominates {
            attributes.push(Box::new(RawAttribute {
                typ: ATTR_USE_CANDIDATE,
                length: 0,
                value: Vec::new(),
            }));
        }
        signed(attributes, &self.remote_pwd)
    }

    /// The answer to a check of the server's, or `None` when `datagram` is not one.
    fn answer(&self, datagram: &[u8]) -> Option<Vec<u8>> {
        let mut request = Message::new();
        request.unmarshal_binary(datagram).ok()?;
        (request.typ.class == CLASS_REQUEST).then(|| {
            signed(
                vec![Box::new(BINDING_SUCCESS), Box::new(request.transaction_id)],
                &self.pwd,
            )
        })
    }
}

fn signed(attributes: Vec<Box<dyn Setter>>, pwd: &str) -> Vec<u8> {
    let crypto = rtc_stun::crypto::default_provider().unwrap();
    let mut message = Message::new();
    message.build(&attributes).unwrap();
    MessageIntegrity::new_short_term_integrity_with_provider(pwd.into(), crypto.crypto())
        .add_to(&mut message)
        .unwrap();
    FINGERPRINT.add_to(&mut message).unwrap();
    message.raw
}

async fn wait_for(what: &str, condition: impl Fn() -> bool) {
    let budget = Instant::now() + PROMPT;
    while !condition() {
        assert!(Instant::now() < budget, "{what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// One valid check from a second socket does not draw the stream there; nominating that address
/// after it answered a check does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn whep_media_goes_to_the_selected_pair_and_follows_a_nomination() {
    let rig = WhepRig::new(4, server_limits()).await;
    let mut peer = Peer::connect(rig.addr, "/whep").await;
    let other = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    other
        .send_to(&peer.check(false), peer.server)
        .await
        .unwrap();
    let mut buf = [0u8; 2048];
    let (n, _) = tokio::time::timeout(PROMPT, other.recv_from(&mut buf))
        .await
        .expect("the check reached the session, which answers it")
        .unwrap();
    assert!(n > 0);

    let before = peer.rtp;
    let budget = Instant::now() + PROMPT;
    while peer.rtp < before + 50 {
        assert!(Instant::now() < budget, "the selected address got no media");
        rig.publish();
        peer.step().await;
    }
    while let Ok((n, _)) = other.try_recv_from(&mut buf) {
        assert!(
            n == 0 || buf[0] < SRTP_FIRST_BYTE,
            "media at an address nobody nominated"
        );
    }

    let mut srtp = 0;
    let budget = Instant::now() + PROMPT;
    let mut tick = tokio::time::interval(Duration::from_millis(20));
    while srtp < 50 {
        assert!(Instant::now() < budget, "media did not follow: {srtp}");
        tokio::select! {
            _ = tick.tick() => {
                rig.publish();
                other.send_to(&peer.check(true), peer.server).await.unwrap();
            }
            received = other.recv_from(&mut buf) => {
                let (n, _) = received.unwrap();
                if buf[0] >= SRTP_FIRST_BYTE {
                    srtp += 1;
                } else if let Some(answer) = peer.answer(&buf[..n]) {
                    other.send_to(&answer, peer.server).await.unwrap();
                }
            }
        }
    }
    rig.cancel.cancel();
}

#[derive(Clone, Default)]
struct Lines(Arc<AtomicU64>);

impl std::io::Write for Lines {
    fn write(&mut self, line: &[u8]) -> std::io::Result<usize> {
        self.0.fetch_add(1, Ordering::Relaxed);
        Ok(line.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A viewer that leaves with `close_notify` frees its slot at once and leaves no warnings.
#[tokio::test]
async fn whep_close_notify_ends_the_session_at_once() {
    let warnings = Lines::default();
    let writer = warnings.clone();
    let _guard = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::WARN)
            .with_writer(move || writer.clone())
            .finish(),
    );
    let rig = WhepRig::new(4, server_limits()).await;
    let mut peer = Peer::connect(rig.addr, "/whep").await;
    while peer.rtp == 0 {
        rig.publish();
        peer.step().await;
    }
    assert_eq!(rig.sessions(), 1);
    let before = warnings.0.load(Ordering::Relaxed);
    peer.close().await;
    wait_for("the slot is held after close_notify", || {
        rig.publish();
        rig.sessions() == 0
    })
    .await;
    assert_eq!(warnings.0.load(Ordering::Relaxed), before);
    rig.cancel.cancel();
}

/// The same for a WHIP publisher.
#[tokio::test]
async fn whip_close_notify_ends_the_session_at_once() {
    let (addr, route, token) = serve_for_test_with_read_load().await;
    let mut peer = Peer::connect(addr, "/whip").await;
    assert_eq!(route.active_sessions(), 1);
    peer.close().await;
    wait_for("the slot is held after close_notify", || {
        route.active_sessions() == 0
    })
    .await;
    token.cancel();
}

/// Offers nobody follows up free every slot after the establish timeout, not the 30 s of a silent
/// session.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bare_offers_do_not_hold_the_slots() {
    const SLOTS: usize = 3;
    let limits = server_limits().with_establish_timeout(Duration::from_millis(300));
    let rig = WhepRig::new(SLOTS, limits).await;
    let (whip_addr, whip, token): (_, WhipRouteShared, _) =
        serve_for_test_with_signalling(limits).await;
    let post = |addr, path| async move {
        http(
            addr,
            "POST",
            path,
            &[("Content-Type", "application/sdp")],
            &bare_offer(),
        )
        .await
        .status
    };
    for _ in 0..SLOTS {
        assert_eq!(post(rig.addr, "/whep").await, 201);
        assert_eq!(post(whip_addr, "/whip").await, 201);
    }
    wait_for("WHEP slots held by bare offers", || rig.sessions() == 0).await;
    wait_for("WHIP slots held by bare offers", || {
        whip.active_sessions() == 0
    })
    .await;
    rig.cancel.cancel();
    token.cancel();
}

/// The establish timeout ends with the handshake: an established session outlives it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_established_session_outlives_the_establish_timeout() {
    const ESTABLISH: Duration = Duration::from_secs(3);
    let limits = server_limits().with_establish_timeout(ESTABLISH);
    let rig = WhepRig::new(1, limits).await;
    let (whip_addr, whip, token) = serve_for_test_with_signalling(limits).await;
    let started = Instant::now();
    let (mut viewer, mut publisher) = tokio::join!(
        Peer::connect(rig.addr, "/whep"),
        Peer::connect(whip_addr, "/whip")
    );
    while started.elapsed() < ESTABLISH + Duration::from_millis(500) {
        tokio::join!(viewer.step(), publisher.step());
    }
    assert_eq!(rig.sessions(), 1);
    assert_eq!(whip.active_sessions(), 1);
    rig.cancel.cancel();
    token.cancel();
}

/// The SSRCs an offer names keep their place on both routes: of the 64, two named ones leave 62 to
/// others, and find theirs free when all of those are taken.
#[tokio::test]
async fn the_ssrcs_an_offer_names_keep_their_place() {
    const NAMED: [u32; 2] = [11, 12];
    const OTHERS: u32 = 63;
    let warnings = Lines::default();
    let writer = warnings.clone();
    let _guard = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::WARN)
            .with_writer(move || writer.clone())
            .finish(),
    );
    let warned = || warnings.0.load(Ordering::Relaxed);

    let (whip_addr, route, token) = serve_for_test_with_read_load().await;
    let mut publisher = Peer::connect_naming(whip_addr, "/whip", &NAMED).await;
    let before = warned();
    for ssrc in 0..OTHERS {
        publisher.send_rtp(1_000 + ssrc).await;
    }
    wait_for("the 63rd unnamed SSRC has a WHIP place", || {
        warned() > before
    })
    .await;
    assert_eq!(route.rtp_packets(), 62);
    for ssrc in NAMED {
        publisher.send_rtp(ssrc).await;
    }
    wait_for("a named SSRC has no WHIP place", || {
        route.rtp_packets() == 64
    })
    .await;
    token.cancel();

    let rig = WhepRig::new(1, server_limits()).await;
    let mut viewer = Peer::connect_naming(rig.addr, "/whep", &NAMED).await;
    let before = warned();
    for ssrc in 0..OTHERS {
        viewer.send_rtp(1_000 + ssrc).await;
    }
    wait_for("the 63rd unnamed SSRC has a WHEP place", || {
        warned() > before
    })
    .await;
    rig.cancel.cancel();
}
