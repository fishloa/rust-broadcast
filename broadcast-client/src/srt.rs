//! SRT caller configuration ([`crate::Config::srt`]).

use alloc::string::String;
use alloc::vec::Vec;
use broadcast_net::timeouts::Timeouts;
use core::time::Duration;

use zeroize::Zeroize;

/// Length of the entropy seed in bytes.
pub const ENTROPY_SEED_LEN: usize = 32;

/// AES key length of an encrypted SRT connection (the stream key the caller generates).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SrtKeyLength {
    /// AES-128, a 16-byte key.
    Aes128,
    /// AES-192, a 24-byte key.
    Aes192,
    /// AES-256, a 32-byte key.
    Aes256,
}

impl SrtKeyLength {
    /// Spec label.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Aes128 => "aes-128",
            Self::Aes192 => "aes-192",
            Self::Aes256 => "aes-256",
        }
    }
}

broadcast_core::impl_spec_display!(SrtKeyLength);

/// Passphrase encryption of an SRT connection. The passphrase is a secret: it is wiped on drop and
/// never shown by `Debug`.
#[non_exhaustive]
#[derive(Clone, PartialEq, Eq)]
pub struct SrtEncryption {
    passphrase: Vec<u8>,
    /// Length of the stream key the session generates and wraps with a key derived from the
    /// passphrase.
    pub key_length: SrtKeyLength,
}

impl SrtEncryption {
    /// Encrypt with `passphrase` and a key of `key_length`.
    #[must_use]
    pub fn new(passphrase: impl Into<String>, key_length: SrtKeyLength) -> Self {
        Self {
            passphrase: passphrase.into().into_bytes(),
            key_length,
        }
    }

    pub(crate) fn passphrase(&self) -> &[u8] {
        &self.passphrase
    }
}

impl Drop for SrtEncryption {
    fn drop(&mut self) {
        self.passphrase.zeroize();
    }
}

impl core::fmt::Debug for SrtEncryption {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SrtEncryption")
            .field("passphrase", &format_args!("<redacted>"))
            .field("key_length", &self.key_length)
            .finish()
    }
}

/// Secret randomness the session derives each SRT connection's identifiers and stream key from.
/// The session reads no randomness source: the host fills this from its CSPRNG, once per session.
#[derive(Clone, PartialEq, Eq)]
pub struct SrtEntropySeed([u8; ENTROPY_SEED_LEN]);

impl SrtEntropySeed {
    /// Wrap `bytes`, which must come from a cryptographically secure random generator.
    #[must_use]
    pub fn new(bytes: [u8; ENTROPY_SEED_LEN]) -> Self {
        Self(bytes)
    }

    pub(crate) fn bytes(&self) -> &[u8; ENTROPY_SEED_LEN] {
        &self.0
    }
}

impl Drop for SrtEntropySeed {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl core::fmt::Debug for SrtEntropySeed {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("SrtEntropySeed(<redacted>)")
    }
}

/// SRT caller settings ([`crate::Config::srt`]): what the sans-IO caller sends
/// and how long it waits, not the tokio adapter's socket settings (those are
/// `srt_runtime::io::SrtSocketConfig`).
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SrtCallerConfig {
    /// TSBPD latency this side asks for, sent as whole milliseconds on the wire (the connection
    /// uses the larger of this and the peer's); any value is accepted, a smaller one trades loss
    /// recovery for delay.
    pub latency: Duration,
    /// Stream id sent in the handshake (an access-control string such as `#!::r=name,m=request`).
    pub stream_id: Option<String>,
    /// Passphrase encryption; `None` is a clear connection.
    pub encryption: Option<SrtEncryption>,
    /// Required for an `srt://` session: see [`SrtEntropySeed`].
    pub entropy_seed: Option<SrtEntropySeed>,
    /// The bounds the caller reads its clock against: `handshake` is the
    /// longest the handshake may take before the attempt fails and `read_idle`
    /// the longest silence from the peer (not even a keepalive) before the
    /// connection is dropped. `connect` and `write` are unused (the session
    /// performs no I/O of its own).
    pub timeouts: Timeouts,
    /// The link's protocol cadence (handshake retransmit, Keep-Alive, key-material resend and
    /// floor).
    pub cadence: srt_runtime::link::LinkCadence,
    /// Maximum Transmission Unit Size this side advertises in the handshake (§3.2.1).
    pub mtu: u32,
    /// Maximum Flow Window Size this side advertises in the handshake (§3.2.1).
    pub max_flow_window_size: u32,
    /// Silence after which the handshake engine resends its last packet.
    pub handshake_retransmit_after: Duration,
    /// Resends the handshake engine spends before it gives up.
    pub handshake_max_retries: u32,
    /// The ARQ receiver's and sender's bounds.
    pub arq: srt_runtime::arq::ArqBounds,
    /// Fresh in-sequence packets per TSBPD drift-sampling window (§4.7, rules 26-27).
    /// The draft gives no number; this is the caller's.
    pub drift_window: core::num::NonZeroU32,
    /// The socket options for the datagram socket the host opens
    /// ([`crate::Action::UdpConnect`] carries them): `SO_RCVBUF` and the
    /// reuse flags. Required: [`UdpOptions::new`](broadcast_net::net::UdpOptions::new) is the explicit "leave every
    /// option at the system's value". A receive buffer smaller than the
    /// longest burst the host can be late reading drops datagrams in the
    /// kernel before the session sees them.
    pub udp: broadcast_net::net::UdpOptions,
}

impl SrtCallerConfig {
    /// A clear connection with the caller's `timings` and socket options
    /// `udp`, no stream id and no entropy seed.
    #[must_use]
    pub fn new(timings: crate::bounds::SrtTimings, udp: broadcast_net::net::UdpOptions) -> Self {
        Self {
            latency: timings.latency,
            stream_id: None,
            encryption: None,
            entropy_seed: None,
            timeouts: timings.timeouts,
            cadence: timings.cadence,
            mtu: timings.mtu,
            max_flow_window_size: timings.max_flow_window_size,
            handshake_retransmit_after: timings.handshake_retransmit_after,
            handshake_max_retries: timings.handshake_max_retries,
            arq: timings.arq,
            drift_window: timings.drift_window,
            udp,
        }
    }

    /// Replace the handshake and peer-idle bounds with `timeouts`' (`handshake`
    /// and `read_idle`; `connect`/`write` are not used).
    #[must_use]
    pub fn with_timeouts(mut self, timeouts: Timeouts) -> Self {
        self.timeouts = timeouts;
        self
    }

    pub(crate) fn validate(&self) -> Result<(), crate::Error> {
        use crate::error::ConfigField;
        let invalid = |field| Err(crate::Error::InvalidConfig(field));
        if self.timeouts.handshake.is_zero() {
            return invalid(ConfigField::SrtHandshakeTimeout);
        }
        if self.timeouts.read_idle.is_zero() {
            return invalid(ConfigField::SrtReadIdleTimeout);
        }
        if self
            .encryption
            .as_ref()
            .is_some_and(|e| e.passphrase.is_empty())
        {
            return invalid(ConfigField::SrtPassphrase);
        }
        Ok(())
    }
}

#[cfg(test)]
mod timeouts_tests {
    use super::*;
    use alloc::string::ToString;
    use core::time::Duration;

    #[test]
    fn the_key_lengths_are_their_names() {
        for (length, label) in [
            (SrtKeyLength::Aes128, "aes-128"),
            (SrtKeyLength::Aes192, "aes-192"),
            (SrtKeyLength::Aes256, "aes-256"),
        ] {
            assert_eq!(length.name(), label);
            assert_eq!(length.to_string(), label);
        }
    }

    #[test]
    fn the_default_bounds_are_three_seconds_of_handshake_and_five_of_peer_idle() {
        let config = crate::test_support::srt_caller_config();
        assert_eq!(config.timeouts.handshake, Duration::from_secs(3));
        assert_eq!(config.timeouts.read_idle, Duration::from_secs(5));
        assert_eq!(
            config.timeouts.handshake,
            crate::test_support::DEFAULT_HANDSHAKE_TIMEOUT
        );
        assert_eq!(
            config.timeouts.read_idle,
            crate::test_support::DEFAULT_PEER_IDLE_TIMEOUT
        );
    }

    #[test]
    fn with_timeouts_stores_the_one_timeouts_value_it_is_given() {
        let timeouts = crate::test_support::timeouts()
            .with_handshake(Duration::from_millis(1500))
            .with_read_idle(Duration::from_millis(7000));
        let config = crate::test_support::srt_caller_config().with_timeouts(timeouts);
        assert_eq!(config.timeouts, timeouts);
        assert_eq!(config.timeouts.handshake, Duration::from_millis(1500));
        assert_eq!(config.timeouts.read_idle, Duration::from_millis(7000));
    }

    #[test]
    fn a_zero_bound_is_rejected_rather_than_widened() {
        let config = crate::test_support::srt_caller_config()
            .with_timeouts(crate::test_support::timeouts().with_handshake(Duration::ZERO));
        assert!(matches!(
            config.validate(),
            Err(crate::Error::InvalidConfig(
                crate::error::ConfigField::SrtHandshakeTimeout
            ))
        ));
        let config = crate::test_support::srt_caller_config()
            .with_timeouts(crate::test_support::timeouts().with_read_idle(Duration::ZERO));
        assert!(matches!(
            config.validate(),
            Err(crate::Error::InvalidConfig(
                crate::error::ConfigField::SrtReadIdleTimeout
            ))
        ));
    }
}
