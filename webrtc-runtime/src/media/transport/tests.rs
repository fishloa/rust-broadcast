use super::*;

/// The feature-selected default `rtc-crypto` provider (ring), as
/// `MediaTransport::new` resolves it.
fn test_crypto() -> Arc<dyn RTCCryptoProvider> {
    default_provider().expect("default crypto provider")
}

/// The test's own monotonic reading, a second past the transport's epoch.
fn test_bounds() -> MediaTransportBounds {
    MediaTransportBounds {
        epoch: Instant::now(),
        max_remote_candidates: MAX_REMOTE_CANDIDATES,
        max_remote_candidates_per_ip: 2 * MAX_REMOTE_CANDIDATES,
        timer_floor: core::time::Duration::from_millis(1),
        replay_window: MIN_REPLAY_WINDOW,
        max_consecutive_bad_dtls_records: 8,
        max_dtls_handshake_message: 16 << 10,
        max_dtls_handshake_datagrams: 512,
        max_ssrcs: 8,
    }
}

fn test_now() -> stage::Instant {
    stage::Instant::from_micros(TEST_EPOCH_ELAPSED_US)
}

const TEST_EPOCH_ELAPSED_US: u64 = 1_000_000;

#[test]
fn transport_presets_pin_the_server_and_headend_values() {
    use broadcast_core::Profile;
    let epoch = Instant::now();
    let server = MediaTransportBounds::for_profile(Profile::Server, epoch);
    assert_eq!(server.epoch, epoch);
    assert_eq!(server.max_remote_candidates, MAX_REMOTE_CANDIDATES);
    assert_eq!(server.timer_floor, Duration::from_millis(10));
    assert_eq!(server.replay_window, 256);
    let headend = MediaTransportBounds::for_profile(Profile::Headend, epoch);
    assert_eq!(headend.max_remote_candidates, 256);
    assert_eq!(headend.replay_window, 512);
    assert_eq!(
        Profile::ALL
            .map(|p| MediaTransportBounds::for_profile(p, epoch).max_remote_candidates_per_ip),
        [8, 14, 20, 20]
    );
    let dtls_and_ssrcs = Profile::ALL.map(|p| {
        let bounds = MediaTransportBounds::for_profile(p, epoch);
        (
            bounds.max_dtls_handshake_message,
            bounds.max_dtls_handshake_datagrams,
            bounds.max_ssrcs,
        )
    });
    assert_eq!(
        dtls_and_ssrcs,
        [
            (8 << 10, 128, 16),
            (16 << 10, 256, 32),
            (16 << 10, 512, 64),
            (16 << 10, 512, 64),
        ]
    );
}

#[test]
fn transport_caps_grow_with_the_profile() {
    use broadcast_core::Profile;
    let epoch = Instant::now();
    let values = Profile::ALL.map(|p| {
        let l = MediaTransportBounds::for_profile(p, epoch);
        [
            l.max_remote_candidates,
            l.max_remote_candidates_per_ip,
            l.replay_window,
            l.max_consecutive_bad_dtls_records,
            l.max_dtls_handshake_message,
            l.max_dtls_handshake_datagrams,
            l.max_ssrcs,
        ]
    });
    assert!(
        values
            .windows(2)
            .all(|w| w[0].iter().zip(w[1].iter()).all(|(a, b)| a <= b))
    );
}

#[test]
fn timers_are_scheduled_from_the_callers_epoch_not_the_clock() {
    let epoch = Instant::now()
        .checked_sub(Duration::from_secs(3600))
        .expect("an hour ago is representable");
    let mut mt = MediaTransport::new(
        test_config(SetupRole::Passive),
        test_now(),
        MediaTransportBounds {
            epoch,
            timer_floor: core::time::Duration::from_millis(1),
            ..test_bounds()
        },
    )
    .expect("Passive role must build");
    let due = mt.next_deadline().expect("ICE schedules a timer");
    assert!(
        due < Instant::now(),
        "{due:?} is not from the caller's epoch"
    );
}

#[test]
fn the_timer_floor_is_the_callers() {
    let mt = MediaTransport::new(
        test_config(SetupRole::Passive),
        test_now(),
        MediaTransportBounds {
            timer_floor: Duration::from_millis(7),
            ..test_bounds()
        },
    )
    .expect("Passive role must build");
    assert_eq!(mt.timer_floor(), Duration::from_millis(7));
}

#[test]
fn a_bound_that_cannot_work_is_refused_when_the_transport_is_built() {
    let refused = |bounds: MediaTransportBounds| {
        MediaTransport::new(test_config(SetupRole::Passive), test_now(), bounds).err()
    };
    assert!(matches!(
        refused(MediaTransportBounds {
            timer_floor: Duration::ZERO,
            ..test_bounds()
        }),
        Some(Error::Media(MediaError::InvalidBounds {
            field: "timer_floor",
            ..
        }))
    ));
    assert!(matches!(
        refused(MediaTransportBounds {
            max_remote_candidates: 0,
            ..test_bounds()
        }),
        Some(Error::Media(MediaError::InvalidBounds {
            field: "max_remote_candidates",
            ..
        }))
    ));
    assert!(matches!(
        refused(MediaTransportBounds {
            max_remote_candidates_per_ip: 0,
            ..test_bounds()
        }),
        Some(Error::Media(MediaError::InvalidBounds {
            field: "max_remote_candidates_per_ip",
            ..
        }))
    ));
    for (field, bounds) in [
        (
            "max_dtls_handshake_message",
            test_bounds().with_max_dtls_handshake_message(0),
        ),
        (
            "max_dtls_handshake_datagrams",
            test_bounds().with_max_dtls_handshake_datagrams(0),
        ),
        ("max_ssrcs", test_bounds().with_max_ssrcs(0)),
    ] {
        assert!(matches!(
            refused(bounds),
            Some(Error::Media(MediaError::InvalidBounds { field: refused, .. })) if refused == field
        ));
    }
    assert!(
        refused(MediaTransportBounds {
            timer_floor: Duration::from_nanos(1),
            max_remote_candidates: 1,
            ..test_bounds()
        })
        .is_none()
    );
}

#[test]
fn setup_role_display_matches_sdp_token() {
    assert_eq!(SetupRole::Active.to_string(), "active");
    assert_eq!(SetupRole::Passive.to_string(), "passive");
    assert_eq!(SetupRole::ActPass.to_string(), "actpass");
}

#[test]
fn fingerprint_is_colon_hex_sha256() {
    // A fixed input so the expected digest can be checked against an
    // independently computed SHA-256 (verifies formatting, not a live
    // certificate).
    let fp = sha256_fingerprint(b"");
    // SHA-256("") is the well-known empty-string digest.
    assert_eq!(
        fp,
        "E3:B0:C4:42:98:FC:1C:14:9A:FB:F4:C8:99:6F:B9:24:27:AE:41:E4:64:9B:93:4C:A4:95:99:1B:78:52:B8:55"
    );
}

/// A well-formed SHA-256 fingerprint (RFC 8122 §5) that matches no
/// certificate any test generates — the placeholder for configs whose
/// handshake is never expected to complete, or which swap in each
/// peer's real digest via same-module access (see the loopback tests).
const DUMMY_REMOTE_FINGERPRINT: &str = "sha-256 \
00:11:22:33:44:55:66:77:88:99:aa:bb:cc:dd:ee:ff:00:11:22:33:44:55:66:77:88:\
99:aa:bb:cc:dd:ee:ff";

fn test_config(local_setup: SetupRole) -> MediaTransportConfig {
    // RFC 8445 §5.3: ufrag >= 24 bits (4 chars), pwd >= 128 bits (22
    // chars) of ICE-char. `rtc-ice` enforces the ufrag minimum at
    // construction, which is why these are longer than the crate's
    // pre-existing "u"/"p" placeholders (those never actually built an
    // agent far enough to hit the check, since `SetupRole::Active`
    // always errored out first).
    MediaTransportConfig {
        local_addr: "127.0.0.1:0".parse().unwrap(),
        local_ice_ufrag: "localufrag0".into(),
        local_ice_pwd: "localicepassword1234567".into(),
        remote_ice_ufrag: "remoteufrag0".into(),
        remote_ice_pwd: "remoteicepassword123456".into(),
        is_controlling: false,
        local_setup,
        stun_server: None,
        remote_fingerprint: DUMMY_REMOTE_FINGERPRINT.into(),
    }
}

/// Review-focus 5 (clock half): `new` used to read the wall clock three times. Built at a `now`
/// one hour in the FUTURE, every deadline must be at or after that `now`; a wall-clock read would
/// put the ICE agent's first timer about an hour earlier.
#[test]
fn a_transport_schedules_from_the_supplied_now_not_the_wall_clock() {
    let t0 = stage::Instant::from_micros(
        test_now().as_micros() + 3_600 * broadcast_core::units::MICROS_PER_SEC,
    );
    let mut cfg = test_config(SetupRole::Active);
    cfg.stun_server = Some("127.0.0.1:3478".parse().unwrap());
    let mut mt = MediaTransport::new(cfg, t0, test_bounds()).unwrap();
    let d = mt
        .next_deadline()
        .expect("ICE connectivity checks and the STUN gatherer have timers");
    assert!(
        d >= mt.now_at(t0),
        "deadline is {:?} BEFORE the supplied now",
        mt.now_at(t0) - d
    );
    assert!(
        d <= mt.now_at(t0) + Duration::from_secs(30),
        "and within a sane retransmission horizon"
    );
}

#[test]
fn poll_timeout_always_moves_forward_so_a_driver_cannot_spin() {
    let t0 = test_now();
    let mut cfg = test_config(SetupRole::Active);
    cfg.stun_server = Some("127.0.0.1:3478".parse().unwrap());
    let mut mt = MediaTransport::new(cfg, t0, test_bounds()).unwrap();
    let mut last = mt.now_at(t0);
    for _ in 0..6 {
        let Some(d) = mt.next_deadline() else { return };
        assert!(d >= last, "deadline went backwards");
        let _ = mt.on_deadline(mt.stamp_of(d));
        while mt.poll_transmit().is_some() {}
        let next = mt.next_deadline();
        assert!(
            next.is_none_or(|n| n > d),
            "on_deadline({d:?}) left a deadline that is not in the future: {next:?}"
        );
        last = d;
    }
}

#[test]
fn local_candidates_lists_the_host_candidate_as_an_attribute_body() {
    let cfg = test_config(SetupRole::Passive);
    let addr = cfg.local_addr;
    let mt = MediaTransport::new(cfg, test_now(), test_bounds()).unwrap();
    let c = mt.local_candidates();
    assert_eq!(c.len(), 1);
    assert!(
        c[0].contains(&format!("{} {} typ host", addr.ip(), addr.port())),
        "{}",
        c[0]
    );
    assert!(!c[0].starts_with("candidate:") && !c[0].starts_with("a="));
}

// -----------------------------------------------------------------------
// Gathered-candidate marshalling (RFC 8445 §5.1.1/§5.1.2). The line
// below is what the SDP `a=candidate` carries, so every configured field
// must reach it: deleting any `CandidateConfig` field initialiser (the
// audit-22 mutants) leaves an empty network/address, a zero port or
// component `0` in the line.
// -----------------------------------------------------------------------

#[test]
fn the_host_candidate_line_carries_component_one_and_the_local_address() {
    let cfg = test_config(SetupRole::Passive);
    let addr = cfg.local_addr;
    let mt = MediaTransport::new(cfg, test_now(), test_bounds()).unwrap();
    let c = mt.local_candidates();
    let fields: Vec<&str> = c[0].split_whitespace().collect();
    // `<foundation> <component> <transport> <priority> <address> <port>
    // typ <type>` (rtc-ice's `Candidate::marshal`).
    assert_eq!(fields[1], "1", "component must be 1: {}", c[0]);
    assert_eq!(fields[2], "udp", "{}", c[0]);
    assert_eq!(fields[4], addr.ip().to_string(), "{}", c[0]);
    assert_eq!(fields[5], addr.port().to_string(), "{}", c[0]);
    assert_eq!(fields[6], "typ", "{}", c[0]);
    assert_eq!(fields[7], "host", "{}", c[0]);
}

#[test]
fn a_gathered_server_reflexive_candidate_carries_the_mapped_address() {
    let cfg = test_config(SetupRole::Passive);
    let local = cfg.local_addr;
    let mut mt = MediaTransport::new(cfg, test_now(), test_bounds()).unwrap();
    let mapped: SocketAddr = "203.0.113.9:51000".parse().unwrap();
    let stun_server: SocketAddr = "192.0.2.1:3478".parse().unwrap();

    let line = mt
        .add_server_reflexive_candidate(mapped, stun_server)
        .expect("a mapped address builds an srflx candidate");
    let fields: Vec<&str> = line.split_whitespace().collect();
    assert_eq!(fields[1], "1", "component must be 1: {line}");
    assert_eq!(fields[2], "udp", "{line}");
    assert_eq!(fields[4], "203.0.113.9", "{line}");
    assert_eq!(fields[5], "51000", "{line}");
    assert_eq!(fields[7], "srflx", "{line}");
    assert!(
        line.contains(&format!("raddr {} rport {}", local.ip(), local.port())),
        "the related address is this side's base: {line}"
    );

    let gathered = mt.local_candidates();
    assert_eq!(gathered.len(), 2, "{gathered:?}");
    assert!(gathered.contains(&line), "{gathered:?}");
}

#[test]
fn the_agent_accepts_only_the_configured_candidate_types() {
    // The transport configures Host + ServerReflexive; a Relay local
    // candidate must be refused (rtc-ice filters on `candidate_types`),
    // while a server-reflexive one is accepted. Bite test: dropping the
    // `candidate_types` initialiser falls back to rtc-ice's default
    // (which includes Relay), so the relay candidate would be admitted.
    use rtc_ice::candidate::candidate_relay::CandidateRelayConfig;

    let cfg = test_config(SetupRole::Passive);
    let mut mt = MediaTransport::new(cfg, test_now(), test_bounds()).unwrap();
    let relay = CandidateRelayConfig {
        base_config: CandidateConfig {
            network: "udp".to_string(),
            address: "198.51.100.20".to_string(),
            port: 5000,
            component: 1,
            ..Default::default()
        },
        rel_addr: "127.0.0.1".to_string(),
        rel_port: 41000,
        url: None,
    }
    .new_candidate_relay()
    .unwrap();
    assert!(
        !mt.ice.add_local_candidate(relay).unwrap(),
        "a relay candidate is outside the configured candidate types"
    );

    let mapped: SocketAddr = "198.51.100.7:62000".parse().unwrap();
    let line = mt
        .add_server_reflexive_candidate(mapped, "192.0.2.1:3478".parse().unwrap())
        .unwrap();
    assert!(mt.local_candidates().contains(&line));
}

/// Audit-22 #3009: the SDP `a=fingerprint` line (RFC 8122 §5) is read
/// from here; an empty or constant value breaks every handshake while a
/// loopback pair (both sides reading the same function) still matches.
#[test]
fn local_fingerprint_is_the_certificates_colon_hex_sha256() {
    let cfg = test_config(SetupRole::Passive);
    let cert =
        Certificate::generate_self_signed(vec!["localhost".to_string()], test_crypto().crypto())
            .unwrap();
    let expected = sha256_fingerprint(cert.certificate[0].as_ref());
    let mt = transport_with_certificate(cfg, cert, MAX_REMOTE_CANDIDATES);

    let fingerprint = mt.local_fingerprint();
    assert_eq!(fingerprint, expected);
    assert_eq!(fingerprint.split(':').count(), 32, "{fingerprint}");
    assert!(
        fingerprint
            .chars()
            .all(|c| c.is_ascii_hexdigit() || c == ':'),
        "{fingerprint}"
    );
}

#[test]
fn ice_candidate_as_str_and_display_are_the_marshalled_line() {
    let line = "0 1 udp 2130706431 127.0.0.1 54321 typ host";
    let candidate = IceCandidate::new(line.to_string());
    assert_eq!(candidate.as_str(), line);
    assert_eq!(candidate.to_string(), line);
    assert_eq!(IceCandidate::from(line).as_str(), line);
}

#[cfg(feature = "test-seams")]
#[test]
fn certificate_fingerprint_is_sha256_of_the_leaf_der() {
    let cert =
        Certificate::generate_self_signed(vec!["localhost".to_string()], test_crypto().crypto())
            .unwrap();
    let der = cert.certificate[0].as_ref();
    let digest = Sha256::digest(der);
    let expected = digest
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":");
    assert_eq!(certificate_fingerprint(&cert), expected);
}

#[test]
fn new_rejects_malformed_remote_fingerprint() {
    for bad in ["md5 00:11", "sha-256 00:11", "", "sha-256"] {
        let mut cfg = test_config(SetupRole::Passive);
        cfg.remote_fingerprint = bad.to_string();
        match MediaTransport::new(cfg, test_now(), test_bounds()) {
            Err(Error::Media(MediaError::Other(_))) => {}
            Err(other) => panic!("expected Error::Media for {bad:?}, got {other:?}"),
            Ok(_) => panic!("remote_fingerprint {bad:?} must be rejected by new()"),
        }
    }
}

#[test]
fn parse_fingerprint_value_accepts_case_insensitive_sha256() {
    // Bite test: drop the `eq_ignore_ascii_case` (exact match) or the
    // per-byte `from_str_radix`, and one of these arms fails.
    let expected = [
        0xab, 0xcd, 0xef, 0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb,
        0xcc, 0xdd, 0xee, 0xff, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b,
        0x0c, 0x0d,
    ];
    let upper = "SHA-256 AB:CD:EF:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:\
                 DD:EE:FF:01:02:03:04:05:06:07:08:09:0A:0B:0C:0D";
    let lower = upper.to_ascii_lowercase();
    assert_eq!(parse_fingerprint_value(upper).unwrap(), expected);
    assert_eq!(parse_fingerprint_value(&lower).unwrap(), expected);

    // Rejections: wrong token, missing digest, wrong byte count,
    // non-hex digits.
    for bad in [
        "md5 AB:CD",
        "sha-256",
        "sha-256 AB:CD",
        "sha-256 AB:CD:",
        "sha-256 ABCD",
        "sha-256 ZZ:CD:EF:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:\
         DD:EE:FF:01:02:03:04:05:06:07:08:09:0A:0B:0C:0D",
    ] {
        assert!(
            matches!(parse_fingerprint_value(bad), Err(msg) if msg.contains("remote_fingerprint")),
            "{bad:?} must be rejected"
        );
    }
}

#[test]
fn digests_equal_is_length_strict_and_orderly() {
    let a = [1u8; 32];
    assert!(digests_equal(&a, &[1u8; 32]));
    assert!(!digests_equal(&a, &[2u8; 32]));
    assert!(!digests_equal(&a, &[1u8; 31]));
}

const SDP_HEAD: &str = "v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\n";

#[test]
fn parse_remote_fingerprint_media_beats_session() {
    let sdp = format!(
        "{SDP_HEAD}a=fingerprint:sha-256 AA\r\nm=audio 9 RTP/AVP 0\r\na=fingerprint:sha-256 BB\r\n"
    );
    assert_eq!(
        parse_remote_fingerprint(&sdp).as_deref(),
        Some("sha-256 BB")
    );
    let sdp = format!("{SDP_HEAD}a=fingerprint:sha-256 AA \r\nm=audio 9 RTP/AVP 0\r\n");
    assert_eq!(
        parse_remote_fingerprint(&sdp).as_deref(),
        Some("sha-256 AA"),
        "trailing space tolerated"
    );
    assert_eq!(parse_remote_fingerprint(SDP_HEAD), None);
}

#[test]
fn a_malformed_media_fingerprint_is_not_skipped_for_the_session_level_one() {
    let sdp = format!(
        "{SDP_HEAD}a=fingerprint:sha-256 AA\r\nm=audio 9 RTP/AVP 0\r\na=fingerprint:sha-256 not-hex\r\n"
    );
    assert_eq!(parse_remote_fingerprint(&sdp), None);
}

#[test]
fn parse_remote_fingerprint_takes_the_first_media_section_of_a_bundle() {
    let sdp = format!(
        "{SDP_HEAD}m=audio 9 RTP/AVP 0\r\na=fingerprint:sha-256 11\r\nm=video 9 RTP/AVP 96\r\na=fingerprint:sha-256 22\r\n"
    );
    assert_eq!(
        parse_remote_fingerprint(&sdp).as_deref(),
        Some("sha-256 11")
    );
}

#[test]
fn parse_remote_fingerprint_normalises_through_the_typed_attribute() {
    let sdp = format!("{SDP_HEAD}a=fingerprint:SHA-256 ab:cd:0f\r\n");
    assert_eq!(
        parse_remote_fingerprint(&sdp).as_deref(),
        Some("sha-256 AB:CD:0F")
    );
}

#[test]
fn something_that_is_not_an_sdp_has_no_fingerprint() {
    assert_eq!(parse_remote_fingerprint("not sdp at all"), None);
    assert_eq!(
        parse_remote_fingerprint("v=0\r\n"),
        None,
        "an SDP without o=/s=/t= is not a session"
    );
}

#[test]
fn a_colonless_32_byte_digest_is_accepted_like_the_typed_attribute_does() {
    let hex = "AB".repeat(32);
    assert_eq!(
        parse_fingerprint_value(&format!("sha-256 {hex}")).unwrap(),
        [0xAB; 32]
    );
    assert!(
        matches!(
            parse_fingerprint_value(&format!("sha-256 {}", "AB".repeat(31))),
            Err(msg) if msg.contains("exactly 32 bytes")
        ),
        "31 bytes"
    );
}

#[test]
fn stun_urls_bracket_ipv6_and_keep_the_port() {
    assert_eq!(
        stun_url("192.0.2.1:3478".parse().unwrap()),
        "stun:192.0.2.1:3478"
    );
    assert_eq!(
        stun_url("[2001:db8::1]:3478".parse().unwrap()),
        "stun:[2001:db8::1]:3478"
    );
}

#[test]
fn rejects_actpass_setup_role() {
    match MediaTransport::new(test_config(SetupRole::ActPass), test_now(), test_bounds()) {
        Err(Error::Media(MediaError::Other(_))) => {}
        Err(other) => panic!("expected Error::Media, got {other:?}"),
        Ok(_) => panic!("expected an error for local_setup: ActPass"),
    }
}

#[test]
fn accepts_active_setup_role() {
    // Issue #948 item 2: SetupRole::Active used to be rejected
    // unconditionally. `Endpoint::connect` (rtc-dtls) genuinely
    // supports the DTLS-client role sans-IO, so this must now build.
    let mt = MediaTransport::new(test_config(SetupRole::Active), test_now(), test_bounds())
        .expect("Active (DTLS client) role must now be buildable");
    assert!(
        mt.dtls_client_config.is_some(),
        "Active role must retain a client handshake config for maybe_start_active_dtls"
    );
}

#[test]
fn accepts_passive_setup_role_with_no_client_config() {
    let mt = MediaTransport::new(test_config(SetupRole::Passive), test_now(), test_bounds())
        .expect("Passive (DTLS server) role must still build");
    assert!(
        mt.dtls_client_config.is_none(),
        "Passive role must never dial out, so it must retain no client handshake config"
    );
}

#[test]
fn add_remote_candidate_enforces_max_cap() {
    // RFC 8445 §6.1.2.5: the candidate-pair cap MUST be enforced. Feed
    // more than MAX_REMOTE_CANDIDATES distinct, well-formed host
    // candidate lines and check every one past the cap is rejected, and
    // that the transport's admitted count never exceeds the cap.
    let mut mt = MediaTransport::new(test_config(SetupRole::Passive), test_now(), test_bounds())
        .expect("Passive role must build");

    let extra = 5;
    let mut accepted = 0usize;
    let mut rejected = 0usize;
    for i in 0..(MAX_REMOTE_CANDIDATES + extra) {
        // Distinct port per candidate so none is treated as a duplicate
        // by the ICE agent itself (which would otherwise mask the cap).
        let port = 10_000 + i as u16;
        let line = format!("1 1 udp 2130706431 127.0.0.1 {port} typ host");
        match mt.add_remote_candidate(&line) {
            Ok(()) => accepted += 1,
            Err(Error::Media(MediaError::Other(_))) => rejected += 1,
            Err(other) => panic!("unexpected error variant: {other:?}"),
        }
    }

    assert_eq!(
        accepted, MAX_REMOTE_CANDIDATES,
        "exactly MAX_REMOTE_CANDIDATES candidates must be admitted"
    );
    assert_eq!(
        rejected, extra,
        "every candidate past the cap must be rejected, not silently dropped"
    );
    assert_eq!(
        mt.check_targets, MAX_REMOTE_CANDIDATES,
        "the transport's admitted remote-candidate count must never exceed the cap"
    );
}

#[test]
fn add_remote_candidate_honours_a_smaller_configured_cap() {
    // RFC 8445 §6.1.2.5 requires the limit to be configurable, not just
    // a fixed default: a caller that sets a stricter
    // `max_remote_candidates` than [`MAX_REMOTE_CANDIDATES`] must have
    // it enforced, not silently widened back to the default.
    let config = test_config(SetupRole::Passive);
    let small_cap = 3;
    let mut mt = MediaTransport::new(
        config,
        test_now(),
        MediaTransportBounds {
            max_remote_candidates: small_cap,
            timer_floor: core::time::Duration::from_millis(1),
            ..test_bounds()
        },
    )
    .expect("Passive role must build");

    let mut accepted = 0usize;
    let mut rejected = 0usize;
    for i in 0..(small_cap + 2) {
        let port = 20_000 + i as u16;
        let line = format!("1 1 udp 2130706431 127.0.0.1 {port} typ host");
        match mt.add_remote_candidate(&line) {
            Ok(()) => accepted += 1,
            Err(Error::Media(MediaError::Other(_))) => rejected += 1,
            Err(other) => panic!("unexpected error variant: {other:?}"),
        }
    }

    assert_eq!(
        accepted, small_cap,
        "exactly the configured cap must be admitted, not MAX_REMOTE_CANDIDATES"
    );
    assert_eq!(
        rejected, 2,
        "every candidate past the configured cap must be rejected"
    );
    assert_eq!(mt.check_targets, small_cap);
}

// -----------------------------------------------------------------------
// RFC 5764 §4.2 read/write key-material selection (item 1: outbound
// SRTP). Bite test: swap the `if is_client` branches in
// `select_read_write_material`, this test fails (both assertions
// invert); restore, it passes again.
// -----------------------------------------------------------------------

#[test]
fn read_write_material_selection_matches_rfc5764_4_2() {
    let client = (&b"CLIENT_KEY______"[..], &b"CLIENT_SALT___"[..]);
    let server = (&b"SERVER_KEY______"[..], &b"SERVER_SALT___"[..]);

    // We are the DTLS server (is_client = false): decrypt what the
    // client wrote, encrypt with our own (server) write material.
    let (read, write) = select_read_write_material(false, client, server);
    assert_eq!(read, client, "server must decrypt with client_write_*");
    assert_eq!(write, server, "server must encrypt with server_write_*");

    // We are the DTLS client (is_client = true): decrypt what the
    // server wrote, encrypt with our own (client) write material.
    let (read, write) = select_read_write_material(true, client, server);
    assert_eq!(read, server, "client must decrypt with server_write_*");
    assert_eq!(write, client, "client must encrypt with client_write_*");
}

// -----------------------------------------------------------------------
// SRTP protection-profile mapping (RFC 5764 §4.1.2, RFC 7714 §8/§14).
// Bite test: making `to_srtp_profile` return `Ok(Default::default())`
// (the audit-22 mutant) hands every negotiated profile
// `Aes128CmHmacSha1_80`, so the AEAD profiles' key/salt lengths no
// longer match the exporter slices below and this table fails.
// -----------------------------------------------------------------------

#[test]
fn srtp_profile_mapping_covers_every_negotiable_profile() {
    let cases = [
        (
            SrtpProtectionProfile::Srtp_Aes128_Cm_Hmac_Sha1_80,
            ProtectionProfile::Aes128CmHmacSha1_80,
            16usize,
            14usize,
        ),
        (
            SrtpProtectionProfile::Srtp_Aes128_Cm_Hmac_Sha1_32,
            ProtectionProfile::Aes128CmHmacSha1_32,
            16,
            14,
        ),
        (
            SrtpProtectionProfile::Srtp_Aead_Aes_128_Gcm,
            ProtectionProfile::AeadAes128Gcm,
            16,
            12,
        ),
        (
            SrtpProtectionProfile::Srtp_Aead_Aes_256_Gcm,
            ProtectionProfile::AeadAes256Gcm,
            32,
            12,
        ),
    ];
    for (negotiated, expected, key_len, salt_len) in cases {
        let mapped = to_srtp_profile(negotiated).expect("a supported profile");
        assert_eq!(mapped as u16, expected as u16, "{negotiated:?}");
        assert_eq!(mapped.key_len(), key_len, "{negotiated:?}");
        assert_eq!(mapped.salt_len(), salt_len, "{negotiated:?}");
    }
    assert!(
        to_srtp_profile(SrtpProtectionProfile::Unsupported).is_err(),
        "an unnegotiable profile must be refused, never mapped to a default"
    );
}

// -----------------------------------------------------------------------
// ICE connection-state mapping. Bite test: deleting any arm of the inner
// `match` (the audit-22 mutants) makes that state report
// `IceConnectionState::Unspecified` through the wildcard arm, so the host
// never learns a peer failed or disconnected.
// -----------------------------------------------------------------------

#[test]
fn every_ice_connection_state_maps_to_its_own_variant() {
    use rtc_ice::state::ConnectionState as Raw;

    let cases = [
        (Raw::Unspecified, "Unspecified"),
        (Raw::New, "New"),
        (Raw::Checking, "Checking"),
        (Raw::Connected, "Connected"),
        (Raw::Completed, "Completed"),
        (Raw::Failed, "Failed"),
        (Raw::Disconnected, "Disconnected"),
        (Raw::Closed, "Closed"),
    ];
    for (raw, expected_name) in cases {
        let mapped = map_ice_event(IceAgentEvent::ConnectionStateChange(raw))
            .expect("a state change is not an error")
            .expect("a state change is reported, not swallowed");
        let MediaEvent::IceStateChanged(state) = mapped else {
            panic!("{raw:?} must map to IceStateChanged, got {mapped:?}");
        };
        assert_eq!(state.name(), expected_name, "{raw:?} mapped to {state:?}");
    }
}

#[test]
fn ice_connection_state_names_are_pinned() {
    let cases = [
        (IceConnectionState::Unspecified, "Unspecified"),
        (IceConnectionState::New, "New"),
        (IceConnectionState::Checking, "Checking"),
        (IceConnectionState::Connected, "Connected"),
        (IceConnectionState::Completed, "Completed"),
        (IceConnectionState::Failed, "Failed"),
        (IceConnectionState::Disconnected, "Disconnected"),
        (IceConnectionState::Closed, "Closed"),
    ];
    for (state, name) in cases {
        assert_eq!(state.name(), name);
        assert_eq!(state.to_string(), name);
    }
}

// -----------------------------------------------------------------------
// RFC 5761 §4 RTCP-mux demux (item 3). Bite test: change
// `RTCP_MUX_TYPE_MAX` back to 223, `type_230_in_should_last_resort_
// band_is_rtcp` fails; restore to 254, it passes.
// -----------------------------------------------------------------------

#[test]
fn currently_registered_rtcp_types_are_rtcp() {
    // SR, RR, SDES, BYE, APP, RTPFB, PSFB, XR, AVB, RTPS — the IANA
    // registry's live allocations, all inside [192, 223].
    for pt in [200u8, 201, 202, 203, 204, 205, 206, 207, 208, 209] {
        assert!(
            is_rtcp_packet_type(pt),
            "RTCP type {pt} must classify as RTCP"
        );
    }
}

#[test]
fn marked_dynamic_rtp_payload_types_are_not_rtcp() {
    // REGRESSION GUARD (issue #948 item 3). The demux was briefly widened
    // to RFC 5761 §4's [224, 254] last-resort RTCP band. That routed real
    // RTP to `decrypt_rtcp`: a dynamic payload type in 96..=126 with the
    // marker bit set lands in exactly that range.
    //
    // Opus at PT 111 with M=1 is `0x80 | 111 == 239` — the precise packet
    // shape this crate verified decrypting from a live browser. Widening
    // broke it.
    for pt in 96u8..=126 {
        let byte1 = 0x80 | pt; // marker bit set
        assert!(
            !is_rtcp_packet_type(byte1),
            "marked RTP PT {pt} (byte1 {byte1}) must classify as RTP, not RTCP"
        );
    }
}

#[test]
fn unmarked_dynamic_rtp_payload_type_is_not_rtcp() {
    // byte1 == 96 is RTP with M=0, PT=96 (a common dynamic payload
    // type) — must never be swept into the widened RTCP band.
    assert!(
        !is_rtcp_packet_type(96),
        "an unmarked RTP payload-type byte must not classify as RTCP"
    );
}

#[test]
fn band_1_to_191_is_deliberately_excluded_from_rtcp() {
    // See RTCP_MUX_TYPE_MIN/MAX's doc: folding this band in would
    // misclassify virtually all unmarked RTP traffic (M=0 => byte1 ==
    // PT, PT in 0..=127), so it must stay outside the RTCP band despite
    // RFC 5761 §4 naming it as a last-resort RTCP allocation range.
    assert!(!is_rtcp_packet_type(1));
    assert!(!is_rtcp_packet_type(96));
    assert!(!is_rtcp_packet_type(191));
}

// -----------------------------------------------------------------------
// RFC 3711 Appendix B.3 outbound SRTP (item 1). Mirrors
// `tests/it/srtp_rfc3711_vectors.rs`'s
// `srtp_context_reproduces_appendix_b3_ciphertext` (the existing
// decrypt-direction fixture test), but exercises `MediaTransport`'s own
// new `encrypt_rtp`/`encrypt_rtcp` — not just the underlying
// `rtc_srtp::context::Context` the fixture test already covers
// directly.
// -----------------------------------------------------------------------

/// RFC 3711 Appendix B.3 master key/salt — same values as
/// `tests/it/srtp_rfc3711_vectors.rs`'s `B3_MASTER_KEY`/`B3_MASTER_SALT`.
const APPENDIX_B3_MASTER_KEY: [u8; 16] = [
    0xE1, 0xF9, 0x7A, 0x0D, 0x3E, 0x01, 0x8B, 0xE0, 0xD6, 0x4F, 0xA3, 0x2C, 0x06, 0xDE, 0x41, 0x39,
];
const APPENDIX_B3_MASTER_SALT: [u8; 14] = [
    0x0E, 0xC6, 0x75, 0xAD, 0x49, 0x8A, 0xFE, 0xEB, 0xB6, 0x96, 0x0B, 0x3A, 0xAB, 0xE6,
];

/// Builds a `MediaTransport` via the real constructor, then seeds
/// `srtp_write` directly with the Appendix B.3 vectors — same-module
/// test access to the private field stands in for a completed DTLS
/// handshake, which `select_read_write_material`'s own test above
/// already covers independently.
fn transport_with_appendix_b3_write_context() -> MediaTransport {
    let mut mt =
        MediaTransport::new(test_config(SetupRole::Passive), test_now(), test_bounds()).unwrap();
    mt.srtp_write = Some(
        SrtpContext::new(
            &APPENDIX_B3_MASTER_KEY,
            &APPENDIX_B3_MASTER_SALT,
            ProtectionProfile::Aes128CmHmacSha1_80,
            None,
            None,
            test_crypto().crypto(),
        )
        .unwrap(),
    );
    mt
}

#[test]
fn encrypt_rtp_reproduces_appendix_b3_ciphertext() {
    let mut mt = transport_with_appendix_b3_write_context();
    let packet = rtp_packet::RtpPacket {
        marker: false,
        payload_type: 96,
        sequence_number: rtp_packet::SeqNo::new(0),
        timestamp: 0,
        ssrc: rtp_packet::Ssrc::new(0),
        csrc: Vec::new(),
        extension: None,
        padding: None,
        payload: &[0xAAu8; 32],
    };

    let protected = mt.encrypt_rtp(&packet).expect("encrypt_rtp");

    // Independent oracle: a freshly-built `rtc_srtp::context::Context`
    // keyed identically, not the same object `encrypt_rtp` used
    // internally — proves `MediaTransport::encrypt_rtp` (typed-packet
    // serialization + delegation) reproduces the same Appendix B.3
    // ciphertext, not just that the library agrees with itself.
    let mut oracle_ctx = SrtpContext::new(
        &APPENDIX_B3_MASTER_KEY,
        &APPENDIX_B3_MASTER_SALT,
        ProtectionProfile::Aes128CmHmacSha1_80,
        None,
        None,
        test_crypto().crypto(),
    )
    .unwrap();
    let expected = oracle_ctx
        .encrypt_rtp(&packet.try_to_bytes().unwrap())
        .unwrap();
    assert_eq!(protected, expected.to_vec());

    // And it must decrypt back to the original plaintext.
    let mut dec_ctx = SrtpContext::new(
        &APPENDIX_B3_MASTER_KEY,
        &APPENDIX_B3_MASTER_SALT,
        ProtectionProfile::Aes128CmHmacSha1_80,
        None,
        None,
        test_crypto().crypto(),
    )
    .unwrap();
    assert_eq!(
        dec_ctx.decrypt_rtp(&protected).unwrap().to_vec(),
        packet.try_to_bytes().unwrap()
    );
}

/// T15: an over-range hand-built packet (16 CSRCs; the CC field is 4
/// bits) and a compound packet with no leading report must return `Err`,
/// not panic inside `to_bytes`.
#[test]
fn encrypt_rtp_and_rtcp_reject_unserializable_packets_without_panicking() {
    let mut mt = transport_with_appendix_b3_write_context();
    let packet = rtp_packet::RtpPacket {
        marker: false,
        payload_type: 96,
        sequence_number: rtp_packet::SeqNo::new(0),
        timestamp: 0,
        ssrc: rtp_packet::Ssrc::new(0),
        csrc: vec![0u32; 16],
        extension: None,
        padding: None,
        payload: &[0xAAu8; 8],
    };
    assert!(matches!(
        mt.encrypt_rtp(&packet),
        Err(Error::Media(MediaError::Other(_)))
    ));
    let empty = rtp_packet::rtcp::CompoundPacket {
        packets: Vec::new(),
    };
    assert!(matches!(
        mt.encrypt_rtcp(&empty),
        Err(Error::Media(MediaError::Other(_)))
    ));
}

#[test]
fn encrypt_rtcp_reproduces_appendix_b3_behaviour() {
    let mut mt = transport_with_appendix_b3_write_context();
    let compound =
        rtp_packet::rtcp::CompoundPacket::new(vec![rtp_packet::rtcp::RtcpPacket::SenderReport(
            rtp_packet::rtcp::SenderReport::new(
                rtp_packet::Ssrc::new(0),
                0,
                0,
                0,
                0,
                0,
                Vec::new(),
            ),
        )])
        .unwrap();

    let protected = mt.encrypt_rtcp(&compound).expect("encrypt_rtcp");

    let mut dec_ctx = SrtpContext::new(
        &APPENDIX_B3_MASTER_KEY,
        &APPENDIX_B3_MASTER_SALT,
        ProtectionProfile::Aes128CmHmacSha1_80,
        None,
        None,
        test_crypto().crypto(),
    )
    .unwrap();
    assert_eq!(
        dec_ctx.decrypt_rtcp(&protected).unwrap().to_vec(),
        compound.try_to_bytes().unwrap()
    );
}

#[test]
fn encrypt_rtp_before_handshake_errors() {
    let mut mt =
        MediaTransport::new(test_config(SetupRole::Passive), test_now(), test_bounds()).unwrap();
    let packet = rtp_packet::RtpPacket {
        marker: false,
        payload_type: 96,
        sequence_number: rtp_packet::SeqNo::new(0),
        timestamp: 0,
        ssrc: rtp_packet::Ssrc::new(0),
        csrc: Vec::new(),
        extension: None,
        padding: None,
        payload: &[0u8; 4],
    };
    match mt.encrypt_rtp(&packet) {
        Err(Error::Media(MediaError::Other(_))) => {}
        Err(other) => panic!("expected Error::Media, got {other:?}"),
        Ok(_) => panic!("expected an error: no srtp write context before handshake"),
    }
}

/// The SRTP write context keeps a rollover counter and an SRTCP index for
/// every SSRC it has encrypted for and never drops one, so a sender that
/// varies its SSRC would grow it without end. The transport holds at most
/// `max_ssrcs` SSRCs on the write side: one past that is refused (RTP or the
/// RTCP compound's sender SSRC), and an SSRC already written carries on.
#[test]
fn encrypt_refuses_a_new_ssrc_past_the_write_bound() {
    let (mut mt, _peer) = transport_with_completed_handshake(SetupRole::Passive);
    let cap = u32::try_from(test_bounds().max_ssrcs).expect("a small bound");
    let packet = |ssrc: u32| rtp_packet::RtpPacket {
        marker: false,
        payload_type: 96,
        sequence_number: rtp_packet::SeqNo::new(1),
        timestamp: 0,
        ssrc: rtp_packet::Ssrc::new(ssrc),
        csrc: Vec::new(),
        extension: None,
        padding: None,
        payload: &[0xAA; 32],
    };
    for ssrc in 0..cap {
        mt.encrypt_rtp(&packet(ssrc))
            .expect("an SSRC within the write bound is encrypted");
    }
    let refused = mt
        .encrypt_rtp(&packet(cap))
        .expect_err("a new SSRC past the write bound is refused");
    assert!(
        refused.to_string().contains("SSRC"),
        "the refusal names the SSRC: {refused}"
    );
    mt.encrypt_rtp(&packet(0))
        .expect("an SSRC already written is still encrypted");
    let report =
        rtp_packet::rtcp::CompoundPacket::new(vec![rtp_packet::rtcp::RtcpPacket::SenderReport(
            rtp_packet::rtcp::SenderReport::new(
                rtp_packet::Ssrc::new(cap + 1),
                0,
                0,
                0,
                0,
                0,
                Vec::new(),
            ),
        )])
        .expect("a compound packet");
    let refused = mt
        .encrypt_rtcp(&report)
        .expect_err("a new sender SSRC in RTCP is refused too");
    assert!(
        refused.to_string().contains("SSRC"),
        "the refusal names the SSRC: {refused}"
    );
    let known =
        rtp_packet::rtcp::CompoundPacket::new(vec![rtp_packet::rtcp::RtcpPacket::SenderReport(
            rtp_packet::rtcp::SenderReport::new(
                rtp_packet::Ssrc::new(0),
                0,
                0,
                0,
                0,
                0,
                Vec::new(),
            ),
        )])
        .expect("a compound packet");
    mt.encrypt_rtcp(&known)
        .expect("an SSRC already written is still encrypted in RTCP");
}

/// A sender that keeps its SSRC, as every sender in this workspace does,
/// encrypts any number of packets at the bound: the limit counts SSRCs, not
/// packets. RTP and RTCP of one SSRC share the one place.
#[test]
fn a_sender_that_keeps_its_ssrc_encrypts_any_number_of_packets() {
    let (mut mt, _peer) = transport_with_completed_handshake(SetupRole::Passive);
    for sequence in 0..10_000u16 {
        let packet = rtp_packet::RtpPacket {
            marker: false,
            payload_type: 96,
            sequence_number: rtp_packet::SeqNo::new(sequence),
            timestamp: u32::from(sequence) * 3_600,
            ssrc: rtp_packet::Ssrc::new(7),
            csrc: Vec::new(),
            extension: None,
            padding: None,
            payload: &[0xAA; 32],
        };
        mt.encrypt_rtp(&packet)
            .expect("one SSRC, any number of packets");
    }
    let report = || {
        rtp_packet::rtcp::CompoundPacket::new(vec![rtp_packet::rtcp::RtcpPacket::SenderReport(
            rtp_packet::rtcp::SenderReport::new(
                rtp_packet::Ssrc::new(7),
                0,
                0,
                0,
                0,
                0,
                Vec::new(),
            ),
        )])
        .expect("a compound packet")
    };
    for _ in 0..1_000 {
        mt.encrypt_rtcp(&report())
            .expect("one sender SSRC, any number of reports");
    }
}

/// A rekey starts a new key epoch: the write SSRC set of the old context is
/// let go, so the SSRCs written after the rekey start from none. A context is
/// per SSRC (`private/specs-verified/ietf/webrtc-runtime/rfc3711-srtp.md`
/// §3.2.3) and the rekey swaps in a new key context (§8.1, §9.2).
#[test]
fn rekey_frees_the_write_ssrcs_of_the_old_context() {
    let (mut mt, _peer) = transport_with_completed_handshake(SetupRole::Active);
    let cap = u32::try_from(test_bounds().max_ssrcs).expect("a small bound");
    for ssrc in 0..cap {
        let packet = rtp_packet::RtpPacket {
            marker: false,
            payload_type: 96,
            sequence_number: rtp_packet::SeqNo::new(1),
            timestamp: 0,
            ssrc: rtp_packet::Ssrc::new(ssrc),
            csrc: Vec::new(),
            extension: None,
            padding: None,
            payload: &[0xAA; 32],
        };
        mt.encrypt_rtp(&packet).expect("within the bound");
    }
    assert_eq!(mt.write_ssrcs.len(), test_bounds().max_ssrcs);
    mt.rekey(test_now()).expect("rekey");
    assert!(
        mt.write_ssrcs.is_empty(),
        "a new key epoch holds no write SSRC yet"
    );
}

// -----------------------------------------------------------------------
// Key lifetime / rekey (issue #948 item 3): RFC 3711 §8.2/§9.2's
// `maximum_lifetime` trigger and RFC 5764 §5.2's key-retention rekey
// path.
// -----------------------------------------------------------------------

/// A second master key/salt, distinct from [`APPENDIX_B3_MASTER_KEY`]/
/// [`APPENDIX_B3_MASTER_SALT`], standing in for the fresh key set a
/// completed rehandshake would install — used to prove the *retired*
/// (old) context, not the current one, is what recovers a
/// reordered/old-keyed packet.
const OTHER_MASTER_KEY: [u8; 16] = [0xFF; 16];
const OTHER_MASTER_SALT: [u8; 14] = [0xFF; 14];

fn srtp_context(key: &[u8; 16], salt: &[u8; 14]) -> SrtpContext {
    SrtpContext::new(
        key,
        salt,
        ProtectionProfile::Aes128CmHmacSha1_80,
        None,
        None,
        test_crypto().crypto(),
    )
    .unwrap()
}

fn srtp_reader(key: &[u8; 16], salt: &[u8; 14]) -> SrtpReader {
    let keys = ReadKeys {
        key: key.to_vec(),
        salt: salt.to_vec(),
        profile: ProtectionProfile::Aes128CmHmacSha1_80,
        crypto: test_crypto(),
    };
    let bounds = test_bounds();
    SrtpReader::new(keys, bounds.replay_window, bounds.max_ssrcs).unwrap()
}

fn b3_srtp_context() -> SrtpContext {
    srtp_context(&APPENDIX_B3_MASTER_KEY, &APPENDIX_B3_MASTER_SALT)
}

fn b3_srtp_reader() -> SrtpReader {
    srtp_reader(&APPENDIX_B3_MASTER_KEY, &APPENDIX_B3_MASTER_SALT)
}

/// Builds a `MediaTransport` via the real constructor, then seeds
/// `dtls_peer` + both SRTP contexts directly — same-module test access
/// standing in for a completed handshake, exactly as
/// `transport_with_appendix_b3_write_context` already does for the
/// write-only tests above.
fn transport_with_completed_handshake(setup: SetupRole) -> (MediaTransport, SocketAddr) {
    let mut mt = MediaTransport::new(test_config(setup), test_now(), test_bounds()).unwrap();
    let peer: SocketAddr = "127.0.0.1:5000".parse().unwrap();
    mt.dtls_peer = Some(peer);
    mt.selected_pair_addr = Some(peer);
    mt.srtp_read = Some(b3_srtp_reader());
    mt.srtp_write = Some(b3_srtp_context());
    (mt, peer)
}

fn rtp_test_packet(sequence_number: u16) -> rtp_packet::RtpPacket<'static> {
    rtp_packet::RtpPacket {
        marker: false,
        payload_type: 96,
        sequence_number: rtp_packet::SeqNo::new(sequence_number),
        timestamp: 0,
        ssrc: rtp_packet::Ssrc::new(0),
        csrc: Vec::new(),
        extension: None,
        padding: None,
        payload: &[0xAA; 32],
    }
}

#[test]
fn exceeds_maximum_lifetime_boundary() {
    // Bite test: change `count >= MAXIMUM_LIFETIME_PACKETS` to `>` and
    // the middle assertion flips to failing.
    assert!(!exceeds_maximum_lifetime(MAXIMUM_LIFETIME_PACKETS - 1));
    assert!(exceeds_maximum_lifetime(MAXIMUM_LIFETIME_PACKETS));
    assert!(exceeds_maximum_lifetime(MAXIMUM_LIFETIME_PACKETS + 1));
}

#[test]
fn needs_rekey_reports_threshold_crossing_on_every_counter() {
    let mut mt =
        MediaTransport::new(test_config(SetupRole::Passive), test_now(), test_bounds()).unwrap();
    assert!(!mt.needs_rekey());

    mt.write_rtp_count = MAXIMUM_LIFETIME_PACKETS - 1;
    assert!(!mt.needs_rekey(), "one below the limit must not trigger");
    mt.write_rtp_count = MAXIMUM_LIFETIME_PACKETS;
    assert!(
        mt.needs_rekey(),
        "write_rtp_count at the limit must trigger"
    );
    mt.write_rtp_count = 0;

    mt.write_rtcp_count = MAXIMUM_LIFETIME_PACKETS;
    assert!(
        mt.needs_rekey(),
        "write_rtcp_count at the limit must trigger"
    );
    mt.write_rtcp_count = 0;

    mt.read_rtp_count = MAXIMUM_LIFETIME_PACKETS;
    assert!(mt.needs_rekey(), "read_rtp_count at the limit must trigger");
    mt.read_rtp_count = 0;

    mt.read_rtcp_count = MAXIMUM_LIFETIME_PACKETS;
    assert!(
        mt.needs_rekey(),
        "read_rtcp_count at the limit must trigger"
    );
}

#[test]
fn encrypt_rtp_and_rtcp_increment_write_counters() {
    let mut mt = transport_with_appendix_b3_write_context();
    assert_eq!(mt.write_rtp_count, 0);
    assert_eq!(mt.write_rtcp_count, 0);

    mt.encrypt_rtp(&rtp_test_packet(0)).expect("encrypt_rtp");
    assert_eq!(mt.write_rtp_count, 1);
    mt.encrypt_rtp(&rtp_test_packet(1)).expect("encrypt_rtp");
    assert_eq!(mt.write_rtp_count, 2);
    assert_eq!(
        mt.write_rtcp_count, 0,
        "RTP encryption must not touch the RTCP counter"
    );

    let compound =
        rtp_packet::rtcp::CompoundPacket::new(vec![rtp_packet::rtcp::RtcpPacket::SenderReport(
            rtp_packet::rtcp::SenderReport::new(
                rtp_packet::Ssrc::new(0),
                0,
                0,
                0,
                0,
                0,
                Vec::new(),
            ),
        )])
        .unwrap();
    mt.encrypt_rtcp(&compound).expect("encrypt_rtcp");
    assert_eq!(mt.write_rtcp_count, 1);
    assert_eq!(
        mt.write_rtp_count, 2,
        "RTCP encryption must not touch the RTP counter"
    );
}

#[test]
fn handle_datagram_increments_read_counter_on_successful_decrypt() {
    let (mut mt, peer) = transport_with_completed_handshake(SetupRole::Passive);
    let mut oracle = b3_srtp_context();
    let ciphertext = oracle
        .encrypt_rtp(&rtp_test_packet(0).try_to_bytes().unwrap())
        .unwrap()
        .to_vec();

    assert_eq!(mt.read_rtp_count, 0);
    let now = test_now();
    let events = mt
        .handle_datagram(peer, &ciphertext, now)
        .expect("handle_datagram");
    assert_eq!(
        events.len(),
        1,
        "must decrypt to exactly one MediaEvent::Rtp"
    );
    assert_eq!(mt.read_rtp_count, 1);
}

// Regression (audit run-09 W20): the RFC 3550 §5.3.1 header extension
// (RFC 8285 CVO/AV1-dependency-descriptor/`mid`/`rid` and similar all
// ride on it) must survive decrypt into `DecryptedRtp`, not be dropped.
#[test]
fn decrypted_rtp_preserves_the_header_extension() {
    let (mut mt, peer) = transport_with_completed_handshake(SetupRole::Passive);
    let mut oracle = b3_srtp_context();
    let mut pkt = rtp_test_packet(0);
    pkt.extension = Some(rtp_packet::HeaderExtension {
        profile_id: 0xBEDE,
        data: &[0x12, 0xAD, 0xBE, 0xEF],
    });
    let ciphertext = oracle
        .encrypt_rtp(&pkt.try_to_bytes().unwrap())
        .unwrap()
        .to_vec();

    let events = mt
        .handle_datagram(peer, &ciphertext, test_now())
        .expect("handle_datagram");
    match &events[..] {
        [MediaEvent::Rtp(rtp)] => {
            let ext = rtp
                .extension
                .as_ref()
                .expect("extension must not be dropped");
            assert_eq!(ext.profile_id, 0xBEDE);
            assert_eq!(ext.data, vec![0x12, 0xAD, 0xBE, 0xEF]);
        }
        other => panic!("expected exactly one MediaEvent::Rtp, got {other:?}"),
    }
}

/// r14-RTCP-C1 (#1071): a browser WHEP viewer's SRTCP is mostly RFC 4585
/// feedback (here a bare PSFB PLI, RFC 4585 §6.3.1, PT=206 FMT=1, sent
/// alone as Reduced-Size RTCP per RFC 5506 §4.1) — `rtp_packet::rtcp` now
/// decodes it as `RtcpPacket::PayloadFeedback` inside `MediaEvent::Rtcp`, not
/// `RtcpUnsupported`, since `CompoundPacket` no longer requires an
/// unrecognized leading PT to be SR/RR. Still surfaces as an event, not
/// the `Err` a forged/stray datagram gets (which multimux's WHEP silence
/// timer relies on to tell a live viewer from noise).
#[test]
fn authenticated_bare_feedback_srtcp_decodes_as_rtcp_unknown_forged_is_an_error() {
    const PLI: [u8; 12] = [
        0x81, 0xCE, 0x00, 0x02, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88,
    ];
    let (mut mt, peer) = transport_with_completed_handshake(SetupRole::Passive);

    // SRTCP under the wrong key must still fail authentication — but as
    // an `AuthFailure` event, not `Err` (audit run-09 W20): anyone can
    // send a byte in the SRTP/SRTCP band, so this is the expected
    // outcome for spoofed traffic, not a transport error.
    let mut forger = srtp_context(&OTHER_MASTER_KEY, &OTHER_MASTER_SALT);
    let forged = forger.encrypt_rtcp(&PLI).unwrap().to_vec();
    let events = mt
        .handle_datagram(peer, &forged, test_now())
        .expect("an authentication failure is an event, not Err");
    assert!(
        matches!(&events[..], [MediaEvent::AuthFailure { is_rtcp: true, .. }]),
        "expected exactly one AuthFailure(is_rtcp: true), got {events:?}"
    );

    let mut oracle = b3_srtp_context();
    let genuine = oracle.encrypt_rtcp(&PLI).unwrap().to_vec();
    let events = mt
        .handle_datagram(peer, &genuine, test_now())
        .expect("an authenticated feedback packet is not an error");
    match &events[..] {
        [MediaEvent::Rtcp(compound)] => {
            assert_eq!(compound.packets.len(), 1);
            match &compound.packets[0] {
                rtp_packet::rtcp::RtcpPacket::PayloadFeedback(
                    rtp_packet::rtcp::PayloadFeedback::PictureLossIndication(pli),
                ) => {
                    assert_eq!(pli.sender_ssrc.get(), 0x1122_3344);
                    assert_eq!(pli.media_ssrc.get(), 0x5566_7788);
                }
                other => panic!("expected the typed PictureLossIndication, got {other:?}"),
            }
        }
        other => panic!("expected exactly one MediaEvent::Rtcp, got {other:?}"),
    }
    assert_eq!(mt.read_rtcp_count, 1);
}

/// r14-RTCP-C1 (#1071): before the fix, a compound packet carrying a real
/// SR immediately followed by RFC 4585 PSFB feedback failed
/// `CompoundPacket::parse` on the unrecognized PT and surfaced as
/// `RtcpUnsupported`, discarding the parsed SR along with it — the caller
/// never saw the sender's own stats, only proof of life. After the fix,
/// the SR is delivered intact and the PSFB PLI decodes as
/// `RtcpPacket::PayloadFeedback`, both inside one `MediaEvent::Rtcp`.
#[test]
fn compound_sr_then_unrecognized_feedback_still_delivers_the_sr() {
    #[rustfmt::skip]
    const SR_THEN_PLI: [u8; 40] = [
        0x80, 0xC8, 0x00, 0x06, // SR header: V=2, RC=0, PT=200, length=6
        0x11, 0x22, 0x33, 0x44, // SSRC
        0x00, 0x00, 0x00, 0x00, // NTP MSW
        0x00, 0x00, 0x00, 0x00, // NTP LSW
        0x00, 0x00, 0x00, 0x00, // RTP timestamp
        0x00, 0x00, 0x00, 0x00, // packet_count
        0x00, 0x00, 0x00, 0x00, // octet_count
        // PSFB PLI (RFC 4585 §6.3.1, PT=206 FMT=1) immediately follows.
        0x81, 0xCE, 0x00, 0x02, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88,
    ];
    let (mut mt, peer) = transport_with_completed_handshake(SetupRole::Passive);
    let mut oracle = b3_srtp_context();
    let genuine = oracle.encrypt_rtcp(&SR_THEN_PLI).unwrap().to_vec();

    let events = mt
        .handle_datagram(peer, &genuine, test_now())
        .expect("SR + unrecognized feedback must decrypt");
    let compound = match &events[..] {
        [MediaEvent::Rtcp(cp)] => cp,
        other => panic!("expected exactly one MediaEvent::Rtcp, got {other:?}"),
    };
    assert_eq!(compound.packets.len(), 2);
    match &compound.packets[0] {
        rtp_packet::rtcp::RtcpPacket::SenderReport(sr) => {
            assert_eq!(sr.ssrc.get(), 0x1122_3344)
        }
        other => panic!("expected the SR to survive, got {other:?}"),
    }
    match &compound.packets[1] {
        rtp_packet::rtcp::RtcpPacket::PayloadFeedback(
            rtp_packet::rtcp::PayloadFeedback::PictureLossIndication(pli),
        ) => {
            assert_eq!(pli.sender_ssrc.get(), 0x1122_3344);
            assert_eq!(pli.media_ssrc.get(), 0x5566_7788);
        }
        other => panic!("expected the PSFB PLI as typed feedback, got {other:?}"),
    }
}

/// `RtcpUnsupported` still exists for SRTCP that authenticates but is not
/// a *valid ordering* of RTCP packets — a lone SDES (a recognized RFC
/// 3550 §6 type, not SR/RR, and not `RtcpPacket::Unknown`) leading with no
/// preceding report — distinct from the now-decodable bare-feedback case
/// above. (A bad version field can't reach this path at all: the SRTP
/// layer itself validates the RTCP version before it will encrypt.)
#[test]
fn authenticated_but_genuinely_malformed_srtcp_is_rtcp_unsupported() {
    // Lone SDES, SC=1, one empty chunk (SSRC + terminator + padding):
    // V=2, PT=202, length=2 -> total_len=12 bytes (the SRTP layer
    // requires a minimum RTCP length, so an empty SC=0 packet is too
    // short to even reach the crypto layer, let alone this crate).
    #[rustfmt::skip]
    const LONE_SDES: [u8; 12] = [
        0x81, 0xCA, 0x00, 0x02, // header: V=2, SC=1, PT=202, length=2
        0x11, 0x22, 0x33, 0x44, // chunk SSRC
        0x00, 0x00, 0x00, 0x00, // item-list terminator + padding
    ];
    let (mut mt, peer) = transport_with_completed_handshake(SetupRole::Passive);
    let mut oracle = b3_srtp_context();
    let genuine = oracle.encrypt_rtcp(&LONE_SDES).unwrap().to_vec();

    let events = mt
        .handle_datagram(peer, &genuine, test_now())
        .expect("an authenticated-but-malformed packet is not an error");
    assert!(
        matches!(&events[..], [MediaEvent::RtcpUnsupported(_)]),
        "expected exactly one RtcpUnsupported, got {events:?}"
    );
    assert_eq!(mt.read_rtcp_count, 1);
}

#[test]
fn rekey_before_any_handshake_errors() {
    let mut mt =
        MediaTransport::new(test_config(SetupRole::Passive), test_now(), test_bounds()).unwrap();
    match mt.rekey(test_now()) {
        Err(Error::Media(MediaError::Other(_))) => {}
        Err(other) => panic!("expected Error::Media, got {other:?}"),
        Ok(()) => panic!("expected an error: no dtls handshake has ever completed"),
    }
}

#[test]
fn rekey_on_passive_errors_without_tearing_down_the_association() {
    // Regression (audit run-09 W19): `rekey()` on `SetupRole::Passive`
    // must not tear down the working association. `maybe_start_active_dtls`
    // is a no-op for Passive — it only ever dials out for Active — so
    // doing the teardown anyway would leave the Passive side waiting
    // forever for a `ClientHello` a browser/OBS peer never sends without
    // a new SDP offer, silently ending media for good.
    let (mut mt, peer) = transport_with_completed_handshake(SetupRole::Passive);
    mt.write_rtp_count = 5;
    mt.read_rtp_count = 7;

    match mt.rekey(test_now()) {
        Err(Error::Media(MediaError::Other(_))) => {}
        Err(other) => panic!("expected Error::Media, got {other:?}"),
        Ok(()) => panic!("expected Passive rekey to be refused"),
    }

    // Nothing was torn down: the existing keys and counters are intact,
    // and the still-working association keeps decrypting.
    assert!(mt.srtp_write.is_some(), "write context must not be dropped");
    assert!(
        mt.srtp_read.is_some(),
        "read context must not be moved to retired"
    );
    assert!(mt.retired_srtp_read.is_none());
    assert_eq!(mt.write_rtp_count, 5);
    assert_eq!(mt.read_rtp_count, 7);

    let mut oracle = b3_srtp_context();
    let packet = oracle
        .encrypt_rtp(&rtp_test_packet(0).try_to_bytes().unwrap())
        .unwrap()
        .to_vec();
    let events = mt
        .handle_datagram(peer, &packet, test_now())
        .expect("the untouched association keeps decrypting after a refused rekey");
    assert_eq!(events.len(), 1, "expected the RTP packet to still decrypt");
}

#[test]
fn rekey_retires_read_context_and_drops_write_context() {
    // Active, not Passive: Passive's rekey is refused outright (see
    // `rekey_on_passive_errors_without_tearing_down_the_association`
    // above) rather than tearing anything down, so this teardown
    // behaviour is exercised on the role that actually redials.
    let (mut mt, _peer) = transport_with_completed_handshake(SetupRole::Active);
    mt.write_rtp_count = 5;
    mt.read_rtp_count = 7;

    mt.rekey(test_now()).expect("rekey");

    assert!(
        mt.srtp_write.is_none(),
        "RFC 3711 §9.2: the write key MUST NOT be reused past rekey"
    );
    assert!(
        mt.srtp_read.is_none(),
        "the read context moves to the retired slot, it is not left in place"
    );
    assert!(
        mt.retired_srtp_read.is_some(),
        "RFC 5764 §5.2: the old read key must be retained, not dropped outright"
    );
    assert_eq!(mt.write_rtp_count, 0);
    assert_eq!(mt.read_rtp_count, 0);
}

/// The central bite test for issue #948 item 3, in two parts. Comment
/// out the `self.retired_srtp_read = Some(...)` line in `rekey` (i.e.
/// disable the RFC 5764 §5.2 retention this test exists to check), and
/// part 1 fails: with no current *and* no retired read context, the
/// reordered packet is silently dropped (0 events) instead of
/// decrypted.
#[test]
fn retired_read_context_decrypts_reordered_packet_until_msl_elapses_then_stops() {
    // Active, not Passive: Passive's rekey is refused outright (see
    // `rekey_on_passive_errors_without_tearing_down_the_association`),
    // so the "no current read context yet" case is exercised on the
    // role that actually redials — `rekey` itself only ever starts a
    // new handshake, it doesn't complete one synchronously, so
    // `srtp_read` is `None` here too until a later handshake completes.
    let (mut mt, peer) = transport_with_completed_handshake(SetupRole::Active);
    let mut oracle = b3_srtp_context();
    // The "in-flight when the rekey happened" packet: encrypted under
    // the about-to-be-retired key, arrives only after `rekey` below.
    let reordered_packet = oracle
        .encrypt_rtp(&rtp_test_packet(0).try_to_bytes().unwrap())
        .unwrap()
        .to_vec();

    let t0 = test_now();
    mt.rekey(t0).expect("rekey");
    // `rekey` only starts the new handshake (redials); it never
    // completes synchronously, so `srtp_read` stays `None` until a
    // later `handle_datagram` finishes it (never, in this test) —
    // decrypting the reordered packet now depends entirely on
    // `retired_srtp_read`.
    assert!(mt.srtp_read.is_none());

    // Part 1: within the retention window, the retired key recovers it.
    let events = mt
        .handle_datagram(peer, &reordered_packet, t0)
        .expect("handle_datagram within retention window");
    assert_eq!(events.len(), 1, "the reordered packet must still decrypt");
    match &events[0] {
        MediaEvent::Rtp(rtp) => assert_eq!(rtp.sequence_number, 0),
        other => panic!("expected MediaEvent::Rtp, got {other:?}"),
    }

    // Part 2: once RETIRED_KEY_RETENTION has elapsed, the key is
    // purged (via `on_deadline`) and the same key material can no
    // longer decrypt anything — a *different* reordered packet (a
    // fresh sequence number, so this isn't a replay-window rejection
    // masquerading as "no key") is now dropped silently, same as the
    // pre-handshake case.
    let t1 = t0
        .checked_add(RETIRED_KEY_RETENTION + Duration::from_secs(1))
        .expect("a representable test deadline");
    mt.on_deadline(t1);
    assert!(
        mt.retired_srtp_read.is_none(),
        "the retired key must be purged after MSL"
    );

    let another_reordered_packet = oracle
        .encrypt_rtp(&rtp_test_packet(1).try_to_bytes().unwrap())
        .unwrap()
        .to_vec();
    let events_after_expiry = mt
        .handle_datagram(peer, &another_reordered_packet, t1)
        .expect("handle_datagram after retention expiry");
    assert!(
        events_after_expiry.is_empty(),
        "past the MSL, there is no key left to decrypt with"
    );
}

/// The RFC 5764 §5.2 scenario in its most literal form: a packet
/// reordered across the rekey boundary arrives *after* a new
/// handshake has already installed fresh keys, so it fails
/// authentication under the current context — and only then should
/// the retired context be tried. Bite test: skip straight to `Err`
/// on a current-context failure (i.e. never fall back to
/// `retired_srtp_read`), and this fails — `handle_datagram` would
/// return `Err` instead of the one decrypted `MediaEvent::Rtp`.
#[test]
fn retired_read_context_recovers_packet_that_fails_the_new_key() {
    let (mut mt, peer) = transport_with_completed_handshake(SetupRole::Passive);
    // Simulate "a rekey already happened, and a new handshake already
    // completed": `srtp_read` is the *new* key, `retired_srtp_read` is
    // the *old* one, both present at once — the exact window RFC 5764
    // §5.2 describes.
    mt.srtp_read = Some(srtp_reader(&OTHER_MASTER_KEY, &OTHER_MASTER_SALT));
    mt.retired_srtp_read = Some((
        b3_srtp_reader(),
        mt.now_at(test_now()) + RETIRED_KEY_RETENTION,
    ));

    let mut oracle = b3_srtp_context();
    let old_keyed_packet = oracle
        .encrypt_rtp(&rtp_test_packet(0).try_to_bytes().unwrap())
        .unwrap()
        .to_vec();

    let events = mt
        .handle_datagram(peer, &old_keyed_packet, test_now())
        .expect("must recover via the retired context, not error out");
    assert_eq!(events.len(), 1);
    match &events[0] {
        MediaEvent::Rtp(rtp) => assert_eq!(rtp.sequence_number, 0),
        other => panic!("expected MediaEvent::Rtp, got {other:?}"),
    }
}

// -----------------------------------------------------------------------
// DTLS peer-certificate fingerprint verification (RFC 8122 §5, RFC 5764
// §5). These two run the real handshake between two `MediaTransport`s in
// process. They live here rather than in `tests/it/dtls_fingerprint.rs`
// because a certificate is generated inside `MediaTransport::new`, so
// through the public API alone side A can only learn B's fingerprint by
// constructing B — and vice versa, one of them necessarily holds a stale
// value; these tests pre-generate both certificates and build through
// the private `with_certificate`. Everything observable from outside
// (wrong-fingerprint rejection, malformed fingerprints at `new`, the
// address gate) is covered there.
// -----------------------------------------------------------------------

fn reserve_loopback_addr() -> SocketAddr {
    let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let addr = socket.local_addr().unwrap();
    drop(socket);
    addr
}

struct LoopbackPair {
    a: MediaTransport,
    b: MediaTransport,
    a_addr: SocketAddr,
    b_addr: SocketAddr,
}

/// Two transports wired together in-process with each other's genuine
/// fingerprint: A is the DTLS client + ICE controlling agent, B the
/// server + controlled — the same role split as a WHIP publisher facing
/// this crate's passive ingest side. Both certificates are pre-generated
/// so each side can be constructed already holding the other's real
/// digest (the verify closure captures it at construction time).
fn loopback_pair() -> LoopbackPair {
    loopback_pair_with_max_remote(MAX_REMOTE_CANDIDATES)
}

/// Same as [`loopback_pair`], but with both sides'
/// [`MediaTransportBounds::max_remote_candidates`] set to `cap` instead
/// of the default — for tests that need to exhaust a small cap (e.g.
/// the STUN-source-address one below).
/// Build one transport through the private certificate constructor, so a
/// test can pair two sides that already hold each other's genuine
/// fingerprint (impossible through `new`, which generates the
/// certificate internally).
fn transport_with_certificate(
    config: MediaTransportConfig,
    certificate: Certificate,
    cap: usize,
) -> MediaTransport {
    transport_within(
        config,
        certificate,
        MediaTransportBounds {
            max_remote_candidates: cap,
            ..test_bounds()
        },
    )
}

fn transport_within(
    config: MediaTransportConfig,
    certificate: Certificate,
    bounds: MediaTransportBounds,
) -> MediaTransport {
    let digest = parse_fingerprint_value(&config.remote_fingerprint).unwrap();
    MediaTransport::with_certificate(
        config,
        digest,
        certificate,
        test_crypto(),
        test_now(),
        bounds,
    )
    .unwrap()
}

#[test]
fn peer_flight_with_p224_certificate_is_refused_by_curve_name() {
    let local = reserve_loopback_addr();
    let peer = reserve_loopback_addr();
    let cert =
        Certificate::generate_self_signed(vec!["localhost".to_string()], test_crypto().crypto())
            .unwrap();
    let mut transport = transport_with_certificate(
        MediaTransportConfig {
            local_addr: local,
            local_ice_ufrag: "p224a0ufrag".into(),
            local_ice_pwd: "p224a-ice-password-0000000".into(),
            remote_ice_ufrag: "p224b0ufrag".into(),
            remote_ice_pwd: "p224b-ice-password-0000000".into(),
            is_controlling: false,
            local_setup: SetupRole::Active,
            stun_server: None,
            remote_fingerprint: format!("sha-256 {}", "00:".repeat(31) + "00"),
        },
        cert,
        MAX_REMOTE_CANDIDATES,
    );
    transport.selected_pair_addr = Some(peer);
    let flight = super::super::peer_cert::certificate_flight(&test_fixtures::read(
        "webrtc/p224-self-signed.der",
    ));
    let err = transport
        .handle_datagram(peer, &flight, test_now())
        .unwrap_err();
    assert_eq!(
        err,
        Error::Media(MediaError::UnsupportedCertificateCurve {
            curve: "secp224r1".to_string()
        })
    );
}

fn loopback_pair_with_max_remote(cap: usize) -> LoopbackPair {
    loopback_pair_within(MediaTransportBounds {
        max_remote_candidates: cap,
        ..test_bounds()
    })
}

fn loopback_pair_within(bounds: MediaTransportBounds) -> LoopbackPair {
    let a_addr = reserve_loopback_addr();
    let b_addr = reserve_loopback_addr();
    let cert_a =
        Certificate::generate_self_signed(vec!["localhost".to_string()], test_crypto().crypto())
            .unwrap();
    let cert_b =
        Certificate::generate_self_signed(vec!["localhost".to_string()], test_crypto().crypto())
            .unwrap();
    let fp_a = sha256_fingerprint(cert_a.certificate[0].as_ref());
    let fp_b = sha256_fingerprint(cert_b.certificate[0].as_ref());
    let mut a = transport_within(
        MediaTransportConfig {
            local_addr: a_addr,
            local_ice_ufrag: "loopa0ufrag".into(),
            local_ice_pwd: "loopa-ice-password-0000000".into(),
            remote_ice_ufrag: "loopb0ufrag".into(),
            remote_ice_pwd: "loopb-ice-password-0000000".into(),
            is_controlling: true,
            local_setup: SetupRole::Active,
            stun_server: None,
            remote_fingerprint: format!("sha-256 {fp_b}"),
        },
        cert_a,
        bounds,
    );
    let mut b = transport_within(
        MediaTransportConfig {
            local_addr: b_addr,
            local_ice_ufrag: "loopb0ufrag".into(),
            local_ice_pwd: "loopb-ice-password-0000000".into(),
            remote_ice_ufrag: "loopa0ufrag".into(),
            remote_ice_pwd: "loopa-ice-password-0000000".into(),
            is_controlling: false,
            local_setup: SetupRole::Passive,
            stun_server: None,
            remote_fingerprint: format!("sha-256 {fp_a}"),
        },
        cert_b,
        bounds,
    );
    a.add_remote_candidate(&b.local_candidates()[0]).unwrap();
    b.add_remote_candidate(&a.local_candidates()[0]).unwrap();
    LoopbackPair {
        a,
        b,
        a_addr,
        b_addr,
    }
}

/// Pump datagrams between the pair until both report
/// `DtlsHandshakeComplete` (panicking after `budget` of VIRTUAL time),
/// recording every DTLS-band datagram A sent — its first is the
/// ClientHello, reused by the address-gate test.
///
/// No sleeping: when a round makes no progress the virtual clock jumps to
/// the earlier of the two transports' `next_deadline` deadlines and runs
/// `on_deadline` there.
fn pump_until_both_complete(pair: &mut LoopbackPair, budget: Duration) -> Vec<Vec<u8>> {
    let t0 = test_now();
    let mut now = t0;
    let mut a_dtls_datagrams = Vec::new();
    let (mut a_done, mut b_done) = (false, false);
    while now.saturating_duration_since(t0) <= budget && !(a_done && b_done) {
        let mut progressed = false;
        while let Some(dgram) = pair.a.poll_transmit() {
            if dgram.bytes.first().is_some_and(|&b| (20..=63).contains(&b)) {
                a_dtls_datagrams.push(dgram.bytes.clone());
            }
            for event in pair
                .b
                .handle_datagram(pair.a_addr, &dgram.bytes, now)
                .expect("B feed")
            {
                if matches!(event, MediaEvent::DtlsHandshakeComplete) {
                    b_done = true;
                }
            }
            progressed = true;
        }
        while let Some(dgram) = pair.b.poll_transmit() {
            for event in pair
                .a
                .handle_datagram(pair.b_addr, &dgram.bytes, now)
                .expect("A feed")
            {
                if matches!(event, MediaEvent::DtlsHandshakeComplete) {
                    a_done = true;
                }
            }
            progressed = true;
        }
        let both_done = a_done && b_done;
        if !progressed && !both_done {
            // Nothing in flight: jump the virtual clock to whichever
            // transport is due next (at least 1 ms ahead, so the loop
            // always advances).
            let (Some(a_next), Some(b_next)) = (pair.a.next_deadline(), pair.b.next_deadline())
            else {
                break;
            };
            let next = a_next.min(b_next);
            now = pair
                .a
                .stamp_of(next)
                .checked_add(Duration::from_millis(1))
                .map_or_else(|| pair.a.stamp_of(next), |plus| plus.max(now));
            pair.a.on_deadline(now);
            pair.b.on_deadline(now);
        }
    }
    assert!(
        a_done && b_done,
        "two MediaTransports holding each other's real fingerprint must complete the DTLS handshake"
    );
    a_dtls_datagrams
}

#[test]
fn peer_close_notify_ends_the_session_cleanly() {
    let mut pair = loopback_pair();
    pump_until_both_complete(&mut pair, Duration::from_secs(8));

    let now = test_now();
    pair.a.close(now);
    let mut b_events = Vec::new();
    let mut a_events = Vec::new();
    for _ in 0..8 {
        while let Some(d) = pair.a.poll_transmit() {
            b_events.extend(
                pair.b
                    .handle_datagram(pair.a_addr, &d.bytes, now)
                    .expect("a peer's close_notify is not an error"),
            );
        }
        while let Some(d) = pair.b.poll_transmit() {
            if let Ok(events) = pair.a.handle_datagram(pair.b_addr, &d.bytes, now) {
                a_events.extend(events);
            }
        }
    }
    assert!(
        b_events.iter().any(|e| matches!(e, MediaEvent::DtlsClosed)),
        "B must report DtlsClosed: {b_events:?}"
    );
    assert!(matches!(
        pair.b.encrypt_rtp(&rtp_test_packet(1)),
        Err(Error::Media(MediaError::Other(_)))
    ));
    assert!(matches!(
        pair.a.encrypt_rtp(&rtp_test_packet(1)),
        Err(Error::Media(MediaError::Other(_)))
    ));
    assert!(
        !a_events
            .iter()
            .any(|e| matches!(e, MediaEvent::Rtp(_) | MediaEvent::DtlsHandshakeComplete)),
        "{a_events:?}"
    );
}

#[test]
fn a_spoofed_unsupported_curve_flight_after_the_handshake_leaves_the_session_up() {
    let mut pair = loopback_pair();
    pump_until_both_complete(&mut pair, Duration::from_secs(8));

    let flight = super::super::peer_cert::certificate_flight(&test_fixtures::read(
        "webrtc/p224-self-signed.der",
    ));
    let events = pair
        .b
        .handle_datagram(pair.a_addr, &flight, test_now())
        .expect("a plaintext flight after the handshake is ignored, not a teardown");
    assert!(events.is_empty(), "{events:?}");

    let protected = pair.a.encrypt_rtp(&rtp_test_packet(9)).unwrap();
    let events = pair
        .b
        .handle_datagram(pair.a_addr, &protected, test_now())
        .unwrap();
    assert!(
        matches!(&events[..], [MediaEvent::Rtp(rtp)] if rtp.sequence_number == 9),
        "media must still flow after the spoofed flight: {events:?}"
    );
}

#[test]
fn dtls_accepts_matching_fingerprint() {
    let mut pair = loopback_pair();
    pump_until_both_complete(&mut pair, Duration::from_secs(8));

    // The happy path still works end to end: media flows in both
    // directions under the keys the completed handshake installed.
    let protected = pair.a.encrypt_rtp(&rtp_test_packet(7)).unwrap();
    let events = pair
        .b
        .handle_datagram(pair.a_addr, &protected, test_now())
        .unwrap();
    assert!(
        matches!(&events[..], [MediaEvent::Rtp(rtp)] if rtp.sequence_number == 7),
        "B must decrypt A's RTP: {events:?}"
    );

    let protected = pair.b.encrypt_rtp(&rtp_test_packet(8)).unwrap();
    let events = pair
        .a
        .handle_datagram(pair.b_addr, &protected, test_now())
        .unwrap();
    assert!(
        matches!(&events[..], [MediaEvent::Rtp(rtp)] if rtp.sequence_number == 8),
        "A must decrypt B's RTP: {events:?}"
    );
}

fn bye_compound(ssrc: u32) -> rtp_packet::rtcp::CompoundPacket {
    rtp_packet::rtcp::CompoundPacket::new(vec![
        rtp_packet::rtcp::RtcpPacket::SenderReport(rtp_packet::rtcp::SenderReport::new(
            rtp_packet::Ssrc::new(ssrc),
            0,
            0,
            0,
            0,
            0,
            Vec::new(),
        )),
        rtp_packet::rtcp::RtcpPacket::Bye(rtp_packet::rtcp::Bye {
            sources: vec![ssrc],
            reason: None,
            padding: None,
        }),
    ])
    .unwrap()
}

#[test]
fn a_replay_window_below_the_rfc_3711_minimum_is_refused() {
    for window in [0, MIN_REPLAY_WINDOW - 1] {
        let result = MediaTransport::new(
            test_config(SetupRole::Passive),
            test_now(),
            MediaTransportBounds {
                replay_window: window,
                ..test_bounds()
            },
        );
        assert!(
            matches!(
                result,
                Err(Error::Media(MediaError::InvalidBounds {
                    field: "replay_window",
                    ..
                }))
            ),
            "window {window}"
        );
    }
    assert!(
        MediaTransport::new(test_config(SetupRole::Passive), test_now(), test_bounds()).is_ok()
    );
}

#[test]
fn a_replayed_srtp_packet_is_rejected_and_reported() {
    let mut pair = loopback_pair();
    pump_until_both_complete(&mut pair, Duration::from_secs(8));
    let protected = pair.a.encrypt_rtp(&rtp_test_packet(5)).unwrap();
    let first = pair
        .b
        .handle_datagram(pair.a_addr, &protected, test_now())
        .unwrap();
    assert!(matches!(&first[..], [MediaEvent::Rtp(r)] if r.sequence_number == 5));
    let second = pair
        .b
        .handle_datagram(pair.a_addr, &protected, test_now())
        .unwrap();
    assert!(
        matches!(
            &second[..],
            [MediaEvent::AuthFailure { is_rtcp: false, .. }]
        ),
        "a replay must be rejected and reported: {second:?}"
    );
}

#[test]
fn a_replayed_srtcp_bye_is_rejected_and_reported() {
    let mut pair = loopback_pair();
    pump_until_both_complete(&mut pair, Duration::from_secs(8));
    let protected = pair.a.encrypt_rtcp(&bye_compound(7)).unwrap();
    let first = pair
        .b
        .handle_datagram(pair.a_addr, &protected, test_now())
        .unwrap();
    assert!(matches!(&first[..], [MediaEvent::Rtcp(_)]), "{first:?}");
    let second = pair
        .b
        .handle_datagram(pair.a_addr, &protected, test_now())
        .unwrap();
    assert!(
        matches!(&second[..], [MediaEvent::AuthFailure { is_rtcp: true, .. }]),
        "a replayed BYE must be rejected and reported: {second:?}"
    );
}

#[test]
fn srtp_reordered_within_the_window_is_accepted() {
    let mut pair = loopback_pair();
    pump_until_both_complete(&mut pair, Duration::from_secs(8));
    let packets: Vec<Vec<u8>> = (10..20)
        .map(|n| pair.a.encrypt_rtp(&rtp_test_packet(n)).unwrap())
        .collect();
    for index in [9, 0, 5, 3, 8, 1, 7, 2, 6, 4] {
        let events = pair
            .b
            .handle_datagram(pair.a_addr, &packets[index], test_now())
            .unwrap();
        assert!(
            matches!(&events[..], [MediaEvent::Rtp(_)]),
            "packet {index} reordered inside the window must be accepted: {events:?}"
        );
    }
}

#[test]
fn media_from_an_unselected_address_is_dropped_and_reported() {
    let mut pair = loopback_pair();
    pump_until_both_complete(&mut pair, Duration::from_secs(8));
    let intruder: SocketAddr = "127.0.0.1:59998".parse().unwrap();
    let protected = pair.a.encrypt_rtp(&rtp_test_packet(5)).unwrap();
    let events = pair
        .b
        .handle_datagram(intruder, &protected, test_now())
        .unwrap();
    assert!(
        matches!(&events[..], [MediaEvent::UnselectedSource { addr }] if *addr == intruder),
        "{events:?}"
    );
    let events = pair
        .b
        .handle_datagram(pair.a_addr, &protected, test_now())
        .unwrap();
    assert!(
        matches!(&events[..], [MediaEvent::Rtp(r)] if r.sequence_number == 5),
        "the dropped copy must not have consumed the replay slot: {events:?}"
    );
}

/// ICE restart mid-session (RFC 8445 §9): both sides install new
/// credentials, ICE re-nominates a pair under them, and the DTLS/SRTP
/// session is untouched — no new handshake, the same keys keep decrypting
/// in both directions, before, during and after the restart.
#[test]
fn ice_restart_renominates_a_pair_and_keeps_the_dtls_srtp_session() {
    let mut pair = loopback_pair();
    pump_until_both_complete(&mut pair, Duration::from_secs(8));
    let before = pair.a.encrypt_rtp(&rtp_test_packet(1)).unwrap();

    let t0 = test_now();
    let (a_u, a_p) = ("newa0ufrag", "newa-ice-password-0000000");
    let (b_u, b_p) = ("newb0ufrag", "newb-ice-password-0000000");
    pair.a.restart_ice(a_u, a_p, b_u, b_p, t0).unwrap();
    pair.b.restart_ice(b_u, b_p, a_u, a_p, t0).unwrap();
    assert_eq!(
        pair.a.check_targets, 1,
        "the budget is the session's and goes on over a restart"
    );
    let (cand_a, cand_b) = (
        pair.a.local_candidates()[0].clone(),
        pair.b.local_candidates()[0].clone(),
    );
    pair.a.add_remote_candidate(&cand_b).unwrap();
    pair.b.add_remote_candidate(&cand_a).unwrap();

    // Pump on virtual time until each side reports ICE connected again.
    let mut now = t0;
    let (mut a_ice, mut b_ice) = (false, false);
    while now.saturating_duration_since(t0) <= Duration::from_secs(8) && !(a_ice && b_ice) {
        let mut progressed = false;
        while let Some(d) = pair.a.poll_transmit() {
            for e in pair.b.handle_datagram(pair.a_addr, &d.bytes, now).unwrap() {
                assert!(
                    !matches!(e, MediaEvent::DtlsHandshakeComplete),
                    "no new handshake"
                );
                b_ice |= matches!(&e, MediaEvent::IceStateChanged(s) if *s == IceConnectionState::Connected);
            }
            progressed = true;
        }
        while let Some(d) = pair.b.poll_transmit() {
            for e in pair.a.handle_datagram(pair.b_addr, &d.bytes, now).unwrap() {
                assert!(
                    !matches!(e, MediaEvent::DtlsHandshakeComplete),
                    "no new handshake"
                );
                a_ice |= matches!(&e, MediaEvent::IceStateChanged(s) if *s == IceConnectionState::Connected);
            }
            progressed = true;
        }
        if !(progressed || a_ice && b_ice) {
            let (Some(a_next), Some(b_next)) = (pair.a.next_deadline(), pair.b.next_deadline())
            else {
                panic!("a pending timer while checking");
            };
            let next = pair
                .a
                .stamp_of(a_next.min(b_next))
                .checked_add(Duration::from_millis(1))
                .map_or(now, |plus| plus.max(now));
            now = next;
            a_ice |= pair
                .a
                .on_deadline(now)
                .iter()
                .any(|e| matches!(e, MediaEvent::IceStateChanged(s) if *s == IceConnectionState::Connected));
            b_ice |= pair
                .b
                .on_deadline(now)
                .iter()
                .any(|e| matches!(e, MediaEvent::IceStateChanged(s) if *s == IceConnectionState::Connected));
        }
    }
    assert!(
        a_ice && b_ice,
        "ICE must reconnect under the new credentials"
    );

    // The pre-restart ciphertext still decrypts (same SRTP session), and
    // fresh media flows both ways.
    let events = pair.b.handle_datagram(pair.a_addr, &before, now).unwrap();
    assert!(
        matches!(&events[..], [MediaEvent::Rtp(r)] if r.sequence_number == 1),
        "{events:?}"
    );
    let p = pair.a.encrypt_rtp(&rtp_test_packet(2)).unwrap();
    let events = pair.b.handle_datagram(pair.a_addr, &p, now).unwrap();
    assert!(
        matches!(&events[..], [MediaEvent::Rtp(r)] if r.sequence_number == 2),
        "{events:?}"
    );
    let p = pair.b.encrypt_rtp(&rtp_test_packet(3)).unwrap();
    let events = pair.a.handle_datagram(pair.b_addr, &p, now).unwrap();
    assert!(
        matches!(&events[..], [MediaEvent::Rtp(r)] if r.sequence_number == 3),
        "{events:?}"
    );

    // Credentials too short for RFC 8445 §5.4 are refused, state intact.
    assert!(matches!(
        pair.a.restart_ice("x", "y", b_u, b_p, now),
        Err(Error::Media(MediaError::Other(_)))
    ));
    assert!(matches!(
        pair.a.restart_ice(a_u, a_p, "", b_p, now),
        Err(Error::Media(MediaError::Other(_)))
    ));
}

/// The selected pair moves to a new remote address (an ICE restart after a network change)
/// while a DTLS association is live: the association continues at the new address with no
/// second handshake, media flows both ways, and a later close_notify still reaches the peer.
#[test]
fn a_pair_change_to_a_new_address_continues_the_dtls_association() {
    let mut pair = loopback_pair();
    pump_until_both_complete(&mut pair, Duration::from_secs(8));
    let a_new: SocketAddr = "127.0.0.1:58001".parse().unwrap();
    let b_new: SocketAddr = "127.0.0.1:58002".parse().unwrap();
    let now = test_now();
    pair.a.on_pair_selected(pair.a.now_at(now), b_new).unwrap();
    pair.b.on_pair_selected(pair.b.now_at(now), a_new).unwrap();

    let mut flights = 0;
    let mut a_events = Vec::new();
    let mut b_events = Vec::new();
    for _ in 0..4 {
        while let Some(d) = pair.a.poll_transmit() {
            assert_eq!(d.peer, b_new, "A's datagrams follow the selected pair");
            flights += 1;
            b_events.extend(
                pair.b
                    .handle_datagram(a_new, &d.bytes, now)
                    .expect("B must not error on the moved association"),
            );
        }
        while let Some(d) = pair.b.poll_transmit() {
            assert_eq!(d.peer, a_new, "B's datagrams follow the selected pair");
            flights += 1;
            a_events.extend(
                pair.a
                    .handle_datagram(b_new, &d.bytes, now)
                    .expect("A must not error on the moved association"),
            );
        }
    }
    assert_eq!(flights, 0, "no second handshake is started");
    assert!(a_events.is_empty() && b_events.is_empty());

    let p = pair.a.encrypt_rtp(&rtp_test_packet(40)).unwrap();
    let events = pair.b.handle_datagram(a_new, &p, now).unwrap();
    assert!(
        matches!(&events[..], [MediaEvent::Rtp(r)] if r.sequence_number == 40),
        "{events:?}"
    );
    let p = pair.b.encrypt_rtp(&rtp_test_packet(41)).unwrap();
    let events = pair.a.handle_datagram(b_new, &p, now).unwrap();
    assert!(
        matches!(&events[..], [MediaEvent::Rtp(r)] if r.sequence_number == 41),
        "{events:?}"
    );

    pair.a.close(now);
    let mut closed = false;
    while let Some(d) = pair.a.poll_transmit() {
        assert_eq!(d.peer, b_new);
        closed |= pair
            .b
            .handle_datagram(a_new, &d.bytes, now)
            .unwrap()
            .iter()
            .any(|e| matches!(e, MediaEvent::DtlsClosed));
    }
    assert!(
        closed,
        "close_notify must reach the peer at its new address"
    );
}

fn bad_dtls_records() -> Vec<Vec<u8>> {
    let mut records = Vec::new();
    for content_type in [20u8, 21, 22, 23, 63] {
        records.push(vec![
            content_type,
            0xFE,
            0xFD,
            0,
            1,
            0,
            0,
            0,
            0,
            0,
            9,
            0,
            3,
            1,
            2,
            3,
        ]);
        records.push(vec![content_type, 0xFE, 0xFD]);
        records.push(vec![content_type; 40]);
    }
    records
}

/// A malformed record from the selected address is discarded (RFC 6347 §4.1.2.7) and
/// counted; the association survives and media still flows.
#[test]
fn bad_dtls_records_are_discarded_not_a_teardown() {
    let mut pair = loopback_pair();
    pump_until_both_complete(&mut pair, Duration::from_secs(8));
    for record in bad_dtls_records() {
        let events = pair
            .b
            .handle_datagram(pair.a_addr, &record, test_now())
            .unwrap_or_else(|e| panic!("record {record:02x?} ended the session: {e}"));
        assert!(
            events.iter().all(|e| !matches!(e, MediaEvent::DtlsClosed)),
            "{events:?}"
        );
    }
    let protected = pair.a.encrypt_rtp(&rtp_test_packet(60)).unwrap();
    let events = pair
        .b
        .handle_datagram(pair.a_addr, &protected, test_now())
        .unwrap();
    assert!(
        matches!(&events[..], [MediaEvent::Rtp(r)] if r.sequence_number == 60),
        "{events:?}"
    );
}

#[test]
fn bad_dtls_records_past_the_callers_bound_end_the_association() {
    let mut pair = loopback_pair();
    pump_until_both_complete(&mut pair, Duration::from_secs(8));
    let record = [20u8, 0xFE, 0xFD];
    for consecutive in 1..=pair.b.max_consecutive_bad_dtls_records {
        let events = pair
            .b
            .handle_datagram(pair.a_addr, &record, test_now())
            .expect("within the bound a bad record is discarded");
        assert!(
            matches!(
                &events[..],
                [MediaEvent::DtlsRecordDiscarded { consecutive: n, .. }] if *n == consecutive
            ),
            "{events:?}"
        );
    }
    assert!(
        pair.b
            .handle_datagram(pair.a_addr, &record, test_now())
            .is_err(),
        "one past the bound gives the association up"
    );
}

/// Audit-22 #3004: an ICE restart with only one of the peer's new
/// credentials supplied is refused *before* anything is installed. Bite
/// test: weakening the guard's `||` to `&&` accepts a call with one empty
/// credential, and the local credentials then change (a restart the peer
/// never agreed to).
#[test]
fn ice_restart_refuses_a_half_supplied_remote_credential() {
    let mut transport =
        MediaTransport::new(test_config(SetupRole::Passive), test_now(), test_bounds()).unwrap();
    let local_ufrag = transport.ice.get_local_credentials().ufrag.clone();
    let local_pwd = transport.ice.get_local_credentials().pwd.clone();
    let remote_ufrag = transport
        .ice
        .get_remote_credentials()
        .unwrap()
        .ufrag
        .clone();
    let remote_pwd = transport.ice.get_remote_credentials().unwrap().pwd.clone();

    let (new_ufrag, new_pwd) = ("restart0ufrag", "restart-ice-password-00000");
    for (peer_ufrag, peer_pwd) in [("", new_pwd), (new_ufrag, "")] {
        let result = transport.restart_ice(new_ufrag, new_pwd, peer_ufrag, peer_pwd, test_now());
        assert!(
            matches!(result, Err(Error::Media(MediaError::Other(_)))),
            "({peer_ufrag:?}, {peer_pwd:?}) must be refused: {result:?}"
        );
        let local = transport.ice.get_local_credentials();
        assert_eq!(
            (local.ufrag.as_str(), local.pwd.as_str()),
            (local_ufrag.as_str(), local_pwd.as_str())
        );
        let remote = transport.ice.get_remote_credentials().unwrap();
        assert_eq!(
            (remote.ufrag.as_str(), remote.pwd.as_str()),
            (remote_ufrag.as_str(), remote_pwd.as_str())
        );
    }
}

#[test]
fn dtls_from_non_selected_address_is_ignored() {
    let mut pair = loopback_pair();
    let a_dtls_datagrams = pump_until_both_complete(&mut pair, Duration::from_secs(8));
    assert!(!a_dtls_datagrams.is_empty());
    let intruder_addr: SocketAddr = "127.0.0.1:59999".parse().unwrap();

    // A DTLS ClientHello from an address that is not the selected ICE
    // pair's produces no event, and nothing is ever sent back to it.
    let events = pair
        .a
        .handle_datagram(intruder_addr, &a_dtls_datagrams[0], test_now())
        .unwrap();
    assert!(
        events.is_empty(),
        "DTLS from a non-selected address must produce no events"
    );
    while let Some(dgram) = pair.a.poll_transmit() {
        assert_ne!(
            dgram.peer, intruder_addr,
            "must not answer DTLS at a non-selected address"
        );
    }

    // The SRTP keys are unchanged: the real peer's media still decrypts.
    let protected = pair.b.encrypt_rtp(&rtp_test_packet(9)).unwrap();
    let events = pair
        .a
        .handle_datagram(pair.b_addr, &protected, test_now())
        .unwrap();
    assert!(
        matches!(&events[..], [MediaEvent::Rtp(rtp)] if rtp.sequence_number == 9),
        "media from the real peer must still decrypt afterwards: {events:?}"
    );

    // And before any pair is selected at all, DTLS datagrams are dropped
    // too — a fresh transport never even starts an association.
    let mut fresh =
        MediaTransport::new(test_config(SetupRole::Passive), test_now(), test_bounds()).unwrap();
    let events = fresh
        .handle_datagram(pair.b_addr, &a_dtls_datagrams[0], test_now())
        .unwrap();
    assert!(events.is_empty());
    while let Some(dgram) = fresh.poll_transmit() {
        assert_ne!(
            dgram.peer, pair.b_addr,
            "no association may start before ICE selects a pair"
        );
    }
}

/// Audit-22 #3002: the installed-keys guard in
/// [`MediaTransport::on_dtls_handshake_complete`]. A second DTLS
/// association that presents the peer's genuine certificate (so the
/// RFC 8122 §5 fingerprint check passes) but completes from a different
/// 5-tuple must be refused, and the original SRTP keys must keep
/// decrypting. The second association is driven through the endpoint
/// directly: [`MediaTransport::handle_datagram`] maps every datagram from
/// the selected pair onto the live association, so no datagram can open
/// another one. Bite test: flipping the guard's `!=` to `==` lets the
/// second association install its keys, after which the real peer's
/// media no longer unprotects.
#[test]
fn a_second_dtls_handshake_from_another_address_cannot_replace_srtp_keys() {
    let a_addr = reserve_loopback_addr();
    let b_addr = reserve_loopback_addr();
    let d_addr = reserve_loopback_addr();
    let cert_a =
        Certificate::generate_self_signed(vec!["localhost".to_string()], test_crypto().crypto())
            .unwrap();
    let cert_b =
        Certificate::generate_self_signed(vec!["localhost".to_string()], test_crypto().crypto())
            .unwrap();
    let fp_a = sha256_fingerprint(cert_a.certificate[0].as_ref());
    let fp_b = sha256_fingerprint(cert_b.certificate[0].as_ref());

    let mut pair = LoopbackPair {
        a: transport_with_certificate(
            MediaTransportConfig {
                local_addr: a_addr,
                local_ice_ufrag: "guarda0ufrag".into(),
                local_ice_pwd: "guarda-ice-password-0000000".into(),
                remote_ice_ufrag: "guardb0ufrag".into(),
                remote_ice_pwd: "guardb-ice-password-0000000".into(),
                is_controlling: true,
                local_setup: SetupRole::Active,
                stun_server: None,
                remote_fingerprint: format!("sha-256 {fp_b}"),
            },
            cert_a,
            MAX_REMOTE_CANDIDATES,
        ),
        b: transport_with_certificate(
            MediaTransportConfig {
                local_addr: b_addr,
                local_ice_ufrag: "guardb0ufrag".into(),
                local_ice_pwd: "guardb-ice-password-0000000".into(),
                remote_ice_ufrag: "guarda0ufrag".into(),
                remote_ice_pwd: "guarda-ice-password-0000000".into(),
                is_controlling: false,
                local_setup: SetupRole::Passive,
                stun_server: None,
                remote_fingerprint: format!("sha-256 {fp_a}"),
            },
            cert_b.clone(),
            MAX_REMOTE_CANDIDATES,
        ),
        a_addr,
        b_addr,
    };
    pair.a
        .add_remote_candidate(&pair.b.local_candidates()[0])
        .unwrap();
    pair.b
        .add_remote_candidate(&pair.a.local_candidates()[0])
        .unwrap();
    pump_until_both_complete(&mut pair, Duration::from_secs(8));

    // The second association holds B's certificate (a relay, or the same
    // host reached on another port) but sits at a different address.
    let mut second = transport_with_certificate(
        MediaTransportConfig {
            local_addr: d_addr,
            local_ice_ufrag: "guardb1ufrag".into(),
            local_ice_pwd: "guardb-ice-password-1111111".into(),
            remote_ice_ufrag: "guarda0ufrag".into(),
            remote_ice_pwd: "guarda-ice-password-0000000".into(),
            is_controlling: false,
            local_setup: SetupRole::Passive,
            stun_server: None,
            remote_fingerprint: format!("sha-256 {fp_a}"),
        },
        cert_b,
        MAX_REMOTE_CANDIDATES,
    );

    // ICE has re-nominated the second 5-tuple on both sides; DTLS follows
    // the selected pair (`handle_dtls_datagram`'s address gate), and this
    // side (Active) dials the handshake.
    pair.a.selected_pair_addr = Some(d_addr);
    second.selected_pair_addr = Some(a_addr);
    let start = test_now();
    pair.a
        .maybe_start_active_dtls(pair.a.now_at(start), d_addr)
        .unwrap();

    let mut now = start;
    let mut guard_error = None;
    let mut second_done = false;
    while now.saturating_duration_since(start) <= Duration::from_secs(8)
        && guard_error.is_none()
        && !second_done
    {
        let mut progressed = false;
        while let Some(dgram) = pair.a.poll_transmit() {
            if dgram.peer != d_addr {
                continue;
            }
            match second.handle_datagram(a_addr, &dgram.bytes, now) {
                Ok(events) => {
                    second_done |= events
                        .iter()
                        .any(|e| matches!(e, MediaEvent::DtlsHandshakeComplete));
                }
                Err(_) => second_done = true,
            }
            progressed = true;
        }
        while let Some(dgram) = second.poll_transmit() {
            let read = pair
                .a
                .dtls
                .read(
                    pair.a.now_at(now),
                    d_addr,
                    None::<EcnCodepoint>,
                    BytesMut::from(&dgram.bytes[..]),
                )
                .expect("the second association reads its peer's flight");
            if read
                .iter()
                .any(|e| matches!(e, EndpointEvent::HandshakeComplete))
            {
                guard_error = pair.a.on_dtls_handshake_complete(d_addr).err();
                break;
            }
            progressed = true;
        }
        if guard_error.is_some() || second_done {
            break;
        }
        if !progressed {
            let (Some(a_next), Some(d_next)) = (pair.a.next_deadline(), second.next_deadline())
            else {
                break;
            };
            let next = a_next.min(d_next);
            now = pair
                .a
                .stamp_of(next)
                .checked_add(Duration::from_millis(1))
                .map_or_else(|| pair.a.stamp_of(next), |plus| plus.max(now));
            pair.a.on_deadline(now);
            second.on_deadline(now);
        }
    }

    let err = guard_error.expect(
        "a second DTLS association completing from another address must be refused, \
         not install its keys",
    );
    let message = format!("{err}");
    assert!(
        message.contains("ignoring dtls handshake completed"),
        "unexpected refusal: {message}"
    );

    // The original association's keys are untouched: B's media still
    // unprotects under them once the original pair is selected again.
    pair.a.selected_pair_addr = Some(b_addr);
    let protected = pair.b.encrypt_rtp(&rtp_test_packet(12)).unwrap();
    let events = pair
        .a
        .handle_datagram(b_addr, &protected, test_now())
        .unwrap();
    assert!(
        matches!(&events[..], [MediaEvent::Rtp(rtp)] if rtp.sequence_number == 12),
        "the original peer's SRTP keys must survive a second association: {events:?}"
    );
}

// -----------------------------------------------------------------------
// Remote-candidate cap vs. `rtc-ice`'s own peer-reflexive candidate
// creation. RFC 8445 §19.5.1 / §6.1.2.5: `rtc-ice` 0.20.0 authenticates
// (USERNAME + MESSAGE-INTEGRITY) and admits a STUN Binding Request from
// *any* source address, creating a new peer-reflexive remote candidate
// for one it doesn't already recognize — entirely bypassing
// `add_remote_candidate`'s own cap, since that method is never called
// for it. The untrusted peer (any WHEP viewer) already knows
// ice-ufrag/ice-pwd from the negotiated SDP, so it can authenticate as
// many requests as it likes from as many source ports as it likes.
// -----------------------------------------------------------------------

/// Build an authenticated STUN Binding Request (RFC 8489 §7.3, class
/// `CLASS_REQUEST`) exactly as `rtc-ice`'s own inbound check
/// (`agent::mod::handle_inbound`'s `assert_inbound_username` /
/// `assert_inbound_message_integrity`) verifies one: USERNAME
/// `"{local_ufrag}:{remote_ufrag}"` (the receiving side's own ufrag,
/// then the ufrag it was configured to expect from its peer) and
/// MESSAGE-INTEGRITY keyed with the receiving side's local ICE
/// password — the two credentials an SDP-holding peer already has.
fn authenticated_binding_request(
    local_ufrag: &str,
    remote_ufrag: &str,
    local_pwd: &str,
) -> Vec<u8> {
    authenticated_stun(
        rtc_stun::message::BINDING_REQUEST,
        &format!("{local_ufrag}:{remote_ufrag}"),
        local_pwd,
    )
}

/// A STUN message of `msg_type` carrying a valid USERNAME and a
/// MESSAGE-INTEGRITY keyed with `pwd` (RFC 8489 §14.5 / §14.9).
fn authenticated_stun(
    msg_type: rtc_stun::message::MessageType,
    username: &str,
    pwd: &str,
) -> Vec<u8> {
    use rtc_stun::attributes::ATTR_USERNAME;
    use rtc_stun::fingerprint::FINGERPRINT;
    use rtc_stun::integrity::MessageIntegrity;
    use rtc_stun::message::{Message, TransactionId};
    use rtc_stun::textattrs::Username;

    let crypto = test_crypto();
    let mut msg = Message::new();
    msg.build(&[
        Box::new(msg_type),
        Box::new(TransactionId::new()),
        Box::new(Username::new(ATTR_USERNAME, username.to_string())),
        Box::new(MessageIntegrity::new_short_term_integrity_with_provider(
            pwd.to_string(),
            crypto.crypto(),
        )),
        Box::new(FINGERPRINT),
    ])
    .expect("build authenticated stun message");
    msg.raw
}

/// Audit-22 #3004: `check_is_authenticated` decides whether a datagram
/// from a new source address may bind this session's 5-tuple, so it must
/// insist on all three of: a well-formed STUN message, the Binding
/// method, and the request class. Bite test: weakening the `||` chain to
/// `&&` lets a Binding *response* or a TURN Allocate request carrying
/// valid credentials through — and a peer that can answer a check (or
/// ask for an allocation) never proved it is the ICE peer.
#[test]
fn stun_authentication_accepts_only_an_authenticated_binding_request() {
    use rtc_stun::message::{BINDING_SUCCESS, CLASS_REQUEST, METHOD_ALLOCATE, MessageType};

    let transport =
        MediaTransport::new(test_config(SetupRole::Passive), test_now(), test_bounds()).unwrap();
    let username = "localufrag0:remoteufrag0";
    let pwd = "localicepassword1234567";

    let request = authenticated_stun(rtc_stun::message::BINDING_REQUEST, username, pwd);
    assert!(transport.check_is_authenticated(&request));

    assert!(
        !transport.check_is_authenticated(&request[..12]),
        "a truncated datagram is not a STUN message"
    );
    assert!(
        !transport.check_is_authenticated(&authenticated_stun(BINDING_SUCCESS, username, pwd)),
        "a Binding response is not a request the peer sent"
    );
    assert!(
        !transport.check_is_authenticated(&authenticated_stun(
            MessageType {
                method: METHOD_ALLOCATE,
                class: CLASS_REQUEST,
            },
            username,
            pwd,
        )),
        "an Allocate request is not a connectivity check"
    );
}

#[test]
fn stun_from_new_addresses_is_capped_and_original_peer_still_flows() {
    // Bite test: run this against the unfixed code (no
    // `known_remote_addrs` gate in `handle_stun_datagram`) and it fails.
    // `pair.b.ice.get_remote_candidates_stats(test_now())` is `rtc-ice`'s own
    // public stats accessor — it walks the agent's private
    // `remote_candidates` list directly, so it observes the *real*
    // peer-reflexive-candidate growth this fix is supposed to stop, not
    // just this crate's own bookkeeping. Pre-fix, this reached 11 (1
    // explicit + 10 authenticated peer-reflexive admissions), not
    // `small_cap`.
    let small_cap = 3;
    let mut pair = loopback_pair_with_max_remote(small_cap);
    pump_until_both_complete(&mut pair, Duration::from_secs(8));

    // B already knows exactly one remote candidate (A's host address,
    // added by `loopback_pair_with_max_remote`).
    assert_eq!(
        pair.b
            .ice
            .get_remote_candidates_stats(pair.b.now_at(test_now()))
            .len(),
        1
    );
    assert_eq!(pair.b.known_remote_addrs.len(), 1);

    // Any WHEP viewer already knows B's ufrag/pwd (both are plain SDP
    // attributes) and B's expected remote ufrag (ditto) — but not a real
    // ICE candidate address: ten new local UDP sockets stand in for ten
    // distinct, never-negotiated source ports.
    let new_source_request =
        authenticated_binding_request("loopb0ufrag", "loopa0ufrag", "loopb-ice-password-0000000");
    for _ in 0..10 {
        let new_source_addr = reserve_loopback_addr();
        pair.b
            .handle_datagram(new_source_addr, &new_source_request, test_now())
            .expect("a capped-and-dropped datagram must not error");
    }

    let remote_candidates = pair
        .b
        .ice
        .get_remote_candidates_stats(pair.b.now_at(test_now()))
        .len();
    assert!(
        remote_candidates <= small_cap,
        "at most {small_cap} remote candidates may ever be tracked by the agent, got {remote_candidates}"
    );
    assert!(
        pair.b.known_remote_addrs.len() <= small_cap,
        "at most {small_cap} remote candidates may ever be tracked, got {}",
        pair.b.known_remote_addrs.len()
    );

    // Media from the original, legitimate peer must still flow — the
    // cap must reject only the new/unauthorized addresses, not disturb
    // the already-established session.
    let protected = pair.a.encrypt_rtp(&rtp_test_packet(42)).unwrap();
    let events = pair
        .b
        .handle_datagram(pair.a_addr, &protected, test_now())
        .unwrap();
    assert!(
        matches!(&events[..], [MediaEvent::Rtp(rtp)] if rtp.sequence_number == 42),
        "original peer's media must still flow after the flood of new-source requests: {events:?}"
    );
}

/// A STUN Binding Request with neither `USERNAME` nor `MESSAGE-INTEGRITY`:
/// the "first byte 0/1 suffices" datagram any host able to reach the media
/// port can send.
fn unauthenticated_binding_request() -> Vec<u8> {
    use rtc_stun::fingerprint::FINGERPRINT;
    use rtc_stun::message::{BINDING_REQUEST, Message, TransactionId};

    let mut msg = Message::new();
    msg.build(&[
        Box::new(BINDING_REQUEST),
        Box::new(TransactionId::new()),
        Box::new(FINGERPRINT),
    ])
    .expect("build unauthenticated stun binding request");
    msg.raw
}

/// Audit 20 finding 11: a source address may only consume the
/// [`MAX_REMOTE_CANDIDATES`] budget once its check is authenticated, so
/// junk or spoofed STUN cannot crowd out the peer's own peer-reflexive
/// address. Bite test: pre-fix the insert preceded the ICE agent's
/// USERNAME + MESSAGE-INTEGRITY checks, so the flood exhausted the cap and
/// the peer's genuine check from a new address was dropped.
#[test]
fn unauthenticated_stun_from_new_addresses_does_not_consume_the_cap() {
    let small_cap = 3;
    let mut pair = loopback_pair_with_max_remote(small_cap);
    pump_until_both_complete(&mut pair, Duration::from_secs(8));
    assert_eq!(pair.b.known_remote_addrs.len(), 1);

    // A bare check names no session, and one naming B's real ufrags still
    // cannot carry a MESSAGE-INTEGRITY the peer alone can compute.
    let bare = unauthenticated_binding_request();
    let spoofed =
        authenticated_binding_request("loopb0ufrag", "loopa0ufrag", "wrong-ice-password-00000000");
    for _ in 0..small_cap {
        let _ = pair
            .b
            .handle_datagram(reserve_loopback_addr(), &bare, test_now());
        let _ = pair
            .b
            .handle_datagram(reserve_loopback_addr(), &spoofed, test_now());
    }
    assert_eq!(
        pair.b.known_remote_addrs.len(),
        1,
        "an unauthenticated check must not consume a remote-address slot"
    );

    let genuine =
        authenticated_binding_request("loopb0ufrag", "loopa0ufrag", "loopb-ice-password-0000000");
    let new_peer_addr = reserve_loopback_addr();
    pair.b
        .handle_datagram(new_peer_addr, &genuine, test_now())
        .expect("the peer's authenticated check must be accepted");
    assert!(
        pair.b.known_remote_addrs.contains(&new_peer_addr),
        "the peer's genuine check from a new address must still be admitted"
    );
}

/// Every datagram `transport` sends while its timers run for `span`, with nobody answering.
fn unanswered_datagrams(
    transport: &mut MediaTransport,
    from: stage::Instant,
    span: Duration,
) -> Vec<Datagram> {
    let end = from.checked_add(span).unwrap();
    let mut sent = Vec::new();
    let mut now = from;
    loop {
        while let Some(datagram) = transport.poll_transmit() {
            sent.push(datagram);
        }
        let Some(due) = transport.next_deadline().map(|at| transport.stamp_of(at)) else {
            return sent;
        };
        now = due.max(now.checked_add(Duration::from_millis(1)).unwrap());
        if now > end {
            return sent;
        }
        transport.on_deadline(now);
    }
}

fn reflexive_line(index: usize, target: SocketAddr) -> String {
    format!(
        "{index} 1 udp 1 {} {} typ srflx raddr 9.9.9.9 rport {}",
        target.ip(),
        target.port(),
        index + 1
    )
}

const VICTIM: &str = "203.0.113.5:4000";

/// #5184: candidates that name one address in many ways are one check target.
#[test]
fn a_hundred_candidates_naming_one_address_are_checked_as_one() {
    let victim: SocketAddr = VICTIM.parse().unwrap();
    let checks_for = |candidates: usize| {
        let mut transport =
            MediaTransport::new(test_config(SetupRole::Passive), test_now(), test_bounds())
                .unwrap();
        for i in 0..candidates {
            transport
                .add_remote_candidate(&reflexive_line(i, victim))
                .expect("a repeated address is not an error");
        }
        let sent = unanswered_datagrams(&mut transport, test_now(), Duration::from_secs(60));
        assert!(sent.iter().all(|d| d.peer == victim));
        sent.len()
    };
    let one = checks_for(1);
    assert!(one > 0);
    assert_eq!(checks_for(MAX_REMOTE_CANDIDATES), one);
}

/// #5184: an ICE restart does not give the peer new check targets to spend.
#[test]
fn restarts_share_one_budget_of_check_targets() {
    let mut transport =
        MediaTransport::new(test_config(SetupRole::Passive), test_now(), test_bounds()).unwrap();
    let mut targets = 0;
    let mut now = test_now();
    for restart in 0..20 {
        for port in 0..50u16 {
            let victim = SocketAddr::from(([203, 0, 113, 5], 4000 + port));
            let _ = transport.add_remote_candidate(&reflexive_line(usize::from(port), victim));
        }
        let sent = unanswered_datagrams(&mut transport, now, Duration::from_secs(5));
        targets += sent.iter().map(|d| d.peer).collect::<HashSet<_>>().len();
        now = now.checked_add(Duration::from_secs(5)).unwrap();
        transport
            .restart_ice(
                &format!("local{restart:04}"),
                "localicepassword1234567",
                &format!("remote{restart:04}"),
                "remoteicepassword123456",
                now,
            )
            .unwrap();
    }
    assert_eq!(targets, MAX_REMOTE_CANDIDATES);
}

/// #5184: RFC 8839 section 5.4 ends an ICE credential at 256 characters.
#[test]
fn remote_credentials_over_the_grammar_are_refused() {
    let build = |ufrag: usize, pwd: usize| {
        let mut config = test_config(SetupRole::Passive);
        config.remote_ice_ufrag = "u".repeat(ufrag);
        config.remote_ice_pwd = "p".repeat(pwd);
        MediaTransport::new(config, test_now(), test_bounds())
    };
    assert!(build(257, 24).is_err());
    assert!(build(4, 257).is_err());
    let mut transport = build(256, 256).expect("the longest the grammar allows");
    let mut restart = |ufrag: usize, pwd: usize| {
        transport.restart_ice(
            "localufrag1",
            "localicepassword1234567",
            &"u".repeat(ufrag),
            &"p".repeat(pwd),
            test_now(),
        )
    };
    assert!(restart(257, 24).is_err());
    assert!(restart(4, 257).is_err());
    assert!(restart(256, 256).is_ok());
}

/// What a browser signals for one generation: IPv4 and IPv6 host candidates of two interfaces on
/// one network with their TCP twins, a stable and a temporary IPv6 address each, reflexive ones of
/// two STUN servers through a NAT that gives each its own port, and the relays of one TURN server
/// reached over UDP, TCP and TLS from both interfaces. `works` is where the peer really is: the
/// last relay, or a host address.
fn browser_candidates(generation: u16, works: SocketAddr) -> Vec<String> {
    let port = |base: u16, n: u16| base + generation * 100 + n;
    let mut lines = Vec::new();
    for interface in 0..2u16 {
        let host = port(40_000, interface);
        lines.push(format!(
            "1 1 udp 2122260223 192.0.2.{} {host} typ host",
            interface + 1
        ));
        lines.push(format!(
            "2 1 tcp 1518280447 192.0.2.{} 9 typ host tcptype active",
            interface + 1
        ));
        for suffix in ["a", "b"] {
            lines.push(format!(
                "3 1 udp 2122262783 2001:db8::{suffix}{interface} {host} typ host"
            ));
            lines.push(format!(
                "4 1 tcp 1518283007 2001:db8::{suffix}{interface} 9 typ host tcptype active"
            ));
        }
        for stun in 0..2u16 {
            let mapped = port(50_000, 2 * interface + stun);
            lines.push(format!(
                "5 1 udp 1686052607 198.51.100.1 {mapped} typ srflx raddr 192.0.2.1 rport {host}"
            ));
        }
        for transport in 0..3u16 {
            let relayed = port(55_000, 3 * interface + transport);
            lines.push(format!(
                "6 1 udp 41885439 {TURN} {relayed} typ relay raddr 198.51.100.1 rport {host}"
            ));
        }
    }
    if works.ip().to_string() == TURN {
        lines.pop();
    }
    lines.push(format!(
        "7 1 udp 41885438 {} {} typ relay raddr 198.51.100.1 rport 1",
        works.ip(),
        works.port()
    ));
    lines
}

const TURN: &str = "198.51.100.9";

/// The bounds a server runs with.
fn server_bounds() -> MediaTransportBounds {
    MediaTransportBounds::for_profile(broadcast_core::Profile::Server, Instant::now())
}

/// A browser connects under a server's bounds and then changes network `changes` times, each
/// time reachable at `works`.
fn browser_session(changes: u16, works: fn(u16) -> SocketAddr) {
    let mut pair = loopback_pair_within(server_bounds());
    pair.a_addr = works(0);
    for line in browser_candidates(0, pair.a_addr) {
        pair.b.add_remote_candidate(&line).unwrap();
    }
    pump_until_both_complete(&mut pair, Duration::from_secs(8));
    assert_eq!(pair.b.selected_remote_addr(), Some(pair.a_addr));
    let mut now = test_now();
    for generation in 1..=changes {
        pair.a_addr = works(generation);
        now = now.checked_add(Duration::from_secs(20)).unwrap();
        let (a_u, a_p) = (format!("neta{generation:04}"), "neta-ice-password-0000000");
        let (b_u, b_p) = (format!("netb{generation:04}"), "netb-ice-password-0000000");
        pair.a.restart_ice(&a_u, a_p, &b_u, b_p, now).unwrap();
        pair.b.restart_ice(&b_u, b_p, &a_u, a_p, now).unwrap();
        let from_b = pair.b.local_candidates()[0].clone();
        pair.a.add_remote_candidate(&from_b).unwrap();
        for line in browser_candidates(generation, pair.a_addr) {
            pair.b.add_remote_candidate(&line).unwrap();
        }
        let end = now.checked_add(Duration::from_secs(8)).unwrap();
        while now < end {
            while let Some(d) = pair.a.poll_transmit() {
                pair.b.handle_datagram(pair.a_addr, &d.bytes, now).unwrap();
            }
            while let Some(d) = pair.b.poll_transmit() {
                if d.peer == pair.a_addr {
                    pair.a.handle_datagram(pair.b_addr, &d.bytes, now).unwrap();
                }
            }
            now = now.checked_add(Duration::from_millis(50)).unwrap();
            pair.a.on_deadline(now);
            pair.b.on_deadline(now);
        }
        assert_eq!(
            pair.b.selected_remote_addr(),
            Some(pair.a_addr),
            "generation {generation} must connect"
        );
    }
}

/// #5184: the budgets leave room for a real browser over four network changes.
#[test]
fn a_browser_with_many_candidates_connects_and_survives_network_changes() {
    browser_session(4, |generation| {
        SocketAddr::from(([10, 0, 0, 7], 61_000 + generation))
    });
}

/// #5184: the relays of one TURN server share its address; the last of six works, on the first
/// network and after two changes.
#[test]
fn a_viewer_behind_a_turn_server_with_many_allocations_connects() {
    browser_session(2, |generation| {
        SocketAddr::new(TURN.parse().unwrap(), 62_000 + generation)
    });
}

/// #5184: the ports of one IPv4 address, or the addresses of one IPv6 /64, are checked up to the
/// caller's number over the session, restarts included; the rest are ignored, other hosts are not
/// affected.
#[test]
fn one_host_gets_a_bounded_number_of_check_targets() {
    let v4 = |n: u16| SocketAddr::from(([203, 0, 113, 5], 4000 + n));
    let v6 = |n: u16| SocketAddr::from(([0x2001, 0xdb8, 0, 1, 0, 0, 0, n], 4000));
    let per_ip = server_bounds().max_remote_candidates_per_ip;
    for host in [&v4 as &dyn Fn(u16) -> SocketAddr, &v6] {
        let mut transport =
            MediaTransport::new(test_config(SetupRole::Passive), test_now(), server_bounds())
                .unwrap();
        let mut offered = 0;
        for restart in 0..3u16 {
            for _ in 0..100 {
                offered += 1;
                transport
                    .add_remote_candidate(&reflexive_line(usize::from(offered), host(offered)))
                    .expect("a candidate past the limit is ignored, not an error");
            }
            assert_eq!(transport.check_targets, per_ip);
            transport
                .restart_ice(
                    &format!("local{restart:04}"),
                    "localicepassword1234567",
                    &format!("remote{restart:04}"),
                    "remoteicepassword123456",
                    test_now(),
                )
                .unwrap();
        }
        let check =
            authenticated_binding_request("local0002", "remote0002", "localicepassword1234567");
        transport
            .handle_datagram(host(offered + 1), &check, test_now())
            .unwrap();
        assert_eq!(
            transport.check_targets, per_ip,
            "a learned address counts too"
        );
        let elsewhere = SocketAddr::from(([203, 0, 113, 6], 4000));
        transport
            .add_remote_candidate(&reflexive_line(1, elsewhere))
            .unwrap();
        assert_eq!(transport.check_targets, per_ip + 1);
    }
}

/// #5184: one 8 KB offer that names 100 ports of a host with the longest ufrag seen draws less
/// than ten times its size.
#[test]
fn a_hundred_ports_of_one_host_draw_a_bounded_number_of_bytes() {
    let mut config = test_config(SetupRole::Passive);
    config.remote_ice_ufrag = "u".repeat(250);
    let mut transport = MediaTransport::new(config, test_now(), server_bounds()).unwrap();
    let mut offer_bytes = 0;
    for n in 0..100u16 {
        let line = reflexive_line(
            usize::from(n),
            SocketAddr::from(([203, 0, 113, 5], 4000 + n)),
        );
        offer_bytes += line.len()
            + "a=candidate:
"
            .len();
        transport.add_remote_candidate(&line).unwrap();
    }
    let sent = unanswered_datagrams(&mut transport, test_now(), Duration::from_secs(60));
    let sent_bytes: usize = sent.iter().map(|d| d.bytes.len()).sum();
    println!(
        "{offer_bytes} B of candidates: {} checks, {sent_bytes} B",
        sent.len()
    );
    assert!(sent_bytes < 10 * offer_bytes, "{sent_bytes} B");
}

/// A STUN message with extra attributes, keyed with `pwd`.
fn stun_with(setters: Vec<Box<dyn rtc_stun::message::Setter>>, pwd: &str) -> Vec<u8> {
    let crypto = test_crypto();
    let mut setters = setters;
    setters.push(Box::new(
        MessageIntegrity::new_short_term_integrity_with_provider(pwd.to_string(), crypto.crypto()),
    ));
    setters.push(Box::new(rtc_stun::fingerprint::FINGERPRINT));
    let mut message = Message::new();
    message.build(&setters).unwrap();
    message.raw
}

/// A check from A (the controlling side) to B, nominating its pair or not.
fn check_from_a(nominates: bool) -> Vec<u8> {
    let mut setters: Vec<Box<dyn rtc_stun::message::Setter>> = vec![
        Box::new(rtc_stun::message::BINDING_REQUEST),
        Box::new(rtc_stun::message::TransactionId::new()),
        Box::new(TextAttribute::new(
            ATTR_USERNAME,
            "loopb0ufrag:loopa0ufrag".to_string(),
        )),
    ];
    if nominates {
        setters.push(Box::new(
            rtc_ice::attributes::use_candidate::UseCandidateAttr::new(),
        ));
    }
    stun_with(setters, "loopb-ice-password-0000000")
}

/// Take everything B wants sent; answer the checks that go to `answering`.
fn answer_checks_at(pair: &mut LoopbackPair, answering: SocketAddr, now: stage::Instant) {
    while let Some(d) = pair.b.poll_transmit() {
        let mut request = Message::new();
        if d.peer != answering
            || request.unmarshal_binary(&d.bytes).is_err()
            || request.typ.class != CLASS_REQUEST
        {
            continue;
        }
        let answer = stun_with(
            vec![
                Box::new(rtc_stun::message::BINDING_SUCCESS),
                Box::new(request.transaction_id),
            ],
            "loopa-ice-password-0000000",
        );
        pair.b.handle_datagram(answering, &answer, now).unwrap();
    }
}

/// #5184: a check alone does not make an address the one media goes to; the peer's nomination of a
/// checked address does, with no ICE restart, and the agent keeps the session up there.
#[test]
fn media_follows_a_new_nomination_and_nothing_less() {
    let mut pair = loopback_pair();
    pump_until_both_complete(&mut pair, Duration::from_secs(8));
    let first = pair.a_addr;
    let second: SocketAddr = "127.0.0.1:58010".parse().unwrap();
    let mut now = test_now();
    while pair.b.poll_transmit().is_some() {}
    assert_eq!(pair.b.selected_remote_addr(), Some(first));

    for _ in 0..4 {
        pair.b
            .handle_datagram(second, &check_from_a(false), now)
            .unwrap();
        answer_checks_at(&mut pair, second, now);
    }
    assert_eq!(
        pair.b.selected_remote_addr(),
        Some(first),
        "a checked address nobody nominated"
    );

    for _ in 0..4 {
        pair.b
            .handle_datagram(second, &check_from_a(true), now)
            .unwrap();
        answer_checks_at(&mut pair, second, now);
        pair.b
            .handle_datagram(first, &check_from_a(true), now)
            .unwrap();
        answer_checks_at(&mut pair, first, now);
    }
    assert_eq!(
        pair.b.selected_remote_addr(),
        Some(first),
        "the peer still nominates the selected pair"
    );

    let unanswered: SocketAddr = "127.0.0.1:58011".parse().unwrap();
    for _ in 0..4 {
        pair.b
            .handle_datagram(unanswered, &check_from_a(true), now)
            .unwrap();
        answer_checks_at(&mut pair, second, now);
    }
    assert_eq!(
        pair.b.selected_remote_addr(),
        Some(first),
        "a nominated address that never answered a check"
    );

    pair.b
        .handle_datagram(second, &check_from_a(true), now)
        .unwrap();
    answer_checks_at(&mut pair, second, now);
    pair.b
        .handle_datagram(second, &check_from_a(false), now)
        .unwrap();
    assert_eq!(pair.b.selected_remote_addr(), Some(second));

    let protected = pair.a.encrypt_rtp(&rtp_test_packet(9)).unwrap();
    let events = pair.b.handle_datagram(second, &protected, now).unwrap();
    assert!(
        matches!(&events[..], [MediaEvent::Rtp(r)] if r.sequence_number == 9),
        "{events:?}"
    );

    let end = now.checked_add(Duration::from_secs(90)).unwrap();
    let mut failed = false;
    while now < end {
        answer_checks_at(&mut pair, second, now);
        pair.b
            .handle_datagram(second, &check_from_a(false), now)
            .unwrap();
        now = now.checked_add(Duration::from_millis(500)).unwrap();
        failed |= pair.b.on_deadline(now).iter().any(
            |e| matches!(e, MediaEvent::IceStateChanged(s) if *s == IceConnectionState::Failed),
        );
    }
    answer_checks_at(&mut pair, second, now);
    assert!(!failed);
    assert_eq!(pair.b.selected_remote_addr(), Some(second));
    assert_eq!(
        pair.b
            .ice
            .get_selected_candidate_pair()
            .map(|(_, remote)| remote.addr()),
        Some(second),
        "the agent keeps consent on the address in use"
    );
}

/// #5184: the peer may settle on another pair while DTLS is still under way; the handshake goes
/// on at the new address.
#[test]
fn a_nomination_during_the_handshake_moves_the_handshake() {
    let mut pair = loopback_pair();
    let mut now = test_now();
    let mut flights = 0;
    for _ in 0..100 {
        while let Some(d) = pair.a.poll_transmit() {
            flights += usize::from(d.bytes[0] >= DEMUX_DTLS_MIN);
            pair.b.handle_datagram(pair.a_addr, &d.bytes, now).unwrap();
        }
        if flights >= 2 {
            break;
        }
        while let Some(d) = pair.b.poll_transmit() {
            pair.a.handle_datagram(pair.b_addr, &d.bytes, now).unwrap();
        }
        now = now.checked_add(Duration::from_millis(50)).unwrap();
        pair.a.on_deadline(now);
        pair.b.on_deadline(now);
    }
    assert_eq!(flights, 2, "B has the ClientHello with its cookie");
    while let Some(d) = pair.b.poll_transmit() {
        pair.a.handle_datagram(pair.b_addr, &d.bytes, now).unwrap();
    }
    assert!(pair.b.srtp_write.is_none(), "the handshake is not over");
    let second: SocketAddr = "127.0.0.1:58012".parse().unwrap();
    for _ in 0..2 {
        pair.b
            .handle_datagram(second, &check_from_a(true), now)
            .unwrap();
        answer_checks_at(&mut pair, second, now);
    }
    assert_eq!(pair.b.selected_remote_addr(), Some(second));
    pair.a_addr = second;
    pump_until_both_complete(&mut pair, Duration::from_secs(20));
    assert_eq!(pair.b.selected_remote_addr(), Some(second));
}

/// `queue_rtcp` encrypts the compound for the selected remote address and
/// `poll_transmit` writes it out before anything ICE or DTLS queued; before
/// the handshake or a selected pair nothing is queued.
#[test]
fn queue_rtcp_writes_a_pli_for_the_selected_peer_after_the_handshake() {
    use rtp_packet::rtcp::{
        CompoundPacket, PayloadFeedback, PictureLossIndication, RtcpPacket,
    };
    let compound = CompoundPacket::new(vec![RtcpPacket::PayloadFeedback(
        PayloadFeedback::PictureLossIndication(PictureLossIndication::new(
            rtp_packet::Ssrc::new(0x0BAD_CAFE),
            rtp_packet::Ssrc::new(0x1122_3344),
        )),
    )])
    .expect("compound");

    let mut bare = MediaTransport::new(
        test_config(SetupRole::Passive),
        test_now(),
        test_bounds(),
    )
    .unwrap();
    assert_eq!(bare.queue_rtcp(&compound).unwrap(), false);
    assert!(bare.poll_transmit().is_none(), "nothing queued, nothing sent");

    let (mut mt, peer) = transport_with_completed_handshake(SetupRole::Passive);
    assert_eq!(mt.queue_rtcp(&compound).unwrap(), true);
    let datagram = mt.poll_transmit().expect("the queued PLI");
    assert_eq!(datagram.peer, peer);
    let mut reader = b3_srtp_reader();
    let now = mt.now_at(test_now());
    let plaintext = reader
        .decrypt(now, &HashSet::new(), true, &datagram.bytes)
        .expect("the peer's read key decrypts it");
    let parsed = CompoundPacket::parse(&plaintext).expect("a compound packet");
    match &parsed.packets[..] {
        [RtcpPacket::PayloadFeedback(PayloadFeedback::PictureLossIndication(pli))] => {
            assert_eq!(pli.sender_ssrc.get(), 0x0BAD_CAFE);
            assert_eq!(pli.media_ssrc.get(), 0x1122_3344);
        }
        other => panic!("expected one PLI, got {other:?}"),
    }
    assert!(mt.poll_transmit().is_none(), "sent once");
}
