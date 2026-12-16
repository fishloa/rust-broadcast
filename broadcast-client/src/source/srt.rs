//! The `srt://` source's adapter: it maps `srt-runtime`'s sans-IO caller link onto this crate's
//! [`Session`](crate::Session) and [`Action`](crate::Action) model. The protocol — the handshake,
//! ARQ, TSBPD delivery, the payload cipher and pacing — is
//! [`srt_runtime::CallerLink`](srt_runtime::CallerLink); this module only opens it with the
//! connection's identity from the caller's entropy seed, and translates its deadlines, datagrams
//! and delivered payloads into the host's actions and callbacks.
//!
//! SRT: draft-sharabayko-srt-01 (handshake 4.3, TSBPD 4.5, too-late drop 4.6, ARQ 4.8, encryption 6).

use alloc::boxed::Box;
use alloc::vec::Vec;

use broadcast_core::stage::Instant;
use srt_runtime::HandshakeConfig;
use srt_runtime::handshake_sm::{CryptoConfig, KeySeed};
use srt_runtime::link::{
    CallerLink, CallerParams, Delivered, DeliveredItem, KEY_LEN, LinkCounts, LinkEnd, LinkTimers,
};
use srt_runtime::packet::EncryptionField;
use srt_runtime::packet::HandshakeExtensionMessageFlags;

use crate::srt::{SrtCallerConfig, SrtKeyLength};
use crate::udp::DatagramStats;
use rtp_packet::payload::mp2t::{SyncCheck, is_aligned_ts};

/// What ended a caller attempt, reported once.
pub(crate) enum Notice {
    /// The peer refused the handshake, naming its reason.
    Rejected(&'static str),
    /// No resolution arrived inside the caller's handshake budget.
    HandshakeTimedOut,
    /// Nothing at all arrived from the connected peer for the peer-idle bound.
    PeerIdle,
    /// The peer sent `SHUTDOWN` (§3.2.7).
    PeerShutdown,
}

impl Notice {
    fn of(end: LinkEnd) -> Self {
        match end {
            LinkEnd::Rejected(reason) => Notice::Rejected(reason.name()),
            LinkEnd::HandshakeTimedOut => Notice::HandshakeTimedOut,
            LinkEnd::PeerIdle => Notice::PeerIdle,
            LinkEnd::PeerShutdown => Notice::PeerShutdown,
            _ => Notice::PeerShutdown,
        }
    }
}

/// Everything one call on the caller produced: the datagrams the host must send, the payloads it
/// received, the content the engine gave up on, and any notice that the attempt is over.
#[derive(Default)]
pub(crate) struct Out {
    pub sends: Vec<Vec<u8>>,
    pub payloads: Vec<Vec<u8>>,
    pub notices: Vec<Notice>,
    /// Content the delivery engine gave up on — payloads no retransmission can recover.
    pub damage: Vec<broadcast_core::damage::Damage>,
}

/// The caller link of one `srt://` connection, driven by the host's datagrams and clock.
pub(crate) struct SrtCaller {
    config: SrtCallerConfig,
    profile: broadcast_core::Profile,
    attempt: u64,
    link: Option<Box<CallerLink>>,
    stats: DatagramStats,
    out: Out,
}

impl SrtCaller {
    pub(crate) fn new(
        config: &SrtCallerConfig,
        profile: broadcast_core::Profile,
    ) -> Result<Self, crate::Error> {
        if config.entropy_seed.is_none() {
            return Err(crate::Error::InvalidConfig(
                crate::error::ConfigField::SrtEntropySeed,
            ));
        }
        Ok(Self {
            config: config.clone(),
            profile,
            attempt: 0,
            link: None,
            stats: DatagramStats::default(),
            out: Out::default(),
        })
    }

    /// The counters the session reads: the datagrams it saw, plus what every attempt's link
    /// counted about them.
    pub(crate) fn stats(&self) -> DatagramStats {
        match self.link.as_ref().and_then(|caller| caller.link()) {
            Some(link) => with_counts(self.stats, link.counts()),
            None => self.stats,
        }
    }

    /// Forget the attempt, keeping what its link counted: the next [`SrtCaller::on_connected`]
    /// derives fresh identifiers.
    pub(crate) fn reset(&mut self) {
        self.stats = self.stats();
        self.attempt = self.attempt.saturating_add(1);
        self.link = None;
    }

    pub(crate) fn take_out(&mut self) -> Out {
        core::mem::take(&mut self.out)
    }

    fn seed(&self) -> Vec<u8> {
        self.config
            .entropy_seed
            .as_ref()
            .map_or_else(|| alloc::vec![0; KEY_LEN], |s| s.bytes().to_vec())
    }

    /// The parameters the link opens with: the handshake this side advertises (latency, stream id
    /// and §6 cipher), the caller's time bounds, and the payload check that keeps a datagram which
    /// is not whole transport packets out of the demuxer.
    fn params(&self) -> Result<CallerParams, srt_runtime::Error> {
        let mut config = HandshakeConfig::for_profile(self.profile)
            .with_latency(self.config.latency)
            .with_mtu(self.config.mtu)
            .with_max_flow_window_size(self.config.max_flow_window_size)
            .with_retransmit_after(self.config.handshake_retransmit_after)
            .with_max_retries(self.config.handshake_max_retries)
            .with_stream_id(self.config.stream_id.clone())
            .with_flags(HandshakeExtensionMessageFlags::new(
                srt_runtime::packet::handshake::HS_MSG_FLAG_TLPKTDROP,
            ));
        if let Some(enc) = &self.config.encryption {
            config = config
                .with_encryption_field(match enc.key_length {
                    SrtKeyLength::Aes128 => EncryptionField::Aes128,
                    SrtKeyLength::Aes192 => EncryptionField::Aes192,
                    SrtKeyLength::Aes256 => EncryptionField::Aes256,
                })
                .with_crypto(Some(CryptoConfig::new(
                    enc.passphrase().to_vec(),
                    KeySeed::new(self.seed())?,
                )?));
        }
        let params = CallerParams::new(
            config,
            0,
            0,
            LinkTimers {
                cadence: self.config.cadence,
                handshake_timeout: self.config.timeouts.handshake,
                read_idle: self.config.timeouts.read_idle,
            },
            self.config.arq,
            self.seed(),
            self.config.drift_window,
        )
        .with_payload_admits(|payload| is_aligned_ts(payload, SyncCheck::Every));
        match &self.config.encryption {
            Some(_) => Ok(params.with_cleartext_refused()),
            None => Ok(params),
        }
    }

    /// The host has connected a socket: open the caller link on it.
    pub(crate) fn on_connected(&mut self, now_us: u64) -> Result<(), srt_runtime::Error> {
        if self.link.is_some() {
            return Ok(());
        }
        let params = self.params()?;
        let mut link = Box::new(CallerLink::new(&params, self.seed(), self.attempt)?);
        let now = Instant::from_micros(now_us);
        link.connect(now)?;
        link.flush(now, &mut self.out.sends);
        self.link = Some(link);
        Ok(())
    }

    pub(crate) fn on_datagram(&mut self, bytes: &[u8], now_us: u64) {
        self.stats.datagrams = self.stats.datagrams.saturating_add(1);
        let Some(link) = self.link.as_mut() else {
            return;
        };
        let now = Instant::from_micros(now_us);
        let delivered = link.on_datagram(bytes, now);
        link.flush(now, &mut self.out.sends);
        self.collect(delivered);
    }

    pub(crate) fn poll(&mut self, now_us: u64) {
        let Some(link) = self.link.as_mut() else {
            return;
        };
        let now = Instant::from_micros(now_us);
        let delivered = link.poll(now);
        link.flush(now, &mut self.out.sends);
        self.collect(delivered);
    }

    pub(crate) fn next_deadline(&self, now_us: u64) -> Option<Instant> {
        let link = self.link.as_ref()?;
        link.next_deadline(Instant::from_micros(now_us))
    }

    /// The `SHUTDOWN` datagram telling the peer this side is leaving, once the connection is up.
    pub(crate) fn shutdown_datagram(&self, now_us: u64) -> Option<Vec<u8>> {
        self.link
            .as_ref()?
            .link()?
            .shutdown_datagram(Instant::from_micros(now_us))
    }

    /// Translate what the link delivered into the caller's own vocabulary.
    fn collect(&mut self, delivered: Delivered) {
        for item in delivered.into_items() {
            match item {
                DeliveredItem::Payload(payload) => self.out.payloads.push(payload.into_vec()),
                DeliveredItem::Damage(damage) => self.out.damage.push(damage),
                DeliveredItem::Ended(end) => self.out.notices.push(Notice::of(end)),
                _ => {}
            }
        }
    }
}

/// `stats` with one link's counts added: an unparseable datagram and a payload that is not whole
/// transport packets are both malformed to the session.
fn with_counts(mut stats: DatagramStats, counts: LinkCounts) -> DatagramStats {
    stats.malformed = stats
        .malformed
        .saturating_add(counts.unparseable)
        .saturating_add(counts.refused);
    stats.undecryptable = stats.undecryptable.saturating_add(counts.undecryptable);
    stats.late = stats.late.saturating_add(counts.late);
    stats.duplicates = stats.duplicates.saturating_add(counts.duplicates);
    stats.lost = stats.lost.saturating_add(counts.lost);
    stats
}
