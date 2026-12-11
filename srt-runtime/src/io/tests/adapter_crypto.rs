use super::*;

/// #2820: a CONCLUSION is validated against the key that issued its
/// cookie even after that key has rotated, and against the previous
/// one-minute bucket.
#[tokio::test(start_paused = true)]
async fn a_conclusion_cookie_survives_a_key_rotation_and_a_bucket_boundary() {
    let mut core = test_core(HandshakeConfig::for_profile(
        broadcast_core::Profile::Server,
    ))
    .await;
    let src = peer_addr();
    let bucket = unix_time_bucket();
    let old_secret = core.cookie_keys.current();
    let old_key_cookie = derive_cookie(&src, 5, bucket, old_secret);

    core.cookie_keys.drawn_at = Instant::now() - crate::test_support::DEFAULT_COOKIE_KEY_ROTATION;
    assert!(core.cookie_keys.rotate_if_due(Instant::now()));
    assert_ne!(core.cookie_keys.current(), old_secret);

    assert!(
        core.validated_conclusion_ids(src, 5, old_key_cookie)
            .is_some(),
        "the previous key must still validate a cookie it issued"
    );

    let previous_bucket_cookie =
        derive_cookie(&src, 5, bucket.wrapping_sub(1), core.cookie_keys.current());
    assert!(
        core.validated_conclusion_ids(src, 5, previous_bucket_cookie)
            .is_some(),
        "a cookie issued a minute ago is still within its window"
    );

    let truncated = conclusion_bytes(5, 0);
    core.handle_datagram(src, &truncated)
        .expect("an unvalidated conclusion is ignored");
    assert!(core.pending.is_empty());
}

#[tokio::test]
async fn encrypted_data_packet_is_never_staged_or_delivered() {
    let (mut driver, mut rx) = test_driver(8192).await;
    let ts = 0u32;
    // The unencrypted packet at seq 0 is staged normally.
    ingress(&mut driver, data_bytes(0, ts, b"plain"));
    // An encrypted packet (KK != 0) can never reach `staged` or the app:
    // this link holds no key, so it is undecryptable, counted once.
    ingress(&mut driver, encrypted_data_bytes(1, ts, b"ciphertext"));

    assert!(
        driver.link.reported_causes()[2],
        "a KK != 0 data packet must be counted as undecryptable"
    );
    assert_eq!(
        crate::link::Link::counted_cause_what(2),
        Some("SRT encrypted data packet (no usable key)")
    );
    let delivered = drain_deliveries(&mut rx);
    assert!(
        delivered.iter().all(|p| &p[..] != b"ciphertext"),
        "ciphertext must never be delivered to the application"
    );
}

#[tokio::test]
async fn km_refresh_with_both_keys_installs_both_parities() {
    let (mut driver, _rx) = test_driver(8192).await;
    driver.link.set_passphrase(b"audit-d-passphrase".to_vec());
    let salt = [0x5Au8; crate::crypto::SALT_LEN];
    let (even, odd) = ([0x11u8; 16], [0x22u8; 16]);
    let kek = crate::crypto::derive_kek(b"audit-d-passphrase", &salt, 16).unwrap();
    let mut both = even.to_vec();
    both.extend_from_slice(&odd);
    let (icv, wrapped) = crate::crypto::wrap_sek(&kek, &both).unwrap();
    let km = crate::packet::KeyMaterial {
        kk: crate::packet::KmKeyFlag::Both,
        keki: 0,
        cipher: crate::packet::Cipher::AesCtr,
        auth: crate::packet::KmAuth::None,
        se: crate::packet::StreamEncapsulation::MpegTsSrt,
        salt: &salt,
        icv,
        x_sek: &wrapped[..16],
        o_sek: Some(&wrapped[16..]),
    };
    let mut km_buf = vec![0u8; km.serialized_len()];
    km.serialize_into(&mut km_buf).unwrap();
    let ud = ControlPacket::UserDefined(crate::packet::UserDefinedPacket {
        control_type: crate::packet::ControlType::UserDefined.to_bits(),
        subtype: crate::packet::handshake::EXT_TYPE_KMREQ,
        type_specific_info: 0,
        timestamp: crate::packet::SrtTimestamp::ZERO,
        dest_socket_id: crate::packet::SocketId::from_wire(1),
        cif: &km_buf,
    });
    let mut out = vec![0u8; ud.serialized_len()];
    ud.serialize_into(&mut out).unwrap();
    ingress(&mut driver, out);
    let installed = driver.link.rx_keys_installed();
    assert!(
        installed,
        "KK=Both carries both SEKs: even installed = {installed}, odd installed = {installed}"
    );
}

#[tokio::test(start_paused = true)]
async fn repeat_kmreq_is_rate_limited_and_reuses_the_kek() {
    let (mut driver, _rx) = test_driver(8192).await;
    driver
        .link
        .set_passphrase(b"rate-limit-passphrase".to_vec());
    let salt = [0x6Bu8; crate::crypto::SALT_LEN];
    let sek = [0x5Au8; 16];
    let kek = crate::crypto::derive_kek(b"rate-limit-passphrase", &salt, sek.len()).unwrap();
    let (icv, wrapped) = crate::crypto::wrap_sek(&kek, &sek).unwrap();
    let km = crate::packet::KeyMaterial {
        kk: crate::packet::KmKeyFlag::Even,
        keki: 0,
        cipher: crate::packet::Cipher::AesCtr,
        auth: crate::packet::KmAuth::None,
        se: crate::packet::StreamEncapsulation::MpegTsSrt,
        salt: &salt,
        icv,
        x_sek: &wrapped,
        o_sek: None,
    };
    let mut km_buf = vec![0u8; km.serialized_len()];
    km.serialize_into(&mut km_buf).unwrap();
    let ud = ControlPacket::UserDefined(crate::packet::UserDefinedPacket {
        control_type: crate::packet::ControlType::UserDefined.to_bits(),
        subtype: crate::packet::handshake::EXT_TYPE_KMREQ,
        type_specific_info: 0,
        timestamp: crate::packet::SrtTimestamp::ZERO,
        dest_socket_id: crate::packet::SocketId::from_wire(1),
        cif: &km_buf,
    });
    let mut request = vec![0u8; ud.serialized_len()];
    ud.serialize_into(&mut request).unwrap();

    ingress(&mut driver, request.clone());
    assert_eq!(kmrsp_sent(&pending(&mut driver)), 1, "first KMREQ answered");
    assert_eq!(driver.link.kek_derivations(), 1);

    ingress(&mut driver, request.clone());
    assert_eq!(
        kmrsp_sent(&pending(&mut driver)),
        0,
        "a repeat inside KMREQ_MIN_INTERVAL must be dropped"
    );
    assert_eq!(driver.link.kek_derivations(), 1, "no derivation on a drop");

    tokio::time::advance(crate::test_support::DEFAULT_CADENCE.kmreq_min_interval).await;
    ingress(&mut driver, request);
    assert_eq!(
        kmrsp_sent(&pending(&mut driver)),
        1,
        "after the interval: answered"
    );
    assert_eq!(
        driver.link.kek_derivations(),
        1,
        "the same Salt and KLen must reuse the derived KEK"
    );
}

#[tokio::test(start_paused = true)]
async fn a_lost_refresh_kmreq_is_resent_and_no_data_is_lost_across_the_switchover() {
    let (mut a, _a_rx, mut b, mut b_rx) = encrypted_pair().await;
    let mut kmreqs_to_drop = 1;
    let mut no_drop = 0;
    let mut delivered = Vec::new();
    for i in 0..REFRESH_TEST_PACKETS + DRAIN_STEPS {
        if i < REFRESH_TEST_PACKETS {
            send_one(&mut a, &[i]);
        }
        pump(&mut a, &mut b, &mut kmreqs_to_drop);
        pump(&mut b, &mut a, &mut no_drop);
        tokio::time::advance(REFRESH_TEST_STEP).await;
        tick(&mut a).await;
        tick(&mut b).await;
        delivered.extend(payloads(&mut b_rx));
    }
    assert_eq!(kmreqs_to_drop, 0, "the first KMREQ was dropped");
    assert_eq!(
        delivered,
        (0..REFRESH_TEST_PACKETS).collect::<Vec<u8>>(),
        "every packet across the refresh is delivered and decrypted"
    );
    assert_eq!(a.link.tx_parity_name(), "odd", "the switchover happened");
    assert!(!a.link.refresh_pending(), "the KMRSP confirmed the refresh");
}

#[tokio::test(start_paused = true)]
async fn the_sender_keeps_the_old_key_while_the_refresh_is_unconfirmed() {
    let (mut a, _a_rx, mut b, mut b_rx) = encrypted_pair().await;
    let mut kmreqs_to_drop = usize::MAX;
    let mut no_drop = 0;
    let mut delivered = Vec::new();
    for i in 0..REFRESH_TEST_PACKETS + DRAIN_STEPS {
        if i < REFRESH_TEST_PACKETS {
            send_one(&mut a, &[i]);
        }
        pump(&mut a, &mut b, &mut kmreqs_to_drop);
        pump(&mut b, &mut a, &mut no_drop);
        tokio::time::advance(REFRESH_TEST_STEP).await;
        tick(&mut a).await;
        tick(&mut b).await;
        delivered.extend(payloads(&mut b_rx));
    }
    assert_eq!(a.link.tx_parity_name(), "even", "no KMRSP, no switch");
    assert!(a.link.refresh_pending());
    assert_eq!(
        delivered,
        (0..REFRESH_TEST_PACKETS).collect::<Vec<u8>>(),
        "traffic under the old key keeps flowing while the refresh is unconfirmed"
    );
}

/// `{:?}` of a listener (and of its key holder) never prints the cookie
/// key, in decimal or hex.
#[tokio::test]
async fn listener_debug_never_prints_the_cookie_key() {
    let listener = test_core(HandshakeConfig::for_profile(
        broadcast_core::Profile::Server,
    ))
    .await;
    let key = listener.cookie_keys.current();
    assert!(
        key > u128::from(u64::MAX),
        "a 128-bit key, not a 64-bit one"
    );
    for dump in [
        alloc::format!("{listener:?}"),
        alloc::format!("{listener:#?}"),
        alloc::format!("{listener:x?}"),
    ] {
        for needle in [
            alloc::format!("{key}"),
            alloc::format!("{key:x}"),
            alloc::format!("{:x}", key >> 64),
        ] {
            assert!(!dump.contains(&needle), "key leaked as {needle:?}: {dump}");
        }
        assert!(dump.contains("redacted"), "{dump}");
    }
}

/// The key is replaced exactly once a minute is up; cookies issued after
/// differ from those before for the same peer.
#[tokio::test]
async fn the_cookie_key_rotates_every_minute() {
    let mut listener = test_core(HandshakeConfig::for_profile(
        broadcast_core::Profile::Server,
    ))
    .await;
    let t0 = listener.cookie_keys.drawn_at;
    let first = listener.cookie_keys.current();

    assert!(!listener.cookie_keys.rotate_if_due(
        t0 + crate::test_support::DEFAULT_COOKIE_KEY_ROTATION - Duration::from_millis(1)
    ));
    assert_eq!(listener.cookie_keys.current(), first, "not yet due");

    let src = peer_addr();
    let before = induction_cookie(&mut listener, src);
    listener.pending.clear();
    assert!(
        listener
            .cookie_keys
            .rotate_if_due(t0 + crate::test_support::DEFAULT_COOKIE_KEY_ROTATION)
    );
    assert_ne!(
        listener.cookie_keys.current(),
        first,
        "a fresh key was drawn"
    );
    assert_eq!(
        listener.cookie_keys.drawn_at,
        t0 + crate::test_support::DEFAULT_COOKIE_KEY_ROTATION,
        "the next rotation is measured from this one"
    );
    let after = induction_cookie(&mut listener, src);
    assert_ne!(
        before, after,
        "the same peer gets a different cookie after rotation"
    );
}

/// A Listener without crypto refuses an encrypted INDUCTION with a
/// well-formed REJ_UNSECURE handshake packet.
#[tokio::test]
async fn listener_refuses_an_encrypted_request_with_a_rejection_packet() {
    let mut core = test_core(HandshakeConfig::for_profile(
        broadcast_core::Profile::Server,
    ))
    .await;
    let src = peer_addr();
    let caller_id = 0x0000_0777;
    core.handle_datagram(
        src,
        &conclusion_with_encryption(caller_id, EncryptionField::Aes128),
    )
    .expect("encrypted conclusion");
    let answer = core
        .outbound_queue
        .get(&src)
        .and_then(|queue| queue.back())
        .cloned()
        .expect("a rejection answer");
    let ControlPacket::Handshake(hp) = ControlPacket::parse(&answer).expect("parse") else {
        panic!("expected handshake");
    };
    assert_eq!(
        hp.handshake_type,
        RejectionReason::Unsecure.to_handshake_type()
    );
    assert_eq!(hp.srt_socket_id, 0);
    assert_eq!(
        hp.dest_socket_id,
        crate::packet::SocketId::from_wire(caller_id)
    );
    assert_eq!(answer.len(), 64, "SRT header (16) + fixed CIF (48)");
    assert!(core.pending.is_empty());
}

/// A CONCLUSION carrying the KMREQ extension bit is refused even when its
/// Encryption Field is zero.
#[tokio::test]
async fn listener_refuses_a_kmreq_flag_on_a_conclusion() {
    use crate::packet::handshake::HS_EXT_FLAG_KMREQ;
    let mut core = test_core(HandshakeConfig::for_profile(
        broadcast_core::Profile::Server,
    ))
    .await;
    let src = peer_addr();
    let caller_id = 0x0000_0778;
    core.handle_datagram(
        src,
        &conclusion_with_extension_flags(
            caller_id,
            HandshakeExtensionFlags::new(HS_EXT_FLAG_KMREQ),
        ),
    )
    .expect("conclusion");
    let answer = core
        .outbound_queue
        .get(&src)
        .and_then(|queue| queue.back())
        .cloned()
        .expect("a rejection answer");
    let ControlPacket::Handshake(hp) = ControlPacket::parse(&answer).expect("parse") else {
        panic!("expected handshake");
    };
    assert_eq!(
        hp.handshake_type,
        RejectionReason::Unsecure.to_handshake_type()
    );
    assert_eq!(
        hp.dest_socket_id,
        crate::packet::SocketId::from_wire(caller_id)
    );
}
