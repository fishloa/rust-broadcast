//! Real-capture regression for r14-RTCP-C1 (#1071): `CompoundPacket::parse`
//! used to reject a **whole** compound datagram outright the moment it
//! contained a packet type outside the RFC 3550 §6 core set (200-204),
//! discarding a leading, perfectly valid SR/RR along with it — losing a
//! browser's own sender/receiver stats, not just the unsupported feedback.
//!
//! `tests/it/spec_vectors.rs` notes this crate had no real captured RTCP traffic
//! to draw on; this file closes that gap with one captured from a real
//! Chromium `RTCPeerConnection` (see `../fixtures/rtp/PROVENANCE.md` for exact
//! provenance) rather than another hand-built or spec-derived vector — this
//! specific bug (rejecting on PT 205/206/207) can only be demonstrated by
//! bytes a real peer actually sends, since a spec-derived vector risks
//! reproducing the same misunderstanding of the spec that caused the bug.

use broadcast_core::{Parse, Serialize};
use rtp_packet::rtcp::{CompoundPacket, PayloadFeedback, RtcpPacket};

static FIXTURE: std::sync::LazyLock<Vec<u8>> =
    std::sync::LazyLock::new(|| test_fixtures::read("rtp/chrome-rr-pli-remb.bin"));

#[test]
fn real_chrome_compound_parses_all_three_packets() {
    assert_eq!(FIXTURE.as_slice().len(), 68);

    let compound = CompoundPacket::parse(FIXTURE.as_slice())
        .expect("a real Chromium RR+PLI+REMB compound packet must parse");
    assert_eq!(compound.packets.len(), 3);

    // 1) RR (RFC 3550 §6.4.2, PT 201): the packet this crate must not lose.
    match &compound.packets[0] {
        RtcpPacket::ReceiverReport(rr) => {
            assert_eq!(rr.ssrc.get(), 1);
            assert_eq!(rr.report_blocks.len(), 1);
            // The real RR carries no profile-specific extensions.
            assert!(rr.profile_extensions.is_empty());
            let rb = &rr.report_blocks[0];
            assert_eq!(rb.ssrc.get(), 0x407E_522F);
            assert_eq!(rb.fraction_lost, 0);
            assert_eq!(rb.cumulative_lost, 0);
            assert_eq!(rb.ext_highest_seq.get(), 5146);
            assert_eq!(rb.jitter, 482);
            assert_eq!(rb.lsr, 0);
            assert_eq!(rb.dlsr, 0);
        }
        other => panic!("expected the RR to survive, got {other:?}"),
    }

    // 2) PSFB PLI (RFC 4585 §6.3.1, PT 206 FMT 1) — typed: sender SSRC=1,
    // media source SSRC=0x407E522F, no FCI.
    match &compound.packets[1] {
        RtcpPacket::PayloadFeedback(PayloadFeedback::PictureLossIndication(pli)) => {
            assert_eq!(pli.sender_ssrc.get(), 1);
            assert_eq!(pli.media_ssrc.get(), 0x407E_522F);
            assert_eq!(pli.padding, None);
        }
        other => panic!("expected the typed PLI, got {other:?}"),
    }

    // 3) PSFB REMB (draft-alvestrand-rmcat-remb-03, PT 206 FMT 15) — likewise
    // a payload-specific feedback, kept opaque; carries the ASCII "REMB"
    // marker inside its feedback control information.
    match &compound.packets[2] {
        RtcpPacket::PayloadFeedback(PayloadFeedback::Other(fb)) => {
            // sender SSRC=1, media source SSRC=0, then the indicator "REMB".
            assert_eq!((fb.packet_type, fb.fmt), (206, 15));
            assert_eq!(fb.sender_ssrc.get(), 1);
            assert_eq!(fb.media_ssrc.get(), 0);
            assert_eq!(&fb.fci[0..4], b"REMB");
        }
        other => panic!("expected the opaque REMB, got {other:?}"),
    }
}

#[test]
fn real_chrome_compound_round_trips_byte_identical() {
    let compound = CompoundPacket::parse(FIXTURE.as_slice()).unwrap();
    let mut out = vec![0u8; compound.serialized_len()];
    compound.serialize_into(&mut out).unwrap();
    assert_eq!(
        out,
        FIXTURE.as_slice(),
        "byte-identical to the real captured Chromium datagram"
    );
}

/// Reduced-Size RTCP (RFC 5506 §3.4.2/§4.1): a datagram that is *only* the
/// real Chromium PLI (the capture's second packet, RR = 32 bytes, PLI = 12)
/// with no leading SR/RR must parse and round-trip byte-exactly (#1071).
#[test]
fn real_chrome_lone_pli_reduced_size_parses_and_round_trips() {
    let pli = &FIXTURE.as_slice()[32..44];
    assert_eq!(&pli[..2], &[0x81, 206], "V=2 FMT=1 PT=206 (PSFB PLI)");

    let compound = CompoundPacket::parse(pli).expect("reduced-size lone PLI must parse");
    assert_eq!(compound.packets.len(), 1);
    assert!(matches!(
        compound.packets[0],
        RtcpPacket::PayloadFeedback(PayloadFeedback::PictureLossIndication(_))
    ));
    let mut out = vec![0u8; compound.serialized_len()];
    compound.serialize_into(&mut out).unwrap();
    assert_eq!(out, pli);
}
