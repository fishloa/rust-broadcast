//! Caller-side handshake engine — `draft-sharabayko-srt-01` §4.3.1
//! (Caller-Listener Handshake), Caller role.
//!
//! [`CallerHandshake`] is a driveable, sans-IO state machine:
//! [`CallerHandshake::start`] returns the INDUCTION handshake bytes to send;
//! [`CallerHandshake::feed`] consumes an inbound (already-parsed)
//! [`ControlPacket`] and returns the [`HandshakeOutput`]s produced — further
//! bytes to send, the negotiated parameters on success, or a rejection. No
//! sockets, no clock: retransmit timing is driven by
//! [`CallerHandshake::tick`] calls from the caller.
//!
//! Flow implemented (§4.3.1.1 / §4.3.1.2):
//!
//! 1. `start()`: send INDUCTION (Version 4, Encryption Field 0, Extension
//!    Field 2, SYN Cookie 0).
//! 2. `feed()` the Listener's INDUCTION response: validate Version 5 and the
//!    SRT magic code `0x4A17`, capture the cookie and Listener's Socket ID,
//!    then send CONCLUSION (Version 5, the captured cookie, HSREQ + optional
//!    Stream ID / Group extensions).
//! 3. `feed()` the Listener's CONCLUSION response: validate it, decode its
//!    Handshake Extension Message, and reach [`CallerHandshakeState::Connected`]
//!    with [`NegotiatedParams`] — or [`CallerHandshakeState::Rejected`] on any
//!    validation failure or explicit peer rejection.

use alloc::vec;
use alloc::vec::Vec;
use core::time::Duration;

use crate::error::{Error, Result};
use crate::handshake_sm::{
    self, ConnectionNonce, HANDSHAKE_VERSION_4, HANDSHAKE_VERSION_5, HandshakeConfig,
    HandshakeOutput, INDUCTION_LEGACY_SOCKET_TYPE, NegotiatedParams, RejectionReason, Retransmit,
    RetransmitStep, SRT_MAGIC_CODE, WireClock,
};
use crate::packet::number::{SocketId, SrtTimestamp};
use crate::packet::{
    ControlPacket, EncryptionField, ExtensionType, HandshakeExtensionFlags, HandshakeExtensions,
    HandshakePacket, HandshakeType, HsExtMessage,
};

/// Caller-side handshake lifecycle state (`draft-sharabayko-srt-01` §4.3.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum CallerHandshakeState {
    /// No handshake message sent yet.
    Idle,
    /// INDUCTION sent; awaiting the Listener's INDUCTION response.
    AwaitingInductionResponse,
    /// CONCLUSION sent; awaiting the Listener's CONCLUSION response.
    AwaitingConclusionResponse,
    /// The handshake completed; [`NegotiatedParams`] are available.
    Connected,
    /// The handshake was rejected (locally, or by the peer).
    Rejected,
    /// No response arrived after the configured retry budget.
    TimedOut,
}

impl CallerHandshakeState {
    /// A short label for this state.
    pub fn name(&self) -> &'static str {
        match self {
            CallerHandshakeState::Idle => "Idle",
            CallerHandshakeState::AwaitingInductionResponse => "AwaitingInductionResponse",
            CallerHandshakeState::AwaitingConclusionResponse => "AwaitingConclusionResponse",
            CallerHandshakeState::Connected => "Connected",
            CallerHandshakeState::Rejected => "Rejected",
            CallerHandshakeState::TimedOut => "TimedOut",
        }
    }
}

broadcast_core::impl_spec_display!(CallerHandshakeState);

/// A driveable Caller-side SRT handshake (`draft-sharabayko-srt-01` §4.3.1).
#[derive(Debug)]
pub struct CallerHandshake {
    own_socket_id: u32,
    config: HandshakeConfig,
    state: CallerHandshakeState,
    peer_socket_id: u32,
    syn_cookie: u32,
    retransmit: Retransmit,
    clock: WireClock,
    negotiated: Option<NegotiatedParams>,
    #[cfg(feature = "crypto")]
    keys: Option<crate::key_schedule::StreamKeys>,
}

impl CallerHandshake {
    /// Creates a fresh Caller handshake in [`CallerHandshakeState::Idle`]. With
    /// [`HandshakeConfig::crypto`] set, the Key Material it sends carries a Salt
    /// and SEK derived from the configuration's seed and `nonce`, which must be
    /// fresh for this connection (see [`ConnectionNonce`]).
    pub fn new(own_socket_id: u32, config: HandshakeConfig, nonce: ConnectionNonce) -> Self {
        #[cfg(feature = "crypto")]
        let keys = config
            .crypto
            .as_ref()
            .and_then(|crypto| crypto.connection_keys(config.encryption_field, &nonce));
        #[cfg(not(feature = "crypto"))]
        drop(nonce);
        CallerHandshake {
            own_socket_id,
            config,
            state: CallerHandshakeState::Idle,
            peer_socket_id: 0,
            syn_cookie: 0,
            retransmit: Retransmit::default(),
            clock: WireClock::default(),
            negotiated: None,
            #[cfg(feature = "crypto")]
            keys,
        }
    }

    /// Sets the time elapsed since the connection started; every packet built
    /// from here on carries it as its wire timestamp (§3.2.1). The machine reads
    /// no clock, so the driver calls this before each `start`, `feed` and `tick`.
    pub fn set_elapsed(&mut self, elapsed: core::time::Duration) {
        self.clock.set(elapsed);
    }

    /// The current state.
    pub fn state(&self) -> CallerHandshakeState {
        self.state
    }

    /// The negotiated parameters, once [`CallerHandshakeState::Connected`].
    pub fn negotiated(&self) -> Option<&NegotiatedParams> {
        self.negotiated.as_ref()
    }

    /// Builds the initial INDUCTION handshake (§4.3.1.1) and transitions to
    /// [`CallerHandshakeState::AwaitingInductionResponse`].
    ///
    /// # Errors
    /// [`Error::HandshakeOutOfSequence`] if called more than once.
    pub fn start(&mut self) -> Result<Vec<u8>> {
        if self.state != CallerHandshakeState::Idle {
            return Err(Error::HandshakeOutOfSequence {
                state: self.state.name(),
                reason: "start() called after the handshake already began",
            });
        }
        let hp = HandshakePacket {
            timestamp: SrtTimestamp::from_wire(self.clock.now()),
            dest_socket_id: SocketId::CONNECTION_REQUEST, // §4.3.1.1: 0 is interpreted as a connection request.
            version: HANDSHAKE_VERSION_4,
            encryption_field: EncryptionField::NoEncryption,
            extension_field: HandshakeExtensionFlags::new(INDUCTION_LEGACY_SOCKET_TYPE),
            initial_seq_number: self.config.initial_seq_number,
            mtu: self.config.mtu,
            max_flow_window_size: self.config.max_flow_window_size,
            handshake_type: HandshakeType::Induction,
            srt_socket_id: self.own_socket_id,
            syn_cookie: 0,
            peer_ip: self.config.local_ip,
            extensions: HandshakeExtensions(Vec::new()),
        };
        let bytes = handshake_sm::build_bytes(hp)?;
        self.retransmit.arm(&bytes);
        self.state = CallerHandshakeState::AwaitingInductionResponse;
        Ok(bytes)
    }

    /// Feeds an inbound control packet. Only meaningful while awaiting the
    /// Listener's INDUCTION or CONCLUSION response.
    ///
    /// A duplicate INDUCTION response while awaiting the CONCLUSION response
    /// is ignored (no output, no state change).
    ///
    /// # Errors
    /// [`Error::UnexpectedControlPacket`] if `packet` is not a Handshake
    /// packet; [`Error::HandshakeOutOfSequence`] if fed outside those two
    /// states (a driver bug, not a peer failure).
    pub fn feed(&mut self, packet: &ControlPacket<'_>) -> Result<Vec<HandshakeOutput>> {
        let hp = match packet {
            ControlPacket::Handshake(hp) => hp,
            other => {
                return Err(Error::UnexpectedControlPacket {
                    actual: other.control_type().name(),
                });
            }
        };
        match self.state {
            CallerHandshakeState::AwaitingInductionResponse => self.on_induction_response(hp),
            // A duplicate INDUCTION response (the Listener answers every
            // retransmitted INDUCTION, and a delayed first answer can arrive
            // after the second) is not a protocol violation once the
            // CONCLUSION is out: ignore it, keep waiting for the CONCLUSION
            // response. It used to be judged Rogue and abort the handshake.
            CallerHandshakeState::AwaitingConclusionResponse
                if hp.handshake_type == HandshakeType::Induction =>
            {
                Ok(Vec::new())
            }
            CallerHandshakeState::AwaitingConclusionResponse => self.on_conclusion_response(hp),
            _ => Err(Error::HandshakeOutOfSequence {
                state: self.state.name(),
                reason: "not awaiting a handshake response",
            }),
        }
    }

    /// Convenience wrapper: parses `bytes` as an [`ControlPacket`] then
    /// [`Self::feed`]s it.
    pub fn feed_bytes(&mut self, bytes: &[u8]) -> Result<Vec<HandshakeOutput>> {
        let packet = ControlPacket::parse(bytes)?;
        self.feed(&packet)
    }

    /// Advances retransmit timing by `elapsed` of the caller's own clock. If
    /// the handshake is waiting on a peer response and
    /// [`HandshakeConfig::retransmit_after`] has passed with none arriving,
    /// re-emits the last sent packet; after [`HandshakeConfig::max_retries`]
    /// such retransmissions, transitions to
    /// [`CallerHandshakeState::TimedOut`].
    pub fn tick(&mut self, elapsed: Duration) -> Vec<HandshakeOutput> {
        if !matches!(
            self.state,
            CallerHandshakeState::AwaitingInductionResponse
                | CallerHandshakeState::AwaitingConclusionResponse
        ) {
            return Vec::new();
        }
        let step = self.retransmit.tick(elapsed, &self.config);
        if matches!(step, RetransmitStep::TimedOut) {
            self.state = CallerHandshakeState::TimedOut;
        }
        step.into_outputs()
    }

    fn on_induction_response(&mut self, hp: &HandshakePacket<'_>) -> Result<Vec<HandshakeOutput>> {
        if let Some(reason) = RejectionReason::from_handshake_type(hp.handshake_type) {
            self.state = CallerHandshakeState::Rejected;
            return Ok(vec![HandshakeOutput::Rejected(reason)]);
        }
        if hp.handshake_type != HandshakeType::Induction {
            self.state = CallerHandshakeState::Rejected;
            return Ok(vec![HandshakeOutput::Rejected(RejectionReason::Rogue)]);
        }
        if hp.version != HANDSHAKE_VERSION_5 {
            // Not an SRT party (or an incompatible version) — §4.3.1.1.
            self.state = CallerHandshakeState::Rejected;
            return Ok(vec![HandshakeOutput::Rejected(RejectionReason::Version)]);
        }
        if hp.extension_field.get() != SRT_MAGIC_CODE {
            // §4.3.1.1: "whether the Extension Flags contains the magic
            // value 0x4A17; otherwise the connection is rejected."
            self.state = CallerHandshakeState::Rejected;
            return Ok(vec![HandshakeOutput::Rejected(RejectionReason::Rogue)]);
        }

        self.peer_socket_id = hp.srt_socket_id;
        self.syn_cookie = hp.syn_cookie;

        let hs_msg = HsExtMessage {
            srt_version: self.config.srt_version,
            srt_flags: self.config.flags,
            receiver_tsbpd_delay: self.config.latency,
            sender_tsbpd_delay: self.config.latency,
        };
        let ext_contents = handshake_sm::ConclusionExtensionContents::new(
            hs_msg,
            self.config.stream_id.as_deref(),
            self.config.group,
        );
        // §6.1.5: the connection initiator (Caller) is the one that sends
        // the Key Material request, piggybacked on this same CONCLUSION.
        #[cfg(feature = "crypto")]
        let mut ext_contents = ext_contents;
        #[cfg(feature = "crypto")]
        if let Some(crypto) = &self.config.crypto {
            let keys = self.keys.as_ref().ok_or(Error::InvalidConfig {
                field: "handshake.encryption_field",
                rule: "key material requires an advertised AES cipher",
            })?;
            ext_contents.set_key_material(
                crate::packet::ExtensionType::KmReq,
                handshake_sm::build_key_material_contents(crypto.passphrase(), keys)?,
            );
        }
        let (extensions, ext_flags) =
            handshake_sm::build_conclusion_extensions(ExtensionType::HsReq, &ext_contents);

        let hp_out = HandshakePacket {
            timestamp: SrtTimestamp::from_wire(self.clock.now()),
            // 0, not the captured Listener Socket ID: draft §4.3.1, and a real SRT listener only accepts it (`tests/it/libsrt_*`).
            dest_socket_id: SocketId::CONNECTION_REQUEST,
            version: HANDSHAKE_VERSION_5,
            encryption_field: self.config.encryption_field,
            extension_field: HandshakeExtensionFlags::new(ext_flags),
            initial_seq_number: self.config.initial_seq_number,
            mtu: self.config.mtu,
            max_flow_window_size: self.config.max_flow_window_size,
            handshake_type: HandshakeType::Conclusion,
            srt_socket_id: self.own_socket_id,
            syn_cookie: self.syn_cookie,
            peer_ip: self.config.local_ip,
            extensions,
        };
        let bytes = handshake_sm::build_bytes(hp_out)?;
        self.retransmit.arm_fresh(&bytes);
        self.state = CallerHandshakeState::AwaitingConclusionResponse;
        Ok(vec![HandshakeOutput::Send(bytes)])
    }

    fn on_conclusion_response(&mut self, hp: &HandshakePacket<'_>) -> Result<Vec<HandshakeOutput>> {
        if let Some(reason) = RejectionReason::from_handshake_type(hp.handshake_type) {
            self.state = CallerHandshakeState::Rejected;
            return Ok(vec![HandshakeOutput::Rejected(reason)]);
        }
        if hp.handshake_type != HandshakeType::Conclusion {
            self.state = CallerHandshakeState::Rejected;
            return Ok(vec![HandshakeOutput::Rejected(RejectionReason::Rogue)]);
        }
        if hp.version != HANDSHAKE_VERSION_5 {
            self.state = CallerHandshakeState::Rejected;
            return Ok(vec![HandshakeOutput::Rejected(RejectionReason::Version)]);
        }

        if hp.initial_seq_number > crate::packet::SEQ_NUMBER_MASK {
            // Not a 31-bit sequence number (§3.1): it would seed the receive
            // side out of range and stall the connection.
            self.state = CallerHandshakeState::Rejected;
            return Ok(vec![HandshakeOutput::Rejected(RejectionReason::Rogue)]);
        }

        if hp.mtu == 0 || hp.max_flow_window_size == 0 {
            self.state = CallerHandshakeState::Rejected;
            return Ok(vec![HandshakeOutput::Rejected(RejectionReason::Rogue)]);
        }

        // Re-capture the Listener's Socket ID from the CONCLUSION itself, not the stale INDUCTION one — draft §4.3.1; libsrt interop.
        self.peer_socket_id = hp.srt_socket_id;

        let parsed = match handshake_sm::parse_peer_extensions(hp) {
            Ok(p) => p,
            Err(_) => {
                self.state = CallerHandshakeState::Rejected;
                return Ok(vec![HandshakeOutput::Rejected(RejectionReason::Rogue)]);
            }
        };
        let peer_msg = match parsed.hs_msg {
            Some(m) => m,
            None => {
                self.state = CallerHandshakeState::Rejected;
                return Ok(vec![HandshakeOutput::Rejected(RejectionReason::Rogue)]);
            }
        };

        // §6.1.5: this Caller (the initiator) already holds the plaintext
        // SEK/Salt it generated itself — it does not need to unwrap
        // anything. It only needs the Listener's echo to *confirm* the
        // Listener derived the same SEK (§6.1.5, "the responder echoes the
        // same KM message back to prove it derived the same SEK"); a
        // missing or mismatched echo means the Listener does not have (or
        // never confirmed) the SEK.
        #[cfg(feature = "crypto")]
        let crypto_result: Option<handshake_sm::RecoveredSek> =
            match (&self.config.crypto, &self.keys) {
                (None, _) => None,
                (Some(crypto), Some(keys)) => match &parsed.km {
                    Some(echoed)
                        if handshake_sm::verify_km_echo(crypto.passphrase(), keys, echoed) =>
                    {
                        Some((handshake_sm::SecretBytes::new(keys.sek.to_vec()), keys.salt))
                    }
                    _ => {
                        self.state = CallerHandshakeState::Rejected;
                        return Ok(vec![HandshakeOutput::Rejected(RejectionReason::BadSecret)]);
                    }
                },
                (Some(_), None) => {
                    self.state = CallerHandshakeState::Rejected;
                    return Ok(vec![HandshakeOutput::Rejected(RejectionReason::BadSecret)]);
                }
            };

        let negotiated = NegotiatedParams {
            version: HANDSHAKE_VERSION_5,
            flags: crate::packet::HandshakeExtensionMessageFlags::new(
                self.config.flags.get() & peer_msg.srt_flags.get(),
            ),
            latency: handshake_sm::negotiate_latency(self.config.latency, &peer_msg),
            own_socket_id: self.own_socket_id,
            peer_socket_id: self.peer_socket_id,
            mtu: self.config.mtu.min(hp.mtu),
            max_flow_window_size: self
                .config
                .max_flow_window_size
                .min(hp.max_flow_window_size),
            stream_id: self.config.stream_id.clone(),
            group: self.config.group,
            #[cfg(feature = "crypto")]
            sek: crypto_result.as_ref().map(|(sek, _)| sek.clone()),
            #[cfg(feature = "crypto")]
            salt: crypto_result.as_ref().map(|(_, salt)| *salt),
            #[cfg(feature = "crypto")]
            passphrase: crypto_result
                .as_ref()
                .and(self.config.crypto.as_ref())
                .map(|crypto| handshake_sm::SecretBytes::new(crypto.passphrase().to_vec())),
        };
        self.negotiated = Some(negotiated.clone());
        self.state = CallerHandshakeState::Connected;
        Ok(vec![HandshakeOutput::Connected(negotiated)])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packet::handshake::{HS_EXT_FLAG_HSREQ, HandshakeType};

    #[test]
    fn start_is_idempotent_guard() {
        let mut c = CallerHandshake::new(
            1,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
            crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        assert!(c.start().is_ok());
        assert!(matches!(
            c.start(),
            Err(crate::error::Error::HandshakeOutOfSequence { .. })
        ));
    }

    /// `peer_socket_id` must come from the CONCLUSION response, not a stale INDUCTION one (draft §4.3.1).
    #[test]
    fn conclusion_response_socket_id_overrides_induction_one() {
        use crate::packet::handshake::build_extension_block;

        const INDUCTION_LISTENER_ID: u32 = 0x1111_2222;
        const CONCLUSION_LISTENER_ID: u32 = 0x3333_4444;

        let mut c = CallerHandshake::new(
            0xAAAA_BBBB,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
            crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        c.start().unwrap();
        c.feed(&induction_response(0xC0FF_EE00, INDUCTION_LISTENER_ID))
            .unwrap();

        let hs_msg = HsExtMessage {
            srt_version: 0x0105_0000,
            srt_flags: HandshakeConfig::for_profile(broadcast_core::Profile::Server).flags,
            receiver_tsbpd_delay: Duration::from_millis(120),
            sender_tsbpd_delay: Duration::from_millis(120),
        };
        let ext = build_extension_block(ExtensionType::HsRsp, &hs_msg.to_bytes()).unwrap();
        let conclusion_response = ControlPacket::Handshake(HandshakePacket {
            timestamp: SrtTimestamp::ZERO,
            dest_socket_id: SocketId::from_wire(0xAAAA_BBBB),
            version: HANDSHAKE_VERSION_5,
            encryption_field: EncryptionField::NoEncryption,
            extension_field: HandshakeExtensionFlags::new(0x0001),
            initial_seq_number: 0,
            mtu: 1500,
            max_flow_window_size: 8192,
            handshake_type: HandshakeType::Conclusion,
            srt_socket_id: CONCLUSION_LISTENER_ID,
            syn_cookie: 0xC0FF_EE00,
            peer_ip: [0; 4],
            extensions: HandshakeExtensions::parse(&ext).expect("test extension bytes"),
        });
        let outputs = c.feed(&conclusion_response).unwrap();
        assert!(
            outputs
                .iter()
                .any(|o| matches!(o, HandshakeOutput::Connected(_))),
            "expected Connected, got {outputs:?}"
        );
        assert_eq!(c.state(), CallerHandshakeState::Connected);
        assert_eq!(
            c.negotiated().unwrap().peer_socket_id,
            CONCLUSION_LISTENER_ID,
            "peer_socket_id must come from the CONCLUSION response, not the stale INDUCTION one"
        );
    }

    #[test]
    fn induction_wire_values_match_draft_4_3_1_1() {
        let mut c = CallerHandshake::new(
            0xAAAA_BBBB,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
            crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        let bytes = c.start().unwrap();
        let pkt = ControlPacket::parse(&bytes).unwrap();
        match pkt {
            ControlPacket::Handshake(hp) => {
                assert_eq!(hp.version, HANDSHAKE_VERSION_4);
                assert_eq!(hp.encryption_field, EncryptionField::NoEncryption);
                assert_eq!(hp.extension_field.get(), INDUCTION_LEGACY_SOCKET_TYPE);
                assert_eq!(hp.handshake_type, HandshakeType::Induction);
                assert_eq!(hp.srt_socket_id, 0xAAAA_BBBB);
                assert_eq!(hp.syn_cookie, 0);
                assert_eq!(hp.dest_socket_id, SocketId::CONNECTION_REQUEST);
            }
            _ => panic!("expected handshake"),
        }
        assert_eq!(c.state(), CallerHandshakeState::AwaitingInductionResponse);
    }

    fn induction_response(cookie: u32, listener_id: u32) -> ControlPacket<'static> {
        ControlPacket::Handshake(HandshakePacket {
            timestamp: SrtTimestamp::ZERO,
            dest_socket_id: SocketId::from_wire(0xAAAA_BBBB),
            version: HANDSHAKE_VERSION_5,
            encryption_field: EncryptionField::NoEncryption,
            extension_field: HandshakeExtensionFlags::new(SRT_MAGIC_CODE),
            initial_seq_number: 0,
            mtu: 1500,
            max_flow_window_size: 8192,
            handshake_type: HandshakeType::Induction,
            srt_socket_id: listener_id,
            syn_cookie: cookie,
            peer_ip: [0; 4],
            extensions: HandshakeExtensions(Vec::new()),
        })
    }

    #[test]
    fn conclusion_carries_the_captured_cookie_and_hsreq() {
        let mut c = CallerHandshake::new(
            0xAAAA_BBBB,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
            crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        c.start().unwrap();
        let outputs = c
            .feed(&induction_response(0xC0FF_EE00, 0x1111_2222))
            .unwrap();
        assert_eq!(outputs.len(), 1);
        let bytes = match &outputs[0] {
            HandshakeOutput::Send(b) => b.clone(),
            other => panic!("expected Send, got {other:?}"),
        };
        let pkt = ControlPacket::parse(&bytes).unwrap();
        match pkt {
            ControlPacket::Handshake(hp) => {
                assert_eq!(hp.version, HANDSHAKE_VERSION_5);
                assert_eq!(hp.handshake_type, HandshakeType::Conclusion);
                assert_eq!(hp.syn_cookie, 0xC0FF_EE00);
                // See `on_induction_response`.
                assert_eq!(hp.dest_socket_id, SocketId::CONNECTION_REQUEST);
                assert_eq!(
                    hp.extension_field.get() & HS_EXT_FLAG_HSREQ,
                    HS_EXT_FLAG_HSREQ
                );
                let blocks: Vec<_> = hp.extensions.iter().collect();
                assert_eq!(blocks.len(), 1);
                assert_eq!(blocks[0].ext_type, ExtensionType::HsReq);
            }
            _ => panic!("expected handshake"),
        }
        assert_eq!(c.state(), CallerHandshakeState::AwaitingConclusionResponse);
    }

    #[test]
    fn induction_response_bad_magic_is_rejected() {
        let mut c = CallerHandshake::new(
            1,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
            crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        c.start().unwrap();
        let mut bad = induction_response(1, 2);
        if let ControlPacket::Handshake(hp) = &mut bad {
            hp.extension_field = HandshakeExtensionFlags::new(0x0000);
        }
        let outputs = c.feed(&bad).unwrap();
        assert_eq!(
            outputs,
            vec![HandshakeOutput::Rejected(RejectionReason::Rogue)]
        );
        assert_eq!(c.state(), CallerHandshakeState::Rejected);
    }

    #[test]
    fn induction_response_bad_version_is_rejected() {
        let mut c = CallerHandshake::new(
            1,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
            crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        c.start().unwrap();
        let mut bad = induction_response(1, 2);
        if let ControlPacket::Handshake(hp) = &mut bad {
            hp.version = HANDSHAKE_VERSION_4;
        }
        let outputs = c.feed(&bad).unwrap();
        assert_eq!(
            outputs,
            vec![HandshakeOutput::Rejected(RejectionReason::Version)]
        );
        assert_eq!(c.state(), CallerHandshakeState::Rejected);
    }

    #[test]
    fn explicit_peer_rejection_is_surfaced() {
        let mut c = CallerHandshake::new(
            1,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
            crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        c.start().unwrap();
        let mut rejected = induction_response(1, 2);
        if let ControlPacket::Handshake(hp) = &mut rejected {
            hp.handshake_type = RejectionReason::Backlog.to_handshake_type();
        }
        let outputs = c.feed(&rejected).unwrap();
        assert_eq!(
            outputs,
            vec![HandshakeOutput::Rejected(RejectionReason::Backlog)]
        );
        assert_eq!(c.state(), CallerHandshakeState::Rejected);
    }

    #[test]
    fn feed_before_start_is_out_of_sequence() {
        let mut c = CallerHandshake::new(
            1,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
            crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        let resp = induction_response(1, 2);
        assert!(matches!(
            c.feed(&resp),
            Err(Error::HandshakeOutOfSequence { .. })
        ));
    }

    #[test]
    fn feed_rejects_non_handshake_packets() {
        use crate::packet::misc::KeepAlivePacket;
        let mut c = CallerHandshake::new(
            1,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
            crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        c.start().unwrap();
        let ka = ControlPacket::KeepAlive(KeepAlivePacket {
            timestamp: SrtTimestamp::ZERO,
            dest_socket_id: SocketId::CONNECTION_REQUEST,
            libsrt_pad: false,
        });
        assert!(matches!(
            c.feed(&ka),
            Err(Error::UnexpectedControlPacket { .. })
        ));
    }

    #[test]
    fn tick_retransmits_then_times_out() {
        let config = HandshakeConfig {
            retransmit_after: Duration::from_millis(500),
            max_retries: 1,
            ..HandshakeConfig::for_profile(broadcast_core::Profile::Server)
        };
        let mut c = CallerHandshake::new(
            1,
            config,
            crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        let first = c.start().unwrap();

        let step = Duration::from_millis(250);
        assert_eq!(c.tick(step), Vec::new()); // 250 ms, under the 500 ms floor
        let out = c.tick(step); // 500 ms: retransmit #1
        assert_eq!(out, vec![HandshakeOutput::Send(first.clone())]);

        assert_eq!(c.tick(step), Vec::new());
        let out = c.tick(step); // retransmit #2 exceeds max_retries=1
        assert_eq!(out, vec![HandshakeOutput::TimedOut]);
        assert_eq!(c.state(), CallerHandshakeState::TimedOut);
    }

    #[test]
    fn a_tick_elapsed_past_the_period_is_measured_not_counted() {
        let config = HandshakeConfig {
            retransmit_after: Duration::from_millis(500),
            max_retries: 2,
            ..HandshakeConfig::for_profile(broadcast_core::Profile::Server)
        };
        let mut c = CallerHandshake::new(
            1,
            config,
            crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        let first = c.start().unwrap();
        let out = c.tick(Duration::from_millis(600));
        assert_eq!(
            out,
            vec![HandshakeOutput::Send(first)],
            "one 600 ms step is past the 500 ms period: one retransmit, not zero"
        );
    }

    /// r08-SRT-W10: a duplicate INDUCTION response after the CONCLUSION has
    /// been sent is ignored; the handshake still completes on the real
    /// CONCLUSION response (it used to be judged Rogue and abort).
    #[test]
    fn duplicate_induction_response_while_awaiting_conclusion_is_ignored() {
        use crate::packet::handshake::build_extension_block;
        let mut c = CallerHandshake::new(
            0xAAAA_BBBB,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
            crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        c.start().unwrap();
        c.feed(&induction_response(0xC0FF_EE00, 0x1111_2222))
            .unwrap();
        assert_eq!(c.state(), CallerHandshakeState::AwaitingConclusionResponse);

        let out = c
            .feed(&induction_response(0xC0FF_EE00, 0x1111_2222))
            .unwrap();
        assert_eq!(out, Vec::new());
        assert_eq!(c.state(), CallerHandshakeState::AwaitingConclusionResponse);

        let hs_msg = HsExtMessage {
            srt_version: 0x0105_0000,
            srt_flags: HandshakeConfig::for_profile(broadcast_core::Profile::Server).flags,
            receiver_tsbpd_delay: Duration::from_millis(120),
            sender_tsbpd_delay: Duration::from_millis(120),
        };
        let ext = build_extension_block(ExtensionType::HsRsp, &hs_msg.to_bytes()).unwrap();
        let response = ControlPacket::Handshake(HandshakePacket {
            timestamp: SrtTimestamp::ZERO,
            dest_socket_id: SocketId::from_wire(0xAAAA_BBBB),
            version: HANDSHAKE_VERSION_5,
            encryption_field: EncryptionField::NoEncryption,
            extension_field: HandshakeExtensionFlags::new(0x0001),
            initial_seq_number: 0,
            mtu: 1500,
            max_flow_window_size: 8192,
            handshake_type: HandshakeType::Conclusion,
            srt_socket_id: 0x1111_2222,
            syn_cookie: 0xC0FF_EE00,
            peer_ip: [0; 4],
            extensions: HandshakeExtensions::parse(&ext).expect("test extension bytes"),
        });
        let out = c.feed(&response).unwrap();
        assert!(
            out.iter()
                .any(|o| matches!(o, HandshakeOutput::Connected(_)))
        );
        assert_eq!(c.state(), CallerHandshakeState::Connected);
    }

    fn conclusion_response_with(mtu: u32, mfw: u32, isn: u32) -> Vec<u8> {
        use crate::packet::handshake::build_extension_block;
        let hs_msg = HsExtMessage {
            srt_version: 0x0105_0000,
            srt_flags: HandshakeConfig::for_profile(broadcast_core::Profile::Server).flags,
            receiver_tsbpd_delay: Duration::from_millis(120),
            sender_tsbpd_delay: Duration::from_millis(120),
        };
        let ext = build_extension_block(ExtensionType::HsRsp, &hs_msg.to_bytes()).unwrap();
        let pkt = ControlPacket::Handshake(HandshakePacket {
            timestamp: SrtTimestamp::ZERO,
            dest_socket_id: SocketId::from_wire(0xAAAA_BBBB),
            version: HANDSHAKE_VERSION_5,
            encryption_field: EncryptionField::NoEncryption,
            extension_field: HandshakeExtensionFlags::new(0x0001),
            initial_seq_number: isn,
            mtu,
            max_flow_window_size: mfw,
            handshake_type: HandshakeType::Conclusion,
            srt_socket_id: 0x3333_4444,
            syn_cookie: 0xC0FF_EE00,
            peer_ip: [0; 4],
            extensions: HandshakeExtensions::parse(&ext).expect("test extension bytes"),
        });
        let mut buf = alloc::vec![0u8; pkt.serialized_len()];
        pkt.serialize_into(&mut buf).unwrap();
        buf
    }

    fn caller_awaiting_conclusion() -> CallerHandshake {
        let mut c = CallerHandshake::new(
            0xAAAA_BBBB,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
            crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        c.start().unwrap();
        c.feed(&induction_response(0xC0FF_EE00, 0x1111_2222))
            .unwrap();
        c
    }

    /// §3.2.1: the smaller of both sides' MTU and Maximum Flow Window Size.
    #[test]
    fn negotiated_mtu_and_flow_window_are_the_smaller_of_both() {
        for (peer_mtu, peer_mfw, want_mtu, want_mfw) in [
            (576, 64, 576, 64),
            (9000, 65_536, 1500, 8192),
            (1500, 64, 1500, 64),
        ] {
            let mut c = caller_awaiting_conclusion();
            c.feed_bytes(&conclusion_response_with(peer_mtu, peer_mfw, 5))
                .unwrap();
            let n = c.negotiated().expect("connected");
            assert_eq!((n.mtu, n.max_flow_window_size), (want_mtu, want_mfw));
        }
    }

    /// A listener ISN that is not a 31-bit sequence number is refused.
    #[test]
    fn a_peer_isn_wider_than_31_bits_is_rejected() {
        let mut c = caller_awaiting_conclusion();
        let out = c
            .feed_bytes(&conclusion_response_with(1500, 8192, 0x8000_0000))
            .unwrap();
        assert_eq!(out, vec![HandshakeOutput::Rejected(RejectionReason::Rogue)]);
        assert_eq!(c.state(), CallerHandshakeState::Rejected);
        let mut c = caller_awaiting_conclusion();
        c.feed_bytes(&conclusion_response_with(1500, 8192, 0x7FFF_FFFF))
            .unwrap();
        assert_eq!(c.state(), CallerHandshakeState::Connected);
    }

    fn conclusion_with_peer_flags(peer_flags: u32) -> ControlPacket<'static> {
        use crate::packet::handshake::{HandshakeExtensionMessageFlags, build_extension_block};
        let hs_msg = HsExtMessage {
            srt_version: 0x0105_0000,
            srt_flags: HandshakeExtensionMessageFlags::new(peer_flags),
            receiver_tsbpd_delay: Duration::from_millis(120),
            sender_tsbpd_delay: Duration::from_millis(120),
        };
        let ext: &'static [u8] = alloc::vec::Vec::leak(
            build_extension_block(ExtensionType::HsRsp, &hs_msg.to_bytes()).unwrap(),
        );
        ControlPacket::Handshake(HandshakePacket {
            timestamp: SrtTimestamp::ZERO,
            dest_socket_id: SocketId::from_wire(0xAAAA_BBBB),
            version: HANDSHAKE_VERSION_5,
            encryption_field: EncryptionField::NoEncryption,
            extension_field: HandshakeExtensionFlags::new(0x0001),
            initial_seq_number: 0,
            mtu: 1500,
            max_flow_window_size: 8192,
            handshake_type: HandshakeType::Conclusion,
            srt_socket_id: 0x3333_4444,
            syn_cookie: 0xC0FF_EE00,
            peer_ip: [0; 4],
            extensions: HandshakeExtensions::parse(ext).expect("test extension bytes"),
        })
    }

    /// §3.2.1.1: the connection's flags are the bitwise intersection of both
    /// sides' advertised sets, never a union or a symmetric difference.
    #[test]
    fn negotiated_flags_are_the_intersection_of_both_sides() {
        use crate::packet::handshake::{
            HS_MSG_FLAG_PERIODICNAK, HS_MSG_FLAG_REXMITFLG, HS_MSG_FLAG_TLPKTDROP,
            HS_MSG_FLAG_TSBPDRCV, HS_MSG_FLAG_TSBPDSND, HandshakeExtensionMessageFlags,
        };
        let local = HS_MSG_FLAG_TSBPDSND
            | HS_MSG_FLAG_TSBPDRCV
            | HS_MSG_FLAG_TLPKTDROP
            | HS_MSG_FLAG_PERIODICNAK
            | HS_MSG_FLAG_REXMITFLG;
        let peer = HS_MSG_FLAG_TSBPDSND | HS_MSG_FLAG_TSBPDRCV | HS_MSG_FLAG_REXMITFLG;
        let config = HandshakeConfig::for_profile(broadcast_core::Profile::Server)
            .with_flags(HandshakeExtensionMessageFlags::new(local));
        let mut c = CallerHandshake::new(
            0xAAAA_BBBB,
            config,
            crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        c.start().unwrap();
        c.feed(&induction_response(0xC0FF_EE00, 0x1111_2222))
            .unwrap();
        c.feed(&conclusion_with_peer_flags(peer)).unwrap();
        assert_eq!(
            c.negotiated().expect("connected").flags,
            HandshakeExtensionMessageFlags::new(peer)
        );
    }

    #[test]
    fn negotiated_flags_drop_a_flag_only_the_peer_advertises() {
        use crate::packet::handshake::{
            HS_MSG_FLAG_TLPKTDROP, HS_MSG_FLAG_TSBPDSND, HandshakeExtensionMessageFlags,
        };
        let config = HandshakeConfig::for_profile(broadcast_core::Profile::Server)
            .with_flags(HandshakeExtensionMessageFlags::new(HS_MSG_FLAG_TSBPDSND));
        let mut c = CallerHandshake::new(
            0xAAAA_BBBB,
            config,
            crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        c.start().unwrap();
        c.feed(&induction_response(0xC0FF_EE00, 0x1111_2222))
            .unwrap();
        c.feed(&conclusion_with_peer_flags(
            HS_MSG_FLAG_TSBPDSND | HS_MSG_FLAG_TLPKTDROP,
        ))
        .unwrap();
        assert_eq!(
            c.negotiated().expect("connected").flags,
            HandshakeExtensionMessageFlags::new(HS_MSG_FLAG_TSBPDSND)
        );
    }

    /// The configured SRT version, flags and local IP are the ones the
    /// CONCLUSION's HSREQ and CIF actually advertise.
    #[test]
    fn configured_handshake_values_are_carried_on_the_wire() {
        use crate::packet::handshake::HandshakeExtensionMessageFlags;
        let config = HandshakeConfig::for_profile(broadcast_core::Profile::Server)
            .with_srt_version(0x0105_0003)
            .with_flags(HandshakeExtensionMessageFlags::new(0x0000_0063))
            .with_local_ip([10, 0, 0, 7]);
        let mut c = CallerHandshake::new(
            0xAAAA_BBBB,
            config,
            crate::handshake_sm::ConnectionNonce::new([0x4E; 16]),
        );
        c.start().unwrap();
        let outputs = c
            .feed(&induction_response(0xC0FF_EE00, 0x1111_2222))
            .unwrap();
        let bytes = match &outputs[0] {
            HandshakeOutput::Send(b) => b.clone(),
            other => panic!("expected Send, got {other:?}"),
        };
        let ControlPacket::Handshake(hp) = ControlPacket::parse(&bytes).unwrap() else {
            panic!("expected handshake");
        };
        assert_eq!(hp.peer_ip, [10, 0, 0, 7]);
        let parsed = crate::handshake_sm::parse_peer_extensions(&hp).expect("extensions");
        let msg = parsed.hs_msg.expect("HSREQ");
        assert_eq!(msg.srt_version, 0x0105_0003);
        assert_eq!(msg.srt_flags.get(), 0x0000_0063);
    }

    #[test]
    fn state_labels_match_the_diagram_names() {
        assert_eq!(CallerHandshakeState::Idle.name(), "Idle");
        assert_eq!(
            CallerHandshakeState::AwaitingInductionResponse.name(),
            "AwaitingInductionResponse"
        );
        assert_eq!(
            CallerHandshakeState::AwaitingConclusionResponse.name(),
            "AwaitingConclusionResponse"
        );
        assert_eq!(CallerHandshakeState::Connected.name(), "Connected");
        assert_eq!(CallerHandshakeState::Rejected.name(), "Rejected");
        assert_eq!(CallerHandshakeState::TimedOut.name(), "TimedOut");
    }
}
