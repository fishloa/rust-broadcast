//! The RIST Main Profile tunnel (VSF TR-06-2:2024 §5 and §7): GRE over UDP
//! (RFC 8086) with the VSF EtherType, Reduced Overhead and Full Datagram
//! modes, the keep-alive message, and Pre-Shared Key encryption (feature
//! `psk`).
//!
//! - [`gre`]: the GRE header and packet (§5.1, §7.1).
//! - [`payload`]: what a packet carries once in the clear (§5.2, §5.3,
//!   §5.6.3, §7.6).
//! - [`keep_alive`]: the keep-alive message and its capability flags
//!   (§5.6.3).
//! - `psk` (feature `psk`): AES-CTR payload encryption under a PBKDF2 key (§7.2 to §7.4).
//! - [`endpoint`]: a sans-IO tunnel endpoint (§5.6.2 keep-alive and
//!   timeout, §5.6.5 disconnect).
//!
//! DTLS (§6) and EAP-SRP authentication (§7.5, Annex D) are not
//! implemented: DTLS packets are not GRE and are not recognised, and EAPoL
//! packets arrive as [`TunnelPayload::Unsupported`].

pub mod endpoint;
pub mod gre;
pub mod keep_alive;
pub mod payload;
#[cfg(feature = "psk")]
#[cfg_attr(docsrs, doc(cfg(feature = "psk")))]
pub mod psk;

pub use gre::{
    GreHeader, GrePacket, Nonce, PassphraseSlot, ProtocolType, PskKeyLength, RistVersion, TunnelSeq,
};
pub use keep_alive::{Capabilities, KeepAlive, MacAddress};
pub use payload::{FutureNonce, ReducedOverhead, TunnelPayload, VsfPacket};
