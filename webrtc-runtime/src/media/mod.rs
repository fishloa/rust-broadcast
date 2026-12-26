//! ICE + DTLS-SRTP media transport — the piece [`crate::whip`]/[`crate::whep`]
//! signalling hands off to once SDP has been exchanged.
//!
//! `whip`/`whep` only ever move opaque SDP/Trickle-ICE bytes over HTTP; they
//! have no socket, no ICE agent, no DTLS, no SRTP (see the crate README).
//! This module is the part that actually sends and receives media: it
//! terminates ICE connectivity checks (host + server-reflexive candidates —
//! TURN relay is out of scope for this cut), performs the DTLS handshake and
//! exports SRTP keying material per [RFC 5764] ("DTLS-SRTP"), and decrypts
//! inbound SRTP into RTP/RTCP packets typed by this workspace's own
//! [`rtp_packet`] (including its `rtcp` module) crates — never `rtc-rtp`/`rtc-rtcp`.
//!
//! Still sans-IO where the underlying `rtc-ice`/`rtc-dtls` crates are:
//! [`MediaTransport`] owns no socket. The caller feeds it inbound datagrams
//! ([`MediaTransport::handle_datagram`]), drains outbound ones
//! ([`MediaTransport::poll_transmit`]), and drives its timers
//! ([`MediaTransport::on_deadline`]) — the same push/pull shape as
//! [`crate::whip::client::WhipClient`], just for UDP instead of HTTP.
//!
//! Time is the caller's: pass `now` to [`MediaTransport::new`] (the transport
//! never reads a clock), and schedule `on_deadline` at
//! [`MediaTransport::next_deadline`] — never on a fixed tick.
//!
//! SDP itself is out of scope here, exactly as it is in `whip`/`whep`: the
//! caller extracts `a=ice-ufrag`/`a=ice-pwd`/`a=fingerprint`/`a=candidate`
//! from the negotiated SDP and passes the values in through
//! [`MediaTransportConfig`] ([`parse_remote_fingerprint`] reads the
//! fingerprint out of an SDP body); [`MediaTransport::local_fingerprint`]
//! and the candidates gathered via [`MediaEvent::LocalCandidateGathered`]
//! are what the caller feeds back into its own SDP answer / Trickle-ICE
//! fragment.
//!
//! # Peer identity (RFC 5764 §5, RFC 8122 §5)
//!
//! WebRTC authenticates peers by the certificate fingerprint signalled in
//! SDP, not a CA chain, so [`MediaTransportConfig::remote_fingerprint`] is
//! mandatory and enforced three ways: the DTLS verify callback accepts only
//! a peer leaf certificate hashing to that digest (and the passive role
//! requires a client certificate at all), DTLS datagrams are accepted only
//! from the remote address of the selected ICE candidate pair — so an
//! off-path sender cannot even open an association, let alone one whose
//! keys would be installed — and every completed handshake is re-checked
//! against the digest before any SRTP key is derived. Once a session's SRTP
//! keys are installed, a second association completing at another address
//! never replaces them (see [`MediaTransport`]'s handshake-completion path).
//!
//! # Demultiplexing a single UDP flow
//!
//! ICE (STUN), DTLS, and SRTP/SRTCP all arrive on the same local port. Per
//! [RFC 5764] §5.1.2 ("Reception"): a first byte of 0 or 1 is STUN, 20–63 is
//! DTLS, and 128–191 is RTP or RTCP. Once inside the SRTP/SRTCP band, [RFC
//! 5761] §4 further separates RTP from RTCP: it reserves RTCP packet types
//! in `[192, 223]` (current/near-future allocations) and `[224, 254]`
//! (allocated only once `[192, 223]` is exhausted), and requires senders to
//! avoid RTP payload types `[64, 95]` (whose value, with the RTP marker bit
//! set, aliases into `[192, 223]`) so that band unambiguously identifies
//! RTCP once `a=rtcp-mux` is negotiated. [`MediaTransport::handle_datagram`]
//! applies both rules via the named constants in `transport.rs`; see that
//! module's `RTCP_MUX_TYPE_MIN`/`RTCP_MUX_TYPE_MAX` doc for why `[224, 254]`
//! is folded into the RTCP band but `[1, 191]` deliberately is not (it would
//! misclassify unmarked RTP wholesale, not just a currently-unused corner).
//!
//! # Key lifetime and rekey
//!
//! RFC 3711 §8.2/§9.2 bounds how many packets one SRTP/SRTCP master key may
//! protect (2^31, the binding figure once RTP and RTCP share a key, per
//! §9.2's own "minimum of the two quantities" rule — see `transport.rs`'s
//! `MAXIMUM_LIFETIME_PACKETS`) before "the key management MUST be called
//! to provide new master key(s) ... or the session MUST be terminated."
//! [`MediaTransport::needs_rekey`] reports that threshold;
//! [`MediaTransport::rekey`] acts on it, tearing down the current DTLS
//! association and (for [`SetupRole::Active`]) redialling a fresh one. RFC
//! 5764 §5.2 additionally requires retaining the *old* read key for one
//! MSL, so a packet reordered across the rekey boundary still decrypts;
//! [`MediaTransport::handle_datagram`] tries the retired key automatically
//! when the current one is absent or rejects a packet. RFC 5764 §4.4 names
//! this same figure `maximum_lifetime` and, on reaching it, prescribes "a
//! new DTLS session SHOULD be used to establish replacement keys" — exactly
//! what [`MediaTransport::rekey`] does; see its own doc for how that
//! compares to §5.2's separately-illustrated in-band-renegotiation
//! mechanism, which `rtc-dtls` (a dependency, not a choice made here)
//! exposes no API for.
//!
//! # MSRV
//!
//! This module (feature `media`) requires **rustc >= 1.88**. The rest of
//! the crate — the WHIP/WHEP signalling state machines — keeps the crate's
//! declared `rust-version = "1.86"`. The split exists because `rtc-dtls`
//! depends on `rcgen ^0.14.8`, which needs 1.88; enabling `media` on 1.86
//! fails with an opaque "package requires a newer version of Rust" error
//! from that transitive dependency, not from this crate, so it is
//! documented here and in the README rather than left to be discovered.
//!
//! [RFC 5764]: https://www.rfc-editor.org/rfc/rfc5764
//! [RFC 5761]: https://www.rfc-editor.org/rfc/rfc5761

mod demux;
mod gather;
mod peer_cert;
mod srtp_reader;
mod transport;

pub use demux::SocketDemux;
#[cfg(feature = "test-seams")]
#[doc(hidden)]
pub use transport::certificate_fingerprint;
pub use transport::{
    Datagram, DecryptedRtp, DecryptedRtpExtension, IceCandidate, IceConnectionState,
    MAX_REMOTE_CANDIDATES, MIN_REPLAY_WINDOW, MediaEvent, MediaTransport, MediaTransportBounds,
    MediaTransportConfig, SetupRole, parse_remote_fingerprint,
};
