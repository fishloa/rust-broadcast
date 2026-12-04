# srt-runtime 0.13.0

_Released 2026-12-04._

This release follows `srt-runtime` 0.12.0 and is breaking. Every handshake timer, ARQ bound, channel capacity and TSBPD sampling window is now supplied by the caller, the socket adapter applies explicit UDP options, and the link takes the host's monotonic `Instant` instead of `u64` microseconds. It also fixes timestamping, retransmission timing, SYN-cookie forgery and unbounded listener state found in review. Upgrade when the application can state the policy numbers; the wire protocol stays SRT draft-sharabayko-srt-01.

## Highlights

- **Correct packet timing.** A retransmitted DATA packet keeps its first-send timestamp, and the tokio adapter stamps a payload when the application hands it over, not when the driver loop next wakes. Data and SHUTDOWN timestamps count from handshake start (#4703, #4643, #4662).
- **Key and cookie safety.** SYN cookies are HMAC-SHA-256 over the peer address, Socket ID and time bucket under a listener secret; a send key is never used past 2^31 packets, ending the link with `KeyExhausted` instead of repeating the AES-CTR keystream (#4703).
- **Damage reaches the application.** `SrtSocket::recv_event` yields `Payload` or `Damage`; a full delivery channel reports dropped media units instead of looking like a clean end of stream (#4702).
- **Explicit socket options.** `SrtSocketConfig::new(handshake, io, udp)` applies the caller's `UdpOptions` on every socket the adapter binds, including receive-buffer size (#4664).

```rust
use broadcast_core::stage::Instant;
use srt_runtime::io::{IoConfig, SrtSocketConfig};

let io = IoConfig::new(max_datagram, timeouts, cadence, listener, arq, drift, channels, max_bw)?;
let socket = SrtSocketConfig::new(handshake, io, udp);
```

## Breaking changes and migration

**Caller-owned timers, bounds and channels (#4702, #4583, #4390, #4679).** `IoConfig::new(max_datagram, timeouts, cadence, listener, arq, drift_sample_count, channels, max_bw)` replaces every `Default` and silently clamped value; it returns `Err(Error::InvalidConfig { field, rule })` for a bad MTU ceiling, zero pending queue or tick, zero channel capacity or invalid ARQ bound. `ChannelCapacities::{rx, unrouted, send, deliver, accept}` are `NonZeroUsize`; the old `*_channel_capacity` accessors become `IoConfig::channels`. `HandshakeConfig::new(latency, mtu, max_flow_window_size, retransmit_after, max_retries)`, `arq::Receiver::new(dest, isn, window, mtu, ReceiverBounds)` and `arq::Sender::new(dest, SenderBounds)` replace `Default` and the old constants. `CallerParams::new` takes `LinkTimers` and a key-refresh seed, with no random read in the sans-IO link. `tsbpd::DRIFT_SAMPLE_COUNT`, `link::PACING_BURST_CAP`, `SRT_TIMEOUTS`, `DEFAULT_CADENCE`, `DEFAULT_LISTENER_LIMITS` and the fixed channel, accept and delivery sizes are gone; `link::DEFAULT_CADENCE` remains as a named set for callers that want it.

**Clocks and renamed verbs.** `Link`, `CallerLink`, `FileCc` and the ARQ sender/receiver take `broadcast_core::stage::Instant` (nanoseconds) instead of `now_us: u64`; `next_deadline_us(now_us)` is `next_deadline(now)`, `next_ack_us` is `next_ack`, `epoch_us` is `epoch`, and `Receiver::next_timeout` is `next_deadline`. `link::LinkSetup::peer_timestamp_us` is `time_base_us: i64`, signed, and `with_time_base_us` sets a base from an earlier clock origin (#4662). `HandshakeExtensionFlags`, `HandshakeExtensionMessageFlags` and `GroupFlags` build with `new(bits)` and read with `get()`; `EncryptionKeyField::Reserved` takes `FieldValue<2>` and builds through `from_u8`/`from_bits` (#4632).

**Cookies, limits and shared contract.** `handshake_sm::derive_cookie` and `derive_listener_ids` are `cookie` module functions taking the peer socket address, Caller Socket ID, time bucket and secret; `cookie::validate_cookie` compares current and previous buckets in constant time. `KmRefreshThresholds::new` refuses a refresh period past the key-exhaustion point, and `LinkEnd::KeyExhausted` / `LinkCounts::key_refresh_unconfirmed` report it. `TickOutcome::dropped` is `Vec<DroppedPacket>` with a reason and due play time. `Parse`, `Serialize`, `Demand`, damage and error kinds follow `broadcast-core` 0.1, with `#[non_exhaustive]` struct-like error variants; runtime modules come from `broadcast-net`, and `Timeouts::default()` is gone.

## Fixed

- **Timestamping (#4703, #4662, #4643, #4679):** retransmissions keep their original timestamp; send and shutdown stamps count from handshake start, and application hand-over time is used in the adapter.
- **Cookies and keys (#4703):** a cookie from one source no longer validates for computable others, and key use stops before keystream repetition.
- **Listener state (#4703):** an empty queue per INDUCTION source is removed once its datagrams are sent or fail, instead of living for the listener's whole life.
- **Rendezvous (#4703):** packets with the wrong Socket ID or cookie are ignored once the peer is known, and a duplicate WAVEAHAND gets the last CONCLUSION.
- **Damage delivery (#4702, R6-3):** a full delivery channel reports dropped payloads and coalesced reports instead of ending cleanly.
- **Half sequence step (#4489):** TSBPD unwrapping through `broadcast_common::modular` resolves an exactly-half step forward.
- **Test timing (#4678, #4594, #4689):** host-stall-sensitive loopback and listener tests now assert what they control; deterministic timing remains in paused-clock unit tests.

## Full changelog


### Breaking

- The TSBPD drift-sampling window is caller-supplied: `tsbpd::TsbpdScheduler::new`, `link::CallerParams::new` and `io::IoConfig::new` take it (a `NonZeroU32` in the first two, a `u32` refused when zero by `IoConfig::validate` with `Error::InvalidConfig { field: "drift_sample_count" }`); `tsbpd::DRIFT_SAMPLE_COUNT` is deleted. The draft gives no number (#4702).
- `io::IoConfig::new` takes `io::ChannelCapacities { rx, unrouted, send, deliver, accept }` (every field a `NonZeroUsize`, so a zero channel, which panicked inside tokio, cannot be built) in place of the three capacity integers, and returns `Result<IoConfig>`: `IoConfig::validate` refuses a `max_datagram` outside `MIN_MAX_DATAGRAM..=MAX_MAX_DATAGRAM` (it was clamped silently), a zero `listener.max_pending`, `pending_tick` or `cookie_key_rotation`, and any `arq::ArqBounds::validate` failure (a zero tracked window, skip list, ACK table, `max_nak_seqs_per_packet` or `pacing_burst_packets`, which silently sent no media or disabled retransmission). Every connect, rendezvous and bind runs `validate` again. `IoConfig::{rx,unrouted,send}_channel_capacity` are replaced by `IoConfig::channels`; `with_max_datagram` no longer clamps (#4702, R6-6).
- The delivery channel's capacity is the caller's (`ChannelCapacities::deliver`; it was a fixed 4096) and so is the pending-accept queue (`accept`, was `ACCEPT_BACKLOG = 64`) (#4702, R6-3, R6-6).
- `Error::InvalidConfig { field, rule }` and `SocketStats::damage_coalesced` are added; both are `#[non_exhaustive]` types.
- `handshake_sm::derive_cookie` and `derive_listener_ids` move to the new `cookie` module (feature `link`) and take the peer's `&SocketAddr`, the Caller's Socket ID, the time bucket and the secret; `cookie::validate_cookie` checks a cookie in constant time over the current and previous bucket. The hand-written SipHash-2-4 is gone (HMAC-SHA-256 from the `hmac` and `sha2` crates the `link` feature already uses) (R7-H, R7-I).
- `km_refresh::KmRefreshThresholds::new` refuses a `refresh_period` above `KEYSTREAM_PACKETS - pre_announcement_period` (2^31 minus the pre-announcement); `link::LinkEnd` gains `KeyExhausted` and `LinkCounts` gains `key_refresh_unconfirmed` (R7-L).
- `rendezvous::RendezvousHandshake::peer_socket_id` is new.
- `io::IoConfig::new` takes the LiveCC cap as a final `max_bw: livecc::MaxBwConfig` (new public field `max_bw`); the adapter ran every connection at the library default before, and the application now says what it wants (#4679). `link::Link::start_idle_clock` and `LinkSetup::with_arrival` are new.
- `link::LinkSetup::peer_timestamp_us` is `time_base_us: i64` (the signed TSBPD time base); `LinkSetup::new` still takes the peer's handshake timestamp and negates it, and `with_time_base_us` sets a base measured from an earlier clock origin (#4662).
- `io::SrtSocketConfig::new(handshake, io, udp)` takes the socket options as a required `broadcast_net::net::UdpOptions` (new public field `udp`, setter `with_udp`), applied to every socket the adapter binds in `SrtListener::bind`, `SrtSocket::connect`, `connect_from`, `rendezvous` (before, the sockets had the system's defaults and no receive buffer could be set); pass `UdpOptions::new()` to keep that. `connect_from_socket` and `rendezvous_from_socket` keep taking a socket the caller built, unchanged. `SrtListener::bind` binds with `socket2` and tries each resolved address in turn. The `tokio` feature enables `broadcast-net/socket2` (#4664).
- `EncryptionKeyField::Reserved` carries a `broadcast_core::reserved::FieldValue<2>` instead of a `u8`: a value the field cannot hold is refused when the arm is built, and `to_bits` no longer masks one into a different value. Build the arm with `EncryptionKeyField::from_u8`/`from_bits` or `FieldValue::try_new` (#4632). The `serde` feature enables `broadcast-core/serde`.
- `Link`, `CallerLink` and `FileCc` take the caller's clock as `broadcast_core::stage::Instant` (`Link::new`, `connect`, `on_datagram`, `on_owned_datagram`, `poll`, `poll_io`, `flush`, `send`, `shutdown_datagram`, `next_paced_send_wait`, `FileCc::on_ack`) instead of `now_us: u64`; `next_deadline_us(now_us) -> Option<u64>` is `next_deadline(now) -> Option<Instant>`, `Link::next_ack_us` is `next_ack` (`Option<Instant>`), `Link::epoch_us` is `epoch` (`Instant`), and `arq::Receiver::next_timeout` is `next_deadline`. `FileCc::on_ack` takes its clock last.
- `HandshakeExtensionFlags`, `HandshakeExtensionMessageFlags` and `GroupFlags` keep their bits private: build with `new(bits)`, read with `get()`.
- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `link::PACING_BURST_CAP` is replaced by `arq::SenderBounds::pacing_burst_packets`, `TsbpdScheduler::new` takes `max_pending_skips` (the link passes `ReceiverBounds::max_pending_skips`), and `io::IoConfig::new` takes `send_channel_capacity` (was the private `SEND_CHANNEL_CAPACITY`, 1024). `FileCc` holds its `MAX_BW` as a `livecc::MaxBwConfig` (#4583).
- `Link::install_key` and `Link::pend_km_for_test` are no longer public (test-only hooks, now private).
- Every limit and period is the caller's (audit 25): `HandshakeConfig::new(latency, mtu, max_flow_window_size, retransmit_after, max_retries)` replaces `Default` and `DEFAULT_MAX_RETRIES`/`DEFAULT_RETRANSMIT_AFTER`. `arq::Receiver::new(dest, isn, window, mtu, ReceiverBounds)` and `arq::Sender::new(dest, SenderBounds)` replace the constants `MAX_TRACKED_WINDOW`, `MAX_PENDING_SKIPS`, `MAX_OUTSTANDING_ACKS`, `MAX_NAK_SEQS_PER_PACKET`, `MIN_RETRANSMIT_INTERVAL` and the receiver's 1500-byte default MTU (`Receiver::with_mtu` remains a setter); `arq::ArqBounds` pairs them, and `link::CallerParams::new` and `io::IoConfig::new` take it, with `IoConfig` also taking the inbound and unrouted channel capacities that were `RX_CHANNEL_CAPACITY` and `UNROUTED_CHANNEL_CAPACITY`. The 20 ms `NAK_INTERVAL_FLOOR` stays: it is the rule-22 value of the specification.
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.
- `tsbpd` timestamp unwrapping uses `broadcast_common::modular::Modulus`: a step of exactly 2^31 microseconds resolves forward (it resolved backward) (#4489).
- Runtime modules are imported from `broadcast_net` (was `broadcast_common`), a dependency swap only (#4403). `Timeouts::default()` is gone.
- `IoConfig::new(max_datagram, timeouts, cadence, listener)` and `SrtSocketConfig::new(handshake, io)` replace the `Default` impls; `SRT_TIMEOUTS`, `link::DEFAULT_CADENCE`, `DEFAULT_LISTENER_LIMITS` and the four `DEFAULT_*` listener constants are deleted, so every timer and queue size is the caller's (#4390).
- The sans-IO link draws no randomness and keeps no timer default (#4429, #4390): `CallerParams::new` takes `LinkTimers` (`LinkCadence` of handshake retransmit, Keep-Alive, key-material resend and KMREQ floor, plus the handshake and peer-idle bounds) and the key-refresh entropy `key_refresh_seed`; `link::kmreq_min_interval`, `HANDSHAKE_RETRANSMIT_PERIOD` and `KEEPALIVE_PERIOD` are deleted (`link::DEFAULT_CADENCE` names libsrt's values for callers that want them); the `link` feature no longer pulls `getrandom`. `IoConfig` gains `cadence` and `listener` (`ListenerLimits`: pending handshakes, pending tick, cookie rotation, accept TTL), defaulting to the values the adapter used to fix.
- The shared error kinds changed under this crate's error type: `OutputBufferTooSmall` (the shared error kind its error type carries) has a `what` field naming the structure being written, and `broadcast_core::len::need_out` takes it.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- `tsbpd::TickOutcome::dropped` is a `Vec<DroppedPacket>` (the sequence
  number plus a `DropReason` and the play time it was due at), not a
  `Vec<u32>`: a caller can now tell a too-late arrival from a skipped gap or
  a peer drop request.
- `io::SrtSocket::recv_event` is the connection's output channel and
  `io::SrtEvent` its item (`Payload` or `Damage`). `recv` stays the
  payload-only convenience over it; damage reports it reads past are held for
  `SrtSocket::next_damage`. `SrtSocketConfig` gains `damage_policy`
  (`with_damage_policy`), and `Error` gains `Damage` carrying the report the
  policy refused.
- `arq::receiver::Receiver::{feed_data, tick, next_timeout, on_ackack}`, `arq::sender::Sender::{on_data, on_data_keyed, on_ack, tick}` and `tsbpd::{tick, next_release_after}` take and return `broadcast_core::stage::Instant` (the type `broadcast_common::stage::Timestamp` became when `Stage` moved to `broadcast-core`) for the host's monotonic clock reading, not a `broadcast_common::stage::Timestamp`. Migration: import `Instant` from `broadcast_core::stage` (the constructors, `ZERO` and arithmetic are the same) (#4485, #4513).

### Fixed

- The loopback damage and latency tests no longer treat a host stall as a protocol failure: handshake retries span the I/O timeout, sends are paced from the test latency, and the skipped-run report is asserted by its packet ordinal (a report about an unrelated too-late packet no longer counts). No library defect was found in the ordinal reporting (#4678).
- A slow application no longer sees a clean end of stream where the connection really failed. A payload the full delivery channel cannot take is still dropped and counted, but is now reported as one `Damage` (`MediaUnitDropped`, the ordinal of the first payload not delivered) once space frees; a `Damage` report that finds the channel full is held and delivered (one is held, further ones are counted in `SocketStats::damage_coalesced`), and a `DamagePolicy` refusal is kept out of the channel and returned by `recv_event` as `Err(Error::Damage)` after everything queued (#4702, R6-3).
- A retransmitted DATA packet carries the timestamp its packet was first sent with (draft §4.5), not the time of the retransmission: the send buffer keeps it, and a receiver's TSBPD now releases a repaired packet at its origin time plus latency instead of the retransmission lag later (R7-F, #4703). `Sender::on_data` is `on_data_keyed` with no key.
- The tokio listener kept an empty queue per INDUCTION source address for the life of the listener, so a spoofed-source flood grew its memory without bound; a queue is removed once its datagrams are sent or fail to send (R7-G, #4703).
- The SYN cookie is an HMAC-SHA-256 over the peer's full address (family, IP, port), the Caller's Socket ID and the time bucket, under the listener's per-listener secret, compared in constant time for the current and previous bucket; the old cookie hashed the address without a key and folded it with the Socket ID by XOR, so a cookie obtained from one source validated for computable others (R7-H, #4703).
- A send key is never used for more than 2^31 packets, after which the AES-CTR keystream (salt XOR the 31-bit sequence number) would repeat: the link stops with `LinkEnd::KeyExhausted` instead. A refresh key still unconfirmed at its switchover point is counted (`LinkCounts::key_refresh_unconfirmed`) and reported as damage, and a key-refresh seed shorter than 16 bytes is refused as a failed refresh (R7-L, #4703).
- Rendezvous ignores a packet whose Socket ID or cookie is not the peer's once the peer is known, and answers a late duplicate WAVEAHAND in `Initiated` with the last CONCLUSION instead of rejecting the handshake as rogue; the tokio adapter takes the peer's ISN and timestamp only from packets the engine accepted (#4703).
- The `io_damage` and `io_handshake::the_negotiated_latency_is_the_greater_of_both_sides` integration tests failed together when the host was stalled past a wall-clock budget (the 5 s handshake deadline, the 120 ms latency of a clean session, the 1 s latency of the lossy one, the 30 s overall guard). They run under a patient connection deadline now and assert what they control: a payload the relay never forwarded is never delivered; every payload is delivered or counted by the receiver's `too_late_dropped`; a clean session reports nothing unless the receiver gave a packet up; and the exact one-report-per-run assertion holds when the receiver's own statistics show that only the relay's gap was skipped. The engine's deterministic timing stays covered by the paused-clock unit tests in `io.rs` (#4678, #4594).
- Tests that passed with the behaviour they name removed are gone: the listener-role and rendezvous assertions of the slow-handshake idle tests (the idle clock is one constructor, pinned at the link by `the_idle_clock_starts_at_the_conclusion` and for the caller socket by `a_handshake_longer_than_read_idle_does_not_end_the_connection`) and `libsrt_listener_releases_no_earlier_than_the_negotiated_latency` (libsrt anchors its time base on the first packet, so a constant stale stamp is invisible to it; the stamps are pinned by `queued_payloads_keep_their_hand_over_spacing`) (#4689).
- The tokio adapter started a connection's clock when the handshake had finished, while the TSBPD time base its peer derives from the handshake timestamp counts from when the handshake began, so every payload carried a timestamp older than it should by the length of the handshake and was released early by that long (390 ms against a 2000 ms latency on a loaded host). Data timestamps and the SHUTDOWN timestamp now count from the handshake's own start (#4662).
- The tokio adapter handed the sans-IO link the magnitude of its TSBPD time base, so a base that is positive (a caller whose listener began the handshake after it did) lost its sign and the receiver's release schedule was wrong by twice the base. The signed base now reaches the link (#4662).
- The tokio adapter stamped each payload with the time its driver loop last woke, not the time the application handed it over, so a payload sent while the loop waited carried a send time up to the wait in the past. The receiver's TSBPD then released it early or, with TLPKTDROP negotiated, dropped it as too late (#4643). The instant is now read in `SrtSocket::send` and travels with the payload, so a wait in the hand-off queue under back-pressure is not part of the stamp either (#4679).
- The sans-IO `CallerLink` built its `Link` when the handshake concluded while its handshake timestamps count from the handshake's start, so a peer released the caller's payloads early by the handshake's duration; the link's clock now starts at the handshake's start, with the signed TSBPD time base, and its silence clocks start at the conclusion (#4679).
- The tokio adapter's silence clocks (`read_idle` and the keep-alive) started at the handshake's start; they start at the conclusion, so a handshake longer than `read_idle` no longer ends the connection with `PeerIdle` the moment it is made (#4679).
- The libsrt interop tests start `srt-live-transmit` on a port picked beforehand, which another copy of the tests could bind first. Such a start is now retried on another port only when libsrt's own output says the bind failed (`Address already in use` or a failed `srt_bind`); any other early exit fails the test with libsrt's stderr (#4594).
- A key refresh that cannot be announced was skipped silently, leaving the session on the old key; it is now counted in `LinkCounts::key_refresh_failed`, reported as damage, and retried on the next send. Refreshed keys derive from the caller's seed, so a seeded run is deterministic.

### Added

- Test `the_callers_max_bw_paces_the_link`: a burst under a 20 kB/s `IoConfig::max_bw` takes at least what its bytes need at that rate and the same burst at the default rate does not (fails when the connection ignores the caller's value) (#4689).
- `SrtSocket::connect` binds a wildcard socket of the family of the first address its target resolves to, and the `connect_from`/`rendezvous` paths pick the first resolved address the bound socket can reach, instead of failing on a name that resolves to another family first (#4679).
- The effective receive buffer is observable: `SrtListener::recv_buffer_size` and `SrtSocket::recv_buffer_size` return the `SO_RCVBUF` the kernel granted, which can differ from the request (#4664).
- `SrtUrl::parse_endpoint`: the bare `host:port` check (port required, no path, query, fragment or userinfo), the one owner of the SRT authority syntax for a configured caller `remote`. #4447
- `link` (feature `link`, implied by `tokio`): the sans-IO SRT connection engine every host
  drives (#4232). `Link` is one established connection fed datagrams (`on_datagram`, or
  `on_owned_datagram` to keep each payload in the received datagram's allocation) and the
  caller's clock (`poll`, `next_deadline_us`), returning `Delivered` items (`Payload`, `Damage`,
  `Refused`, `Ended`) and the datagrams to send (`take_sent`, or `flush` with pacing);
  `LinkCounts` totals unparseable, refused, undecryptable, late, duplicate and lost packets.
  `CallerLink` adds the caller handshake, its budget and retransmit timer, deriving the Socket ID,
  ISN, Salt and stream key from the host's seed per attempt; `CallerParams` carries the
  handshake, time bounds, payload check, damage policy and `with_cleartext_refused`. The tokio
  adapter in `io` is now a thin driver over `Link`, and `broadcast-client`'s SRT source an
  adapter over `CallerLink`, so the ARQ, TSBPD, crypto and pacing glue exists once.
- The SRT delivery engine reports what the viewer lost through
  `broadcast_core::damage::Damage`: every contiguous run of sequence numbers
  TSBPD gave up on (§4.6 too-late, rule 21 gap skip, §3.2.9 DROPREQ — one
  report per run, not one per packet, with the run's first sequence number
  and its play-time span), plus a one-off report per cause for the losses the
  adapter only counts (an encrypted packet with no usable key, a datagram
  beyond the flow window, an unparseable datagram, a payload the application
  read too slowly, and a peer `PeerError`). With
  `SrtSocketConfig::damage_policy` set to `Fail`, the connection ends with the
  same report inside `Error::Damage`.
- `crypto::AES_BLOCK_LEN`, `crypto::WRAP_ICV_LEN`, `handshake_sm::IPV4_ADDR_WORDS`, `packet::handshake::PEER_IP_WORDS` and `packet::key_material::ICV_LEN`: the lengths these modules expose in their public function signatures and public field types, so a caller can size its own buffers from them.

### Changed

- The 31-bit sequence arithmetic (`arq::seq`, `SeqNo`) is `broadcast_common::modular::Modulus` (the deleted `broadcast_common::seq` was a face over it); public functions and results are unchanged.

---

Published from tag `srt-runtime-v0.13.0`.
