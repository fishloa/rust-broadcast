//! The sans-IO WHEP viewer session (draft-ietf-wish-whep): what one admitted
//! viewer's outbound stream needs beyond the ICE/DTLS-SRTP transport itself.
//!
//! Two things live here, both pure functions of state the caller supplies —
//! this module owns no socket, no clock and no task:
//!
//! - **Per-viewer RTP stamping** ([`WhepSession::stamp`]). The route
//!   packetises one sample once for all its viewers; each viewer then sets
//!   its own sequence number, timestamp, SSRC and payload type on that
//!   packet (RFC 3550 §5.1) before encrypting it. A session that packetised
//!   one sample at a time would otherwise restart the sequence number and
//!   timestamp on every sample (a fresh packetisation starts both at zero),
//!   so the session numbers its own stream.
//! - **Liveness** ([`is_liveness_event`]). A WHEP server reaps a viewer that
//!   has stopped being there, and what proves a viewer is still there is a
//!   decrypted RTP or RTCP packet (its receiver is live, RFC 3550 §6.2) or
//!   the one-time DTLS handshake completion — never ICE bookkeeping and
//!   never a datagram that failed authentication.
//!
//! The same stamping is what an inbound relayed stream needs: the packets a
//! peer decrypts are rebuilt on the wire with
//! [`DecryptedRtp::to_wire`](crate::media::DecryptedRtp::to_wire), then
//! stamped exactly as here.

use crate::error::Error;
use crate::media::{DecryptedRtp, MediaEvent};
use broadcast_core::{Parse, Serialize};
use rtp_packet::RtpPacket;

/// The RTP video clock every H.264 stream runs at (RFC 6184 §1: 90 kHz); an
/// RTP timestamp counts ticks of it (RFC 3550 §5.1), modulo 2^32.
pub const VIDEO_CLOCK_RATE: u32 = 90_000;

/// What makes one viewer's packets its own: its fixed SSRC (RFC 3550 §8.1
/// picks one per stream) and the dynamic payload type its own offer
/// negotiated for this stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ViewerIdentity {
    /// The SSRC every packet of this viewer's stream carries.
    pub ssrc: u32,
    /// The payload type every packet of this viewer's stream carries.
    pub payload_type: u8,
}

impl ViewerIdentity {
    /// A viewer's identity from its SSRC and negotiated payload type.
    #[must_use]
    pub const fn new(ssrc: u32, payload_type: u8) -> Self {
        Self { ssrc, payload_type }
    }
}

/// One admitted viewer's outbound RTP state.
///
/// Construct it once per session and call [`Self::stamp`] for every packet
/// sent, in order: the sequence number counts packets emitted for the
/// stream (RFC 3550 §5.1) and advances by exactly one per stamped packet.
#[derive(Debug)]
pub struct WhepSession {
    identity: ViewerIdentity,
    next_seq: u16,
}

impl WhepSession {
    /// A session for `identity`, numbering its first packet `first_sequence`.
    #[must_use]
    pub const fn new(identity: ViewerIdentity, first_sequence: u16) -> Self {
        Self {
            identity,
            next_seq: first_sequence,
        }
    }

    /// The viewer this session stamps for.
    #[must_use]
    pub const fn identity(&self) -> ViewerIdentity {
        self.identity
    }

    /// The sequence number the next stamped packet will carry.
    #[must_use]
    pub const fn next_sequence(&self) -> u16 {
        self.next_seq
    }

    /// Rescales a presentation timestamp in a track's own timescale to the
    /// RTP video clock (RFC 3550 §5.1: the timestamp counts ticks of the
    /// clock the payload format names, modulo 2^32). Computed in `u128` so a
    /// timescale far below the video clock cannot overflow on a long
    /// session's large absolute tick count; the result wraps into the 32-bit
    /// RTP range.
    #[must_use]
    pub fn timestamp_at(ticks: u64, timescale: broadcast_core::timescale::Timescale) -> u32 {
        let rate_ratio = u128::from(VIDEO_CLOCK_RATE);
        let wrapped = (u128::from(ticks) * rate_ratio) / u128::from(timescale.get());
        (wrapped & u128::from(u32::MAX)) as u32
    }

    /// Stamps this viewer's sequence number, timestamp, SSRC and payload type
    /// on one packet of `timestamp`, and returns the wire-format packet ready
    /// to encrypt and send. Every other header field (marker, CSRC list, the
    /// RFC 3550 §5.3.1 extension, payload) is left exactly as the
    /// packetiser wrote it.
    ///
    /// The sequence number is burnt even when the returned packet is dropped
    /// later: RFC 3550 §5.1 counts packets emitted for the stream, so a
    /// number that did not make it out reads to the viewer as ordinary loss
    /// rather than being silently reused by the next packet.
    ///
    /// # Errors
    ///
    /// [`Error::Media`] when `header` plus `payload` is shorter than the RFC
    /// 3550 §5.1 fixed header (it cannot carry the fields being stamped) or
    /// `rtp-packet` refuses the resulting header. The packet is refused
    /// rather than returned unpatched: sending it unpatched would put the
    /// packetiser's own per-batch sequence number and timestamp on the wire.
    pub fn stamp(
        &mut self,
        header: &[u8],
        payload: &[u8],
        timestamp: u32,
    ) -> Result<Vec<u8>, Error> {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        stamp_packet(header, payload, seq, timestamp, self.identity)
    }

    /// Stamps a packet this side received and decrypted — the relay shape:
    /// the wire bytes are [`DecryptedRtp::to_wire`], then the same stamping
    /// as [`Self::stamp`], so the viewer receives this side's stream rather
    /// than the original sender's.
    ///
    /// # Errors
    ///
    /// [`Error::Media`] when the decrypted packet does not re-serialise or
    /// is too short to stamp.
    pub fn stamp_decrypted(
        &mut self,
        packet: &DecryptedRtp,
        timestamp: u32,
    ) -> Result<Vec<u8>, Error> {
        let wire = packet.to_wire()?;
        let split = wire.len().min(RTP_FIXED_HEADER_LEN);
        let (header, payload) = wire.split_at(split);
        self.stamp(header, payload, timestamp)
    }
}

/// The RFC 3550 §5.1 fixed header length, so a packet shorter than it is
/// refused before any field is written.
const RTP_FIXED_HEADER_LEN: usize = rtp_packet::FIXED_HEADER_LEN;

fn stamp_packet(
    header: &[u8],
    payload: &[u8],
    sequence_number: u16,
    timestamp: u32,
    identity: ViewerIdentity,
) -> Result<Vec<u8>, Error> {
    let len = header.len().checked_add(payload.len()).ok_or_else(|| {
        Error::Media(crate::error::MediaError::Other(
            "rtp stamp: packet length overflows".to_string(),
        ))
    })?;
    if len < RTP_FIXED_HEADER_LEN {
        return Err(Error::Media(crate::error::MediaError::Other(format!(
            "rtp stamp: packet of {len} bytes is shorter than the {RTP_FIXED_HEADER_LEN}-byte fixed header"
        ))));
    }
    let mut bytes = Vec::with_capacity(len);
    bytes.extend_from_slice(header);
    bytes.extend_from_slice(payload);
    let mut packet = RtpPacket::parse(&bytes)
        .map_err(|e| Error::Media(crate::error::MediaError::Other(format!("rtp parse: {e}"))))?;
    packet.sequence_number = sequence_number.into();
    packet.timestamp = timestamp;
    packet.ssrc = identity.ssrc.into();
    packet.payload_type = identity.payload_type;
    let mut out = vec![0u8; packet.serialized_len()];
    packet.serialize_into(&mut out).map_err(|e| {
        Error::Media(crate::error::MediaError::Other(format!(
            "rtp serialize: {e}"
        )))
    })?;
    Ok(out)
}

/// Whether one [`MediaEvent`] proves the viewer is still there: a decrypted
/// RTP or RTCP packet (its decoder and receiver reports are live, RFC 3550
/// §6.2; RFC 4585 PLI/NACK/REMB feedback arrives as
/// [`MediaEvent::Rtcp`] carrying `RtcpPacket::Unknown`) — including an
/// authenticated SRTCP packet `rtp-packet` rejects as malformed
/// ([`MediaEvent::RtcpUnsupported`]) — or the one-time DTLS handshake
/// completion.
///
/// A datagram failing SRTP/SRTCP authentication is an `Err`, never an
/// event, so a stray cannot count. ICE bookkeeping
/// ([`MediaEvent::IceStateChanged`], [`MediaEvent::LocalCandidateGathered`])
/// is real, `Ok`-returning bookkeeping that says nothing about whether the
/// far end is still decoding anything, so it does not count either.
#[must_use]
pub fn is_liveness_event(event: &MediaEvent) -> bool {
    matches!(
        event,
        MediaEvent::Rtp(_)
            | MediaEvent::Rtcp(_)
            | MediaEvent::RtcpUnsupported(_)
            | MediaEvent::DtlsHandshakeComplete
    )
}

/// Whether the DTLS handshake has completed (the one event that lets an
/// outbound media session start sending).
#[must_use]
pub fn is_handshake_complete(event: &MediaEvent) -> bool {
    matches!(event, MediaEvent::DtlsHandshakeComplete)
}

/// The first fatal transport timer failure among `events`, as its
/// description: the caller ends the session rather than leaving it stuck.
#[must_use]
pub fn timer_error(events: &[MediaEvent]) -> Option<String> {
    events.iter().find_map(|event| match event {
        MediaEvent::TimerError(err) => Some(err.to_string()),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;

    fn timescale(value: u32) -> broadcast_core::timescale::Timescale {
        broadcast_core::timescale::Timescale::try_new(value).expect("a non-zero timescale")
    }

    /// A minimal RFC 3550 §5.1 packet: `[0x80, 96]`, sequence 1, timestamp
    /// 1000, SSRC 0xDEADBEEF, two payload bytes.
    fn fixed_header_packet() -> Vec<u8> {
        let mut packet = vec![0x80u8, 96];
        packet.extend_from_slice(&1u16.to_be_bytes());
        packet.extend_from_slice(&1000u32.to_be_bytes());
        packet.extend_from_slice(&0xDEAD_BEEFu32.to_be_bytes());
        packet.extend_from_slice(&[0xAA, 0xBB]);
        packet
    }

    /// One sample packetised once and stamped for eight viewers: every viewer
    /// gets its own SSRC, payload type and sequence number, and no two wire
    /// packets are identical.
    #[test]
    fn a_shared_packetation_stamps_each_viewer_its_own_header() {
        const VIEWERS: u8 = 8;
        let packets = [fixed_header_packet()];
        let mut wires = Vec::new();
        for viewer in 0..VIEWERS {
            let identity = ViewerIdentity::new(0x1000 + u32::from(viewer), 100 + viewer);
            let mut session = WhepSession::new(identity, 7);
            let wire = session
                .stamp(
                    &packets[0][..RTP_FIXED_HEADER_LEN],
                    &packets[0][RTP_FIXED_HEADER_LEN..],
                    9000,
                )
                .expect("stamps");
            let parsed = RtpPacket::parse(&wire).expect("parses");
            assert_eq!(
                (
                    parsed.ssrc.get(),
                    parsed.payload_type,
                    parsed.sequence_number.get(),
                    parsed.timestamp
                ),
                (0x1000 + u32::from(viewer), 100 + viewer, 7, 9000)
            );
            assert_eq!(session.next_sequence(), 8, "the counter advances by one");
            wires.push(wire);
        }
        assert!(wires.windows(2).all(|pair| pair[0] != pair[1]));
    }

    /// The sequence number advances by exactly one per stamped packet and
    /// wraps at the 16-bit boundary (RFC 3550 §5.1 counts modulo 2^16).
    #[test]
    fn the_sequence_number_wraps_at_the_16_bit_boundary() {
        let mut session = WhepSession::new(ViewerIdentity::new(1, 96), u16::MAX);
        let packet = fixed_header_packet();
        let (header, payload) = packet.split_at(RTP_FIXED_HEADER_LEN);
        let first = session.stamp(header, payload, 0).expect("stamps");
        assert_eq!(
            RtpPacket::parse(&first)
                .expect("parses")
                .sequence_number
                .get(),
            u16::MAX
        );
        let second = session.stamp(header, payload, 0).expect("stamps");
        assert_eq!(
            RtpPacket::parse(&second)
                .expect("parses")
                .sequence_number
                .get(),
            0
        );
    }

    /// A packet shorter than the fixed header is refused, never returned
    /// unpatched: one that reached the wire would still carry the
    /// packetiser's own per-batch sequence number.
    #[test]
    fn a_packet_shorter_than_the_fixed_header_is_refused() {
        let mut session = WhepSession::new(ViewerIdentity::new(1, 96), 0);
        let short = vec![0u8; RTP_FIXED_HEADER_LEN - 1];
        assert!(session.stamp(&short, &[], 0).is_err());
        let mut exact = vec![0u8; RTP_FIXED_HEADER_LEN];
        exact[0] = 0x80;
        assert!(
            session.stamp(&exact, &[], 42).is_ok(),
            "the boundary is inclusive"
        );
    }

    /// Every split point between header and payload stamps to the same bytes
    /// (the packetiser's header/payload boundary is arbitrary).
    #[test]
    fn any_header_payload_split_stamps_the_same_bytes() {
        let original = fixed_header_packet();
        let (header, payload) = original.split_at(RTP_FIXED_HEADER_LEN);
        let mut session = WhepSession::new(ViewerIdentity::new(9, 97), 4242);
        let whole = session.stamp(header, payload, 90_000).expect("stamps");
        for split in 0..=original.len() {
            let mut session = WhepSession::new(ViewerIdentity::new(9, 97), 4242);
            let (header, payload) = original.split_at(split);
            assert_eq!(
                session.stamp(header, payload, 90_000).expect("stamps"),
                whole,
                "split at {split}"
            );
        }
    }

    /// Rescaling: identity at 90 kHz, a second at a different timescale is a
    /// second, and the result wraps into the 32-bit RTP range.
    #[test]
    fn timestamps_rescale_into_the_32_bit_video_clock() {
        assert_eq!(
            WhepSession::timestamp_at(12345, timescale(VIDEO_CLOCK_RATE)),
            12345
        );
        assert_eq!(
            WhepSession::timestamp_at(1000, timescale(1000)),
            VIDEO_CLOCK_RATE
        );
        let ticks = u64::from(u32::MAX) + 1;
        assert_eq!(
            WhepSession::timestamp_at(ticks, timescale(VIDEO_CLOCK_RATE)),
            0
        );
    }

    fn decrypted(payload: &'static [u8]) -> DecryptedRtp {
        DecryptedRtp {
            marker: false,
            payload_type: 96,
            sequence_number: 1,
            timestamp: 0,
            ssrc: 1,
            csrc: Vec::new(),
            extension: None,
            payload: Bytes::from_static(payload),
        }
    }

    /// The relay shape: a decrypted packet re-serialises with its header
    /// extension intact, then carries this side's own SSRC, payload type,
    /// sequence number and timestamp.
    #[test]
    fn a_decrypted_packet_is_rebuilt_then_stamped_as_this_side() {
        let packet = DecryptedRtp {
            marker: false,
            payload_type: 96,
            sequence_number: 7,
            timestamp: 3000,
            ssrc: 0x0102_0304,
            csrc: Vec::new(),
            extension: Some(crate::media::DecryptedRtpExtension {
                profile_id: 0xBEDE,
                data: Bytes::from_static(&[0x10, 0xAA, 0x00, 0x00]),
            }),
            payload: Bytes::from_static(&[0x55]),
        };
        let wire = packet.to_wire().expect("a decrypted packet re-serializes");
        assert_eq!(wire[0], 0x80 | 0x10, "version 2 with the X bit, no CSRC");
        assert_eq!(&wire[12..14], &[0xBE, 0xDE], "defined by profile");
        assert_eq!(&wire[14..16], &[0x00, 0x01], "length = one 32-bit word");
        assert_eq!(&wire[16..20], &[0x10, 0xAA, 0x00, 0x00]);
        assert_eq!(&wire[20..], &[0x55]);

        let mut session = WhepSession::new(ViewerIdentity::new(0xDEAD_BEEF, 111), 5);
        let stamped = session.stamp_decrypted(&packet, 90_000).expect("stamps");
        let parsed = RtpPacket::parse(&stamped).expect("parses");
        assert_eq!(parsed.ssrc.get(), 0xDEAD_BEEF);
        assert_eq!(parsed.payload_type, 111);
        assert_eq!(parsed.sequence_number.get(), 5);
        assert_eq!(parsed.timestamp, 90_000);
        assert_eq!(
            parsed
                .extension
                .map(|ext| (ext.profile_id, ext.data.to_vec())),
            Some((0xBEDE, vec![0x10, 0xAA, 0x00, 0x00])),
            "the header extension survives the relay"
        );
    }

    /// Liveness is a decrypted RTP/RTCP packet or the handshake completion —
    /// never ICE bookkeeping.
    #[test]
    fn liveness_counts_media_and_the_handshake_only() {
        assert!(is_liveness_event(&MediaEvent::Rtp(decrypted(&[0xAA]))));
        assert!(is_liveness_event(&MediaEvent::DtlsHandshakeComplete));
        assert!(is_handshake_complete(&MediaEvent::DtlsHandshakeComplete));
        assert!(!is_liveness_event(&MediaEvent::IceStateChanged(
            crate::media::IceConnectionState::Connected
        )));
        assert!(!is_liveness_event(&MediaEvent::LocalCandidateGathered(
            crate::media::IceCandidate::from("1 1 udp 2130706431 127.0.0.1 9 typ srflx")
        )));
    }
}
