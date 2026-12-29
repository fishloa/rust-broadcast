#[cfg(all(test, feature = "whip", feature = "whep"))]
mod whip_tests {
    fn test_keyframe_policy() -> KeyframePolicy {
        KeyframePolicy {
            minimum_spacing: crate::defaults::WHIP_KEYFRAME_REQUEST_MIN_SPACING,
            segment_target: crate::config::default_target_duration(),
        }
    }

    #[cfg(all(test, feature = "whip", feature = "whep"))]
    #[tokio::test]
    async fn the_session_drains_the_depacketisers_loss_events_after_every_packet() {
        use broadcast_core::Serialize as _;
        const PAYLOAD_TYPE: u8 = 96;
        const PACKETS: u16 = 200;
        const SLICE_NAL: [u8; 4] = [0x41, 1, 2, 3];
        let spec = TrackSpec::new(TrackId::new(1), timescale(90_000), uncaptured_avc_config());
        let mut session = WhipIngestSession::from_spec(spec, PAYLOAD_TYPE);
        for index in 0..PACKETS {
            let packet = rtp_packet::RtpPacket {
                marker: true,
                payload_type: PAYLOAD_TYPE,
                sequence_number: index.wrapping_mul(2).into(),
                timestamp: u32::from(index) * 3000,
                ssrc: 7.into(),
                csrc: vec![],
                extension: None,
                padding: None,
                payload: &SLICE_NAL,
            };
            let mut wire = vec![0u8; packet.serialized_len()];
            packet.serialize_into(&mut wire).expect("packet fits");
            Stage::feed(&mut session, &wire, stage::Instant::ZERO).expect("feed");
            assert!(
                session.depacketiser.poll_loss_event().is_none(),
                "packet {index}: the loss events were left undrained"
            );
        }
    }

    #[cfg(all(test, feature = "whip", feature = "whep"))]
    #[tokio::test]
    async fn rtp_loss_is_damage_reported_not_a_line_in_the_log() {
        use broadcast_core::Serialize as _;
        use broadcast_core::damage::{DamageKind, Severity};
        const PAYLOAD_TYPE: u8 = 96;
        const SLICE_NAL: [u8; 4] = [0x41, 1, 2, 3];
        let (log, _guard) = crate::source::damage_log_tests::capture();
        let spec = TrackSpec::new(TrackId::new(1), timescale(90_000), uncaptured_avc_config());
        let mut session = WhipIngestSession::from_spec(spec, PAYLOAD_TYPE);
        for index in 0..50u16 {
            let packet = rtp_packet::RtpPacket {
                marker: true,
                payload_type: PAYLOAD_TYPE,
                sequence_number: index.wrapping_mul(2).into(),
                timestamp: u32::from(index) * 3000,
                ssrc: 7.into(),
                csrc: vec![],
                extension: None,
                padding: None,
                payload: &SLICE_NAL,
            };
            let mut wire = vec![0u8; packet.serialized_len()];
            packet.serialize_into(&mut wire).expect("packet fits");
            Stage::feed(&mut session, &wire, stage::Instant::ZERO).expect("feed");
        }
        let mut reports = 0;
        while let Some(event) = Stage::poll(&mut session) {
            if let SessionEvent::Damage { damage, .. } = event {
                assert_eq!(damage.kind(), DamageKind::MediaUnitDropped);
                assert!(damage.severity() == Severity::Degraded);
                reports += 1;
            }
        }
        assert!(reports > 0, "no damage report for a stream with gaps");
        assert!(
            log.all_lines()
                .iter()
                .all(|l| !l.contains("whip: RTP loss")),
            "{:?}",
            log.all_lines()
        );
    }

    #[cfg(all(test, feature = "whip", feature = "whep"))]
    #[tokio::test]
    async fn packets_that_do_not_re_serialize_are_damage_reports() {
        const PAYLOAD_TYPE: u8 = 96;
        let spec = TrackSpec::new(TrackId::new(1), timescale(90_000), uncaptured_avc_config());
        let mut session = WhipIngestSession::from_spec(spec, PAYLOAD_TYPE);
        session.note_unserialisable(3);
        let mut reports = 0;
        while let Some(event) = Stage::poll(&mut session) {
            reports += usize::from(matches!(event, SessionEvent::Damage { .. }));
        }
        assert_eq!(reports, 3);
    }

    use super::super::*;
    use crate::webrtc_session::Resource;
    use test_harness::values::timescale;
    use tokio::net::TcpStream;
    use webrtc_runtime::media::SetupRole;

    /// A well-formed SHA-256 SDP fingerprint (RFC 8122 §5) — the shape
    /// `MediaTransport::new` validates and pins to its DTLS verify callback.
    /// These unit tests never run a handshake, so no real certificate's
    /// digest is at stake; anything shorter/malformed would be rejected by
    /// `MediaTransport::new` itself (see `webrtc-runtime`'s
    /// `dtls_fingerprint` integration test for the real handshakes).
    const TIMER_FLOOR: Duration = Duration::from_millis(1);

    const OFFER_FINGERPRINT: &str = "sha-256 \
00:11:22:33:44:55:66:77:88:99:aa:bb:cc:dd:ee:ff:00:11:22:33:44:55:66:77:88:\
99:aa:bb:cc:dd:ee:ff";

    const OFFER: &str = "v=0\r\n\
o=- 0 0 IN IP4 127.0.0.1\r\n\
s=-\r\n\
t=0 0\r\n\
m=video 9 UDP/TLS/RTP/SAVPF 96\r\n\
c=IN IP4 0.0.0.0\r\n\
a=ice-ufrag:abcd\r\n\
a=ice-pwd:abcdefghijklmnopqrstuvwx\r\n\
a=fingerprint:sha-256 00:11:22:33:44:55:66:77:88:99:aa:bb:cc:dd:ee:ff:\
00:11:22:33:44:55:66:77:88:99:aa:bb:cc:dd:ee:ff\r\n\
a=setup:actpass\r\n\
a=mid:0\r\n\
a=rtcp-mux\r\n\
a=rtpmap:96 H264/90000\r\n\
a=fmtp:96 level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f\r\n\
a=candidate:1 1 udp 2130706431 10.0.0.5 54321 typ host\r\n";

    fn test_shared() -> ReadShared {
        ReadShared {
            timer_fires: Arc::new(AtomicU64::new(0)),
            timer_notify: Arc::new(Notify::new()),
            trickled_candidates: Arc::new(AtomicU64::new(0)),
            ice_restarts: Arc::new(AtomicU64::new(0)),
            rtp_packets: Arc::new(AtomicU64::new(0)),
        }
    }

    /// A control channel plus a registered resource, for tests that build an
    /// [`AdmittedWhip`] by hand.
    fn test_control_and_resource() -> (Arc<SessionControl>, ResourceGuard<WhipSession>) {
        let control = SessionControl::new();
        let resource = ResourceTable::new().insert(
            "test".to_string(),
            Resource {
                machine: parking_lot::Mutex::new(WhipSession::new(
                    crate::webrtc_session::resource_url("whip", "test"),
                )),
                control: Arc::clone(&control),
                remote_ufrag: parking_lot::Mutex::new("abcd".to_string()),
                local_candidates: Vec::new(),
            },
        );
        (control, resource)
    }

    #[test]
    fn local_bind_ip_uses_the_signalling_local_address_not_the_peer() {
        // A non-loopback publisher (peer 192.0.2.7) reaching a server whose
        // own side of that connection is 10.0.0.1 must bind 10.0.0.1, not the
        // peer address (which is the client's, and `EADDRNOTAVAIL` on this
        // host).
        let peer: std::net::SocketAddr = "192.0.2.7:12345".parse().unwrap();
        let local = Some("10.0.0.1:8080".parse::<std::net::SocketAddr>().unwrap());
        assert_eq!(
            local_bind_ip(local, peer),
            "10.0.0.1".parse::<std::net::IpAddr>().unwrap(),
            "must bind the signalling connection's LOCAL address"
        );
        // Without a known local address, fall back to the peer's family.
        let peer_v4: std::net::SocketAddr = "192.0.2.7:12345".parse().unwrap();
        assert_eq!(
            local_bind_ip(None, peer_v4),
            std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED)
        );
        let peer_v6: std::net::SocketAddr = "[::1]:12345".parse().unwrap();
        assert_eq!(
            local_bind_ip(None, peer_v6),
            std::net::IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED)
        );
    }

    /// Defect 1 (structural): a transport with a pending timer (here a STUN
    /// gatherer, armed with `stun_server`) fires the timer arm in `read_one`
    /// with NO inbound datagram — `timer_fires` increments and the outcome is
    /// `Timer`, never a reap. If `next_deadline` were not consulted this test
    /// could not observe any fire.
    #[tokio::test]
    async fn a_transport_timer_fires_with_no_inbound_datagram() {
        let socket = {
            let s = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
            s.set_nonblocking(true).unwrap();
            Arc::new(UdpSocket::from_std(s).unwrap())
        };
        let mut media = MediaTransport::new(
            // A STUN server arms the gatherer, which schedules a Binding
            // retransmit — so `next_deadline` returns `Some` with nothing
            // inbound, the exact "vanished publisher" case under test.
            MediaTransportConfig::new(
                "127.0.0.1:0".parse().unwrap(),
                crate::secure_random::token(8),
                crate::secure_random::token(24),
                crate::secure_random::token(8),
                crate::secure_random::token(24),
                SetupRole::Passive,
                OFFER_FINGERPRINT.into(),
            )
            .with_stun_server("127.0.0.1:9".parse().unwrap()),
            stage::Instant::ZERO,
            crate::webrtc_session::transport_bounds(),
        )
        .unwrap();
        assert!(
            media.next_deadline().is_some(),
            "a transport with a STUN gatherer must have a pending timer"
        );

        let shared = test_shared();
        let timer_fires = Arc::clone(&shared.timer_fires);
        // Idle deadline far in the future so the transport-timer arm, not the
        // read-timeout arm, is what completes. No datagram is sent, so only
        // the timer arm can fire.
        let idle_deadline = stage::Instant::ZERO
            .checked_add(Duration::from_secs(3600))
            .expect("a representable idle deadline");
        let fut = read_one(
            socket,
            media,
            idle_deadline,
            None,
            SessionControl::new(),
            None,
            shared,
        );

        // Bound the wait generously; the STUN gatherer's first retransmit is
        // the arm that fires (real time, sub-second).
        let ReadDone { outcome, .. } = tokio::time::timeout(Duration::from_secs(10), fut)
            .await
            .expect("the timer arm must fire (no inbound datagram)");
        assert!(
            matches!(outcome, ReadOutcome::Timer),
            "a transport timer must fire as `Timer`, not reap: {outcome:?}"
        );
        assert!(
            timer_fires.load(Ordering::Relaxed) > 0,
            "the timer counter must observe the fire"
        );
    }

    /// A socket whose reads are ALWAYS ready: a datagram flood with no gaps.
    #[derive(Default)]
    struct FloodSocket {
        reads: AtomicU64,
    }

    impl DatagramIo for FloodSocket {
        fn recv_from<'a>(
            &'a self,
            buf: &'a mut [u8],
        ) -> impl Future<Output = std::io::Result<(usize, std::net::SocketAddr)>> + Send + 'a
        {
            self.reads.fetch_add(1, Ordering::Relaxed);
            buf[..8].fill(0xAB);
            std::future::ready(Ok((8, "127.0.0.1:9".parse().unwrap())))
        }
        fn send_to<'a>(
            &'a self,
            buf: &'a [u8],
            _target: std::net::SocketAddr,
        ) -> impl Future<Output = std::io::Result<usize>> + Send + 'a {
            std::future::ready(Ok(buf.len()))
        }
    }

    /// Issue #1150, on a paused (virtual) clock: a datagram flood with
    /// sub-millisecond gaps (2 kHz here, a datagram per virtual 500 us) must not
    /// postpone the transport's ICE/DTLS timer. The first deadline is already
    /// overdue when the flood starts; it must fire BEFORE the first datagram is
    /// read, and every later deadline must fire within one flood tick of itself.
    ///
    /// Revert-verified against the old logic (no overdue-deadline check before
    /// the read, floor re-measured from "now" on every call): the timer then
    /// never fires during the flood, so `fires` stays 0 and the first call
    /// reads a datagram instead of firing.
    #[tokio::test(start_paused = true)]
    async fn a_datagram_flood_cannot_postpone_the_transport_timer() {
        const TICK: Duration = Duration::from_micros(500);
        let clock_start = Instant::now();
        let t0 = stage::Instant::ZERO;
        let mut media = MediaTransport::new(
            // A STUN gatherer arms a retransmit schedule: a chain of
            // timer deadlines with no inbound datagram at all.
            MediaTransportConfig::new(
                "127.0.0.1:0".parse().unwrap(),
                crate::secure_random::token(8),
                crate::secure_random::token(24),
                crate::secure_random::token(8),
                crate::secure_random::token(24),
                SetupRole::Passive,
                OFFER_FINGERPRINT.into(),
            )
            .with_stun_server("127.0.0.1:9".parse().unwrap()),
            t0,
            crate::webrtc_session::transport_bounds(),
        )
        .unwrap();
        let first = media.next_deadline().expect("a STUN gatherer has a timer");
        // The first deadline is already overdue by 5 ms when the flood starts.
        tokio::time::advance(
            first.saturating_duration_since(media.now_at(t0)) + Duration::from_millis(5),
        )
        .await;

        let socket = Arc::new(FloodSocket::default());
        let shared = test_shared();
        let control = SessionControl::new();
        let idle_deadline = t0
            .checked_add(Duration::from_secs(3600))
            .expect("a representable idle deadline");
        let mut last_fire = None;
        let mut max_lateness = Duration::ZERO;
        for i in 0..4000 {
            let deadline = media.next_deadline();
            let done = read_one(
                Arc::clone(&socket),
                media,
                idle_deadline,
                last_fire,
                Arc::clone(&control),
                None,
                shared.clone(),
            )
            .await;
            media = done.media;
            last_fire = done.last_fire;
            if i == 0 {
                assert!(
                    matches!(done.outcome, ReadOutcome::Timer),
                    "the overdue timer must fire before any datagram is read: {:?}",
                    done.outcome
                );
                assert_eq!(
                    socket.reads.load(Ordering::Relaxed),
                    0,
                    "no datagram may be read ahead of an overdue timer"
                );
            } else if matches!(done.outcome, ReadOutcome::Timer)
                && let Some(d) = deadline
            {
                max_lateness = max_lateness.max(
                    stage::Instant::from_instant(clock_start, clock_instant())
                        .saturating_duration_since(media.stamp_of(d)),
                );
            }
            tokio::time::advance(TICK).await;
        }
        let fires = shared.timer_fires.load(Ordering::Relaxed);
        assert!(
            fires >= 3,
            "the retransmit chain must keep firing through the flood, fired {fires}x"
        );
        assert!(
            max_lateness <= TIMER_FLOOR * 2,
            "a deadline fired {max_lateness:?} late: the flood postponed it"
        );
    }

    /// `sleep_until_opt` treats an already-overdue deadline as READY
    /// immediately (it is sampled before the `select!`, so by the time the arm
    /// is polled it may already be past); `pending()` would delay a transport
    /// timer until the read timeout.
    #[tokio::test]
    async fn an_overdue_deadline_is_ready_immediately() {
        let past = Instant::now() - Duration::from_secs(1);
        tokio::time::timeout(Duration::from_secs(1), sleep_until_opt(Some(past)))
            .await
            .expect("an overdue deadline must resolve immediately, not hang");
    }

    /// Finding N3: a stuck deadline (one that keeps returning an instant at or
    /// before now) can never drive `on_deadline` faster than the
    /// transport's `timer_floor`. Under a paused clock, two consecutive
    /// `sleep_until_timer(Some(now), now)` waits advance elapsed time by at
    /// least the floor each — if the floor were missing the first would be
    /// `ready` and the loop would spin.
    #[tokio::test(start_paused = true)]
    async fn a_stuck_deadline_can_not_spin_faster_than_the_timer_floor() {
        // Drive many consecutive "overdue" deadlines and confirm each wait
        // advances the paused clock by at least the transport's floor.
        let clock_start = Instant::now();
        tokio::time::timeout(Duration::from_secs(30), async {
            for _ in 0..128 {
                let before = tokio::time::Instant::now();
                {
                    let media = MediaTransport::new(
                        MediaTransportConfig::new(
                            "127.0.0.1:0".parse().unwrap(),
                            crate::secure_random::token(8),
                            crate::secure_random::token(24),
                            crate::secure_random::token(8),
                            crate::secure_random::token(24),
                            SetupRole::Passive,
                            OFFER_FINGERPRINT.into(),
                        ),
                        stage::Instant::ZERO,
                        crate::webrtc_session::transport_bounds(),
                    )
                    .expect("a transport for the timer floor");
                    let now = stage::Instant::from_instant(clock_start, clock_instant());
                    crate::webrtc_session::sleep_until_timer(
                        &media,
                        Some(clock_instant()),
                        Some(now),
                    )
                    .await;
                }
                let elapsed = before.elapsed();
                assert!(
                    elapsed >= TIMER_FLOOR,
                    "an overdue deadline must still be floored to the transport's \
                     timer floor, but only {elapsed:?} elapsed"
                );
            }
        })
        .await
        .expect("the timer floor must advance every wait");
    }

    /// Finding N3: a `MediaEvent::TimerError` is surfaced (not silently
    /// dropped) and maps to an end-of-session outcome.
    #[test]
    fn a_timer_error_event_is_surfaced() {
        assert_eq!(
            first_timer_error(&[MediaEvent::TimerError("boom".into())]).as_deref(),
            Some("boom")
        );
        assert_eq!(
            first_timer_error(&[
                MediaEvent::DtlsHandshakeComplete,
                MediaEvent::IceStateChanged(webrtc_runtime::media::IceConnectionState::Connected),
            ]),
            None,
            "a non-error event must not be mistaken for a timer failure"
        );
    }

    #[test]
    fn parses_video_only_offer() {
        let parsed = parse_whip_offer(OFFER).expect("parse");
        assert_eq!(parsed.payload_type, 96);
        assert_eq!(parsed.clock_rate, timescale(90_000));
        assert_eq!(parsed.remote_ufrag, "abcd");
        assert_eq!(parsed.remote_pwd, "abcdefghijklmnopqrstuvwx");
        // `parse_remote_fingerprint` returns the typed (`sdp-types`) normalised
        // text: lower-case hash token, upper-case colon-hex digest. A fingerprint
        // is case-insensitive (RFC 8122 §5), so compare it that way.
        assert!(
            parsed
                .remote_fingerprint
                .eq_ignore_ascii_case(OFFER_FINGERPRINT),
            "{} vs {OFFER_FINGERPRINT}",
            parsed.remote_fingerprint
        );
        assert_eq!(parsed.mid, "0");
        assert_eq!(
            parsed.candidates,
            ["1 1 udp 2130706431 10.0.0.5 54321 typ host"]
        );
    }

    /// RFC 5764 §5 / RFC 8122 §5: an offer with no `a=fingerprint` gives
    /// nothing to authenticate the peer's DTLS certificate against —
    /// rejected like any other malformed offer, never admitted unverified.
    #[test]
    fn rejects_offer_with_no_fingerprint() {
        let offer = OFFER.replace(
            "a=fingerprint:sha-256 00:11:22:33:44:55:66:77:88:99:aa:bb:cc:dd:ee:ff:\
00:11:22:33:44:55:66:77:88:99:aa:bb:cc:dd:ee:ff\r\n",
            "",
        );
        assert!(matches!(
            parse_whip_offer(&offer),
            Err(crate::error::MultimuxError::Sdp(_))
        ));
    }

    #[test]
    fn rejects_offer_whose_h264_rtpmap_has_a_zero_clock_rate() {
        let offer = OFFER.replace("H264/90000", "H264/0");
        assert_ne!(offer, OFFER);
        assert!(matches!(
            parse_whip_offer(&offer),
            Err(crate::error::MultimuxError::Sdp(_))
        ));
    }

    #[test]
    fn rejects_offer_with_no_video() {
        let offer = "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\n\
m=audio 9 UDP/TLS/RTP/SAVPF 111\r\na=ice-ufrag:x\r\na=ice-pwd:xxxxxxxxxxxxxxxxxxxxxxxx\r\n";
        assert!(matches!(
            parse_whip_offer(offer),
            Err(crate::error::MultimuxError::Sdp(_))
        ));
    }

    #[test]
    fn an_offer_with_audio_and_video_declines_the_audio_in_place() {
        let offer = OFFER.replace("m=video 9", "m=audio 9 UDP/TLS/RTP/SAVPF 111\r\nm=video 9");
        let parsed = parse_whip_offer(&offer).expect("the video section is carried");
        assert_eq!(parsed.declined.len(), 1);
        assert_eq!(parsed.declined[0].position, 0);
        assert_eq!(parsed.declined[0].media_type, "audio");
    }

    #[test]
    fn an_offer_with_two_video_sections_is_rejected() {
        let offer = OFFER.replace("m=video 9", "m=video 9 UDP/TLS/RTP/SAVPF 111\r\nm=video 9");
        assert!(matches!(
            parse_whip_offer(&offer),
            Err(crate::error::MultimuxError::Sdp(_))
        ));
    }

    #[test]
    fn payload_type_of_extracts_pt() {
        let mut pkt = vec![0x80u8, 96];
        pkt.extend_from_slice(&[0u8; 10]);
        assert_eq!(payload_type_of(&pkt), Some(96));
        assert_eq!(payload_type_of(&[0x80]), None);
    }

    #[test]
    fn to_wire_keeps_the_header_extension() {
        let pkt = webrtc_runtime::media::DecryptedRtp {
            marker: false,
            payload_type: 96,
            sequence_number: 7,
            timestamp: 3000,
            ssrc: 0x0102_0304,
            csrc: Vec::new(),
            extension: Some(webrtc_runtime::media::DecryptedRtpExtension {
                profile_id: 0xBEDE,
                data: bytes::Bytes::from_static(&[0x10, 0xAA, 0x00, 0x00]),
            }),
            payload: bytes::Bytes::from_static(&[0x55]),
        };
        let wire = pkt.to_wire().expect("a decrypted packet re-serializes");
        assert_eq!(wire[0], 0x80 | 0x10, "version 2 with the X bit, no CSRC");
        assert_eq!(&wire[12..14], &[0xBE, 0xDE], "defined by profile");
        assert_eq!(&wire[14..16], &[0x00, 0x01], "length = one 32-bit word");
        assert_eq!(&wire[16..20], &[0x10, 0xAA, 0x00, 0x00]);
        assert_eq!(&wire[20..], &[0x55]);
    }

    #[test]
    fn to_wire_round_trips_header_fields() {
        let pkt = webrtc_runtime::media::DecryptedRtp {
            marker: true,
            payload_type: 96,
            sequence_number: 1234,
            timestamp: 90_000,
            ssrc: 0xDEAD_BEEF,
            csrc: vec![0x1111_2222],
            extension: None,
            payload: bytes::Bytes::from_static(&[0xAA, 0xBB, 0xCC]),
        };
        let wire = pkt.to_wire().expect("a decrypted packet re-serializes");
        // Version=2, one CSRC.
        assert_eq!(wire[0], 0x80 | 1);
        assert_eq!(wire[1], 0x80 | 96, "marker bit set, PT 96");
        assert_eq!(u16::from_be_bytes([wire[2], wire[3]]), 1234);
        assert_eq!(
            u32::from_be_bytes([wire[4], wire[5], wire[6], wire[7]]),
            90_000
        );
        assert_eq!(
            u32::from_be_bytes([wire[8], wire[9], wire[10], wire[11]]),
            0xDEAD_BEEF
        );
        assert_eq!(
            u32::from_be_bytes([wire[12], wire[13], wire[14], wire[15]]),
            0x1111_2222
        );
        assert_eq!(&wire[16..], &[0xAA, 0xBB, 0xCC]);
    }

    /// MUTATION-CHECKED: change `try_capture_config`'s NAL-type match to
    /// require only `NAL_TYPE_SPS` (drop the PPS requirement) and this test
    /// starts capturing a config from an SPS-only sample — fails because
    /// `avc_config_from_sps_pps` is never even reached (the early-return
    /// guard `sps.is_empty() || pps.is_empty()` is the thing under test);
    /// restoring the `&&`-equivalent guard makes it pass again.
    #[tokio::test]
    async fn try_capture_config_requires_both_sps_and_pps() {
        let (control, resource) = test_control_and_resource();
        let admitted = AdmittedWhip {
            socket: {
                let s = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
                s.set_nonblocking(true).unwrap();
                Arc::new(UdpSocket::from_std(s).unwrap())
            },
            media: MediaTransport::new(
                // This test never handshakes (it exercises the deferred
                // `avcC` capture gate); it only needs a transport that
                // `MediaTransport::new` accepts — i.e. a well-formed
                // fingerprint. See `OFFER_FINGERPRINT`.
                MediaTransportConfig::new(
                    "127.0.0.1:0".parse().unwrap(),
                    crate::secure_random::token(8),
                    crate::secure_random::token(24),
                    crate::secure_random::token(8),
                    crate::secure_random::token(24),
                    SetupRole::Passive,
                    OFFER_FINGERPRINT.into(),
                ),
                stage::Instant::ZERO,
                crate::webrtc_session::transport_bounds(),
            )
            .unwrap(),
            tracks: vec![WhipTrack {
                track_id: TrackId::new(1),
                payload_type: 96,
                clock_rate: timescale(90_000),
            }],
            pli_negotiated: true,
            control,
            resource,
        };
        let mut session = WhipIngestSession::new(admitted, test_keyframe_policy());

        // SPS only (type 7): NAL header, profile/compat/level and a
        // `seq_parameter_set_id` of 0 (`1` as `ue(v)`), the least a set needs
        // to be kept, no PPS.
        let sps_only = [0u8, 0, 0, 5, 0x67, 0x42, 0x00, 0x1F, 0x80];
        let sample = Sample::new(
            bytes::Bytes::copy_from_slice(&sps_only),
            None,
            None,
            None,
            true,
        )
        .expect("valid timing");
        session.try_capture_config(TrackId::new(1), &sample);
        assert!(
            session
                .captured
                .get(&TrackId::new(1))
                .cloned()
                .flatten()
                .is_none(),
            "SPS alone must not capture a config"
        );

        // Now a real SPS+PPS pair (types 7 and 8).
        let mut both = Vec::new();
        both.extend_from_slice(&5u32.to_be_bytes());
        both.extend_from_slice(&[0x67, 0x42, 0x00, 0x1F, 0x80]);
        both.extend_from_slice(&2u32.to_be_bytes());
        both.extend_from_slice(&[0x68, 0xCE]);
        let sample = Sample::new(bytes::Bytes::copy_from_slice(&both), None, None, None, true)
            .expect("valid timing");
        session.try_capture_config(TrackId::new(1), &sample);
        assert!(
            session
                .captured
                .get(&TrackId::new(1))
                .cloned()
                .flatten()
                .is_some(),
            "SPS+PPS must capture a config"
        );
    }

    /// End of input must flush the complete AU still held through the whip
    /// session: AU0 (SPS+PPS+IDR, marker-terminated, held one-AU-late). AU1 has
    /// no marker in a stream that sets it, so its end never came and it is not
    /// delivered (#5141). Before the flush `finish` was a no-op: nothing was
    /// emitted and the program was never announced.
    #[tokio::test]
    async fn finish_flushes_the_pending_access_unit_and_not_a_partial_one() {
        let (control, resource) = test_control_and_resource();
        let admitted = AdmittedWhip {
            socket: {
                let s = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
                s.set_nonblocking(true).unwrap();
                Arc::new(UdpSocket::from_std(s).unwrap())
            },
            media: MediaTransport::new(
                MediaTransportConfig::new(
                    "127.0.0.1:0".parse().unwrap(),
                    crate::secure_random::token(8),
                    crate::secure_random::token(24),
                    crate::secure_random::token(8),
                    crate::secure_random::token(24),
                    SetupRole::Passive,
                    OFFER_FINGERPRINT.into(),
                ),
                stage::Instant::ZERO,
                crate::webrtc_session::transport_bounds(),
            )
            .unwrap(),
            tracks: vec![WhipTrack {
                track_id: TrackId::new(1),
                payload_type: 96,
                clock_rate: timescale(90_000),
            }],
            pli_negotiated: true,
            control,
            resource,
        };
        let mut session = WhipIngestSession::new(admitted, test_keyframe_policy());
        let rtp = |seq: u16, ts: u32, marker: bool, nal: &[u8]| {
            let mut p = vec![0x80, if marker { 0x80 | 96 } else { 96 }];
            p.extend_from_slice(&seq.to_be_bytes());
            p.extend_from_slice(&ts.to_be_bytes());
            p.extend_from_slice(&0xCAFEBABEu32.to_be_bytes());
            p.extend_from_slice(nal);
            p
        };
        let now = stage::Instant::ZERO;
        session
            .feed(&rtp(1, 1000, false, &[0x67, 0x42, 0x00, 0x1F, 0x80]), now)
            .unwrap();
        session
            .feed(&rtp(2, 1000, false, &[0x68, 0xCE]), now)
            .unwrap();
        session
            .feed(&rtp(3, 1000, true, &[0x65, 0xAA]), now)
            .unwrap();
        session
            .feed(&rtp(4, 4000, false, &[0x41, 0xBB]), now)
            .unwrap();
        let count = |s: &mut WhipIngestSession| {
            let mut n = 0;
            while let Some(ev) = s.poll() {
                if matches!(ev, SessionEvent::Sample { .. }) {
                    n += 1;
                }
            }
            n
        };
        assert_eq!(count(&mut session), 0, "nothing emitted yet");
        session.finish().unwrap();
        assert_eq!(count(&mut session), 1, "the complete AU is flushed");
        session.finish().unwrap();
        assert_eq!(count(&mut session), 0, "finish is idempotent");
    }

    /// `max_sessions: 0` means the very first connection is already "at
    /// capacity" — `handle_whip_connection` must answer `503` right after
    /// parsing the offer, releasing the slot it reserved to check, and
    /// never reach the `UdpSocket::bind`/`MediaTransport::new` work below
    /// it (issue r07-C11): nothing is sent to `tx`, so a driver on the
    /// A WHIP signalling server bound to an ephemeral port, plus the address
    /// to reach it and the admit-channel receiver. Kept alive by the caller.
    struct TestServer {
        addr: std::net::SocketAddr,
        rx: mpsc::Receiver<AdmittedWhip>,
        active_sessions: Arc<AtomicUsize>,
        _cancel: tokio_util::sync::CancellationToken,
    }

    async fn test_server(max_sessions: usize) -> TestServer {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = mpsc::channel::<AdmittedWhip>(1);
        let active_sessions = Arc::new(AtomicUsize::new(0));
        let state = Arc::new(WhipServeState {
            tx,
            active_sessions: Arc::clone(&active_sessions),
            max_sessions,
            admit_notify: Arc::new(Notify::new()),
            resources: ResourceTable::new(),
            signalling: SignallingLimits::for_profile(broadcast_core::Profile::Server),
        });
        let cancel = tokio_util::sync::CancellationToken::new();
        let serve_cancel = cancel.clone();
        tokio::spawn(async move {
            let _ =
                crate::origin::serve_hyper_util(listener, whip_router(state), serve_cancel).await;
        });
        TestServer {
            addr,
            rx,
            active_sessions,
            _cancel: cancel,
        }
    }

    /// Send one raw request and read the whole response (the caller closes).
    async fn exchange(addr: std::net::SocketAddr, request: &str) -> String {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let mut client = TcpStream::connect(addr).await.unwrap();
        client.write_all(request.as_bytes()).await.unwrap();
        let mut buf = Vec::new();
        let _ = tokio::time::timeout(Duration::from_secs(5), client.read_to_end(&mut buf)).await;
        String::from_utf8_lossy(&buf).into_owned()
    }

    fn post_offer_request(offer: &str) -> String {
        format!(
            "POST /whip HTTP/1.1\r\nContent-Type: application/sdp\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{offer}",
            offer.len()
        )
    }

    /// `max_sessions: 0` means the very first connection is already "at
    /// capacity" — the router must answer `503` right after parsing the
    /// offer, releasing the slot it reserved to check, and never reach the
    /// `UdpSocket::bind`/`MediaTransport::new` work below it (issue
    /// r07-C11): nothing is sent to `tx`, so a driver on the other end never
    /// sees an admitted session at all.
    #[tokio::test]
    async fn whip_at_capacity_answers_503_without_admitting_a_session() {
        let mut server = test_server(0).await;
        let resp = exchange(server.addr, &post_offer_request(OFFER)).await;
        assert!(
            resp.starts_with("HTTP/1.1 503"),
            "expected a 503 response, got: {resp}"
        );
        assert_eq!(
            server.active_sessions.load(Ordering::SeqCst),
            0,
            "the capacity slot reserved to check must be released, not leaked"
        );
        assert!(
            matches!(server.rx.try_recv(), Err(mpsc::error::TryRecvError::Empty)),
            "a route at capacity must never admit a session"
        );
    }

    /// Audit W18: a WHIP preflight (`OPTIONS`) with
    /// `Access-Control-Request-Headers: authorization` must be answered with a
    /// CORS response that names `Authorization` (a Bearer-auth publisher needs
    /// it) and the WHIP methods.
    #[tokio::test]
    async fn whip_preflight_allows_authorization_and_methods() {
        let server = test_server(4).await;
        let request = "OPTIONS /whip HTTP/1.1\r\nOrigin: https://publisher.example\r\n\
             Access-Control-Request-Method: POST\r\n\
             Access-Control-Request-Headers: authorization\r\n\
             Connection: close\r\n\r\n";
        let resp = exchange(server.addr, request).await.to_ascii_lowercase();
        assert!(resp.starts_with("http/1.1 204"), "preflight got: {resp}");
        assert!(
            resp.contains("access-control-allow-headers: authorization"),
            "the preflight must name Authorization: {resp}"
        );
        for m in ["post", "patch", "delete"] {
            assert!(
                resp.contains(m),
                "Access-Control-Allow-Methods must include {m}: {resp}"
            );
        }
    }

    /// PRE-FIX FAILURE OBSERVED: before the `SessionSlot` RAII guard, the
    /// connection handler only decremented `active_sessions` on the
    /// *specific* `MediaTransport::new` failure via a hand-written
    /// `map_err` closure — reverting that closure back to a plain
    /// `.map_err(|e| MultimuxError::Connect { .. })?` (no decrement) leaves
    /// `active_sessions.load() == 1` after this test's request fails
    /// instead of returning to `0`; every *other* `?` on the way there
    /// (`local_addr`, `UdpSocket::bind`, the answer write) had no decrement
    /// at all even before that. The guard fixes all of them at once because
    /// it doesn't matter which `?` fires.
    #[tokio::test]
    async fn capacity_slot_is_released_when_media_transport_build_fails() {
        // A syntactically-present but too-short digest: `parse_whip_offer`
        // doesn't validate the fingerprint's shape (only that one exists),
        // so this reaches `MediaTransport::new`, which does validate it and
        // fails — after the capacity slot has already been reserved.
        let offer = OFFER.replace(
            "a=fingerprint:sha-256 00:11:22:33:44:55:66:77:88:99:aa:bb:cc:dd:ee:ff:\
00:11:22:33:44:55:66:77:88:99:aa:bb:cc:dd:ee:ff\r\n",
            "a=fingerprint:sha-256 00:11\r\n",
        );
        let server = test_server(4).await;
        let resp = exchange(server.addr, &post_offer_request(&offer)).await;
        assert!(
            !resp.starts_with("HTTP/1.1 201"),
            "a malformed fingerprint must not produce a 201: {resp}"
        );
        assert_eq!(
            server.active_sessions.load(Ordering::SeqCst),
            0,
            "the capacity slot must be released when setup fails after it was reserved"
        );
    }

    /// A session that is admitted successfully hands its slot off to the
    /// admitted-session channel's receiver, which decrements the counter
    /// exactly once when it later reaps that session — never twice (the
    /// guard must not *also* decrement on drop after a successful
    /// `disarm()`).
    #[tokio::test]
    async fn capacity_slot_is_decremented_exactly_once_after_a_normal_session() {
        let mut server = test_server(4).await;
        let resp = exchange(server.addr, &post_offer_request(OFFER)).await;
        assert!(resp.starts_with("HTTP/1.1 201"), "admitted: {resp}");
        assert_eq!(
            server.active_sessions.load(Ordering::SeqCst),
            1,
            "the slot stays reserved for the live session"
        );

        // Stands in for `report_and_maybe_reap`'s own decrement once
        // `run_whip`'s driver reaps this session — the one place that owns
        // the slot from here on.
        let _admitted = server.rx.recv().await.expect("the session was admitted");
        server.active_sessions.fetch_sub(1, Ordering::SeqCst);
        assert_eq!(
            server.active_sessions.load(Ordering::SeqCst),
            0,
            "exactly one decrement must bring the counter back to 0 — no leak, no double-release"
        );
    }

    /// #5184: an offer answered before the driver waits for one is still driven. The driver starts
    /// only after the `201`, the order a busy driver loses the wake in.
    #[tokio::test]
    async fn an_offer_answered_before_the_driver_waits_is_admitted() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let route = WhipRoute::with_listener("cam", listener, 4);
        let infra = route.ensure_infra().await.unwrap();
        let resp = exchange(addr, &post_offer_request(OFFER)).await;
        assert!(resp.starts_with("HTTP/1.1 201"), "{resp}");

        let shared = WhipRouteShared {
            infra: Arc::clone(&infra),
        };
        let handle = Arc::new(RouteHandle::new(crate::route::RouteConfig::default()));
        let driver = tokio::spawn(async move {
            run_whip(
                &route,
                crate::source::base_trunk_config(),
                handshake_policy(NEVER_DUE_BUDGET),
                &handle,
            )
            .await
        });
        let admitted = shared.wait_for_admissions(1, Duration::from_secs(5)).await;
        driver.abort();
        assert_eq!(admitted, 1, "a session answered 201 that nothing drives");
    }

    /// The configured signalling body cap is the one the router enforces: a
    /// body one byte over it is `413`, a body at it is not.
    #[tokio::test]
    async fn the_router_enforces_the_configured_body_cap() {
        use tower::ServiceExt as _;

        const CAP: usize = 8;
        async fn status_for(body_len: usize) -> axum::http::StatusCode {
            let (tx, _rx) = mpsc::channel::<AdmittedWhip>(1);
            let state = Arc::new(WhipServeState {
                tx,
                active_sessions: Arc::new(AtomicUsize::new(0)),
                max_sessions: 1,
                admit_notify: Arc::new(Notify::new()),
                resources: ResourceTable::new(),
                signalling: SignallingLimits {
                    max_body_bytes: CAP,
                    ..SignallingLimits::for_profile(broadcast_core::Profile::Server)
                },
            });
            let request = axum::http::Request::post("/whip")
                .header("content-type", "application/sdp")
                .body(axum::body::Body::from(vec![b'v'; body_len]))
                .unwrap();
            whip_router(state).oneshot(request).await.unwrap().status()
        }
        assert_eq!(
            status_for(CAP + 1).await,
            axum::http::StatusCode::PAYLOAD_TOO_LARGE
        );
        assert_ne!(
            status_for(CAP).await,
            axum::http::StatusCode::PAYLOAD_TOO_LARGE
        );
    }

    /// The cap is on the bytes that arrive: a body streamed without a length, or one that says it
    /// is `gzip`, is `413` over the cap (nothing is decompressed, so a small compressed body cannot
    /// grow past it).
    #[tokio::test]
    async fn the_body_cap_holds_for_a_streamed_and_a_labelled_body() {
        use tower::ServiceExt as _;

        const CAP: usize = 8;
        let (tx, _rx) = mpsc::channel::<AdmittedWhip>(1);
        let state = Arc::new(WhipServeState {
            tx,
            active_sessions: Arc::new(AtomicUsize::new(0)),
            max_sessions: 1,
            admit_notify: Arc::new(Notify::new()),
            resources: ResourceTable::new(),
            signalling: SignallingLimits {
                max_body_bytes: CAP,
                ..SignallingLimits::for_profile(broadcast_core::Profile::Server)
            },
        });
        let chunks = (0..4).map(|_| Ok::<_, std::io::Error>(vec![b'v'; CAP]));
        let streamed = axum::http::Request::post("/whip")
            .header("content-type", "application/sdp")
            .body(axum::body::Body::from_stream(futures_util::stream::iter(
                chunks,
            )))
            .unwrap();
        assert_eq!(
            whip_router(state.clone())
                .oneshot(streamed)
                .await
                .unwrap()
                .status(),
            axum::http::StatusCode::PAYLOAD_TOO_LARGE
        );
        let labelled = axum::http::Request::post("/whip")
            .header("content-type", "application/sdp")
            .header("content-encoding", "gzip")
            .body(axum::body::Body::from(vec![0u8; CAP + 1]))
            .unwrap();
        assert_eq!(
            whip_router(state).oneshot(labelled).await.unwrap().status(),
            axum::http::StatusCode::PAYLOAD_TOO_LARGE
        );
    }

    /// Byte-for-byte golden of the WHIP signalling RESPONSE HEADERS (W2a
    /// Task 1 Step 1): the `201 Created` (POST offer), the `204 No Content`
    /// (OPTIONS preflight) and the `413 Payload Too Large` (oversized body).
    /// Taken from `main` BEFORE the axum 0.8 / tower-http 0.7 bump and the
    /// WP2.1 move onto an axum router. Only the status line and the header
    /// lines are pinned; the SDP body (and its `Content-Length`) is not.
    /// `GOLDEN_BLESS=<dir>` writes instead of comparing.
    #[tokio::test]
    async fn whip_response_headers_match_golden() {
        async fn response_headers(request: &str) -> String {
            let server = test_server(4).await;
            let text = exchange(server.addr, request).await;
            let head = text.split("\r\n\r\n").next().unwrap_or(&text);
            let mut lines = head.lines();
            let status = lines.next().unwrap_or("").to_string();
            let mut headers: Vec<String> = lines
                .filter(|l| !l.to_ascii_lowercase().starts_with("content-length:"))
                // `date` is the wall clock and `etag` a fresh random token —
                // neither is stable, so normalise both to a placeholder. The
                // golden pins the header SET, not one instant.
                .map(|l| {
                    let lower = l.to_ascii_lowercase();
                    if lower.starts_with("date:") {
                        "date: {date}".to_string()
                    } else if lower.starts_with("etag:") {
                        "etag: {etag}".to_string()
                    } else if let Some(rest) = lower.strip_prefix("location: /whip/session/") {
                        // The resource id is a fresh random token; pin its shape.
                        assert_eq!(
                            rest.len(),
                            crate::webrtc_session::new_resource_id().len(),
                            "the Location carries a full-length resource id: {l}"
                        );
                        "location: /whip/session/{id}".to_string()
                    } else {
                        l.to_string()
                    }
                })
                .collect();
            headers.sort();
            let mut out = status;
            out.push('\n');
            for h in headers {
                out.push_str(&h);
                out.push('\n');
            }
            out
        }

        let post_offer = post_offer_request(OFFER);
        let preflight = "OPTIONS /whip HTTP/1.1\r\nOrigin: https://p.example\r\n\
             Access-Control-Request-Method: POST\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let over_limit = "POST /whip HTTP/1.1\r\nContent-Type: application/sdp\r\n\
             Content-Length: 131073\r\nConnection: close\r\n\r\n";

        let mut actual = String::new();
        actual.push_str("POST /whip 201\n");
        actual.push_str(&response_headers(post_offer.as_str()).await);
        actual.push_str("OPTIONS /whip 204\n");
        actual.push_str(&response_headers(preflight).await);
        actual.push_str("POST /whip 413\n");
        actual.push_str(&response_headers(over_limit).await);

        if let Ok(dir) = std::env::var("GOLDEN_BLESS") {
            std::fs::create_dir_all(&dir).expect("create golden dir");
            std::fs::write(
                std::path::Path::new(&dir).join("golden/webrtc/whip-response-headers.golden"),
                &actual,
            )
            .expect("write golden");
            return;
        }
        let path = test_fixtures::path("golden/webrtc/whip-response-headers.golden");
        let expected = std::fs::read_to_string(&path).expect("read whip header golden");
        assert_eq!(
            actual, expected,
            "WHIP response headers differ from the golden; every wire-visible \
             change (e.g. the WP2.1 router move) must be listed in the \
             multimux CHANGELOG"
        );
    }

    /// A socket that never receives a datagram: a publisher gone silent.
    struct SilentSocket;

    impl DatagramIo for SilentSocket {
        fn recv_from<'a>(
            &'a self,
            _buf: &'a mut [u8],
        ) -> impl Future<Output = std::io::Result<(usize, std::net::SocketAddr)>> + Send + 'a
        {
            std::future::pending()
        }
        fn send_to<'a>(
            &'a self,
            buf: &'a [u8],
            _target: std::net::SocketAddr,
        ) -> impl Future<Output = std::io::Result<usize>> + Send + 'a {
            std::future::ready(Ok(buf.len()))
        }
    }

    fn idle_media() -> MediaTransport {
        MediaTransport::new(
            MediaTransportConfig::new(
                "127.0.0.1:0".parse().unwrap(),
                crate::secure_random::token(8),
                crate::secure_random::token(24),
                crate::secure_random::token(8),
                crate::secure_random::token(24),
                SetupRole::Passive,
                OFFER_FINGERPRINT.into(),
            ),
            stage::Instant::ZERO,
            crate::webrtc_session::transport_bounds(),
        )
        .unwrap()
    }

    fn spawn_silent_session(
        id: u64,
        read_timeout: Duration,
        tx: &mpsc::Sender<(SessionId, ReadOutcome)>,
    ) -> tokio::task::JoinHandle<()> {
        tokio::spawn(run_session(
            SessionId::new(id),
            Arc::new(SilentSocket),
            idle_media(),
            SessionControl::new(),
            Arc::new(KeyframeRequests::default()),
            Duration::ZERO,
            test_shared(),
            Duration::from_secs(600),
            read_timeout,
            tx.clone(),
        ))
    }

    /// A session that hears nothing ends on its own deadline, measured from
    /// its admission, and reports it over the channel.
    #[test]
    fn an_idle_session_times_out_on_its_own_deadline() {
        const IDLE: Duration = Duration::from_secs(5);
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .start_paused(true)
                .build()
                .expect("a paused runtime");
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                runtime.block_on(async {
                    let (tx, mut outcomes) = mpsc::channel(OUTCOMES_PER_SESSION);
                    let task = spawn_silent_session(1, IDLE, &tx);
                    tokio::time::sleep(IDLE - Duration::from_secs(1)).await;
                    assert!(
                        outcomes.try_recv().is_err(),
                        "the session ended before its idle deadline"
                    );
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    let (id, outcome) = outcomes.recv().await.expect("the timed-out outcome");
                    assert_eq!(id, SessionId::new(1));
                    assert!(matches!(outcome, ReadOutcome::TimedOut), "{outcome:?}");
                    task.await
                        .expect("the session task ends after a terminal outcome");
                });
            }));
            let _ = done.send(());
            if let Err(payload) = result {
                std::panic::resume_unwind(payload);
            }
        });
        finished
            .recv_timeout(Duration::from_secs(20))
            .expect("the idle session must end on its own deadline");
    }

    /// Two sessions of one route run independently: one that times out
    /// delivers its outcome while the other is still silent, and the
    /// route's publisher need not be receiving for either to progress.
    #[test]
    fn a_stalled_session_does_not_hold_up_another() {
        const SHORT: Duration = Duration::from_secs(5);
        const LONG: Duration = Duration::from_secs(3600);
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .start_paused(true)
                .build()
                .expect("a paused runtime");
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                runtime.block_on(async {
                    let (tx, mut outcomes) = mpsc::channel(OUTCOMES_PER_SESSION);
                    let stalled = spawn_silent_session(1, LONG, &tx);
                    let other = spawn_silent_session(2, SHORT, &tx);
                    tokio::time::sleep(SHORT + Duration::from_secs(1)).await;
                    other.await.expect("the short session ended on its own");
                    let (id, outcome) = outcomes.try_recv().expect("the short session reported");
                    assert_eq!(id, SessionId::new(2));
                    assert!(matches!(outcome, ReadOutcome::TimedOut), "{outcome:?}");
                    assert!(
                        outcomes.try_recv().is_err(),
                        "the stalled session is still waiting"
                    );
                    assert!(!stalled.is_finished());
                    stalled.abort();
                });
            }));
            let _ = done.send(());
            if let Err(payload) = result {
                std::panic::resume_unwind(payload);
            }
        });
        finished
            .recv_timeout(Duration::from_secs(20))
            .expect("a short session must not be held up by a stalled one");
    }
}
