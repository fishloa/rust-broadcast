//! Listener-side handshake engine — `draft-sharabayko-srt-01` §4.3.1
//! (Caller-Listener Handshake), Listener role.
//!
//! [`ListenerHandshake`] is the mirror of [`crate::caller::CallerHandshake`]:
//! it starts passively (no output) and reacts to inbound handshake packets
//! via [`ListenerHandshake::feed`].
//!
//! Flow implemented (§4.3.1.1 / §4.3.1.2):
//!
//! 1. `feed()` the Caller's INDUCTION: reply with an INDUCTION response
//!    (Version 5, the SRT magic code `0x4A17`, the configured/derived SYN
//!    Cookie) regardless of what the Caller sent — per §4.3.1.1 the Listener
//!    "still does not know if the Caller is SRT or UDT" at this point and
//!    "responds with the same set of values regardless."
//! 2. `feed()` the Caller's CONCLUSION: validate `Handshake Type`, `Version`,
//!    the echoed SYN Cookie, and decode the extensions (HSREQ, optional
//!    Stream ID / Group). On success, reply with the CONCLUSION response
//!    (HSRSP + optional Group) and reach
//!    [`ListenerHandshakeState::Connected`] with [`NegotiatedParams`]. On
//!    failure, reply with a rejection handshake packet (`Handshake Type` =
//!    `1000 + code`, §4.3, Table 7) and reach
//!    [`ListenerHandshakeState::Rejected`].

use alloc::vec;
use alloc::vec::Vec;
use core::time::Duration;

use crate::error::{Error, Result};
use crate::handshake_sm::{
    self, HANDSHAKE_VERSION_5, HandshakeConfig, HandshakeOutput, NegotiatedParams, RejectionReason,
    Retransmit, RetransmitStep, SRT_MAGIC_CODE, WireClock,
};
use crate::packet::number::{SocketId, SrtTimestamp};
use crate::packet::{
    ControlPacket, EncryptionField, ExtensionType, HandshakeExtensionFlags, HandshakeExtensions,
    HandshakePacket, HandshakeType, HsExtMessage,
};

/// Listener-side handshake lifecycle state (`draft-sharabayko-srt-01` §4.3.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum ListenerHandshakeState {
    /// Waiting for the Caller's INDUCTION.
    Idle,
    /// INDUCTION response sent; awaiting the Caller's CONCLUSION.
    AwaitingConclusion,
    /// The handshake completed; [`NegotiatedParams`] are available.
    Connected,
    /// The handshake was rejected (the Caller sent invalid data).
    Rejected,
    /// No CONCLUSION arrived after the configured retry budget.
    TimedOut,
}

impl ListenerHandshakeState {
    /// A short label for this state.
    pub fn name(&self) -> &'static str {
        match self {
            ListenerHandshakeState::Idle => "Idle",
            ListenerHandshakeState::AwaitingConclusion => "AwaitingConclusion",
            ListenerHandshakeState::Connected => "Connected",
            ListenerHandshakeState::Rejected => "Rejected",
            ListenerHandshakeState::TimedOut => "TimedOut",
        }
    }
}

broadcast_core::impl_spec_display!(ListenerHandshakeState);

/// A driveable Listener-side SRT handshake (`draft-sharabayko-srt-01`
/// §4.3.1). `syn_cookie` is supplied by the caller/driver — this crate's core
/// never reads a clock or a socket address; see
/// [`crate::cookie::derive_cookie`] for a ready-made (non-standardized)
/// derivation helper.
#[derive(Debug)]
pub struct ListenerHandshake {
    own_socket_id: u32,
    syn_cookie: u32,
    config: HandshakeConfig,
    state: ListenerHandshakeState,
    peer_socket_id: u32,
    retransmit: Retransmit,
    clock: WireClock,
    negotiated: Option<NegotiatedParams>,
    #[cfg(feature = "crypto")]
    kek_cache: crate::crypto::KekCache,
}

impl ListenerHandshake {
    /// Creates a fresh Listener handshake in [`ListenerHandshakeState::Idle`],
    /// with the SYN Cookie it will hand out on INDUCTION and check on
    /// CONCLUSION.
    pub fn new(own_socket_id: u32, syn_cookie: u32, config: HandshakeConfig) -> Self {
        ListenerHandshake {
            own_socket_id,
            syn_cookie,
            config,
            state: ListenerHandshakeState::Idle,
            peer_socket_id: 0,
            retransmit: Retransmit::default(),
            clock: WireClock::default(),
            negotiated: None,
            #[cfg(feature = "crypto")]
            kek_cache: crate::crypto::KekCache::new(),
        }
    }

    /// A machine already past its INDUCTION, for a driver that answered the
    /// INDUCTION statelessly and has only now, on a cookie-validated
    /// CONCLUSION, allocated the connection's state (#2820).
    #[cfg(feature = "tokio")]
    pub(crate) fn awaiting_conclusion(
        own_socket_id: u32,
        syn_cookie: u32,
        config: HandshakeConfig,
    ) -> Self {
        ListenerHandshake {
            own_socket_id,
            syn_cookie,
            config,
            state: ListenerHandshakeState::AwaitingConclusion,
            peer_socket_id: 0,
            retransmit: Retransmit::default(),
            clock: WireClock::default(),
            negotiated: None,
            #[cfg(feature = "crypto")]
            kek_cache: crate::crypto::KekCache::new(),
        }
    }

    /// Sets the time elapsed since the connection started; every packet built
    /// from here on carries it as its wire timestamp (§3.2.1). The machine reads
    /// no clock, so the driver calls this before each `start`, `feed` and `tick`.
    pub fn set_elapsed(&mut self, elapsed: core::time::Duration) {
        self.clock.set(elapsed);
    }

    /// The current state.
    pub fn state(&self) -> ListenerHandshakeState {
        self.state
    }

    /// The negotiated parameters, once [`ListenerHandshakeState::Connected`].
    pub fn negotiated(&self) -> Option<&NegotiatedParams> {
        self.negotiated.as_ref()
    }

    /// Feeds an inbound control packet.
    ///
    /// A repeated INDUCTION while awaiting the CONCLUSION re-sends the
    /// INDUCTION response; a repeated CONCLUSION from the connected peer
    /// (matching Socket ID and cookie) re-sends the CONCLUSION response.
    ///
    /// # Errors
    /// [`Error::UnexpectedControlPacket`] if `packet` is not a Handshake
    /// packet; [`Error::HandshakeOutOfSequence`] if fed in a state that
    /// expects nothing more (a driver bug, or a stranger's packet after the
    /// handshake finished — not a peer failure).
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
            ListenerHandshakeState::Idle => self.on_induction(hp),
            // The Caller retransmits its INDUCTION until it hears an answer,
            // so a repeat here means the answer was lost: answer again (the
            // INDUCTION response is deterministic — same cookie) instead of
            // rejecting the Caller's second INDUCTION as Rogue.
            ListenerHandshakeState::AwaitingConclusion
                if hp.handshake_type == HandshakeType::Induction =>
            {
                self.on_induction(hp)
            }
            ListenerHandshakeState::AwaitingConclusion => self.on_conclusion(hp),
            // The Caller retransmits its CONCLUSION until it hears our
            // response; if that response was lost the Caller repeats the
            // very same CONCLUSION (same Socket ID, same cookie). libsrt
            // re-sends its response to a repeated CONCLUSION, and so do we —
            // otherwise one lost datagram leaves the Caller timing out
            // against a Listener that already considers it connected. Only
            // the exact connected peer is answered; anything else is
            // out-of-sequence as before.
            ListenerHandshakeState::Connected
                if hp.handshake_type == HandshakeType::Conclusion
                    && hp.srt_socket_id == self.peer_socket_id
                    && hp.syn_cookie == self.syn_cookie =>
            {
                Ok(self
                    .retransmit
                    .last_sent()
                    .map(|bytes| HandshakeOutput::Send(bytes.to_vec()))
                    .into_iter()
                    .collect())
            }
            _ => Err(Error::HandshakeOutOfSequence {
                state: self.state.name(),
                reason: "not awaiting an induction or conclusion",
            }),
        }
    }

    /// [`Self::feed`] with the KEKs of `kek_cache`, which keeps what this
    /// packet derives.
    #[cfg(feature = "tokio")]
    pub(crate) fn feed_with_keks(
        &mut self,
        packet: &ControlPacket<'_>,
        kek_cache: &mut crate::crypto::KekCache,
    ) -> Result<Vec<HandshakeOutput>> {
        core::mem::swap(&mut self.kek_cache, kek_cache);
        let outputs = self.feed(packet);
        core::mem::swap(&mut self.kek_cache, kek_cache);
        outputs
    }

    /// Convenience wrapper: parses `bytes` as a [`ControlPacket`] then
    /// [`Self::feed`]s it.
    pub fn feed_bytes(&mut self, bytes: &[u8]) -> Result<Vec<HandshakeOutput>> {
        let packet = ControlPacket::parse(bytes)?;
        self.feed(&packet)
    }

    /// Advances retransmit timing by `elapsed` of the caller's own clock,
    /// mirroring [`crate::caller::CallerHandshake::tick`].
    pub fn tick(&mut self, elapsed: Duration) -> Vec<HandshakeOutput> {
        if self.state != ListenerHandshakeState::AwaitingConclusion {
            return Vec::new();
        }
        let step = self.retransmit.tick(elapsed, &self.config);
        if matches!(step, RetransmitStep::TimedOut) {
            self.state = ListenerHandshakeState::TimedOut;
        }
        step.into_outputs()
    }

    fn on_induction(&mut self, hp: &HandshakePacket<'_>) -> Result<Vec<HandshakeOutput>> {
        if hp.handshake_type != HandshakeType::Induction {
            return Err(Error::HandshakeOutOfSequence {
                state: self.state.name(),
                reason: "expected an INDUCTION handshake",
            });
        }
        // The ISN seeds the receiver's sequence tracking; it is a 31-bit
        // number (§3.1), and one that is not would stall the connection (the
        // ack point could never be reached).
        if hp.initial_seq_number > crate::packet::SEQ_NUMBER_MASK {
            return self.reject(RejectionReason::Rogue, hp);
        }
        // §4.3.1.1: the Listener does not yet know if the Caller is SRT or
        // UDT, and always responds the same way.
        self.peer_socket_id = hp.srt_socket_id;

        let hp_out = HandshakePacket {
            timestamp: SrtTimestamp::from_wire(self.clock.now()),
            dest_socket_id: SocketId::from_wire(self.peer_socket_id),
            version: HANDSHAKE_VERSION_5,
            encryption_field: self.config.encryption_field,
            extension_field: HandshakeExtensionFlags::new(SRT_MAGIC_CODE),
            initial_seq_number: self.config.initial_seq_number,
            mtu: self.config.mtu,
            max_flow_window_size: self.config.max_flow_window_size,
            handshake_type: HandshakeType::Induction,
            srt_socket_id: self.own_socket_id,
            syn_cookie: self.syn_cookie,
            peer_ip: self.config.local_ip,
            extensions: HandshakeExtensions(Vec::new()),
        };
        let bytes = handshake_sm::build_bytes(hp_out)?;
        self.retransmit.arm(&bytes);
        self.state = ListenerHandshakeState::AwaitingConclusion;
        Ok(vec![HandshakeOutput::Send(bytes)])
    }

    fn on_conclusion(&mut self, hp: &HandshakePacket<'_>) -> Result<Vec<HandshakeOutput>> {
        if hp.handshake_type != HandshakeType::Conclusion {
            return self.reject(RejectionReason::Rogue, hp);
        }
        if hp.version != HANDSHAKE_VERSION_5 {
            return self.reject(RejectionReason::Version, hp);
        }
        if hp.initial_seq_number > crate::packet::SEQ_NUMBER_MASK {
            return self.reject(RejectionReason::Rogue, hp);
        }
        if hp.mtu == 0 || hp.max_flow_window_size == 0 {
            return self.reject(RejectionReason::Rogue, hp);
        }
        if hp.syn_cookie != self.syn_cookie {
            // §4.3.1.1: the cookie exists precisely so the Listener can
            // refuse to allocate resources for an unverified Caller.
            return self.reject(RejectionReason::Rogue, hp);
        }

        let parsed = match handshake_sm::parse_peer_extensions(hp) {
            Ok(p) => p,
            Err(_) => return self.reject(RejectionReason::Rogue, hp),
        };
        let peer_msg = match parsed.hs_msg {
            Some(m) => m,
            None => return self.reject(RejectionReason::Rogue, hp),
        };

        self.peer_socket_id = hp.srt_socket_id;

        // §6.1.5: the Listener (responder) requires the pre-shared
        // passphrase to recover the SEK from the Caller's Key Material
        // request; a mismatch in *either* direction (one side configured
        // for encryption, the other not) is rejected as
        // `RejectionReason::Unsecure` ("password required or unexpected",
        // Table 7 code 1011) — a wrong passphrase (RFC 3394 wrap-integrity
        // failure) is `RejectionReason::BadSecret` (code 1010) instead.
        #[cfg(feature = "crypto")]
        let crypto_cfg = self.config.crypto.clone();
        #[cfg(feature = "crypto")]
        type CryptoConclusionResult<'a> = (
            Option<handshake_sm::RecoveredSek>,
            Option<&'a crate::packet::KeyMaterial<'a>>,
        );
        #[cfg(feature = "crypto")]
        let (crypto_result, km_echo_ext): CryptoConclusionResult<'_> =
            match (&crypto_cfg, &parsed.km) {
                (Some(crypto), Some(km_req)) => {
                    match handshake_sm::recover_sek(
                        crypto.passphrase(),
                        km_req,
                        &mut self.kek_cache,
                    ) {
                        Ok((sek, salt)) => (Some((sek, salt)), Some(km_req)),
                        Err(_) => return self.reject(RejectionReason::BadSecret, hp),
                    }
                }
                (Some(_), None) | (None, Some(_)) => {
                    return self.reject(RejectionReason::Unsecure, hp);
                }
                (None, None) => (None, None),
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
            stream_id: parsed.stream_id,
            group: parsed.group,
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

        let hs_msg = HsExtMessage {
            srt_version: self.config.srt_version,
            srt_flags: self.config.flags,
            receiver_tsbpd_delay: self.config.latency,
            sender_tsbpd_delay: self.config.latency,
        };
        // §4.3.1.2: the Listener's CONCLUSION response carries the HSv5
        // extensions "without the cookie" — no Stream ID is echoed back
        // (only the Caller advertises one; the Listener already knows it via
        // `negotiated.stream_id`).
        let ext_contents =
            handshake_sm::ConclusionExtensionContents::new(hs_msg, None, self.config.group);
        // §6.1.5: echo the Caller's Key Material back as confirmation.
        #[cfg(feature = "crypto")]
        let mut ext_contents = ext_contents;
        #[cfg(feature = "crypto")]
        if let Some(echo) = km_echo_ext {
            ext_contents.set_key_material(
                crate::packet::ExtensionType::KmRsp,
                handshake_sm::echo_key_material_contents(hp, echo)?.into_owned(),
            );
        }
        let (extensions, ext_flags) =
            handshake_sm::build_conclusion_extensions(ExtensionType::HsRsp, &ext_contents);

        let hp_out = HandshakePacket {
            timestamp: SrtTimestamp::from_wire(self.clock.now()),
            dest_socket_id: SocketId::from_wire(self.peer_socket_id),
            version: HANDSHAKE_VERSION_5,
            encryption_field: self.config.encryption_field,
            extension_field: HandshakeExtensionFlags::new(ext_flags),
            initial_seq_number: self.config.initial_seq_number,
            mtu: self.config.mtu,
            max_flow_window_size: self.config.max_flow_window_size,
            handshake_type: HandshakeType::Conclusion,
            srt_socket_id: self.own_socket_id,
            syn_cookie: 0, // §4.3.1.2: "without the cookie (which is not needed here)".
            peer_ip: self.config.local_ip,
            extensions,
        };
        let bytes = handshake_sm::build_bytes(hp_out)?;
        self.retransmit.remember(&bytes);
        self.negotiated = Some(negotiated.clone());
        self.state = ListenerHandshakeState::Connected;
        Ok(vec![
            HandshakeOutput::Send(bytes),
            HandshakeOutput::Connected(negotiated),
        ])
    }

    /// Builds and returns a rejection handshake packet, transitioning to
    /// [`ListenerHandshakeState::Rejected`].
    fn reject(
        &mut self,
        reason: RejectionReason,
        hp: &HandshakePacket<'_>,
    ) -> Result<Vec<HandshakeOutput>> {
        self.state = ListenerHandshakeState::Rejected;
        let hp_out = HandshakePacket {
            timestamp: SrtTimestamp::from_wire(self.clock.now()),
            dest_socket_id: SocketId::from_wire(hp.srt_socket_id),
            version: HANDSHAKE_VERSION_5,
            encryption_field: EncryptionField::NoEncryption,
            extension_field: HandshakeExtensionFlags::new(0),
            initial_seq_number: 0,
            mtu: self.config.mtu,
            max_flow_window_size: self.config.max_flow_window_size,
            handshake_type: reason.to_handshake_type(),
            srt_socket_id: self.own_socket_id,
            syn_cookie: 0,
            peer_ip: self.config.local_ip,
            extensions: HandshakeExtensions(Vec::new()),
        };
        let bytes = handshake_sm::build_bytes(hp_out)?;
        self.retransmit.remember(&bytes);
        Ok(vec![
            HandshakeOutput::Send(bytes),
            HandshakeOutput::Rejected(reason),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packet::handshake::HS_EXT_FLAG_HSREQ;

    fn caller_induction(caller_id: u32) -> ControlPacket<'static> {
        ControlPacket::Handshake(HandshakePacket {
            timestamp: SrtTimestamp::ZERO,
            dest_socket_id: SocketId::CONNECTION_REQUEST,
            version: crate::handshake_sm::HANDSHAKE_VERSION_4,
            encryption_field: EncryptionField::NoEncryption,
            extension_field: HandshakeExtensionFlags::new(2),
            initial_seq_number: 0,
            mtu: 1500,
            max_flow_window_size: 8192,
            handshake_type: HandshakeType::Induction,
            srt_socket_id: caller_id,
            syn_cookie: 0,
            peer_ip: [0; 4],
            extensions: HandshakeExtensions(Vec::new()),
        })
    }

    #[test]
    fn induction_response_wire_values_match_draft_4_3_1_1() {
        let mut l = ListenerHandshake::new(
            0x9999,
            0xC0FF_EE00,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
        );
        let outputs = l.feed(&caller_induction(0x1234)).unwrap();
        assert_eq!(outputs.len(), 1);
        let bytes = match &outputs[0] {
            HandshakeOutput::Send(b) => b.clone(),
            other => panic!("expected Send, got {other:?}"),
        };
        let pkt = ControlPacket::parse(&bytes).unwrap();
        match pkt {
            ControlPacket::Handshake(hp) => {
                assert_eq!(hp.version, HANDSHAKE_VERSION_5);
                assert_eq!(hp.extension_field.get(), SRT_MAGIC_CODE);
                assert_eq!(hp.handshake_type, HandshakeType::Induction);
                assert_eq!(hp.srt_socket_id, 0x9999);
                assert_eq!(hp.syn_cookie, 0xC0FF_EE00);
                assert_eq!(hp.dest_socket_id, SocketId::from_wire(0x1234));
            }
            _ => panic!("expected handshake"),
        }
        assert_eq!(l.state(), ListenerHandshakeState::AwaitingConclusion);
    }

    fn caller_conclusion(
        caller_id: u32,
        listener_id: u32,
        cookie: u32,
        latency_ms: u16,
    ) -> ControlPacket<'static> {
        let hs_msg = HsExtMessage {
            srt_version: 0x0105_0000,
            srt_flags: crate::packet::HandshakeExtensionMessageFlags::new(0x6F),
            receiver_tsbpd_delay: Duration::from_millis(u64::from(latency_ms)),
            sender_tsbpd_delay: Duration::from_millis(u64::from(latency_ms)),
        };
        let ext = crate::packet::handshake::build_extension_block(
            ExtensionType::HsReq,
            &hs_msg.to_bytes(),
        )
        .unwrap();
        let ext: &'static [u8] = Vec::leak(ext);
        let ext = HandshakeExtensions::parse(ext).expect("test extension bytes");
        ControlPacket::Handshake(HandshakePacket {
            timestamp: SrtTimestamp::ZERO,
            dest_socket_id: SocketId::from_wire(listener_id),
            version: HANDSHAKE_VERSION_5,
            encryption_field: EncryptionField::NoEncryption,
            extension_field: HandshakeExtensionFlags::new(HS_EXT_FLAG_HSREQ),
            initial_seq_number: 0,
            mtu: 1500,
            max_flow_window_size: 8192,
            handshake_type: HandshakeType::Conclusion,
            srt_socket_id: caller_id,
            syn_cookie: cookie,
            peer_ip: [0; 4],
            extensions: ext,
        })
    }

    #[test]
    fn conclusion_bad_cookie_is_rejected() {
        let mut l = ListenerHandshake::new(
            1,
            0xC0FF_EE00,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
        );
        l.feed(&caller_induction(2)).unwrap();
        let outputs = l.feed(&caller_conclusion(2, 1, 0xBAD_C00C, 120)).unwrap();
        assert_eq!(outputs.len(), 2);
        assert_eq!(
            outputs[1],
            HandshakeOutput::Rejected(RejectionReason::Rogue)
        );
        let bytes = match &outputs[0] {
            HandshakeOutput::Send(b) => b,
            other => panic!("expected Send, got {other:?}"),
        };
        let pkt = ControlPacket::parse(bytes).unwrap();
        if let ControlPacket::Handshake(hp) = pkt {
            assert_eq!(
                hp.handshake_type,
                RejectionReason::Rogue.to_handshake_type()
            );
        } else {
            panic!("expected handshake");
        }
        assert_eq!(l.state(), ListenerHandshakeState::Rejected);
    }

    #[test]
    fn conclusion_version_mismatch_is_rejected() {
        let mut l = ListenerHandshake::new(
            1,
            0xC0FF_EE00,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
        );
        l.feed(&caller_induction(2)).unwrap();
        let mut bad = caller_conclusion(2, 1, 0xC0FF_EE00, 120);
        if let ControlPacket::Handshake(hp) = &mut bad {
            hp.version = 4;
        }
        let outputs = l.feed(&bad).unwrap();
        assert_eq!(
            outputs[1],
            HandshakeOutput::Rejected(RejectionReason::Version)
        );
        assert_eq!(l.state(), ListenerHandshakeState::Rejected);
    }

    #[test]
    fn conclusion_malformed_extension_is_rejected_not_panicking() {
        let mut l = ListenerHandshake::new(
            1,
            0xC0FF_EE00,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
        );
        l.feed(&caller_induction(2)).unwrap();
        // An extension block whose contents are not a Handshake Extension
        // Message — must reject cleanly, not panic.
        let ext: &'static [u8] = &[0x00, 0x01, 0x00, 0x01, 0xFF, 0xFF, 0xFF, 0xFF];
        let bad = ControlPacket::Handshake(HandshakePacket {
            timestamp: SrtTimestamp::ZERO,
            dest_socket_id: SocketId::from_wire(1),
            version: HANDSHAKE_VERSION_5,
            encryption_field: EncryptionField::NoEncryption,
            extension_field: HandshakeExtensionFlags::new(HS_EXT_FLAG_HSREQ),
            initial_seq_number: 0,
            mtu: 1500,
            max_flow_window_size: 8192,
            handshake_type: HandshakeType::Conclusion,
            srt_socket_id: 2,
            syn_cookie: 0xC0FF_EE00,
            peer_ip: [0; 4],
            extensions: HandshakeExtensions::parse(ext).expect("test extension bytes"),
        });
        let outputs = l.feed(&bad).unwrap();
        assert_eq!(
            outputs[1],
            HandshakeOutput::Rejected(RejectionReason::Rogue)
        );
        assert_eq!(l.state(), ListenerHandshakeState::Rejected);
    }

    #[test]
    fn successful_conclusion_reaches_connected() {
        let mut l = ListenerHandshake::new(
            1,
            0xC0FF_EE00,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
        );
        l.feed(&caller_induction(2)).unwrap();
        let outputs = l.feed(&caller_conclusion(2, 1, 0xC0FF_EE00, 120)).unwrap();
        assert_eq!(outputs.len(), 2);
        assert!(matches!(outputs[0], HandshakeOutput::Send(_)));
        assert!(matches!(outputs[1], HandshakeOutput::Connected(_)));
        assert_eq!(l.state(), ListenerHandshakeState::Connected);
        assert!(l.negotiated().is_some());
    }

    #[test]
    fn feed_before_induction_seen_still_requires_induction_first() {
        let mut l = ListenerHandshake::new(
            1,
            1,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
        );
        let outputs = l.feed(&caller_induction(2));
        assert!(outputs.is_ok());
    }

    fn conclusion_response_bytes(outputs: &[HandshakeOutput]) -> Vec<u8> {
        match &outputs[0] {
            HandshakeOutput::Send(b) => b.clone(),
            other => panic!("expected Send, got {other:?}"),
        }
    }

    /// r08-SRT-W5: a duplicate CONCLUSION from the connected Caller (its
    /// response was lost) is answered with the identical response bytes.
    #[test]
    fn duplicate_conclusion_after_connected_is_reanswered() {
        let mut l = ListenerHandshake::new(
            1,
            0xC0FF_EE00,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
        );
        l.feed(&caller_induction(2)).unwrap();
        let first = l.feed(&caller_conclusion(2, 1, 0xC0FF_EE00, 120)).unwrap();
        let original = conclusion_response_bytes(&first);
        assert_eq!(l.state(), ListenerHandshakeState::Connected);

        let again = l.feed(&caller_conclusion(2, 1, 0xC0FF_EE00, 120)).unwrap();
        assert_eq!(again, vec![HandshakeOutput::Send(original.clone())]);
        // And again: it is stateless on the Listener side.
        let third = l.feed(&caller_conclusion(2, 1, 0xC0FF_EE00, 120)).unwrap();
        assert_eq!(third, vec![HandshakeOutput::Send(original)]);
        assert_eq!(l.state(), ListenerHandshakeState::Connected);
    }

    /// Only the connected peer (its Socket ID and the cookie) is re-answered:
    /// another Caller's CONCLUSION, or one with a wrong cookie, is still
    /// out-of-sequence — never an oracle for the response bytes.
    #[test]
    fn conclusion_from_a_stranger_after_connected_is_not_answered() {
        let mut l = ListenerHandshake::new(
            1,
            0xC0FF_EE00,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
        );
        l.feed(&caller_induction(2)).unwrap();
        l.feed(&caller_conclusion(2, 1, 0xC0FF_EE00, 120)).unwrap();
        // A different Caller Socket ID.
        assert!(matches!(
            l.feed(&caller_conclusion(3, 1, 0xC0FF_EE00, 120)),
            Err(Error::HandshakeOutOfSequence { .. })
        ));
        // The right Socket ID but a wrong cookie.
        assert!(matches!(
            l.feed(&caller_conclusion(2, 1, 0xBAD0_BAD0, 120)),
            Err(Error::HandshakeOutOfSequence { .. })
        ));
        // An INDUCTION after Connected is not answered either.
        assert!(matches!(
            l.feed(&caller_induction(2)),
            Err(Error::HandshakeOutOfSequence { .. })
        ));
        assert_eq!(l.state(), ListenerHandshakeState::Connected);
    }

    /// r08-SRT-W10 (Listener side): a repeated INDUCTION while awaiting the
    /// CONCLUSION re-sends the same INDUCTION response rather than rejecting
    /// the Caller as Rogue and abandoning the handshake.
    #[test]
    fn repeated_induction_while_awaiting_conclusion_is_reanswered() {
        let mut l = ListenerHandshake::new(
            1,
            0xC0FF_EE00,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
        );
        let first = l.feed(&caller_induction(2)).unwrap();
        let again = l.feed(&caller_induction(2)).unwrap();
        assert_eq!(again, first);
        assert_eq!(l.state(), ListenerHandshakeState::AwaitingConclusion);
        // The handshake still completes afterwards.
        let done = l.feed(&caller_conclusion(2, 1, 0xC0FF_EE00, 120)).unwrap();
        assert!(
            done.iter()
                .any(|o| matches!(o, HandshakeOutput::Connected(_)))
        );
    }

    fn with_limits(
        mut pkt: ControlPacket<'static>,
        mtu: u32,
        mfw: u32,
        isn: u32,
    ) -> ControlPacket<'static> {
        if let ControlPacket::Handshake(hp) = &mut pkt {
            hp.mtu = mtu;
            hp.max_flow_window_size = mfw;
            hp.initial_seq_number = isn;
        }
        pkt
    }

    /// §3.2.1: the connection runs with the smaller of the two sides' MTU and
    /// Maximum Flow Window Size, whichever side is smaller.
    #[test]
    fn negotiated_mtu_and_flow_window_are_the_smaller_of_both() {
        for (peer_mtu, peer_mfw, want_mtu, want_mfw) in [
            (576, 64, 576, 64),
            (9000, 65_536, 1500, 8192),
            (1500, 64, 1500, 64),
        ] {
            let mut l = ListenerHandshake::new(
                1,
                0xC0FF_EE00,
                HandshakeConfig::for_profile(broadcast_core::Profile::Server),
            );
            l.feed(&caller_induction(2)).unwrap();
            l.feed(&with_limits(
                caller_conclusion(2, 1, 0xC0FF_EE00, 120),
                peer_mtu,
                peer_mfw,
                0,
            ))
            .unwrap();
            let n = l.negotiated().expect("connected");
            assert_eq!((n.mtu, n.max_flow_window_size), (want_mtu, want_mfw));
        }
    }

    /// A peer ISN that is not a 31-bit sequence number is refused outright
    /// (it would seed `next_expected` out of range and stall forever).
    #[test]
    fn an_isn_wider_than_31_bits_is_rejected() {
        let mut l = ListenerHandshake::new(
            1,
            0xC0FF_EE00,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
        );
        let out = l
            .feed(&with_limits(caller_induction(2), 1500, 8192, 0x8000_0000))
            .unwrap();
        assert!(matches!(
            out.last(),
            Some(HandshakeOutput::Rejected(RejectionReason::Rogue))
        ));
        assert_eq!(l.state(), ListenerHandshakeState::Rejected);

        let mut l = ListenerHandshake::new(
            1,
            0xC0FF_EE00,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
        );
        l.feed(&caller_induction(2)).unwrap();
        let out = l
            .feed(&with_limits(
                caller_conclusion(2, 1, 0xC0FF_EE00, 120),
                1500,
                8192,
                u32::MAX,
            ))
            .unwrap();
        assert!(matches!(
            out.last(),
            Some(HandshakeOutput::Rejected(RejectionReason::Rogue))
        ));
        // The largest legal ISN is fine.
        let mut l = ListenerHandshake::new(
            1,
            0xC0FF_EE00,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
        );
        let out = l
            .feed(&with_limits(caller_induction(2), 1500, 8192, 0x7FFF_FFFF))
            .unwrap();
        assert!(matches!(out[0], HandshakeOutput::Send(_)));
    }

    /// The CONCLUSION's ISN boundary is inclusive: exactly the 31-bit mask is
    /// legal and connects, one more is rogue.
    #[test]
    fn conclusion_isn_boundary_is_the_31_bit_mask() {
        let mut l = ListenerHandshake::new(
            1,
            0xC0FF_EE00,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
        );
        l.feed(&caller_induction(2)).unwrap();
        let out = l
            .feed(&with_limits(
                caller_conclusion(2, 1, 0xC0FF_EE00, 120),
                1500,
                8192,
                crate::packet::SEQ_NUMBER_MASK,
            ))
            .unwrap();
        assert!(
            out.iter()
                .any(|o| matches!(o, HandshakeOutput::Connected(_))),
            "the maximum legal ISN must be accepted: {out:?}"
        );
        assert_eq!(l.state(), ListenerHandshakeState::Connected);

        let mut l = ListenerHandshake::new(
            1,
            0xC0FF_EE00,
            HandshakeConfig::for_profile(broadcast_core::Profile::Server),
        );
        l.feed(&caller_induction(2)).unwrap();
        let out = l
            .feed(&with_limits(
                caller_conclusion(2, 1, 0xC0FF_EE00, 120),
                1500,
                8192,
                crate::packet::SEQ_NUMBER_MASK + 1,
            ))
            .unwrap();
        assert!(matches!(
            out.last(),
            Some(HandshakeOutput::Rejected(RejectionReason::Rogue))
        ));
        assert_eq!(l.state(), ListenerHandshakeState::Rejected);
    }

    #[test]
    fn state_labels_match_the_diagram_names() {
        assert_eq!(ListenerHandshakeState::Idle.name(), "Idle");
        assert_eq!(
            ListenerHandshakeState::AwaitingConclusion.name(),
            "AwaitingConclusion"
        );
        assert_eq!(ListenerHandshakeState::Connected.name(), "Connected");
        assert_eq!(ListenerHandshakeState::Rejected.name(), "Rejected");
        assert_eq!(ListenerHandshakeState::TimedOut.name(), "TimedOut");
    }
}
