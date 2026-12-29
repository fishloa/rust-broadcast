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
/// A test peer is the hostile side, emulating its own stack: its transport
/// encrypts for as many SSRCs as an attack uses. The routes keep the default
/// write bound of [`crate::webrtc_session::transport_bounds`], which is what
/// the tests measure.
const PEER_MAX_SSRCS: usize = 1 << 24;
/// Far below the 30 s a silent session is given, so only the fix under test meets it.
const PROMPT: Duration = Duration::from_secs(10);
const SRTP_FIRST_BYTE: u8 = 128;

fn offer(ufrag: &str, pwd: &str, fingerprint: &str, candidate: &str) -> String {
    offer_with_rtcp_fb(ufrag, pwd, fingerprint, candidate, "")
}

/// The offer with `rtcp_fb` lines placed beside the codec attributes.
fn offer_with_rtcp_fb(
    ufrag: &str,
    pwd: &str,
    fingerprint: &str,
    candidate: &str,
    rtcp_fb: &str,
) -> String {
    format!(
        "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\n\
         m=video 9 UDP/TLS/RTP/SAVPF 96\r\nc=IN IP4 0.0.0.0\r\n\
         a=ice-ufrag:{ufrag}\r\na=ice-pwd:{pwd}\r\na=fingerprint:sha-256 {fingerprint}\r\n\
         a=setup:actpass\r\na=mid:0\r\na=rtcp-mux\r\na=rtpmap:96 H264/90000\r\n\
         a=fmtp:96 packetization-mode=1;profile-level-id=42e01f\r\n{rtcp_fb}{candidate}"
    )
}

fn bare_offer() -> String {
    offer("abcd", "abcdefghijklmnopqrstuvwx", FINGERPRINT_TEXT, "")
}

pub(crate) struct WhepRig {
    pub(crate) addr: SocketAddr,
    writer: media_plane::trunk::TrunkWriter,
    probes: WhepProbes,
    pub(crate) cancel: CancellationToken,
    published: std::cell::Cell<u32>,
}

impl WhepRig {
    pub(crate) async fn new(max_sessions: usize, signalling: SignallingLimits) -> Self {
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

    pub(crate) fn publish(&self) {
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
pub(crate) struct Peer {
    media: MediaTransport,
    socket: UdpSocket,
    server: SocketAddr,
    ufrag: String,
    pwd: String,
    remote_ufrag: String,
    remote_pwd: String,
    rtp: u64,
    /// Every RTCP compound packet this peer decrypted (SRTCP from the route).
    pub(crate) rtcp: Vec<rtp_packet::rtcp::CompoundPacket>,
}

impl Peer {
    pub(crate) async fn connect(addr: SocketAddr, path: &str) -> Peer {
        Self::connect_naming(addr, path, &[]).await
    }

    /// A peer whose offer also carries `a=rtcp-fb` lines: `rtcp_fb` is written
    /// into the `m=video` section (e.g. `a=rtcp-fb:96 nack pli\r\n`).
    pub(crate) async fn connect_with_rtcp_fb(
        addr: SocketAddr,
        path: &str,
        rtcp_fb: &str,
    ) -> Peer {
        Self::connect_naming_rtcp_fb(addr, path, &[], rtcp_fb).await
    }

    /// The offer names `ssrcs` as its sender's (`a=ssrc`).
    async fn connect_naming(addr: SocketAddr, path: &str, ssrcs: &[u32]) -> Peer {
        Self::connect_naming_rtcp_fb(addr, path, ssrcs, "").await
    }

    async fn connect_naming_rtcp_fb(
        addr: SocketAddr,
        path: &str,
        ssrcs: &[u32],
        rtcp_fb: &str,
    ) -> Peer {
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
            &offer_with_rtcp_fb(ufrag, pwd, &fingerprint, &lines, rtcp_fb),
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
            crate::webrtc_session::transport_bounds().with_max_ssrcs(PEER_MAX_SSRCS),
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
            rtcp: Vec::new(),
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
    pub(crate) async fn step(&mut self) -> bool {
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
        for event in &events {
            if let MediaEvent::Rtcp(compound) = event {
                self.rtcp.push(compound.clone());
            }
        }
        self.flush().await;
        events
            .iter()
            .any(|e| matches!(e, MediaEvent::DtlsHandshakeComplete))
    }

    /// One RTP packet with this peer's own sequence number, the payload type
    /// and payload given, encrypted and sent to the route.
    pub(crate) async fn send_packet(
        &mut self,
        sequence_number: u16,
        timestamp: u32,
        ssrc: u32,
        payload: &[u8],
    ) {
        let packet = rtp_packet::RtpPacket {
            marker: true,
            payload_type: 96,
            sequence_number: rtp_packet::SeqNo::new(sequence_number),
            timestamp,
            ssrc: rtp_packet::Ssrc::new(ssrc),
            csrc: Vec::new(),
            extension: None,
            padding: None,
            payload,
        };
        let sealed = self.media.encrypt_rtp(&packet).unwrap();
        self.socket.send_to(&sealed, self.server).await.unwrap();
    }

    /// One RTP packet built from a packetiser's `header` and `payload` (the
    /// header's own marker, payload type, sequence number and timestamp
    /// kept), encrypted and sent to the route.
    pub(crate) async fn send_rtp_header(&mut self, header: &[u8], payload: &[u8]) {
        let mut wire = header.to_vec();
        wire.extend_from_slice(payload);
        if let Ok(parsed) =
            <rtp_packet::RtpPacket<'_> as broadcast_core::Parse>::parse(&wire)
            && let Ok(sealed) = self.media.encrypt_rtp(&parsed)
        {
            let _ = self.socket.send_to(&sealed, self.server).await;
        }
    }

    /// Every Picture Loss Indication the route sent this peer, as its media
    /// SSRC.
    pub(crate) fn pli_media_ssrcs(&self) -> Vec<rtp_packet::Ssrc> {
        self.rtcp
            .iter()
            .flat_map(|compound| compound.packets.iter())
            .filter_map(|packet| match packet {
                rtp_packet::rtcp::RtcpPacket::PayloadFeedback(
                    rtp_packet::rtcp::PayloadFeedback::PictureLossIndication(pli),
                ) => Some(pli.media_ssrc),
                _ => None,
            })
            .collect()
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

    pub(crate) async fn close(&mut self) {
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

// --- Floods: a connected hostile viewer, one attack after another, beside an
// honest viewer of the same route who counts frames. ---

/// Frames the honest viewer decodes by their number, as `soak_whep_peers`
/// does: the NAL carries a timestamp and a frame number past the header.
const FLOOD_TS_AT: usize = 1;
const FLOOD_FRAME_AT: usize = 9;
const FLOOD_NAL_BYTES: usize = 200;
const FLOOD_NAL_IDR: u8 = 0x65;
const FLOOD_FPS: u64 = 30;
/// Short by default; `RUST_BROADCAST_SOAK=1` runs each flood for 60 s, and
/// `WHEP_FLOOD_SECONDS` overrides it.
const FLOOD_SECONDS: u64 = 60;
const FLOOD_SECONDS_SHORT: u64 = 3;

fn flood_seconds() -> u64 {
    if let Ok(seconds) = std::env::var("WHEP_FLOOD_SECONDS")
        && let Ok(parsed) = seconds.parse::<u64>()
    {
        return parsed;
    }
    if std::env::var_os("RUST_BROADCAST_SOAK").is_some() {
        FLOOD_SECONDS
    } else {
        FLOOD_SECONDS_SHORT
    }
}

fn flood_frame(frame: u32) -> Sample {
    let mut nal = vec![0u8; FLOOD_NAL_BYTES];
    nal[0] = FLOOD_NAL_IDR;
    nal[FLOOD_TS_AT..FLOOD_TS_AT + 8].copy_from_slice(&[0u8; 8]);
    nal[FLOOD_FRAME_AT..FLOOD_FRAME_AT + 4].copy_from_slice(&frame.to_be_bytes());
    let mut data = (nal.len() as u32).to_be_bytes().to_vec();
    data.extend_from_slice(&nal);
    let pts = i64::from(frame) * i64::from(transmux::VIDEO_CLOCK_RATE) / FLOOD_FPS as i64;
    Sample::new(data, Some(pts), Some(pts), None, true).expect("valid timing")
}

/// A small deterministic generator for the flood's SSRCs, sequence numbers
/// and bytes.
pub(crate) struct FloodRng(pub(crate) u64);

impl FloodRng {
    pub(crate) fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
}

/// What the hostile peer floods with.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Flood {
    RandomSsrc,
    RandomSeq,
    RtcpCompounds,
    Nack,
    Pli,
    StunWrongKey,
    DtlsFragments,
    Garbage,
}

pub(crate) const FLOODS: [Flood; 8] = [
    Flood::RandomSsrc,
    Flood::RandomSeq,
    Flood::RtcpCompounds,
    Flood::Nack,
    Flood::Pli,
    Flood::StunWrongKey,
    Flood::DtlsFragments,
    Flood::Garbage,
];

impl Peer {
    /// One datagram or timer: the events it produced.
    async fn pump(&mut self) -> Vec<MediaEvent> {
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
        self.flush().await;
        events
    }

    /// One RTCP receiver report, as a live viewer sends every few seconds
    /// (RFC 3550 §6.2), so the route's inbound silence timeout does not end
    /// the session.
    async fn send_receiver_report(&mut self) {
        let report =
            rtp_packet::rtcp::ReceiverReport::new(rtp_packet::Ssrc::new(0x5ec0_0001), Vec::new());
        if let Ok(compound) = rtp_packet::rtcp::CompoundPacket::new(vec![
            rtp_packet::rtcp::RtcpPacket::ReceiverReport(report),
        ]) && let Ok(sealed) = self.media.encrypt_rtcp(&compound)
        {
            let _ = self.socket.send_to(&sealed, self.server).await;
        }
    }

    /// The datagrams a flood of `kind` sends to this peer's route, up to
    /// `deadline`: one per call. Returns `None` when the flood is over.
    pub(crate) async fn flood_one(
        &mut self,
        kind: Flood,
        rng: &mut FloodRng,
        deadline: Instant,
    ) -> Option<()> {
        if Instant::now() >= deadline {
            return None;
        }
        let sent = match kind {
            Flood::RandomSsrc => {
                let packet = rtp_packet::RtpPacket {
                    marker: false,
                    payload_type: 96,
                    sequence_number: rtp_packet::SeqNo::new(rng.next() as u16),
                    timestamp: rng.next() as u32,
                    ssrc: rtp_packet::Ssrc::new(rng.next() as u32),
                    csrc: Vec::new(),
                    extension: None,
                    padding: None,
                    payload: &[0x65; 8],
                };
                self.media.encrypt_rtp(&packet).ok()
            }
            Flood::RandomSeq => {
                let packet = rtp_packet::RtpPacket {
                    marker: false,
                    payload_type: 96,
                    sequence_number: rtp_packet::SeqNo::new(rng.next() as u16),
                    timestamp: rng.next() as u32,
                    ssrc: rtp_packet::Ssrc::new(1_000),
                    csrc: Vec::new(),
                    extension: None,
                    padding: None,
                    payload: &[0x65; 8],
                };
                self.media.encrypt_rtp(&packet).ok()
            }
            Flood::RtcpCompounds => {
                let parts = 1 + (rng.next() % 30) as usize;
                let mut packets = Vec::with_capacity(parts);
                for _ in 0..parts {
                    packets.push(rtp_packet::rtcp::RtcpPacket::ReceiverReport(
                        rtp_packet::rtcp::ReceiverReport::new(
                            rtp_packet::Ssrc::new(rng.next() as u32),
                            Vec::new(),
                        ),
                    ));
                }
                rtp_packet::rtcp::CompoundPacket::new(packets)
                    .ok()
                    .and_then(|compound| self.media.encrypt_rtcp(&compound).ok())
            }
            Flood::Nack => {
                let nack = rtp_packet::rtcp::GenericNack {
                    sender_ssrc: rtp_packet::Ssrc::new(rng.next() as u32),
                    media_ssrc: rtp_packet::Ssrc::new(1_000),
                    entries: vec![rtp_packet::rtcp::NackFci {
                        pid: rng.next() as u16,
                        blp: rng.next() as u16,
                    }],
                    padding: None,
                };
                rtp_packet::rtcp::CompoundPacket::new(vec![
                    rtp_packet::rtcp::RtcpPacket::TransportFeedback(
                        rtp_packet::rtcp::TransportFeedback::GenericNack(nack),
                    ),
                ])
                .ok()
                .and_then(|compound| self.media.encrypt_rtcp(&compound).ok())
            }
            Flood::Pli => {
                let pli = rtp_packet::rtcp::PictureLossIndication::new(
                    rtp_packet::Ssrc::new(rng.next() as u32),
                    rtp_packet::Ssrc::new(1_000),
                );
                rtp_packet::rtcp::CompoundPacket::new(vec![
                    rtp_packet::rtcp::RtcpPacket::PayloadFeedback(
                        rtp_packet::rtcp::PayloadFeedback::PictureLossIndication(pli),
                    ),
                ])
                .ok()
                .and_then(|compound| self.media.encrypt_rtcp(&compound).ok())
            }
            Flood::StunWrongKey => Some(signed(
                vec![
                    Box::new(BINDING_REQUEST),
                    Box::new(TransactionId::new()),
                    Box::new(TextAttribute::new(
                        ATTR_USERNAME,
                        format!("{}:{}", self.remote_ufrag, self.ufrag),
                    )),
                ],
                "wrong-password-0000000",
            )),
            Flood::DtlsFragments => {
                // A DTLS handshake record that claims more bytes than it
                // carries: a fragment that never completes.
                let mut record = vec![22u8, 0xfe, 0xfd, 0, 0, 0, 0, 0, 0, 0, 0];
                let len = 12u16.wrapping_add(rng.next() as u16);
                record.extend_from_slice(&len.to_be_bytes());
                record.extend_from_slice(&[0x01, 0x00]);
                record.extend_from_slice(&[0x0b, 0xff]);
                record.extend_from_slice(&rng.next().to_be_bytes());
                record.extend_from_slice(&rng.next().to_be_bytes());
                Some(record)
            }
            Flood::Garbage => {
                let len = 8 + (rng.next() % 1200) as usize;
                let mut bytes = vec![0u8; len];
                for chunk in bytes.chunks_mut(8) {
                    let value = rng.next().to_be_bytes();
                    let n = chunk.len();
                    chunk.copy_from_slice(&value[..n]);
                }
                bytes[0] = 0x80;
                Some(bytes)
            }
        };
        let datagram = sent?;
        self.socket.send_to(&datagram, self.server).await.ok()?;
        Some(())
    }
}

fn rss_mb(pid: u32) -> u64 {
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &pid.to_string()])
        .output()
        .ok();
    out.and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
        .map_or(0, |kb| kb / 1024)
}

/// The child server of the flood measurement runs its `WhepRig` and its
/// frame publisher in its own process; the parent talks to it over loopback
/// only, so the server's live bytes are its own.
const FLOOD_SERVER_ADDR: &str = "WHEP_FLOOD_SERVER_ADDR";
const FLOOD_SERVER_STATE: &str = "WHEP_FLOOD_SERVER_STATE";
const FLOOD_SERVER_LOG: &str = "WHEP_FLOOD_SERVER_LOG";
/// The child's state file, written whole each tick (`rename` over the old).
#[derive(Debug, Clone, Copy, Default)]
struct ServerState {
    live: usize,
    sessions: usize,
    published: u64,
}

fn read_server_state(path: &std::path::Path) -> Option<ServerState> {
    let text = std::fs::read_to_string(path).ok()?;
    let field = |name: &str| -> Option<u64> {
        text.lines()
            .find_map(|line| line.strip_prefix(name)?.trim().parse().ok())
    };
    Some(ServerState {
        live: usize::try_from(field("live ")?).ok()?,
        sessions: usize::try_from(field("sessions ")?).ok()?,
        published: field("published ")?,
    })
}

fn write_server_state(path: &std::path::Path, state: ServerState) {
    let tmp = path.with_extension("tmp");
    let text = format!(
        "live {}\nsessions {}\npublished {}\n",
        state.live, state.sessions, state.published
    );
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

struct SharedLog(Arc<std::sync::Mutex<std::fs::File>>);

impl std::io::Write for SharedLog {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .map_or(Ok(buf.len()), |mut file| file.write(buf))
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The server of the flood measurement, alone in its own process: a WHEP
/// route publishing a frame at 30 fps, reporting its live bytes, session
/// count and published frame count to a state file each tick, and its
/// warnings to a log. Skips unless the parent named the files.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn whep_flood_server_in_child() {
    let (Some(addr_path), Some(state_path), Some(log_path)) = (
        std::env::var_os(FLOOD_SERVER_ADDR),
        std::env::var_os(FLOOD_SERVER_STATE),
        std::env::var_os(FLOOD_SERVER_LOG),
    ) else {
        return;
    };
    let (addr_path, state_path, log_path) = (
        std::path::PathBuf::from(addr_path),
        std::path::PathBuf::from(state_path),
        std::path::PathBuf::from(log_path),
    );
    if let Ok(log) = std::fs::File::create(&log_path) {
        let log = Arc::new(std::sync::Mutex::new(log));
        let _ = tracing::subscriber::set_global_default(
            tracing_subscriber::fmt()
                .with_max_level(tracing::Level::INFO)
                .with_ansi(false)
                .with_writer(move || SharedLog(Arc::clone(&log)))
                .finish(),
        );
    }
    let rig = WhepRig::new(8, server_limits()).await;
    let WhepRig {
        addr,
        writer,
        probes,
        cancel: _cancel,
        ..
    } = rig;
    let _ = std::fs::write(&addr_path, addr.to_string());
    let published = Arc::new(AtomicU64::new(0));
    let (publisher, state) = {
        let (published_for_state, probes) = (published.clone(), probes.clone());
        let published = published.clone();
        (
            tokio::spawn(async move {
                let mut frame = 0u32;
                loop {
                    writer.publish(TRACK, RetentionClass::Timed, flood_frame(frame));
                    frame += 1;
                    published.store(u64::from(frame), Ordering::Relaxed);
                    tokio::time::sleep(Duration::from_millis(1000 / FLOOD_FPS)).await;
                }
            }),
            tokio::spawn(async move {
                let mut ticker = tokio::time::interval(Duration::from_millis(50));
                loop {
                    ticker.tick().await;
                    write_server_state(
                        &state_path,
                        ServerState {
                            live: crate::seam_tests::mp4_file_memory::A.live(),
                            sessions: probes.active_sessions.load(Ordering::SeqCst),
                            published: published_for_state.load(Ordering::Relaxed),
                        },
                    );
                }
            }),
        )
    };
    let _ = (publisher, state);
    std::future::pending::<()>().await;
}

/// The lines of `log` that name a WHEP session ending, the latest last.
fn session_ends(log: &std::path::Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(log) else {
        return Vec::new();
    };
    text.lines()
        .filter(|line| {
            line.contains("session ending")
                || line.contains("session ended")
                || line.contains("ending session")
                || line.contains("session idle")
        })
        .map(|line| {
            // The message after the target name, without the timestamp.
            line.split(' ')
                .skip_while(|part| !part.starts_with("whep:"))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect()
}

/// One connected hostile peer floods a WHEP route, each attack from a fresh
/// session of its own, for 60 s (3 s by default, or WHEP_FLOOD_SECONDS). The
/// route runs alone in a child process, whose live bytes, session count and
/// warnings are read over a file; an honest viewer of the same route counts
/// the frames it receives. The honest viewer loses no frame and the server
/// process does not grow.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_connected_hostile_peer_does_not_disturb_an_honest_viewer() {
    let seconds = flood_seconds();
    let scratch = test_fixtures::process::scratch_dir("whep-flood-server");
    let addr_path = scratch.join("addr");
    let state_path = scratch.join("state");
    let log_path = scratch.join("log");
    let mut server = std::process::Command::new(std::env::current_exe().expect("test binary"));
    server
        .args([
            "--exact",
            "seam_tests::webrtc_hostile_peers::whep_flood_server_in_child",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(FLOOD_SERVER_ADDR, &addr_path)
        .env(FLOOD_SERVER_STATE, &state_path)
        .env(FLOOD_SERVER_LOG, &log_path);
    let server = test_fixtures::process::spawn_tied_to_parent(
        &server,
        std::process::Stdio::null(),
        std::process::Stdio::null(),
    )
    .expect("start the flood server");
    let server_pid = server.pid;
    let addr: SocketAddr = {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Ok(text) = std::fs::read_to_string(&addr_path)
                && let Ok(addr) = text.trim().parse()
            {
                break addr;
            }
            assert!(
                Instant::now() < deadline,
                "the server never wrote its address"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };

    let honest = Peer::connect(addr, "/whep").await;
    let received = std::sync::Arc::new(AtomicU64::new(0));
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let viewer = {
        let (received, stop) = (received.clone(), stop.clone());
        tokio::spawn(async move {
            let mut viewer = honest;
            let mut seen = std::collections::BTreeSet::new();
            let mut last_report = Instant::now();
            while !stop.load(Ordering::Relaxed) {
                if last_report.elapsed() >= Duration::from_secs(2) {
                    viewer.send_receiver_report().await;
                    last_report = Instant::now();
                }
                for event in viewer.pump().await {
                    if let MediaEvent::Rtp(rtp) = event
                        && rtp.payload.len() > FLOOD_FRAME_AT + 4
                    {
                        let frame = u32::from_be_bytes(
                            rtp.payload[FLOOD_FRAME_AT..FLOOD_FRAME_AT + 4]
                                .try_into()
                                .unwrap(),
                        );
                        if seen.insert(frame) {
                            received.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
            }
            viewer
        })
    };
    // The honest viewer's session is the first one the server holds.
    let deadline = Instant::now() + Duration::from_secs(10);
    while read_server_state(&state_path).is_none_or(|state| state.sessions < 1) {
        assert!(
            Instant::now() < deadline,
            "the honest viewer was never admitted"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let mut rng = FloodRng(0x9e37_79b9_7f4a_7c15);
    for kind in FLOODS {
        let mut hostile = Peer::connect(addr, "/whep").await;
        let admitted = Instant::now();
        while read_server_state(&state_path).is_none_or(|state| state.sessions < 2) {
            assert!(
                admitted.elapsed() < Duration::from_secs(10),
                "the hostile session was never admitted"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let before = read_server_state(&state_path).expect("state");
        let rss_before = rss_mb(server_pid);
        let frame_start = before.published;
        let got_start = received.load(Ordering::Relaxed);
        let ends_before = session_ends(&log_path).len();
        let started = Instant::now();
        let deadline = started + Duration::from_secs(seconds);
        let mut sent = 0u64;
        let mut reached_live = 0u64;
        let mut live_max = before.live;
        let mut rss_max = rss_before;
        let mut ended_after: Option<Duration> = None;
        let mut next_sample = Instant::now();
        loop {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            if let Some(()) = hostile.flood_one(kind, &mut rng, deadline).await {
                sent += 1;
                if ended_after.is_none() {
                    reached_live += 1;
                }
            }
            if now >= next_sample {
                next_sample = now + Duration::from_millis(100);
                if let Some(state) = read_server_state(&state_path) {
                    live_max = live_max.max(state.live);
                    if ended_after.is_none() && state.sessions < 2 {
                        ended_after = Some(started.elapsed());
                    }
                }
                rss_max = rss_max.max(rss_mb(server_pid));
            }
        }
        let elapsed = started.elapsed();
        let after = read_server_state(&state_path).expect("state");
        let rss_after = rss_mb(server_pid);
        let ends = session_ends(&log_path);
        let reason = ends
            .get(ends_before)
            .cloned()
            .unwrap_or_else(|| "still alive at the end".to_string());
        println!(
            "flood {kind:?}: {seconds}s, sent {sent} ({:.0}/s), reached live session {reached_live} ({:.0}/s), session ended after {:?} ({reason}), server live {}->{}->{} KB, server rss {rss_before}->{rss_max}->{rss_after} MB, published {} -> got {}",
            sent as f64 / elapsed.as_secs_f64(),
            reached_live as f64 / elapsed.as_secs_f64(),
            ended_after,
            before.live >> 10,
            live_max >> 10,
            after.live >> 10,
            after.published - frame_start,
            received.load(Ordering::Relaxed) - got_start,
        );
        if ended_after.is_none() {
            hostile.close().await;
        }
        // After the session ends (close_notify, or the server's own silence
        // bound when the association is gone), the server is back where it was.
        let reaped = {
            let closed_at = Instant::now();
            let deadline = closed_at + Duration::from_secs(35);
            loop {
                let state = read_server_state(&state_path).expect("state");
                if state.sessions < 2 || Instant::now() >= deadline {
                    println!(
                        "  session ended by close_notify after {:?}",
                        closed_at.elapsed()
                    );
                    break state;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        println!(
            "  after the session ended: server live {} KB, vs {} KB before, sessions {}",
            reaped.live >> 10,
            before.live >> 10,
            reaped.sessions,
        );
        drop(hostile);
        assert!(
            live_max <= before.live.saturating_add(64 << 20),
            "the server's live bytes grew under {kind:?}: {} -> {}",
            before.live,
            live_max
        );
    }
    stop.store(true, Ordering::Relaxed);
    let _ = viewer.await;
    let end = read_server_state(&state_path).expect("state");
    println!(
        "honest viewer: published {}, distinct frames received {}, server live {:.1} MB",
        end.published,
        received.load(Ordering::Relaxed),
        (end.live >> 20) as f64
    );
    assert!(
        received.load(Ordering::Relaxed) >= end.published.saturating_sub(FLOOD_FPS),
        "the honest viewer received {} of {} frames",
        received.load(Ordering::Relaxed),
        end.published
    );
    drop(server);
    let _ = server_pid;
}

// --- WHIP: a publisher floods its ingest, beside another publisher on
// another route. ---

/// The child server of the WHIP measurement: two WHIP routes in their own
/// process, reporting live bytes, sessions and decrypted RTP packets of each.
const WHIP_SERVER_ADDR: &str = "WHIP_FLOOD_SERVER_ADDR";
const WHIP_SERVER_STATE: &str = "WHIP_FLOOD_SERVER_STATE";
const WHIP_SERVER_LOG: &str = "WHIP_FLOOD_SERVER_LOG";

#[derive(Debug, Clone, Copy, Default)]
struct WhipState {
    live: usize,
    sessions: [usize; 2],
    packets: [u64; 2],
}

fn read_whip_state(path: &std::path::Path) -> Option<WhipState> {
    let text = std::fs::read_to_string(path).ok()?;
    let field = |name: &str| -> Option<u64> {
        text.lines()
            .find_map(|line| line.strip_prefix(name)?.trim().parse().ok())
    };
    Some(WhipState {
        live: usize::try_from(field("live ")?).ok()?,
        sessions: [
            usize::try_from(field("sessions1 ")?).ok()?,
            usize::try_from(field("sessions2 ")?).ok()?,
        ],
        packets: [field("packets1 ")?, field("packets2 ")?],
    })
}

fn write_whip_state(path: &std::path::Path, state: WhipState) {
    let tmp = path.with_extension("tmp");
    let text = format!(
        "live {}\nsessions1 {}\nsessions2 {}\npackets1 {}\npackets2 {}\n",
        state.live, state.sessions[0], state.sessions[1], state.packets[0], state.packets[1]
    );
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn whip_flood_server_in_child() {
    let (Some(addr_path), Some(state_path), Some(log_path)) = (
        std::env::var_os(WHIP_SERVER_ADDR),
        std::env::var_os(WHIP_SERVER_STATE),
        std::env::var_os(WHIP_SERVER_LOG),
    ) else {
        return;
    };
    let (addr_path, state_path, log_path) = (
        std::path::PathBuf::from(addr_path),
        std::path::PathBuf::from(state_path),
        std::path::PathBuf::from(log_path),
    );
    if let Ok(log) = std::fs::File::create(&log_path) {
        let log = Arc::new(std::sync::Mutex::new(log));
        let _ = tracing::subscriber::set_global_default(
            tracing_subscriber::fmt()
                .with_max_level(tracing::Level::INFO)
                .with_ansi(false)
                .with_writer(move || SharedLog(Arc::clone(&log)))
                .finish(),
        );
    }
    let hist_path = std::env::var_os("WHIP_MEMORY_HIST").map(std::path::PathBuf::from);
    let (addr1, shared1, _token1) = crate::source::whip::serve_for_test_with_read_load().await;
    let (addr2, shared2, _token2) = crate::source::whip::serve_for_test_with_read_load().await;
    let _tokens = (_token1, _token2);
    let _ = std::fs::write(&addr_path, format!("{addr1}\n{addr2}\n"));
    if hist_path.is_some() {
        crate::seam_tests::mp4_file_memory::A.arm_sizes();
    }
    let mut ticker = tokio::time::interval(Duration::from_millis(50));
    loop {
        ticker.tick().await;
        write_whip_state(
            &state_path,
            WhipState {
                live: crate::seam_tests::mp4_file_memory::A.live(),
                sessions: [shared1.active_sessions(), shared2.active_sessions()],
                packets: [shared1.rtp_packets(), shared2.rtp_packets()],
            },
        );
        if let Some(hist_path) = &hist_path {
            let text: String = crate::seam_tests::mp4_file_memory::A
                .size_classes()
                .into_iter()
                .map(|(class, bytes, blocks)| format!("{class} {bytes} {blocks}\n"))
                .collect();
            let tmp = hist_path.with_extension("tmp");
            if std::fs::write(&tmp, text).is_ok() {
                let _ = std::fs::rename(&tmp, hist_path);
            }
        }
    }
}

/// A WHIP publisher floods its ingest from a fresh session per attack for
/// 60 s (3 s by default, WHEP_FLOOD_SECONDS for both), beside another
/// publisher on another route. The routes run alone in a child process.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_hostile_whip_publisher_does_not_disturb_another_route() {
    let seconds = flood_seconds();
    let scratch = test_fixtures::process::scratch_dir("whip-flood-server");
    let addr_path = scratch.join("addr");
    let state_path = scratch.join("state");
    let log_path = scratch.join("log");
    let mut server = std::process::Command::new(std::env::current_exe().expect("test binary"));
    server
        .args([
            "--exact",
            "seam_tests::webrtc_hostile_peers::whip_flood_server_in_child",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(WHIP_SERVER_ADDR, &addr_path)
        .env(WHIP_SERVER_STATE, &state_path)
        .env(WHIP_SERVER_LOG, &log_path);
    let server = test_fixtures::process::spawn_tied_to_parent(
        &server,
        std::process::Stdio::null(),
        std::process::Stdio::null(),
    )
    .expect("start the flood server");
    let server_pid = server.pid;
    let (addr1, addr2): (SocketAddr, SocketAddr) = {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Ok(text) = std::fs::read_to_string(&addr_path)
                && let Some((a, b)) = text.trim().split_once('\n')
                && let (Ok(a), Ok(b)) = (a.trim().parse(), b.trim().parse())
            {
                break (a, b);
            }
            assert!(
                Instant::now() < deadline,
                "the servers never wrote their addresses"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };

    // Another publisher on the other route, publishing a frame at 25 fps.
    let honest = Peer::connect(addr2, "/whip").await;
    let honest_frames = std::sync::Arc::new(AtomicU64::new(0));
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let honest_task = {
        let (honest_frames, stop) = (honest_frames.clone(), stop.clone());
        let mut honest = honest;
        tokio::spawn(async move {
            let mut frame = 0u32;
            while !stop.load(Ordering::Relaxed) {
                let packet = rtp_packet::RtpPacket {
                    marker: false,
                    payload_type: 96,
                    sequence_number: rtp_packet::SeqNo::new(frame as u16),
                    timestamp: frame.wrapping_mul(3600),
                    ssrc: rtp_packet::Ssrc::new(0x2222_0001),
                    csrc: Vec::new(),
                    extension: None,
                    padding: None,
                    payload: &[0x65; 8],
                };
                if let Ok(sealed) = honest.media.encrypt_rtp(&packet) {
                    let _ = honest.socket.send_to(&sealed, honest.server).await;
                }
                frame += 1;
                honest_frames.store(u64::from(frame), Ordering::Relaxed);
                tokio::time::sleep(Duration::from_millis(1000 / 25)).await;
            }
            honest
        })
    };
    while read_whip_state(&state_path).is_none_or(|state| state.sessions[1] < 1) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let mut rng = FloodRng(0x51e3_79b9_7f4a_7c15);
    for kind in FLOODS {
        let mut hostile = Peer::connect(addr1, "/whip").await;
        let admitted = Instant::now();
        while read_whip_state(&state_path).is_none_or(|state| state.sessions[0] < 1) {
            assert!(
                admitted.elapsed() < Duration::from_secs(10),
                "the hostile session was never admitted"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let before = read_whip_state(&state_path).expect("state");
        let rss_before = rss_mb(server_pid);
        let ends_before = session_ends(&log_path).len();
        let frames_before = honest_frames.load(Ordering::Relaxed);
        let accepted_before = before.packets[0];
        let other_before = before.packets[1];
        let started = Instant::now();
        let deadline = started + Duration::from_secs(seconds);
        let mut sent = 0u64;
        let mut reached_live = 0u64;
        let mut live_max = before.live;
        let mut rss_max = rss_before;
        let mut ended_after: Option<Duration> = None;
        let mut next_sample = Instant::now();
        loop {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            if hostile.flood_one(kind, &mut rng, deadline).await.is_some() {
                sent += 1;
                if ended_after.is_none() {
                    reached_live += 1;
                }
            }
            if now >= next_sample {
                next_sample = now + Duration::from_millis(100);
                if let Some(state) = read_whip_state(&state_path) {
                    live_max = live_max.max(state.live);
                    if ended_after.is_none() && state.sessions[0] == 0 {
                        ended_after = Some(started.elapsed());
                    }
                }
                rss_max = rss_max.max(rss_mb(server_pid));
            }
        }
        let elapsed = started.elapsed();
        let after = read_whip_state(&state_path).expect("state");
        let rss_after = rss_mb(server_pid);
        let ends = session_ends(&log_path);
        let reason = ends
            .get(ends_before)
            .cloned()
            .unwrap_or_else(|| "still alive at the end".to_string());
        let accepted = after.packets[0] - accepted_before;
        let other = after.packets[1] - other_before;
        println!(
            "whip {kind:?}: {seconds}s, sent {sent} ({:.0}/s), reached a live session {reached_live} ({:.0}/s), decrypted RTP {accepted}, session ended after {ended_after:?} ({reason}), server live {}->{}->{} KB, server rss {rss_before}->{rss_max}->{rss_after} MB, other route packets {other}, honest frames {}",
            sent as f64 / elapsed.as_secs_f64(),
            reached_live as f64 / elapsed.as_secs_f64(),
            before.live >> 10,
            live_max >> 10,
            after.live >> 10,
            honest_frames.load(Ordering::Relaxed) - frames_before,
        );
        let _ = other;
        if ended_after.is_none() {
            hostile.close().await;
            let reaping = Instant::now() + Duration::from_secs(5);
            while read_whip_state(&state_path).is_none_or(|state| state.sessions[0] >= 1)
                && Instant::now() < reaping
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
        drop(hostile);
        let reaped = {
            let deadline = Instant::now() + Duration::from_secs(35);
            loop {
                let state = read_whip_state(&state_path).expect("state");
                if state.sessions[0] == 0 || Instant::now() >= deadline {
                    break state;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        println!(
            "  after the session ended: server live {} KB, vs {} KB before, sessions {:?}",
            reaped.live >> 10,
            before.live >> 10,
            reaped.sessions,
        );
        assert!(
            live_max <= before.live.saturating_add(64 << 20),
            "the server's live bytes grew under {kind:?}: {} -> {}",
            before.live,
            live_max
        );
    }
    stop.store(true, Ordering::Relaxed);
    let _ = honest_task.await;
    let end = read_whip_state(&state_path).expect("state");
    println!(
        "honest publisher: frames sent {}, other-route packets {}, server live {} KB",
        honest_frames.load(Ordering::Relaxed),
        end.packets[1],
        end.live >> 10
    );
    assert!(
        end.packets[1] > 0,
        "the honest publisher's route received nothing"
    );
    drop(server);
}

/// How long the honest-publisher memory probe runs: 20 s by default (a CI
/// smoke check); `WHIP_MEMORY_SECONDS` overrides it for a measurement run.
const WHIP_MEMORY_SECONDS_SHORT: u64 = 20;
const WHIP_MEMORY_SAMPLE_EVERY: Duration = Duration::from_secs(10);

fn whip_memory_seconds() -> u64 {
    std::env::var("WHIP_MEMORY_SECONDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(WHIP_MEMORY_SECONDS_SHORT)
}

/// A publisher whose stream never announces a track (no parameter sets),
/// no attack, in a server of its own process: its samples are held in the
/// pre-announcement hold until the session ends, then let go. The hold is
/// bounded and the server's live bytes fall back when the session ends.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_publisher_that_never_announces_is_held_until_its_session_ends() {
    let seconds = whip_memory_seconds();
    let scratch = test_fixtures::process::scratch_dir("whip-memory");
    let addr_path = scratch.join("addr");
    let state_path = scratch.join("state");
    let log_path = scratch.join("log");
    let hist_path = scratch.join("hist");
    let mut server = std::process::Command::new(std::env::current_exe().expect("test binary"));
    server
        .args([
            "--exact",
            "seam_tests::webrtc_hostile_peers::whip_flood_server_in_child",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(WHIP_SERVER_ADDR, &addr_path)
        .env(WHIP_SERVER_STATE, &state_path)
        .env(WHIP_SERVER_LOG, &log_path)
        .env("WHIP_MEMORY_HIST", &hist_path);
    let server = test_fixtures::process::spawn_tied_to_parent(
        &server,
        std::process::Stdio::null(),
        std::process::Stdio::null(),
    )
    .expect("start the server");
    let server_pid = server.pid;
    let addr1: SocketAddr = {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Ok(text) = std::fs::read_to_string(&addr_path)
                && let Some(a) = text.lines().next()
                && let Ok(a) = a.trim().parse()
            {
                break a;
            }
            assert!(
                Instant::now() < deadline,
                "the server never wrote its address"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };

    let honest = Peer::connect(addr1, "/whip").await;
    let frames = std::sync::Arc::new(AtomicU64::new(0));
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let publisher = {
        let (frames, stop) = (frames.clone(), stop.clone());
        let mut honest = honest;
        tokio::spawn(async move {
            let mut frame = 0u32;
            while !stop.load(Ordering::Relaxed) {
                let packet = rtp_packet::RtpPacket {
                    marker: false,
                    payload_type: 96,
                    sequence_number: rtp_packet::SeqNo::new(frame as u16),
                    timestamp: frame.wrapping_mul(3600),
                    ssrc: rtp_packet::Ssrc::new(0x2222_0001),
                    csrc: Vec::new(),
                    extension: None,
                    padding: None,
                    payload: &[0x65; 8],
                };
                if let Ok(sealed) = honest.media.encrypt_rtp(&packet) {
                    let _ = honest.socket.send_to(&sealed, honest.server).await;
                }
                frame += 1;
                frames.store(u64::from(frame), Ordering::Relaxed);
                tokio::time::sleep(Duration::from_millis(1000 / 25)).await;
            }
            honest
        })
    };
    while read_whip_state(&state_path).is_none_or(|s| s.sessions[0] < 1) {
        assert!(
            frames.load(Ordering::Relaxed) < 10_000,
            "admission waited too long"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let started = Instant::now();
    let mut samples = Vec::new();
    println!("t s, live KB, rss MB, packets, frames");
    loop {
        tokio::time::sleep(WHIP_MEMORY_SAMPLE_EVERY).await;
        let state = read_whip_state(&state_path).expect("state");
        let t = started.elapsed().as_secs();
        println!(
            "{t}, {}, {}, {}, {}",
            state.live >> 10,
            rss_mb(server_pid),
            state.packets[0],
            frames.load(Ordering::Relaxed)
        );
        samples.push((t, state.live));
        if t >= seconds {
            break;
        }
    }
    stop.store(true, Ordering::Relaxed);
    let _ = publisher.await;
    let end = read_whip_state(&state_path).expect("state");
    println!("honest publisher done: live {} KB", end.live >> 10);
    if let Ok(text) = std::fs::read_to_string(&hist_path) {
        let rows: Vec<(usize, usize, usize)> = text
            .lines()
            .filter_map(|l| {
                let mut p = l.split_whitespace();
                Some((
                    p.next()?.parse().ok()?,
                    p.next()?.parse().ok()?,
                    p.next()?.parse().ok()?,
                ))
            })
            .collect();
        let total: usize = rows.iter().map(|r| r.1).sum();
        println!("size-class live (total {total} bytes):");
        for (class, bytes, blocks) in rows {
            println!("  class<= {class} B: {bytes} B in {blocks} blocks");
        }
    }
    if samples.len() >= 3 {
        let n = samples.len();
        let a = samples[n - 3].1;
        let b = samples[n - 2].1;
        let c = samples[n - 1].1;
        println!("last samples KB: {} {} {}", a >> 10, b >> 10, c >> 10);
    }
    // While the session held its samples, the live bytes are the held
    // samples plus the growable buffer's slack: the hold's configured cap
    // (`HeldLimits::for_profile(Server)` bytes), with less than one doubling
    // of the buffer on top. A run long enough to end the session (the hold's
    // sample count at 25 fps is 43 minutes) falls back below the cap; before
    // that the bytes never pass it. A session may also end earlier on its
    // own: the child's logs hold no line for that end.
    let limits = crate::source::held_limits();
    let cap = limits.bytes;
    let peak = samples.iter().map(|(_, bytes)| *bytes).max().unwrap_or(0);
    let last = samples.last().map_or(0, |(_, bytes)| *bytes);
    let end = read_whip_state(&state_path).expect("state");
    println!(
        "held cap {cap} bytes ({} samples), peak {peak} bytes, last {last} bytes, sessions at end {:?}",
        limits.samples, end.sessions
    );
    assert!(
        peak <= cap + (cap >> 1),
        "the pre-announcement hold passed its configured {cap} bytes: peak {peak}"
    );
    assert!(
        end.sessions[0] > 0 || last << 1 < cap,
        "the session ended but its held bytes stayed: {last} of {cap}"
    );
    assert!(
        samples.len() >= 2,
        "the run took fewer than two samples: check WHIP_MEMORY_SECONDS"
    );
    drop(server);
}

/// The video track of the committed TS fixture: a real H.264 stream with its
/// parameter sets in the first sample, so a publisher sending it announces a
/// track as an honest encoder does.
pub(crate) fn real_video() -> (TrackSpec, Vec<Sample>) {
    let ts = test_fixtures::read("ts/h264-aac.ts");
    let media = test_harness::collect::media_from_ts(&ts[..]).expect("demux h264-aac.ts");
    let video = media
        .tracks
        .into_iter()
        .find(|t| t.spec.config.is_video())
        .expect("a video track");
    (video.spec, video.samples)
}

/// Sends the fixture's video, looping, as RTP over `peer` as an honest WHIP
/// publisher: every sample packetised with its parameter sets on sync
/// samples, one sequence numbering and one SSRC, timestamps on the 90 kHz
/// clock; `fps` samples a second (25 is the capture's own rate).
async fn publish_real_video(
    peer: &mut Peer,
    spec: &TrackSpec,
    samples: &[Sample],
    fps: u32,
    stop: &std::sync::atomic::AtomicBool,
    sent: &AtomicU64,
) {
    const SSRC: u32 = 0x2222_0001;
    const PT: u8 = 96;
    const MTU: usize = 1200;
    let pts0 = samples[0].timing.and_then(|t| t.pts()).unwrap_or(0);
    let last = samples.len() - 1;
    let span = samples[last].timing.and_then(|t| t.pts()).unwrap_or(0) - pts0
        + i64::from(samples[last].timing.and_then(|t| t.duration()).unwrap_or(1));
    let mut seq: u16 = 0;
    let mut lap: i64 = 0;
    let mut index = 0usize;
    let interval = Duration::from_nanos(1_000_000_000 / u64::from(fps));
    let mut next = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        let sample = &samples[index];
        let ts = samples[index].timing.and_then(|t| t.pts()).unwrap_or(0) - pts0 + lap * span;
        let ts = u32::try_from(ts.rem_euclid(i64::from(u32::MAX))).unwrap_or(0);
        if let Ok(packets) =
            transmux::packetise_video_sample(spec, sample, MTU, PT, SSRC, sample.flags.is_sync)
        {
            for pkt in packets {
                let mut wire = pkt.header.to_vec();
                wire[2..4].copy_from_slice(&seq.to_be_bytes());
                wire[4..8].copy_from_slice(&ts.to_be_bytes());
                wire[8..12].copy_from_slice(&SSRC.to_be_bytes());
                wire.extend_from_slice(&pkt.payload);
                if let Ok(parsed) =
                    <rtp_packet::RtpPacket<'_> as broadcast_core::Parse>::parse(&wire)
                    && let Ok(sealed) = peer.media.encrypt_rtp(&parsed)
                {
                    let _ = peer.socket.send_to(&sealed, peer.server).await;
                    seq = seq.wrapping_add(1);
                    sent.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
        index += 1;
        if index == samples.len() {
            index = 0;
            lap += 1;
        }
        next += interval;
        let now = Instant::now();
        if next > now {
            tokio::time::sleep(next - now).await;
        } else {
            next = now;
        }
    }
}

/// One honest WHIP publisher of a real H.264 stream (the TS fixture's video
/// track, announced with its parameter sets), no attack: the server's live
/// bytes every 10 s. The growth must stop once its buffers have filled.
/// `WHIP_MEMORY_FPS` makes the source faster than real time; `WHIP_MEMORY_SECONDS`
/// sets the run.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn whip_memory_of_a_real_publisher_plateaus() {
    let seconds = whip_memory_seconds();
    let fps: u32 = std::env::var("WHIP_MEMORY_FPS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(25);
    let scratch = test_fixtures::process::scratch_dir("whip-memory-real");
    let addr_path = scratch.join("addr");
    let state_path = scratch.join("state");
    let log_path = scratch.join("log");
    let mut server = std::process::Command::new(std::env::current_exe().expect("test binary"));
    server
        .args([
            "--exact",
            "seam_tests::webrtc_hostile_peers::whip_flood_server_in_child",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(WHIP_SERVER_ADDR, &addr_path)
        .env(WHIP_SERVER_STATE, &state_path)
        .env(WHIP_SERVER_LOG, &log_path);
    let server = test_fixtures::process::spawn_tied_to_parent(
        &server,
        std::process::Stdio::null(),
        std::process::Stdio::null(),
    )
    .expect("start the server");
    let server_pid = server.pid;
    let addr1: SocketAddr = {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Ok(text) = std::fs::read_to_string(&addr_path)
                && let Some(a) = text.lines().next()
                && let Ok(a) = a.trim().parse()
            {
                break a;
            }
            assert!(
                Instant::now() < deadline,
                "the server never wrote its address"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };

    let honest = Peer::connect(addr1, "/whip").await;
    let (spec, samples) = real_video();
    let sent = std::sync::Arc::new(AtomicU64::new(0));
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let publisher = {
        let (sent, stop) = (sent.clone(), stop.clone());
        let mut honest = honest;
        tokio::spawn(async move {
            publish_real_video(&mut honest, &spec, &samples, fps, &stop, &sent).await;
            honest
        })
    };
    while read_whip_state(&state_path).is_none_or(|s| s.sessions[0] < 1) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let started = Instant::now();
    let mut samples_live = Vec::new();
    println!("t s, live KB, rss MB, packets, rtp packets sent");
    loop {
        tokio::time::sleep(WHIP_MEMORY_SAMPLE_EVERY).await;
        let state = read_whip_state(&state_path).expect("state");
        let t = started.elapsed().as_secs();
        println!(
            "{t}, {}, {}, {}, {}",
            state.live >> 10,
            rss_mb(server_pid),
            state.packets[0],
            sent.load(Ordering::Relaxed)
        );
        samples_live.push((t, state.live));
        if t >= seconds {
            break;
        }
    }
    stop.store(true, Ordering::Relaxed);
    let _ = publisher.await;
    let end = read_whip_state(&state_path).expect("state");
    println!(
        "real publisher done: live {} KB, packets {}",
        end.live >> 10,
        end.packets[0]
    );
    if samples_live.len() >= 3 {
        let n = samples_live.len();
        println!(
            "last samples KB: {} {} {}",
            samples_live[n - 3].1 >> 10,
            samples_live[n - 2].1 >> 10,
            samples_live[n - 1].1 >> 10
        );
    }
    // A plateau: once the first samples have filled the buffers, the live
    // bytes stay within the sample-to-sample jitter (1 MiB) of the sample
    // taken after the first ten seconds. A line would pass this.
    let rest: Vec<usize> = samples_live
        .iter()
        .skip(1)
        .map(|(_, bytes)| *bytes)
        .collect();
    let low = rest.iter().copied().min().unwrap_or(0);
    let high = rest.iter().copied().max().unwrap_or(0);
    assert!(
        !rest.is_empty(),
        "the run took a single sample: check WHIP_MEMORY_SECONDS"
    );
    assert!(
        high.saturating_sub(low) <= 1 << 20,
        "live bytes after the first sample span {} bytes ({low}..{high}): {} KB",
        high.saturating_sub(low),
        samples_live
            .iter()
            .map(|(t, b)| format!("{t}:{}", b >> 10))
            .collect::<Vec<_>>()
            .join(" ")
    );
    assert!(
        end.sessions[0] > 0,
        "the publisher's session ended during the run"
    );
    drop(server);
}

/// A WHEP viewer's session sends with one SSRC for its whole life: the
/// identity is chosen once when the viewer is admitted and every packet is
/// stamped with it. Many samples, one SSRC.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_whep_viewer_session_sends_one_ssrc_for_its_whole_life() {
    let rig = WhepRig::new(1, server_limits()).await;
    let WhepRig {
        addr,
        writer,
        probes,
        cancel,
        ..
    } = rig;
    let viewer = Peer::connect(addr, "/whep").await;
    let mut viewer = viewer;
    let frames = std::sync::Arc::new(AtomicU64::new(0));
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let publisher = {
        let (frames, stop) = (frames.clone(), stop.clone());
        tokio::spawn(async move {
            let mut frame = 0u32;
            while !stop.load(Ordering::Relaxed) {
                writer.publish(TRACK, RetentionClass::Timed, flood_frame(frame));
                frame += 1;
                frames.store(u64::from(frame), Ordering::Relaxed);
                tokio::time::sleep(Duration::from_millis(1000 / FLOOD_FPS)).await;
            }
        })
    };
    let mut ssrcs = std::collections::BTreeSet::new();
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        for event in viewer.pump().await {
            if let MediaEvent::Rtp(rtp) = event {
                ssrcs.insert(rtp.ssrc);
            }
        }
    }
    stop.store(true, Ordering::Relaxed);
    let _ = publisher.await;
    assert!(
        frames.load(Ordering::Relaxed) > FLOOD_FPS,
        "the route published only {} samples",
        frames.load(Ordering::Relaxed)
    );
    assert!(!ssrcs.is_empty(), "the viewer received no RTP");
    assert_eq!(
        ssrcs.len(),
        1,
        "one viewer session sends with one SSRC, got {ssrcs:?}"
    );
    let _ = probes;
    cancel.cancel();
}

/// One WHEP viewer that stays, no attack, server in its own process: the
/// server's live bytes every 10 s. The viewer sends an RTCP receiver report
/// every 2 s as a live viewer does, keeping its session past the inbound
/// silence timeout.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn whep_memory_of_one_viewer_that_stays_plateaus() {
    let seconds = whip_memory_seconds();
    let scratch = test_fixtures::process::scratch_dir("whep-memory");
    let addr_path = scratch.join("addr");
    let state_path = scratch.join("state");
    let log_path = scratch.join("log");
    let mut server = std::process::Command::new(std::env::current_exe().expect("test binary"));
    server
        .args([
            "--exact",
            "seam_tests::webrtc_hostile_peers::whep_flood_server_in_child",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(FLOOD_SERVER_ADDR, &addr_path)
        .env(FLOOD_SERVER_STATE, &state_path)
        .env(FLOOD_SERVER_LOG, &log_path);
    let server = test_fixtures::process::spawn_tied_to_parent(
        &server,
        std::process::Stdio::null(),
        std::process::Stdio::null(),
    )
    .expect("start the server");
    let server_pid = server.pid;
    let addr: SocketAddr = {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Ok(text) = std::fs::read_to_string(&addr_path)
                && let Ok(addr) = text.trim().parse()
            {
                break addr;
            }
            assert!(
                Instant::now() < deadline,
                "the server never wrote its address"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };

    let viewer = Peer::connect(addr, "/whep").await;
    let received = std::sync::Arc::new(AtomicU64::new(0));
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let viewer_task = {
        let (received, stop) = (received.clone(), stop.clone());
        let mut viewer = viewer;
        tokio::spawn(async move {
            let mut seen = std::collections::BTreeSet::new();
            let mut last_report = Instant::now();
            while !stop.load(Ordering::Relaxed) {
                if last_report.elapsed() >= Duration::from_secs(2) {
                    viewer.send_receiver_report().await;
                    last_report = Instant::now();
                }
                for event in viewer.pump().await {
                    if let MediaEvent::Rtp(rtp) = event
                        && rtp.payload.len() > FLOOD_FRAME_AT + 4
                    {
                        let frame = u32::from_be_bytes(
                            rtp.payload[FLOOD_FRAME_AT..FLOOD_FRAME_AT + 4]
                                .try_into()
                                .unwrap(),
                        );
                        if seen.insert(frame) {
                            received.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
            }
            viewer
        })
    };

    let started = Instant::now();
    let mut samples_live = Vec::new();
    println!("t s, live KB, rss MB, published, received");
    loop {
        tokio::time::sleep(WHIP_MEMORY_SAMPLE_EVERY).await;
        let state = read_server_state(&state_path).expect("state");
        let t = started.elapsed().as_secs();
        println!(
            "{t}, {}, {}, {}, {}",
            state.live >> 10,
            rss_mb(server_pid),
            state.published,
            received.load(Ordering::Relaxed)
        );
        samples_live.push((t, state.live));
        if t >= seconds {
            break;
        }
    }
    stop.store(true, Ordering::Relaxed);
    let _ = viewer_task.await;
    let end = read_server_state(&state_path).expect("state");
    println!(
        "whep viewer done: live {} KB, published {}, received {}",
        end.live >> 10,
        end.published,
        received.load(Ordering::Relaxed)
    );
    if samples_live.len() >= 3 {
        let n = samples_live.len();
        println!(
            "last samples KB: {} {} {}",
            samples_live[n - 3].1 >> 10,
            samples_live[n - 2].1 >> 10,
            samples_live[n - 1].1 >> 10
        );
    }
    // The viewer's buffers fill in the first samples; from then on the live
    // bytes stay within 1 MiB. Published and received grow together, so the
    // viewer is still being served at the end.
    let rest: Vec<usize> = samples_live
        .iter()
        .skip(1)
        .map(|(_, bytes)| *bytes)
        .collect();
    assert!(
        !rest.is_empty(),
        "the run took a single sample: check WHIP_MEMORY_SECONDS"
    );
    let low = rest.iter().copied().min().unwrap_or(0);
    let high = rest.iter().copied().max().unwrap_or(0);
    assert!(
        high.saturating_sub(low) <= 1 << 20,
        "live bytes after the first sample span {} bytes: {}",
        high.saturating_sub(low),
        samples_live
            .iter()
            .map(|(t, b)| format!("{t}:{}", b >> 10))
            .collect::<Vec<_>>()
            .join(" ")
    );
    assert!(
        received.load(Ordering::Relaxed) + 8 >= end.published,
        "the viewer fell behind: received {}, published {}",
        received.load(Ordering::Relaxed),
        end.published
    );
    drop(server);
}
