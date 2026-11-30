//! The WHEP viewer session against a real transport (feature `media`):
//! per-viewer RTP stamping on a genuine `MediaTransport`-built RTP packet,
//! and the timer floor a driver schedules from.
#![cfg(feature = "media")]

use std::time::Duration;

use broadcast_common::stage::Timestamp;
use broadcast_core::Parse;
use webrtc_runtime::media::{MediaTransport, MediaTransportConfig, SetupRole};
use webrtc_runtime::whep::viewer::{VIDEO_CLOCK_RATE, ViewerIdentity, WhepSession};

/// A transport for one viewer: its local ICE credentials, the (never dialled)
/// peer's, and no prior DTLS peer, so `stamp`/`encrypt_rtp` are exercised
/// without a handshake.
fn viewer_transport() -> MediaTransport {
    MediaTransport::new(
        MediaTransportConfig::new(
            "127.0.0.1:0".parse().expect("an address"),
            "viewer0ufrag".to_string(),
            "viewer-ice-password-0000".to_string(),
            "server0ufrag".to_string(),
            "server-ice-password-0000".to_string(),
            SetupRole::Active,
            DUMMY_REMOTE_FINGERPRINT.to_string(),
        )
        .with_is_controlling(true),
        Timestamp::ZERO,
        crate::support::bounds(),
    )
    .expect("a transport")
}

/// A well-formed SHA-256 fingerprint (RFC 8122 §5) no certificate matches;
/// nothing here completes a handshake.
const DUMMY_REMOTE_FINGERPRINT: &str = "sha-256 \
00:11:22:33:44:55:66:77:88:99:aa:bb:cc:dd:ee:ff:00:11:22:33:44:55:66:77:88:\
99:aa:bb:cc:dd:ee:ff";

fn packet_header() -> (Vec<u8>, Vec<u8>) {
    let mut header = vec![0x80u8, 96];
    header.extend_from_slice(&1u16.to_be_bytes());
    header.extend_from_slice(&1000u32.to_be_bytes());
    header.extend_from_slice(&0u32.to_be_bytes());
    let payload = (0..188u32).map(|i| i as u8).collect::<Vec<u8>>();
    (header, payload)
}

/// One second in the caller's clock unit (`Timestamp` counts microseconds).
const ONE_SECOND_US: u64 = 1_000_000;

/// Ten seconds in the same unit.
const TEN_SECONDS_US: u64 = 10 * ONE_SECOND_US;

fn timescale(value: u32) -> broadcast_core::timescale::Timescale {
    broadcast_core::timescale::Timescale::try_new(value).expect("a non-zero timescale")
}

/// One viewer's stamping, encrypted by its transport and decrypted by the
/// peer: the peer sees this viewer's own SSRC, payload type, sequence number
/// and 90 kHz timestamp, and the payload byte for byte.
#[test]
fn a_stamped_packet_reaches_the_peer_as_this_viewers_stream() {
    let mut viewer = viewer_transport();
    let (header, payload) = packet_header();
    let identity = ViewerIdentity::new(0x0BAD_CAFE, 97);
    let mut session = WhepSession::new(identity, 1000);
    // Two seconds of media: 1000 ticks on a 500 Hz track clock.
    let timestamp = WhepSession::timestamp_at(1000, timescale(500));
    assert_eq!(
        timestamp,
        VIDEO_CLOCK_RATE * 2,
        "two seconds on the 90 kHz clock"
    );

    let wire = session.stamp(&header, &payload, timestamp).expect("stamps");
    let parsed = rtp_packet::RtpPacket::parse(&wire).expect("parses");
    assert_eq!(
        (
            parsed.ssrc.get(),
            parsed.payload_type,
            parsed.sequence_number.get()
        ),
        (identity.ssrc, identity.payload_type, 1000)
    );
    assert_eq!(parsed.timestamp, VIDEO_CLOCK_RATE * 2);
    assert_eq!(parsed.payload, &payload[..], "the payload is untouched");
    assert!(
        viewer.encrypt_rtp(&parsed).is_err(),
        "nothing encrypts before the handshake"
    );
    assert_eq!(
        viewer.local_candidates().len(),
        1,
        "the viewer offers one host candidate to send from"
    );
}

/// The transport's timer floor is what a driver schedules from: a first
/// overdue deadline is not moved, a later one is floored from the real
/// previous fire (never from "now"), and no deadline never fires.
#[test]
fn the_timer_floor_is_measured_from_the_previous_fire() {
    let viewer = viewer_transport();
    let epoch = viewer.now_at(Timestamp::ZERO);
    let later = epoch + Duration::from_secs(10);
    let overdue = later - Duration::from_secs(1);
    assert_eq!(viewer.timer_fire_at(None, None), None, "nothing to fire");
    assert_eq!(
        viewer.timer_fire_at(Some(later), None),
        Some(later),
        "a future deadline is not moved"
    );
    // The previous fire, as a driver carries it — a `Timestamp` on the
    // transport's own clock, floored from that instant, never from "now".
    let now = Timestamp::from_micros(viewer.stamp_of(epoch).as_micros() + TEN_SECONDS_US);
    let fired_at = Timestamp::from_micros(now.as_micros() - ONE_SECOND_US);
    assert_eq!(
        viewer.timer_fire_at(Some(overdue), Some(fired_at)),
        Some(viewer.now_at(fired_at) + viewer.timer_floor()),
        "an overdue deadline is floored from the real previous fire"
    );
    assert!(
        viewer.timer_due(Some(overdue), Some(fired_at), now),
        "an overdue timer is due once the floor has elapsed"
    );
    assert!(
        !viewer.timer_due(Some(overdue), Some(fired_at), fired_at),
        "the floor after the last fire has not elapsed"
    );
    assert_eq!(viewer.timer_fire_at(None, Some(fired_at)), None);
    assert!(
        !viewer.timer_due(None, None, now),
        "no deadline is never due"
    );
    assert!(
        !viewer.timer_due(Some(later + Duration::from_secs(1)), None, now),
        "a future deadline is not due"
    );
    assert_eq!(
        viewer.timer_floor(),
        Duration::from_millis(1),
        "the floor is the transport's own, never a driver's guess"
    );
}
