use super::*;

#[cfg(test)]
mod socket_id_tests {
    use super::*;

    /// Bite test: run against the unfixed `random_socket_id` (a bare
    /// `random_u64() as u32`, only ever excluding `0`) and this fails —
    /// values above `MAX_SRT_SOCKET_ID` come up immediately (bit 31 alone is
    /// set on ~50% of draws). Fixed, every draw is folded into
    /// `1..=MAX_SRT_SOCKET_ID` by construction.
    #[test]
    fn random_u32_draws_are_plain_32_bit_values() {
        for _ in 0..1_000 {
            let _ = random_u32().expect("OS randomness");
        }
        assert_eq!(
            random_u32().expect("OS randomness") as u64 & !u64::from(u32::MAX),
            0
        );
    }

    #[test]
    fn random_seed_is_a_full_key_length_of_os_entropy() {
        let first = random_seed().expect("OS randomness");
        let second = random_seed().expect("OS randomness");
        assert_eq!(first.len(), crate::link::KEY_LEN);
        assert_eq!(second.len(), crate::link::KEY_LEN);
        assert_ne!(first, second, "two draws must not be a fixed seed");
    }

    #[test]
    fn random_socket_id_stays_in_the_libsrt_allocation_range() {
        for _ in 0..10_000 {
            let id = random_socket_id().expect("OS randomness");
            assert!(id != 0, "socket id must never be 0");
            assert!(
                id <= MAX_SRT_SOCKET_ID,
                "socket id {id:#010x} exceeds the libsrt allocation range {MAX_SRT_SOCKET_ID:#010x}"
            );
        }
    }
}

#[cfg(test)]
mod isn_tests {
    use broadcast_core::error::InvalidField;

    use super::*;
    use crate::packet::{
        EncryptionField, HandshakeExtensionFlags, HandshakeExtensions, HandshakePacket,
        HandshakeType,
    };

    fn handshake_bytes(initial_seq_number: u32) -> Vec<u8> {
        let hp = HandshakePacket {
            timestamp: crate::packet::SrtTimestamp::ZERO,
            dest_socket_id: crate::packet::SocketId::CONNECTION_REQUEST,
            version: 5,
            encryption_field: EncryptionField::NoEncryption,
            extension_field: HandshakeExtensionFlags::new(0),
            initial_seq_number,
            mtu: 1500,
            max_flow_window_size: 8192,
            handshake_type: HandshakeType::Conclusion,
            srt_socket_id: 42,
            syn_cookie: 0,
            peer_ip: [0; 4],
            extensions: HandshakeExtensions(Vec::new()),
        };
        crate::handshake_sm::build_bytes(hp).expect("build handshake bytes")
    }

    #[test]
    fn peer_handshake_extracts_nonzero_isn() {
        let bytes = handshake_bytes(0xABCD_1234);
        assert_eq!(
            peer_handshake(&bytes).unwrap().initial_seq_number,
            0xABCD_1234
        );
    }

    #[test]
    fn peer_handshake_distinguishes_genuine_zero_from_parse_failure() {
        // A genuine ISN of 0 is a valid, well-formed handshake and must
        // succeed as Ok(0) — not be conflated with "couldn't parse".
        let bytes = handshake_bytes(0);
        assert_eq!(peer_handshake(&bytes).unwrap().initial_seq_number, 0);

        // Bytes that don't parse as a Handshake control packet at all
        // (too short to even carry the fixed SRT header) must error, never
        // silently produce a plausible-looking 0.
        let err = peer_handshake(&[0u8; 4]).unwrap_err();
        assert!(matches!(
            err,
            Error::InvalidField(InvalidField {
                field: "peer handshake",
                ..
            })
        ));
    }

    #[test]
    fn peer_handshake_rejects_non_handshake_control_packet() {
        // A well-formed control packet of the WRONG type (Keep-Alive, not
        // Handshake) must also error rather than default to 0.
        let ka = ControlPacket::KeepAlive(crate::packet::KeepAlivePacket {
            timestamp: crate::packet::SrtTimestamp::ZERO,
            dest_socket_id: crate::packet::SocketId::from_wire(7),
            libsrt_pad: false,
        });
        let mut buf = alloc::vec![0u8; ka.serialized_len()];
        ka.serialize_into(&mut buf).expect("serialize keepalive");
        let err = peer_handshake(&buf).unwrap_err();
        assert!(matches!(
            err,
            Error::InvalidField(InvalidField {
                field: "peer handshake",
                ..
            })
        ));
    }
}

// ===========================================================================
// Adapter security tests (r08-SRT-C2 / C6 / C7)
// ===========================================================================

#[cfg(test)]
#[cfg(feature = "tokio")]
#[path = "tests/adapter.rs"]
mod adapter_tests;

#[cfg(test)]
mod listener_flood_tests;

#[cfg(test)]
mod cookie_binding_tests {
    use super::*;

    #[test]
    fn unix_time_bucket_tracks_the_current_minute() {
        let before = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("after the epoch")
            .as_secs()
            / 60;
        let bucket = u64::from(unix_time_bucket());
        assert!(
            bucket.abs_diff(before) <= 1,
            "bucket {bucket} is not the current minute ({before})"
        );
    }
}

#[cfg(test)]
mod encryption_rejection_tests {
    use super::*;
    use crate::packet::{
        EncryptionField, HandshakeExtensionFlags, HandshakeExtensions, HandshakePacket,
        HandshakeType,
    };

    #[test]
    fn encryption_rejection_bytes_are_pinned() {
        let request = HandshakePacket {
            timestamp: crate::packet::SrtTimestamp::ZERO,
            dest_socket_id: crate::packet::SocketId::CONNECTION_REQUEST,
            version: 5,
            encryption_field: EncryptionField::Aes256,
            extension_field: HandshakeExtensionFlags::new(0),
            initial_seq_number: 7,
            mtu: 1500,
            max_flow_window_size: 8192,
            handshake_type: HandshakeType::Conclusion,
            srt_socket_id: 0xAAAA_0001,
            syn_cookie: 0xC0FF_EE42,
            peer_ip: [0; 4],
            extensions: HandshakeExtensions(Vec::new()),
        };
        let config = HandshakeConfig::for_profile(broadcast_core::Profile::Server)
            .with_mtu(1400)
            .with_max_flow_window_size(4096)
            .with_local_ip([0, 0, 0, 9]);
        let bytes = build_encryption_rejection(&request, 0xBBBB_0002, &config).unwrap();
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            hex,
            "800000000000000000000000aaaa00010000000500000000000000000000057800001000000003f3bbbb00020000000000000000000000000000000000000009"
        );
    }
}
