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
    use super::*;
    use crate::packet::{
        EncryptionField, HandshakeExtensionFlags, HandshakeExtensions, HandshakePacket,
        HandshakeType,
    };

    fn handshake(initial_seq_number: u32, timestamp_us: u32) -> HandshakePacket<'static> {
        HandshakePacket {
            timestamp: crate::packet::SrtTimestamp::from_wire(timestamp_us),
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
        }
    }

    #[test]
    fn peer_handshake_extracts_nonzero_isn() {
        let hp = handshake(0xABCD_1234, 0);
        assert_eq!(PeerHandshake::of(&hp).initial_seq_number, 0xABCD_1234);
    }

    #[test]
    fn peer_handshake_distinguishes_genuine_zero_isn() {
        assert_eq!(PeerHandshake::of(&handshake(0, 0)).initial_seq_number, 0);
    }

    #[test]
    fn peer_handshake_carries_the_packet_timestamp() {
        assert_eq!(PeerHandshake::of(&handshake(0, 777)).timestamp_us, 777);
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
