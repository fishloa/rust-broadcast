use super::*;

pub(super) const U128_HIGH_SHIFT: u32 = 64;

/// Seconds in the SYN cookie's one-minute time bucket (§4.3.1.1).
pub(super) const SECONDS_PER_MINUTE: u64 = 60;

/// The current UNIX time, bucketed to 1-minute accuracy — the `time_bucket`
/// input `derive_cookie` expects (§4.3.1.1: "...and current time with 1
/// minute accuracy").
pub(super) fn unix_time_bucket() -> u32 {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    u32::try_from(secs / SECONDS_PER_MINUTE).unwrap_or(u32::MAX)
}

/// Fill `bytes` from the OS randomness source. A failing source is a typed
/// error, never a panic or a silently zero-filled buffer.
pub(super) fn fill_random(bytes: &mut [u8]) -> Result<()> {
    getrandom::fill(bytes).map_err(|_| Error::Io {
        kind: std::io::ErrorKind::Other,
        context: "getrandom",
    })
}

/// A random `u64` from the OS randomness source (`getrandom`), used as
/// `derive_cookie`'s `secret` input and to draw the per-connection Socket ID
/// and ISN (SRT-W11). A failing OS source is reported, never panicked on.
pub(super) fn random_u64() -> Result<u64> {
    let mut bytes = [0u8; core::mem::size_of::<u64>()];
    fill_random(&mut bytes)?;
    Ok(u64::from_ne_bytes(bytes))
}

/// Fresh key-refresh entropy for one connection, drawn here because the sans-IO link draws none.
pub(super) fn random_seed() -> Result<Vec<u8>> {
    let mut seed = vec![0u8; crate::link::KEY_LEN];
    fill_random(&mut seed)?;
    Ok(seed)
}

/// A fresh OS-random nonce for one connection's key derivation: the per-connection input that
/// keeps one reusable configuration from ever repeating a Salt/SEK pair (see
/// [`crate::key_schedule`]).
pub(super) fn random_connection_nonce() -> Result<crate::handshake_sm::ConnectionNonce> {
    let mut nonce = [0u8; crate::handshake_sm::CONNECTION_NONCE_LEN];
    fill_random(&mut nonce)?;
    Ok(crate::handshake_sm::ConnectionNonce::new(nonce))
}

/// A random `u128` (two OS draws).
pub(super) fn random_u128() -> Result<u128> {
    Ok((u128::from(random_u64()?) << U128_HIGH_SHIFT) | u128::from(random_u64()?))
}

/// The low 32 bits of a fresh random `u64`.
pub(super) fn random_u32() -> Result<u32> {
    Ok(random_u64()? as u32)
}

/// The largest SRT Socket ID this adapter will ever generate.
///
/// `draft-sharabayko-srt-01` §3/§4.3.1.1 gives the wire field only as "32
/// bits" (this crate's own `private/specs-verified/ietf/specs/ietf_draft_sharabayko_srt_01.txt`, e.g. its
/// Handshake Packet description — no transcription in this crate's `docs/`
/// narrows that range further; there is no `docs/` directory at all yet). A
/// real libsrt peer, though, only ever *allocates* an ID in `1..=`
/// [`MAX_SRT_SOCKET_ID`] (observed on the wire from `srt-live-transmit`): bit 30
/// (`0x40000000`) marks a socket group there, and bit 31 would make the ID
/// negative as a signed 32-bit value. Generating
/// outside that range is wire-legal per the draft but not a value any real
/// SRT implementation would ever send or expect, so this adapter matches
/// libsrt's allocation range rather than exercising the full 32 bits.
pub(super) const MAX_SRT_SOCKET_ID: u32 = 0x3FFF_FFFF;

/// A random SRT Socket ID for a new connection, drawn from the same
/// OS-seeded source as [`random_u64`], in `1..=`[`MAX_SRT_SOCKET_ID`] (see
/// its doc). Never `0` — that value marks "no socket assigned" elsewhere in
/// this adapter (see [`build_encryption_rejection`]'s `own_socket_id`
/// argument for a refused, pre-handshake peer) and is reserved for that
/// meaning here too — the `% MAX_SRT_SOCKET_ID` reduction followed by `+ 1`
/// makes both guarantees (never `0`, never above the cap) hold by
/// construction, with no retry loop needed.
pub(super) fn random_socket_id() -> Result<u32> {
    Ok(random_u32()? % MAX_SRT_SOCKET_ID + 1)
}

/// A random Initial Sequence Number in the legal 31-bit SRT sequence-number
/// range (`SEQ_NUMBER_MASK`, §3) for a new connection. Every new Caller
/// connect and every new accepted Listener connection must draw a fresh
/// value here rather than reuse a fixed/default `HandshakeConfig::initial_seq_number`
/// (SRT-W11): `draft-sharabayko-srt-01` §3/§4.3.1.1 expects the ISN
/// unpredictable per connection, same as the Socket ID above.
pub(super) fn random_isn() -> Result<u32> {
    Ok(random_u32()? & SEQ_NUMBER_MASK)
}

pub(super) async fn resolve_all<A: tokio::net::ToSocketAddrs>(
    addr: A,
) -> Result<Vec<std::net::SocketAddr>> {
    Ok(tokio::net::lookup_host(addr)
        .await
        .map_err(|e| io_err("resolve", e))?
        .collect())
}

pub(super) fn bind_first(addrs: &[std::net::SocketAddr], udp: &UdpOptions) -> Result<UdpSocket> {
    let mut last = Error::Io {
        kind: std::io::ErrorKind::AddrNotAvailable,
        context: "resolve: no addresses",
    };
    for addr in addrs {
        match bind_socket(*addr, udp) {
            Ok(socket) => return Ok(socket),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// The first address `addr` resolves to that the socket bound to `local` can reach (the same
/// family), or the first of all when no socket is named.
pub(super) async fn resolve_one<A: tokio::net::ToSocketAddrs>(
    addr: A,
    local: Option<std::net::SocketAddr>,
) -> Result<std::net::SocketAddr> {
    let mut addrs = tokio::net::lookup_host(addr)
        .await
        .map_err(|e| io_err("resolve", e))?;
    addrs
        .find(|candidate| local.is_none_or(|local| local.is_ipv4() == candidate.is_ipv4()))
        .ok_or(Error::Io {
            kind: std::io::ErrorKind::AddrNotAvailable,
            context: "resolve: no address the local socket can reach",
        })
}

/// The fields of the peer's final handshake packet the adapter seeds its
/// engines from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct PeerHandshake {
    /// The peer's Initial Packet Sequence Number (§3.2.1).
    pub(super) initial_seq_number: u32,
    /// The packet's `Timestamp` (§3), microseconds since the peer's
    /// connection start — `HSREQ_TIMESTAMP` of `TsbpdTimeBase = T_NOW -
    /// HSREQ_TIMESTAMP` (§4.5.1.1).
    pub(super) timestamp_us: u32,
}

/// Extract the peer's `initial_seq_number` and timestamp from a handshake
/// control packet's bytes. These seed ARQ and TSBPD sequence/time tracking for
/// the entire connection, so "the bytes didn't parse as a Handshake" must be a
/// distinct, caller-visible outcome from "the peer's ISN is genuinely 0" — the
/// two are otherwise indistinguishable to a caller that only sees a `u32`.
/// Returns [`Error::InvalidField`] rather than defaulting to `0` on any parse
/// failure.
pub(super) fn peer_handshake(bytes: &[u8]) -> Result<PeerHandshake> {
    match SrtPacket::parse(bytes) {
        Ok(SrtPacket::Control(ControlPacket::Handshake(hp))) => Ok(PeerHandshake {
            initial_seq_number: hp.initial_seq_number,
            timestamp_us: hp.timestamp.value(),
        }),
        _ => Err(Error::InvalidField(InvalidField::new(
            "peer handshake",
            "handshake reached Connected but its final packet did not re-parse as a \
                     Handshake control packet; refusing to seed ARQ/TSBPD with a fabricated ISN",
        ))),
    }
}

/// `TsbpdTimeBase` seed (§4.5.1.1, rule 12): `T_NOW - HSREQ_TIMESTAMP` with
/// `T_NOW` = 0 at the connection epoch (the instant the handshake packet
/// arrived), i.e. minus the peer's handshake timestamp. Signed: the
/// timestamp, counted from the peer's own start, is generally positive, so
/// the base is generally negative.
pub(super) fn tsbpd_time_base_from(peer_timestamp_us: u32) -> i64 {
    -i64::from(peer_timestamp_us)
}

/// [`tsbpd_time_base_from`] for a connection whose epoch is the instant the
/// handshake began: `T_NOW` is how long after `epoch` the peer's handshake
/// packet arrived.
pub(super) fn tsbpd_time_base_at(epoch: Instant, arrived: Instant, peer_timestamp_us: u32) -> i64 {
    let t_now =
        i64::try_from(arrived.saturating_duration_since(epoch).as_micros()).unwrap_or(i64::MAX);
    t_now.saturating_add(tsbpd_time_base_from(peer_timestamp_us))
}
