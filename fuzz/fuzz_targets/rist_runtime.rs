#![no_main]

use broadcast_core::{Parse, Serialize};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    // RIST Simple Profile (VSF TR-06-1:2020) RTCP message types:
    // GenericNack, RangeNack, and RttEcho all implement Parse/Serialize.
    // Fuzz each with byte-exact round-trip validation.

    // Test 1: GenericNack (RFC 4585 §6.2.1)
    if let Ok(nack) = rtp_packet::rtcp::GenericNack::parse(data) {
        let reserialized = nack.try_to_bytes().unwrap();
        if let Ok(reparsed) = rtp_packet::rtcp::GenericNack::parse(&reserialized) {
            assert_eq!(
                reserialized,
                reparsed.try_to_bytes().unwrap(),
                "GenericNack roundtrip mismatch"
            );
        }
    }

    // Test 2: RangeNack (RIST-specific RTCP APP)
    if let Ok(nack) = rist_runtime::RangeNack::parse(data) {
        let reserialized = nack.try_to_bytes().unwrap();
        if let Ok(reparsed) = rist_runtime::RangeNack::parse(&reserialized) {
            assert_eq!(
                reserialized,
                reparsed.try_to_bytes().unwrap(),
                "RangeNack roundtrip mismatch"
            );
        }
    }

    // Test 3: RttEcho (RTCP APP for round-trip time measurement)
    if let Ok(echo) = rist_runtime::RttEcho::parse(data) {
        let reserialized = echo.try_to_bytes().unwrap();
        if let Ok(reparsed) = rist_runtime::RttEcho::parse(&reserialized) {
            assert_eq!(
                reserialized,
                reparsed.try_to_bytes().unwrap(),
                "RttEcho roundtrip mismatch"
            );
        }
    }

    // Test 4: the compounds, whole-packet byte equality.
    if let Ok(compound) = rist_runtime::RistSenderCompound::parse(data) {
        assert_eq!(compound.try_to_bytes().unwrap(), data, "sender compound");
    }
    if let Ok(compound) = rist_runtime::RistReceiverCompound::parse(data) {
        assert_eq!(compound.try_to_bytes().unwrap(), data, "receiver compound");
    }

    // Test 5: a view and the standalone codec agree.
    if let Ok(app) = rtp_packet::rtcp::App::parse(data) {
        if let Ok(nack) = rist_runtime::RangeNack::try_from(&app) {
            assert_eq!(nack.to_app().unwrap(), app, "RangeNack view");
        }
        if let Ok(echo) = rist_runtime::RttEcho::try_from(&app) {
            assert_eq!(echo.to_app().unwrap(), app, "RttEcho view");
        }
    }
});
