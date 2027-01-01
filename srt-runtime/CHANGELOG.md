# Changelog

All notable changes to `srt-runtime` are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project adheres
to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.14.2] - 2027-01-01
### Added

- `SocketStats::send_dropped` and `LinkCounts::send_dropped`: sent packets the sender gave up on (#5286).
- `SrtListener::refusals` (#5248): the handshakes a listener refused over encryption, as a `watch` channel of `ListenerRefusals` (no encryption or an unexpected one, another passphrase, left unanswered, and the last peer), so a host can log them as they happen. A listener refused such callers without telling its host.
- `IoConfig::refuse_cleartext` and `with_cleartext_refused` (#5248): an encrypted connection of the tokio adapter can refuse a DATA packet sent in the clear and report it as damage, as `CallerParams` already could for a link. Off by default, as before.
- `SrtUrl::pbkeylen` (#5248): the `pbkeylen` of an `srt://` URL, as written.
- `ListenerLimits::{key_failures_per_peer, key_failure_window}` with their `with_*` setters, and `SrtListener::key_requests_refused` (#5187).

### Changed

- Behaviour change for senders: a retransmission a NAK asks for goes out before queued new data (draft §4.8.2), where it used to wait behind it. With `max_bw` 20 % above the stream's rate and 10 % loss a receiver got 41 % of the packets; it now gets 99.9 %. One older than 1.25 times the latency, which can no longer be played, is sent when nothing else waits (with Too-Late Packet Drop), so a stream is back one latency after an outage; it took up to several seconds (#5286).
- Behaviour change for senders: the retransmission timeout runs from the last progress of the acknowledged point or the last NAK, no longer resends packets that were not sent yet, and what it does resend waits for new data. With a round trip over 300 ms the first timeouts come before any ACK can; at 600 ms with 720 ms of latency and 25 % spare bandwidth `srt-live-transmit` got 69 % of the packets in time and now gets 99 %. A NAK gets a packet resent once in a round trip, not every 20 ms, which halves what a congested path carries twice; at 30 % random loss with bandwidth to spare the blind copies did help, and 1 to 4 % fewer packets arrive (#5286).
- Behaviour change for senders: with Too-Late Packet Drop negotiated, a sent packet that is not acknowledged after 1.25 times the latency, at least one second and the time an ACK takes, is dropped when newer data comes or the send window is full (draft §4.6). It used to stay until acknowledged, so a dead path filled the window (8192 packets) and stopped the application's sends. The last packets of a stream are kept and retransmitted as before, and a packet that was never sent is never dropped. The peer gets no drop request, which §3.2.9 rules out here: it skips such packets itself (#5286).
- A rendezvous sends the configured Stream ID when this side is the Initiator, as libsrt does, and reports the peer's in `NegotiatedParams::stream_id`; it was ignored. The cookie contest decides which side that is, so configure it on both sides (#5286).
- Documentation: the standards table says what of each standard can be used, whether it is read or written, and what is still missing (#5269).
- Test-only: external tools are spawned through `test_fixtures::process` (`output_bounded`/`spawn_group`), which runs them in their own process group with a parent-death watchdog, so a test process killed on timeout no longer leaves tools or shell grandchildren running (#4874).
- Code tables are declared once with `broadcast_core::spec_enum!`, one row per code; no change for users except that `name()` of these enums is now a `const fn`.

### Fixed

- `HandshakePacket` refuses to serialise extension contents that are not whole 4-byte words (`Error::InvalidField`); it wrote a length one word short, which the peer could not parse (#5286).
- A clean close lost what the receiver held for its play time, about one latency (120 ms) of the stream, without a report (#5187). A SHUTDOWN now ends sending at once and receiving once every packet that arrived before it has been delivered at its play time; `LinkEnd::PeerShutdown` and the `None` of `SrtSocket::recv` follow the last one. A packet not due one latency after the SHUTDOWN is delivered then, and a gap nothing can fill any more is reported as damage, also without Too-Late Packet Drop. The draft (§4.3, §3.2.7) does not say what becomes of these packets; they are acknowledged, and the sender's `close` returned only because they were.
- `SocketStats::late_dropped` and `SocketStats::too_late_dropped` count again; they had stayed zero since the link engine took over the counting.
- The close-drain tests (`a_close_sends_every_payload_already_queued`, `a_close_keeps_the_link_deadlines_while_draining_a_dropped_tail`, `a_close_pending_at_peer_idle_reports_damage_and_shuts_down`, `a_close_that_expires_reports_damage`) no longer time out waiting for a datagram under a loaded host (#5023). Their datagram wait had a wall-clock bound that the paused clock could consume when the runtime auto-advanced past the driver's own wake-ups; it now steps paused time by the driver's floor and is bounded in driver wake-ups, and the driver-join wait is bounded the same way instead of by a wall-clock timeout.

### Security

- **Medium: one socket could make a listener with a passphrase spend a core on key derivation (#5187).** Every CONCLUSION with wrong Key Material cost a PBKDF2 run (about 0.4 ms for AES-256), even the same datagram sent again: 5000 a second from one socket held other handshakes up for about a second. The listener now has one KEK cache for all its handshakes, so a repeated datagram costs no derivation, and it counts the failed derivations of each peer (an IPv4 address or an IPv6 /64): past `ListenerLimits::key_failures_per_peer` (new; 4, 8, 50 and 100 for Embedded, Device, Server and Headend) in one `ListenerLimits::key_failure_window` (new; 1 s) a request that needs a new key gets no answer until the window ends. One source address and port gets one failure a window, so callers behind the same NAT keep their share. `SrtListener::key_requests_refused` counts them. Connections already made were not affected.

## [0.14.1] - 2026-12-17
### Security

- **Security (high): refreshed SRT keys were protected by no secret on tokio connections, since 0.13.0 (#4267) (#4998).** The `io` driver (every `SrtSocket::connect`, `SrtListener` accept and rendezvous connection) built its `Link` without the connection's passphrase, so every refreshed SEK was wrapped under a KEK derived from an empty passphrase and the Salt, which the refreshed KMREQ carries in clear. A passive observer of the UDP stream could unwrap every refreshed key and decrypt all payload sent after the first key refresh (announced 2^25 - 4000 packets into the stream under `KmRefreshThresholds::RECOMMENDED`, sooner with shorter `IoConfig::km_refresh_thresholds`); the stream's first key, wrapped under the real passphrase at the handshake, was not exposed. An on-path attacker could also inject a KMREQ wrapped under the same empty-passphrase KEK and have our receiver install a key of its choosing. Against a real libsrt peer the refreshed KMREQ was refused as `BADSECRET` and payload stopped after the first refresh; two of our own endpoints agreed on the same wrong KEK, so the defect was invisible in self-tests. Now the handshake carries the passphrase with the negotiated keys (`NegotiatedParams::passphrase`), every `Link` takes it from there, and a link holding a negotiated SEK but no (or an empty) passphrase refuses to announce or accept a refreshed key: the refusal is counted in `LinkCounts::key_refresh_failed` and reported as damage, and no KEK is ever derived from an empty passphrase. Rotate any passphrase used on an SRT connection that ran long enough to refresh its key (#4994, #4998).

### Changed

- Technically breaking: `km_refresh::KmRefreshDriver` and `km_refresh::KmRefreshEvent` are deleted. The link no longer runs its KM Refresh schedule through them: a schedule counted apart from the key actually in use is what let a refresh replace the send key (#5008, see Fixed). The §6.1.6 schedule now lives in `Link`, configured as before with `KmRefreshThresholds`; `KeyParity`, `KmRefreshThresholds` and `KEYSTREAM_PACKETS` stay.
- Technically breaking: Every connection's Salt and SEK are derived inside the library; no caller-chosen key material reaches the wire (#4973). `handshake_sm::CryptoConfig` holds a passphrase and a secret `KeySeed` instead of a raw Salt and SEK: `CryptoConfig::new(passphrase, seed)` returns `Result` (an empty passphrase is `Error::InvalidConfig`), `KeySeed::new` refuses fewer than `key_schedule::MIN_SEED_LEN` bytes with `Error::SeedTooShort`, and the `passphrase`/`salt`/`sek` fields and the `Zeroize` impl are gone (the secrets are still wiped on drop). `CallerHandshake::new` and `RendezvousHandshake::new` take a `handshake_sm::ConnectionNonce`, consumed by value and neither `Clone` nor `Copy`; the engine derives the connection's Salt and SEK from the configuration's seed and that nonce through the new `key_schedule` module, the one derivation of every Salt, SEK, refreshed key and `CallerLink` identifier. The tokio caller and rendezvous paths draw a fresh 128-bit OS-random nonce per connection, so one configuration reused for any number of connections (or rebuilt from the same seed after a restart) never repeats the AES-CTR keystream; `CallerLink` derives its nonce from its own seed and attempt number. `CallerParams::with_passphrase` is deleted: set `HandshakeConfig::with_crypto(Some(CryptoConfig::new(passphrase, seed)?))` with the cipher on the handshake. `link::MIN_KEY_REFRESH_SEED_LEN` is deleted in favour of `key_schedule::MIN_SEED_LEN` (same value). The `crypto` feature now enables `sha2` (previously only `link` did).
- Technically breaking: `CallerParams::with_passphrase` (since deleted, see above) took the caller's `EncryptionField` as a second argument and returns `Result<Self, Error>`: the draft defines no default key length, so choosing one is no longer a library policy, and an empty passphrase is refused instead of being used to wrap the SEK. The named cipher is advertised on the handshake; `NoEncryption` and `Reserved` are refused. An advertised cipher without a non-empty passphrase is refused by both `CallerLink::new` and `connect` with `Error::InvalidConfig`, never sent as Key Material with an empty passphrase. `CallerLink::connect` now returns `Result<()>` so a misconfigured attempt is refused before any datagram is built (#4956).
- Technically breaking: `CallerLink::new` now returns `Result<Self, Error>` and refuses a seed shorter than `key_schedule::MIN_SEED_LEN` when encryption is configured (`Error::SeedTooShort`). Callers must handle the error; the session seed must come from a cryptographically secure generator and be full length before any key is derived. `CallerParams::key_refresh_seed` is the seed for directly built `Link`s only; `CallerLink` replaces it with its per-attempt derivation (#4935).
- `Link::new` takes the passphrase for refreshed keys from `LinkSetup::params.passphrase` (what the handshake settled) instead of `CallerParams::handshake.crypto`, so a link built with keys always has the passphrase they were negotiated under (#4998).
- `CallerLink::link_mut` is test-only: production sends through the `Link` owned by the I/O driver, so no application path needed the mutable accessor (#4801).

### Added

- `NegotiatedParams::passphrase` (feature `crypto`): the passphrase the KEK of the negotiated SEK derives from, set by the caller, listener and rendezvous handshakes whenever `sek` is (a `SecretBytes`: redacted in `Debug`, wiped on drop, never serialized) (#4998).
- `srt-live-transmit` interop tests cover all four directions (our caller sending to and receiving from a libsrt listener, our listener receiving from and sending to a libsrt caller) under AES-128 and AES-256. A relay between the peers reads the `KK` field of every encrypted DATA packet and requires two or more key switches on the wire in the tested direction; every numbered payload must arrive and libsrt must never report `BADSECRET`. The earlier version passed `kmrefresh=` (not a libsrt option), so libsrt never refreshed (#4994, #4998).
- New fuzz target `sec_srt_link` completes an HSv5 handshake and drives the established `Link` receive and send paths (ARQ, TSBPD, NAK retransmit, ACK feedback) with length-delimited datagrams and monotonic clock steps through an entry shared with the crate seed test (#4944).

### Fixed

- A key refresh that could not be announced (no passphrase, too short a refresh seed, or key material that could not be built) no longer sends payload in cleartext: at the switchover point the link switched to a parity with no installed key and sent the following DATA packets unencrypted (`KK = 00`). It now keeps encrypting under the current key until a refreshed key is installed, and ends with `LinkEnd::KeyExhausted` if that key's packet limit is reached first (#4998).
- The send direction now switches only to a key its own KM Refresh freshly announced and the peer confirmed. Previously, after a failed refresh, a key an earlier epoch had left under the target parity would be switched to and its packet budget reset, reusing a key that had already encrypted packets. Under the driver's event order no reachable sequence was found to leave such a key installed at that point (one key is wiped at decommission before the next announcement of its parity), but the switch no longer depends on that ordering (#5000).
- A key refresh never replaces the key the link is sending with. The KM Refresh schedule ran on its own packet count, independent of the key actually in use, so when the peer confirmed a refreshed key late (after the next refresh had fallen due), the next announcement targeted the parity the link had just switched to and installed a new key under it while it was still sending: the packets that followed were encrypted under a key the peer did not yet hold for that parity (AES-CTR has no authentication, so they decrypted to garbage), and one parity carried two keys over overlapping packets. The schedule now counts the packets sent under the current send key: a refresh always installs under the other parity, only after that parity's previous key has been retired (`pre_announcement_period` packets after the switch), and the link switches once the current key has encrypted `refresh_period` packets and the peer has confirmed the next one. Every key now encrypts exactly `refresh_period` packets (the first key previously one fewer), and a late confirmation no longer makes the link discard the confirmed key and keep the old one for a further period (#5008).
- Links built directly with `Link::new` from the same `CallerParams::key_refresh_seed` no longer repeat refreshed stream keys (AES-CTR keystream reuse after a key refresh): each refreshed Salt and SEK is now derived from the refresh seed, the link's own initial Salt and SEK (derived from its connection's fresh `ConnectionNonce`, or drawn by the initiating peer) and the draw counter, through the one `key_schedule` derivation. No API change; refreshed keys differ from earlier releases' derivation, which the peer never needed to reproduce (#4988).
- Reconnects of one caller session no longer reuse AES-CTR keystreams after a key refresh: `CallerLink` derives its refresh seed from the session seed and the attempt number, so each attempt's refreshed SEK and salt are unique (#4935).
- An out-of-memory path in the ARQ receiver: a sequence at the half-range tie could open a gap spanning almost the whole 31-bit space and enumerate it into the loss list; every gap is now bounded by the caller's flow window before enumeration (#4959).

### Documentation

- README example reads its one small document through `broadcast_common::bounded` with an explicit limit instead of `std::fs::read`.

## [0.14.0] - 2026-12-08

### Fixed

- A sender now retransmits packets that stay unacknowledged for the §5.1 retransmission timeout (`RTO = RexmitCount * (RTT + 4 * RTTVar + 2 * SYN) + SYN`, backing off on each consecutive timeout). Before, a lost tail (the last packets of a burst, with no later packet to show the receiver a gap) was never NAKed and never resent, so the receiver stalled silently until the peer closed (#4846). `arq::Sender` gains `next_deadline`, and `Link::next_deadline` includes it.

### Changed

- Technically breaking: `ArqBounds`, `ReceiverBounds`, `SenderBounds`, `CloseTimings`, `ListenerLimits` are `#[non_exhaustive]`. Build each with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.
- Technically breaking: `io::IoConfig::new` and `io::CloseTimings::new` are removed and `HandshakeConfig::new` is crate-private. Build each with `for_profile(profile)` and its setters; `IoConfig` gains `with_cadence`, `with_listener`, `with_arq`, `with_drift_sample_count`, `with_channels`, `with_max_bw` and `with_close`, and `IoConfig::validate` still runs on every connect and bind.

## [0.13.1] - 2026-12-05

### Added

- `arq::ArqBounds`, `arq::ReceiverBounds`, `arq::SenderBounds`, `io::ListenerLimits` and `handshake_sm::HandshakeConfig` carry `for_profile(broadcast_core::Profile)` presets with typed `with_*` setters; the test-only `HandshakeConfig::default` is deleted (#4766, #4775). `link::LinkCadence`, `io::ChannelCapacities` and `io::IoConfig` carry presets too; `IoConfig::for_profile(Profile::Server)` is the adapter configuration `multimux` always ran with, and every preset advertises a 1500-byte MTU.

### Changed

- Embedded preset values are measured where the harness exercises them and reasoned elsewhere; see `docs/presets/EMBEDDED-MEASUREMENTS.md` (#4834).
- Technically breaking: `io::IoConfig::km_refresh_thresholds` and `IoConfig::with_km_refresh_thresholds` are now present in every feature configuration, not only with `crypto`; the type carries no crypto dependency. Conditional `#[cfg(feature = "crypto")]` code around the field must be removed (#4798).
- Technically breaking: `io::IoConfig::new` takes `io::CloseTimings` as its final argument (new public field `io::IoConfig::close`); `CloseTimings::for_profile(Profile)` is an equal-value preset on all four profiles. A socket close now drains every sent-but-unacknowledged packet until the ACK arrives or the caller's linger expires, then sends SHUTDOWN; the expiry is a `Damage` on the event channel and from `SrtSocket::close`. Dropping the handle no longer aborts the driver or sends SHUTDOWN ahead of the tail (#4819).
- Technically breaking: `SrtSocket::close(&mut self) -> Result<Option<Damage>>` and `link::Link::unacknowledged_count()` are added.

### Fixed

- A queued close is now armed before every driver exit (ingress loss, outbound send failure, peer idle, link end), so a request that lost the select race can no longer drop the unacknowledged-tail damage or SHUTDOWN; the close arm is biased first (#4830).
- Close-drain tests await datagrams under a deadline instead of assuming one scheduler yield, and the libsrt interop receiver locks to the payload's source address after sender logging showed foreign datagrams from parallel tests on the same discard socket (#4830).
- A close forwards every payload already handed to `send` before arming its linger, keeps the link's own retransmit/keepalive deadlines while draining, and reports unacknowledged packets as damage on every drain exit, not just linger expiry (#4819). The duplicate `Link::unacknowledged_count` accessor is deleted in favour of `buffered_count`.
- `link::Link::next_ack` returns no deadline when the clock domain plus the receiver deadline overflows, instead of saturating into a past deadline (#4774).
- A close no longer sends SHUTDOWN while the sender still holds unacknowledged packets, so an injected loss of the final ACK cannot truncate the tail (#4819).

## [0.13.0] - 2026-12-04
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
  caller's clock (`poll`, `next_deadline(now)`), returning `Delivered` items (`Payload`, `Damage`,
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

## [0.12.0] - 2026-11-22
### Breaking

- Builds against `broadcast-common` 14 (its `jiff` 1.0 epoch). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2) whatever its own API diff, so this release is a major-class bump; a consumer must resolve a single `broadcast-common` 14, and any `jiff` instant it shares with this crate is a jiff 1.x type.

### Changed

- Internal: error types derive `thiserror::Error` in place of hand-written `Display`/`Error` impls (messages unchanged) (#3974, #4020).

### Added
- `SocketStats::too_late_dropped` counts the sequence numbers the TSBPD scheduler gave up on (too-late arrivals and gaps skipped as unrecoverable, §4.6). A live receiver under a starved runtime can drop payload this way, and until now the only outward sign was a hole in the delivered stream (#3552).
### Tests
- Pin the reliability and wire rules with tests that kill the surviving mutants: the rule 22 `NAKInterval` formula and 20 ms floor, the sender's per-NAK work budget and `seq_geq`, DROPREQ skip coalescing/subtraction and `uncovered_runs`, NAK datagram chunking at the exact MTU fill, `feed_data`'s 31-bit boundaries and ACKACK retention, the Key Material field widths and offset arithmetic, the handshake extension offsets, the reserved control fields, `peek_dest_socket_id`, and the typed numbers' circular ordering, `MessageNumber` wrap and every literal label/`Display` (#2927, #2928, #2929, #2930, #2931).
- Pin the audit-22 survivors: exact FileCC Step 5/6 periods and DecRandom reference draws, the SYN cookie's source-address and time binding, the connected socket's peer-address filter, ACKACK/DROPREQ/keep-alive driver paths, the Listener's encryption refusal and CONCLUSION replay TTL, rendezvous recovery/retransmit/KM-echo and the negotiated-flag intersection, the Listener ISN boundary, the TSBPD too-late-drop boundary, and the spec label/accessor conventions (#2977, #2978, #2979, #2980, #2981, #2982, #2983, #2984, #2985, #2986, #2987, #2988).

## [0.11.0] - 2026-11-17
### Changed
- BREAKING: `arq::Sender::tick` returns `Vec<(u32, Vec<u8>)>` — each retransmission's sequence number alongside its wire bytes — and gains `on_retransmit_sent`/`on_retransmit_dropped`, the caller's signal that a queued retransmission left the outbound queue or was dropped. Migration: `for bytes in sender.tick(now)` -> `for (seq, bytes) in sender.tick(now)`, and call `on_retransmit_sent(seq)` once the datagram is sent (#2819).

### Fixed
- A listener no longer allocates handshake state for an INDUCTION: it answers statelessly from the SYN cookie, and a `PendingListener` is created only when a CONCLUSION proves the Caller received that answer and echoes a cookie this listener issued (under the current or previous key, across the current or previous one-minute bucket). A spoofed INDUCTION flood therefore holds no slots and locks no legitimate caller out, and no datagram path drives pending retransmits any more. The cookie is also bound to the Caller's own SRT Socket ID, so a captured CONCLUSION replayed with a rewritten ID does not validate (#2820).
- A peer re-sending a NAK can no longer grow the driver's outbound DATA queue without bound: a retransmission already queued in it is not queued again, one sequence number is retransmitted at most once per `MIN_RETRANSMIT_INTERVAL` (20 ms), and the queue is capped at the negotiated maximum flow window (a retransmission dropped at the cap stays in the sender's pending set and is offered again). Previously one 28-byte NAK naming the whole send buffer, repeated faster than the paced drain, queued tens of megabytes (#2819).
- A peer re-sending Key Material messages no longer costs one 2048-iteration PBKDF2 run per datagram: the derived KEK is cached by `(Salt, KLen)`, and at most one peer KMREQ per `KMREQ_MIN_INTERVAL` (100 ms) is processed (#2840).
- `arq::Receiver` no longer rescans the whole loss list against every pending DROPREQ skip each time a packet advances the highest sequence number: the newly opened gap is filtered against at most `MAX_PENDING_SKIPS` coalesced ranges (a `BTreeMap`, not a `Vec`), and a DROPREQ ahead of the tracked data or already recorded costs no scan of the loss/out-of-order sets. A peer could previously pin a core at roughly 8 million comparisons per packet with the default window and pending-skip cap (#2821).

- `SrtSocket::recv_event` publishes a damage report immediately before the
  first payload released after its gap, never after later payloads: the
  delivery pass previously sent every released payload first and the run's
  report last, so a player reading the one queue could see the media past a
  gap before the report naming it (#4210).
- Over-limit tests for the protocol caps: a DROPREQ flood stops at `arq::Receiver`'s `MAX_PENDING_SKIPS` and `TsbpdScheduler`'s `MAX_SKIPS`, `MAX_RECENT_ACCEPTS` holds under a CONCLUSION flood, and the negotiated flow window clamps to `MAX_TRACKED_WINDOW` with a packet one past it rejected (#2860).

## [0.10.0] - 2026-11-15
### Added
- `packet::number` defines the typed SRT wire numbers `SocketId` (32-bit Destination/Source Socket ID), `SeqNo` (31-bit Packet Sequence Number with `broadcast_common::seq` wrap arithmetic and the ACK/loss-list 31-bit space), `MessageNumber` (26-bit, wrapping to `1`), `AckNumber` (32-bit ACK/ACKACK Acknowledgement Number) and `SrtTimestamp` (32-bit header Timestamp), so a sequence number, socket id and timestamp are no longer interchangeable bare `u32`s (part of #2768, #2772).

### Fixed
- An ACK or ACKACK whose Acknowledgement Number has bit 31 set no longer fails to serialize: the field is a whole 32-bit `Type-specific Information` word (`draft-sharabayko-srt-01` §3.2.4 Figure 13, §3.2.8 Figure 17), so every value a peer can put on the wire was accepted by `parse` but refused by `serialize_into` with `Error::FieldOverflow` (found by the `srt_packet` fuzz target). The bound added in #2766 is removed; `AckPacket::ack_number` and `AckAckPacket::ack_number` are now `packet::AckNumber`.
- The remaining #2766 bounds sit at the parse edge instead of the serializer, so `parse` can never yield a packet `serialize` refuses: a DROPREQ whose Message Number word is wider than the 26-bit Message Number it names is rejected with `Error::FieldOverflow`, and the 31-bit sequence numbers (ACK `last_ack_seq`, DROPREQ `first_seq`/`last_seq`) are masked at parse — `AckCif::*::last_ack_seq`, `DropReqPacket::first_seq`/`last_seq` and `DropReqPacket::message_number` are now `SeqNo`/`MessageNumber`.

### Changed
- BREAKING: `packet::HsExtMessage`'s `receiver_tsbpd_delay`/`sender_tsbpd_delay` are `core::time::Duration` (were `receiver_tsbpd_delay_ms`/`sender_tsbpd_delay_ms: u16`), converted to the wire's whole milliseconds at the edge with a sub-millisecond remainder dropped. Migration: `receiver_tsbpd_delay_ms: 120` -> `receiver_tsbpd_delay: Duration::from_millis(120)` (part of #2768).
- BREAKING: every packet's header `timestamp` is `packet::SrtTimestamp` and its `dest_socket_id` is `packet::SocketId` (data, ACK, NAK, keep-alive, congestion warning, shutdown, ACKACK, drop request, peer error, user-defined, handshake), converted once at the parse/serialize edge; `ControlPacket::{timestamp, dest_socket_id}` and `NakPacket::parse_cif` take and return the typed values. A socket id can no longer be passed where a header timestamp belongs (part of #2768).
- BREAKING: `packet::HandshakeExtensions` is the decoded extension block list (`Vec<HandshakeExtensionBlock>`), not a borrowed `&[u8]` walked lazily: `HandshakeExtensions::parse` decodes a handshake's extension section once, so a list whose declared block length overruns the bytes present now fails the control-packet parse (`ControlPacket::parse` returns `Error::ExtensionOverrun`) instead of a later walk. `iter()` yields blocks directly (it was `Iterator<Item = Result<HandshakeExtensionBlock>>`). The concluding handshakes build their blocks through `ConclusionExtensionContents`, which also ends the whole-block byte concatenation the Key Material blocks used (part of #2768).
- BREAKING: `packet::NakPacket` carries a decoded `entries: Vec<LossListEntry>` instead of a borrowed `raw_loss_list: &[u8]`, and is no longer lifetime-generic. `LossListEntry::{Single, Range}` hold `SeqNo` values, so an over-wide endpoint cannot be constructed (the old `packet::nak::build_loss_list` returned `Error::FieldOverflow` at serialization time) and the listener dispatch (`ControlPacket::parse`) now rejects a malformed loss list with `Error::InvalidLossList` instead of merely exposing it to a walker the caller might never run. `NakPacket::parse_cif` is public for a caller that already holds the CIF, and `LossListIter`/`build_loss_list` are removed. Migration: `NakPacket { raw_loss_list: &raw, .. }` -> `NakPacket { entries, .. }`, `nak.entries()` -> `nak.entries` (part of #2768).
- `url::SrtUrl::parse` parses the whole string through `url::Url` instead of a hand-rolled `srt://` / `?` split: the scheme is matched case-insensitively, so `SRT://host` now names the same endpoint as `srt://host` (it was previously rejected by the scheme-less branch), and a malformed explicit authority (`srt://::1`) stays an error instead of becoming a host named `srt`. A `#` inside a `streamid` value is still kept whole (escaped to `%23` before parsing, decoded back on read). Wire addresses are unchanged (part of #2772).

### Changed
- BREAKING: the sans-IO engines take the caller-supplied monotonic "now" as `broadcast_common::stage::Timestamp` instead of `core::time::Duration`: `arq::Receiver::{feed_data, tick, on_ackack}`, `arq::Sender::{on_data, on_data_keyed, tick, on_ack}`, `tsbpd::TsbpdScheduler::{feed_data, tick, next_release_after}`, `filecc::FileCc::on_ack`, and `arq::Receiver::next_timeout` now returns `Option<Timestamp>` (a `Timestamp::checked_add` deadline: `None` is a deadline past the end of the clock that never fires, never a saturated instant equal to "now"). Migration: `now: Duration::from_millis(n)` -> `now: Timestamp::from_millis(n)` (the `Duration` stays for spans and deadlines), and `next_timeout()` -> `next_timeout().unwrap_or(<fallback>)` (#2769).
- BREAKING: `km_refresh::KmRefreshThresholds` is `#[non_exhaustive]` with private fields; build it with `KmRefreshThresholds::new(refresh_period, pre_announcement_period)`, which rejects `pre_announcement_period == 0` and any pre-announcement at or past the refresh period, and read it back with `refresh_period()`/`pre_announcement_period()`. A zero refresh period no longer rotates the active key on every packet. Migration: `KmRefreshThresholds { refresh_period: r, pre_announcement_period: p }` -> `KmRefreshThresholds::new(r, p)` (#2753, #2771).
- `KmRefreshDriver::on_packet_sent` rotates through every cycle a batch crosses, returning each cycle's PreAnnounce/Switchover/Decommission in order, instead of at most one switchover per call (#2753).
- The `panic_idioms` workspace guard now covers this crate. `pbkdf2_hmac_sha1` no longer discards the HMAC-SHA1 result with `.expect(..)` (the only primitive failure, `InvalidLength`, cannot occur); the `#[cfg(all(test, feature = "tokio"))]` / `#[cfg(all(test, feature = "crypto"))]` test modules are gated as stacked `#[cfg(test)]` + `#[cfg(feature = ..)]` so the shared lexer recognises them as test-only (#2773).
- `packet::GroupFlags` grows a public `message_number_sync()` accessor (the `M` bit, §3.2.1.4 Figure 9) in place of the `#[cfg(test)]`-only one, so a consumer can read the flag instead of poking the raw `u8` (#2774).

### Removed
- BREAKING: `filecc::FileCc::tick` (an empty, dead method kept only for the signature) is deleted; FileCC is driven solely by `on_ack`/`on_loss`/`on_timeout` (#2769).

### Fixed
- A truncated handshake extension block header now reports the bytes actually available in `BufferTooShort::have` instead of always `0` (#2752).

### Changed
- BREAKING: every TSBPD latency and handshake retransmit setting is a `core::time::Duration` instead of a bare integer: `HandshakeConfig::latency` (was `latency_ms: u16`), `HandshakeConfig::retransmit_after` (was `retransmit_after_ticks: u32`, now the caller-clock silence before a retransmit), their setters `with_latency`/`with_retransmit_after` (were `with_latency_ms`/`with_retransmit_after_ticks`), `NegotiatedParams::latency` (was `latency_ms`), `url::SrtUrl::latency` (was `latency_ms: Option<u16>`), and `CallerHandshake::tick`/`ListenerHandshake::tick`/`RendezvousHandshake::tick` take the caller-clock time advanced since the last call (`tick(elapsed: Duration)`) instead of counting fixed ticks. A latency still goes on the wire as whole milliseconds (rounded down, `DEFAULT_RETRANSMIT_AFTER` replaces the old three-tick default). Migration: `with_latency_ms(180)` -> `with_latency(Duration::from_millis(180))`, `with_retransmit_after_ticks(n)` -> `with_retransmit_after(period / n)`, and `tick()` -> `tick(period)` (#2693).

### Changed
- BREAKING: `CryptoConfig` and `NegotiatedParams` are now `#[non_exhaustive]`; build `CryptoConfig` with `CryptoConfig::new(passphrase, salt, sek)` instead of a struct literal (#2664).
- BREAKING: `TsbpdScheduler::new` takes the TSBPD delay as a `core::time::Duration` instead of `tsbpd_delay_ms: u64`; the 120 ms floor is unchanged, applied to the duration's whole milliseconds. Migration: `TsbpdScheduler::new(.., 120, ..)` -> `TsbpdScheduler::new(.., Duration::from_millis(120), ..)`.

### Removed
- BREAKING: the `packet::control::CONTROL_TYPE_*` (`u16`) and `packet::handshake::ENCRYPTION_FIELD_*` (`u16`) / `HANDSHAKE_TYPE_*` (`u32`) constants; they duplicated the wire values of `ControlType`, `EncryptionField` and `HandshakeType`, which carry them through `from_bits`/`to_bits` (and `name()`/`Display`). Migration: `HANDSHAKE_TYPE_INDUCTION` -> `HandshakeType::Induction` (compare `handshake_type.to_bits()` with it), `CONTROL_TYPE_SHUTDOWN` -> `ControlType::Shutdown`, `ENCRYPTION_FIELD_NONE` -> `EncryptionField::NoEncryption` (#2666).

### Changed
- BREAKING: `io::SrtConfig` is `io::SrtSocketConfig`, matching `RtspClientConfig`/`RtmpClientConfig`/`HlsClientConfig`; it is named for its role, not `SrtClientConfig`, because one config serves both the caller (`SrtSocket::connect`) and the listener (`SrtListener::bind`). Migration: every `srt_runtime::io::SrtConfig` becomes `srt_runtime::io::SrtSocketConfig`.

### Removed
- BREAKING: `impl Into<SrtSocketConfig>` on the `SrtSocket`/`SrtListener` constructors and the `From<HandshakeConfig>` impl: `connect`, `connect_from`, `connect_from_socket`, `rendezvous`, `rendezvous_from_socket` and `bind` take an `io::SrtSocketConfig` by value, so a config is written out explicitly rather than implied at the call site. Migration: `bind(addr, handshake)` -> `bind(addr, SrtSocketConfig::new(handshake))`, `connect(addr, handshake.clone())` -> `connect(addr, SrtSocketConfig::default())` when the handshake is the default, and `SrtConfig::default()` -> `SrtSocketConfig::default()` (#2660).

## [0.9.0] - 2026-11-14
### Removed
- BREAKING: `SrtSocket::{connect_with, connect_from_with, rendezvous_with}` and `SrtListener::bind_with`; pass `SrtConfig::new(handshake).with_io(io)` to `connect`, `connect_from`, `rendezvous` and `bind`. `connect_from_socket` and `rendezvous_from_socket` take the config in place of the separate handshake and io arguments (#2514).

### Changed
- BREAKING: `HandshakeConfig` is `#[non_exhaustive]`: build it from `HandshakeConfig::default()` and the `with_*` setters instead of a struct literal; mutating a field of a value you hold still works (#2514).
- BREAKING: `io::IoConfig`'s `connect`, `handshake`, `read_idle` and `write` fields and their `with_*` setters are one `timeouts: broadcast_common::timeouts::Timeouts` (set with `IoConfig::with_timeouts`), the type the RTSP and RTMP adapters share. The default is the new `io::SRT_TIMEOUTS` (10 s / 5 s / 5 s / 5 s), unchanged in value (#2514).
- Test-harness `tool_available` now uses `test-fixtures::process::tool_available_lenient`.
- Avoid the per-packet `payload.to_vec()` copy on the non-encrypted send path in `SrtSocket::send_one` (#2031).

### Added
- `io::SrtConfig { handshake, io }` (`new`, `with_handshake`, `with_io`, `Default`, `From<HandshakeConfig>`): every `SrtSocket`/`SrtListener` constructor takes `impl Into<SrtConfig>`, so a bare `HandshakeConfig` is still accepted (#2514).
- `HandshakeConfig` has a `with_*` setter for every field (`with_latency_ms`, `with_mtu`, `with_max_flow_window_size`, `with_initial_seq_number`, `with_srt_version`, `with_flags`, `with_encryption_field`, `with_stream_id`, `with_group`, `with_local_ip`, `with_retransmit_after_ticks`, `with_max_retries`, and `with_crypto` under `crypto`) (#2514).
- `url::SrtUrl` (feature `std`): the typed `srt://` URL — `host`/`port` (default `DEFAULT_PORT`, 9000), `stream_id`, `latency_ms` (capped at `MAX_LATENCY_MS`, the draft's practical maximum), `mode` and `passphrase` — with `SrtUrl::parse`, and `dial_addr()` for the handshake. A rejection is a typed `url::UrlRejection` naming the part of the grammar that failed, so a caller keeps its own policy (which modes it accepts, whether it allows a passphrase) and its own wording. Accepts `srt://host:port` and a scheme-less `host:port`, bracketed IPv6, and a raw `streamid` containing `#`; rejects userinfo and a bare (ambiguous) IPv6 literal. The parser moved here from `multimux`'s SRT push (issue #2369).
- `CallerHandshake`, `ListenerHandshake` and `RendezvousHandshake` gain `set_elapsed(Duration)`: the time since the connection started, stamped on every handshake packet they build.

### Fixed
- `SrtUrl::parse` ignores a query key whose percent-decoding is not UTF-8 like any other unknown key, instead of rejecting the URL.
- Handshake packets carry the microseconds since the connection started (INDUCTION, CONCLUSION and AGREEMENT used to carry a constant 0, while data timestamps counted from a later epoch, so a libsrt peer's TSBPD base was off by the handshake duration). The adapter's connection epoch is now the instant the handshake began, and the TSBPD time base accounts for the peer's handshake arriving after it. A retransmitted handshake datagram is resent byte-identical, with its original timestamp.
- A refreshed SEK survives a lost Key Material datagram: the refresh KMREQ is re-sent every 500 ms until its KMRSP arrives, and the sender keeps encrypting under the old key, past the nominal switchover, until the KMRSP confirms the peer holds the new one (draft-sharabayko-srt-01 section 6.1.6); it used to send the KMREQ once and switch regardless, so one lost control datagram left the peer unable to decrypt every later packet.
- A bidirectional encrypted connection keeps its transmit and receive keys apart: each side's own refreshed SEK and the SEK installed from the peer's Key Material no longer share a slot, so both sides refreshing at once no longer overwrite each other's keys. A KMRSP is no longer installed as if it were a KMREQ.
- A plaintext connection no longer runs KM Refresh (it used to announce a key to a peer that never negotiated encryption).
- A DROPREQ for a range ahead of the ARQ ack point is remembered and crossed when the ack point arrives (it used to be forgotten, leaving the ack point stuck and the flow window to fill); a DROPREQ whose range reaches further than the negotiated flow window is ignored instead of moving the ack point up to 2^30 ahead.
- A first handshake packet from a new source that the listener engine rejects (a stray CONCLUSION, WAVEAHAND or AGREEMENT) no longer holds one of the listener's pending slots for good.
- A Key Material refresh with `KK = Both` installs both the even and the odd SEK (the single ICV covers `even || odd`); it was dropped, so packets under the new parity could not be decrypted.
- The Rendezvous handshake rejects a peer Initial Packet Sequence Number wider than 31 bits as `Rogue`, as the Caller and Listener already did.
- The Caller, Listener and Rendezvous handshakes reject a peer advertising a Maximum Transmission Unit Size or Maximum Flow Window Size of 0 as `Rogue`; negotiating it made the receive window 0.
- The sender ignores an ACK for a sequence number it never sent instead of freeing unacknowledged data.
- LiveCC `MAX_BW` (`InputBased`/`Estimated`) saturates at `u64::MAX` instead of overflowing (a panic in debug, a tiny wrapped rate in release).
- FileCC treats a `MAX_BW` of 0 as unbounded instead of an infinite send period.
- TSBPD unwraps a reordered packet from just before a timestamp wrap to its true (pre-seed) value instead of clamping it to 0.

### Dependencies
- Sibling dependencies move to new caret epochs: `broadcast-common` 11 -> 12.

## [0.8.0] - 2026-11-07
### Added
- `arq::seq::contiguous_runs`: inclusive circular runs of consecutive sequence numbers, shared with `broadcast-client` (dedupe D15).
- `SrtSocket::connect_from_socket` and `SrtSocket::rendezvous_from_socket`: connect or rendezvous over an already-bound `tokio::net::UdpSocket`, so a caller can hold its local port from bind to use. `connect_from_with` and `rendezvous_with` now bind and delegate to them (#1671).
- `broadcast_common::Parse` / `Serialize` implemented for the crate's wire types, delegating to the existing inherent methods (which stay); each type is round-trip tested through the traits (c6 C6-06).

### Changed
- BREAKING: error variants `BufferTooShort`, `OutputBufferTooSmall`, `InvalidField` now wrap `broadcast_common::error::{BufferTooShort, OutputBufferTooSmall, InvalidField}` (`InvalidField`'s `what` field is `field`); `FieldTooWide { what, value, bits }` is replaced by `FieldOverflow(broadcast_common::error::FieldOverflow)` (`field`, `value`, `max = 2^bits - 1`); `ReservedFieldNotZero { what, value }` is replaced by `ReservedBits(broadcast_common::error::ReservedBits)` (`field`, `expected: 0`, `found`).
- Length pre-checks go through `broadcast_common::len::{need_in, need_out}`; the error values are unchanged (c3 S1).
- The rendezvous handshake accepts the peer key material in one `accept_peer_crypto` instead of two pasted blocks, and the three handshake `tick`s share `RetransmitStep::into_outputs` (c4 D5, M5).
- `io.rs` uses the shared `contiguous_runs` instead of a private copy (dedupe D15).
- The caller, listener and rendezvous handshakes share one `Retransmit` tick/bookkeeping type (c2 M2).
- `Display` of the handshake state enums is generated by `impl_spec_display!` (same output) (c6 C6-11).
### Removed
- BREAKING: Unused public `FileCc::pkt_snd_period`; `TsbpdScheduler::time_base_us`, `FileCc::set_max_bw_bytes_per_sec` and `GroupFlags::message_number_sync` are now test-only (c2 TH1).
### Dependencies
- Sibling crates move to a new epoch in this release wave: `broadcast-common` 10 -> 11. The `Cargo.toml` requirements name the new versions; no other manifest change.

## [0.7.0] - 2026-11-03
### Added
- Tests: RFC 3394 AES key wrap (all six section 4 vectors, wrap + unwrap) and RFC 6070 PBKDF2-HMAC-SHA1 vectors, plus SRT KEK derivation checks (low 64 bits of salt, 2048 iterations) against the private transcription paths (#1653).
- Encryption in the tokio adapter data path: AES-CTR encrypt/decrypt with KM refresh (#1653).
- Encryption on the tokio rendezvous path: `rendezvous`/`rendezvous_with` now negotiate Key Material (the cookie-contest winner sends it) and use the same encrypt/decrypt data path and KM refresh as Caller/Listener (#1658).
- `arq::Receiver::skip_range` and `tsbpd::TsbpdScheduler::skip_range` are public (and no longer gated on the `tokio` feature), so a sans-IO driver can apply a DROPREQ and the Too-Late Packet Drop "fake ACK" without the tokio adapter (used by `broadcast-client`'s SRT caller).

### Breaking
- Removed `Error::EncryptionUnsupported` (no longer used) (#1658).

## [0.6.1] - 2026-11-01
### Changed
- Dependency `getrandom` 0.2 -> 0.4 (internal OS-RNG call site: `getrandom::getrandom` -> `getrandom::fill`). No public API exposure.

## [0.6.0] - 2026-10-17
### Documentation
- README restructured: what the crate does and does not do, a standards-supported table (edition, scope, status), feature-flag table, a doctested quick start and related crates; crate-root docs now render the README (or are kept in step with it).

### Changed (BREAKING: epoch — requires broadcast-common 10)
- Builds against new caret epochs of workspace siblings (`broadcast-common` 9 -> 10). A caret-epoch change is major-class for this crate under the epoch-purity rule (`docs/RELEASE-AUDIT.md` §2), whatever its own API diff. `Serialize::to_bytes` was removed (use `try_to_bytes`); consumers must resolve a single `broadcast-common` 10.

### Added
- `io::SrtSocket::rendezvous` / `rendezvous_with`: the tokio adapter now drives the sans-IO `RendezvousHandshake` (§4.3.2) over a bound UDP socket, so two peers can connect in Rendezvous mode (previously only the sans-IO engine existed). Verified against a REAL peer: `tests/libsrt_rendezvous.rs` runs `srt-live-transmit` in `mode=rendezvous` over loopback in both data directions, repeated with fresh random cookies so both Initiator/Responder outcomes occur (skips loudly when libsrt is absent, like the other `libsrt_*` tests; `SRT_REQUIRE_LIBSRT=1` makes the skip a failure). `tests/io_rendezvous.rs` is the self-vs-self counterpart that runs everywhere. The Caller path's post-handshake wiring is now the shared `SrtSocket::established`.
## [0.5.0] - 2026-10-05

### Security
Includes fixes for privately reported security issues; no public advisory is published.
Upgrade if you use the tokio adapter (`io::SrtSocket` / `io::SrtListener`).

### Changed
- The tokio adapter (`io::SrtSocket`, `io::SrtListener`) now refuses encrypted connections:
  a `HandshakeConfig` with `crypto` set is rejected before any I/O, an incoming handshake that
  requests encryption is rejected, and encrypted data packets are never delivered. The sans-IO
  engines still negotiate keys; the adapter will support encryption once its data path does.
- Too-late packet drop is now enabled by default in the tokio adapter (live mode).

- Dependency bumps, non-breaking (no public API change): `aes` 0.9, `ctr` 0.10, `aes-kw` 0.3, `pbkdf2` 0.13, `hmac` 0.13, `sha1` 0.11 (RustCrypto 0.13 generation). Key-wrap, PBKDF2 and AES-CTR output is unchanged (known-answer vectors and the libsrt interop tests pass).

- `arq::seq` arithmetic now delegates to `broadcast_common::seq::SeqSpace` (one algorithm, two moduli; public functions and results unchanged) (#1141).

### Fixed
- The tokio adapter handles DROPREQ and caps its receive staging buffer at the flow window, so a
  loss the sender will not retransmit no longer stalls delivery or grows memory.
- `SrtListener` bounds the number of in-progress handshakes and expires them on a timer, even
  under continuous traffic.
- `tsbpd::TsbpdScheduler` with too-late drop enabled no longer waits forever on a missing
  packet: per the receiver-buffer read rule (§4.6), once the next buffered packet's play time
  arrives the gap is skipped and that packet delivered, and `TickOutcome::dropped` now reports
  the skipped sequence numbers from both `feed_data` and `tick`. With too-late drop disabled the
  scheduler still waits for the gap (reliable in-order delivery).
- The tokio adapter (`io::SrtSocket::connect`/`connect_from`, `io::SrtListener`) now generates a
  fresh, random Initial Sequence Number and SRT Socket ID for every connection instead of reusing
  a fixed/default `HandshakeConfig::initial_seq_number` for both, or handing out sequential Socket
  IDs. The sans-IO handshake engines were already caller-driven on both values (unchanged, still
  no `pub` API change); only the tokio adapter's own choice of what to hand them was fixed. The
  adapter's randomness (this and the existing cookie-secret derivation) now comes from the OS
  source via an optional `getrandom` dependency, enabled only by the `tokio` feature, rather than
  `std::collections::hash_map::RandomState` — the `no_std` sans-IO core stays dependency-free.
- The tokio adapter's generated SRT Socket IDs could land anywhere in the full 32-bit range,
  including values a real libsrt peer never allocates (its group-id marker bit set, or its top bit
  set, which reads back negative in libsrt's signed `int`). Generated Socket IDs are now folded
  into the same `1..=0x3FFF_FFFF` range libsrt itself allocates from.

- Defect 3: dropping an `SrtListener` left its UDP port bound for as long as no further datagram arrived (the routing pump only noticed the dropped listener on its next `recv_from`). The pump and the handshake task are now owned by a `TaskTracker` and end on a `CancellationToken` when the last of {listener handle, every accepted connection} is dropped: an idle listener frees its port at once, and connections it already accepted keep being routed until they are gone.
- A datagram larger than `IoConfig::max_datagram` used to be silently truncated by UDP and could then parse as a shorter, valid DATA packet with a corrupted payload; it is now read with one extra byte of room, dropped and counted in `SocketStats::rx_oversize`.
- Every `send_to` is bounded by `IoConfig::write`; resolving and binding by `IoConfig::connect`.
- A DATA packet behind the delivery cursor (a duplicate, a retransmission of what was delivered
  or given up on, or an attacker-chosen stale sequence number stamped with a future timestamp)
  was staged, ignored by TSBPD and never removed, so `staged` grew without bound; it is now
  dropped on arrival and counted in `SocketStats::late_dropped`.
- The adapter honours the negotiated TLPKTDROP flag (§3.2.1.1.1) instead of always skipping
  gaps: without it a missing packet is waited for and the ARQ ack point never moves past it —
  acknowledging a packet that never arrived told the sender it was received. Checked against a
  libsrt caller with `tlpktdrop=0`.
- The adapter runs with the *negotiated* MTU and Maximum Flow Window Size (the smaller of the two
  sides', §3.2.1) for NAK sizing, the receive window and the send window, instead of its own
  configured values.
- The listener's connection epoch (and so its TSBPD time base) is the instant the CONCLUSION
  arrived, not the later instant `accept` hands the connection over, and `SrtListener` no longer
  prints its cookie key in `Debug` (#1142).
- r08-SRT-W1/O3: a NAK no longer costs `O(buffer)` per sequence number (up to 65 537 numbers per
  range entry, ~10^11 comparisons for one NAK against a 10 000-packet buffer): entries are found
  by binary search and a range is intersected with the buffered window. The per-ACK rebuild of a
  `BTreeSet` of the whole buffer is gone.
- r08-SRT-W2: a crafted sequence jump no longer floods the loss list and out-of-order set (~2.6 MB
  of nodes per datagram); the Receiver tracks at most one flow window ahead of its ack point, and
  the adapter advances that ack point past packets TSBPD gives up on (the "fake ACK" of Too-Late
  Packet Drop), so it stops NAKing them and the window follows the delivery cursor.
- r08-SRT-W3: Full ACKs whose ACKACK never arrives are forgotten after `max(4 x RTT, 1 s)`
  (and capped at 1 024) instead of accumulating at 100 per second.
- r08-SRT-W4: a periodic NAK longer than one datagram is split across several NAKs sized to the
  MTU instead of one the socket cannot send (which ended the driver loop).
- r08-SRT-W5: a repeated CONCLUSION from an already accepted Caller (our response was lost) is
  answered with the same response, by `ListenerHandshake` and by `SrtListener`; a repeated
  INDUCTION while awaiting the CONCLUSION is re-answered instead of rejecting the Caller as
  Rogue.
- r08-SRT-W6: dropping an `SrtSocket` sends the peer a SHUTDOWN; an idle connection sends a
  Keep-Alive after one second without sending anything (the 10 ms Full ACK normally keeps it
  from ever being needed).
- #1134: a poisoned `Mutex` can no longer panic the adapter's route-table `Drop` or its routing
  pump (the state behind it is always consistent), so one panicking connection task cannot take
  the listener down.
- r08-SRT-W7: the Caller's Key Material request declares `SE` = MPEG-TS/SRT (2) as libsrt requires
  (a KMREQ with `SE` 0 is refused); verified against a real `srt-live-transmit`, which now
  accepts our key exchange and decrypts our data (and we decrypt libsrt's).
- r08-SRT-W9: the TSBPD time base is seeded from the peer's handshake timestamp (rule 12), not a
  hard-coded 0, and the scheduler estimates drift (§4.7) from fresh in-sequence packets in
  1 000-packet windows, folding what exceeds 5 ms into the time base.
- Both roles of the tokio adapter run TSBPD with the *negotiated* latency — the greater of the two
  parties' requests (§4.3.1.2) — instead of only their own configured one, so a peer that asked
  for a longer latency is no longer played out early.
- A `retransmit_after_ticks` of `u32::MAX` made the adapter's handshake timer period zero and
  panicked `SrtSocket::connect`; the period now has a 1 ms floor.
- r08-SRT-W10: an unanswered handshake request is re-sent every 250 ms (was after a whole 5 s
  receive timeout, three times over: 15 s for one lost INDUCTION), and a duplicate INDUCTION
  response no longer aborts the connect.
- The two TSBPD wrap tests that pretended to cover r08-SRT-W8 (already fixed by #1063's
  `unwrap_timestamp`) could not fail: they ticked at a time at which naive and correct play times
  agree. They now pin the order of release, and a TLPKTDROP-enabled stream crossing the wrap is
  tested end to end.
- A received datagram is staged in its own allocation and handed to the application with its
  header drained, instead of being copied a second time (r08-SRT-O4); a retransmit's payload
  length for LiveCC is read from the packet length instead of re-parsing it (r08-SRT-O2).
- The async adapter's `SrtListener` now demultiplexes its shared socket by Destination Socket ID
  (matching libsrt), not source address: `0` always routes to the accept/handshake path, and any
  other ID must match an accepted connection's own Socket ID *and* its recorded source address, or
  the datagram is dropped. Previously an accepted connection's route-table entry was removed only
  when its driver task exited normally — `SrtSocket::Drop`'s task abort skipped that cleanup
  entirely, leaking the entry (and its channel) for the life of the listener (BLOCKER).
- A `SrtSocket::connect`ed caller's dedicated-socket forwarder task is now aborted when the socket
  is dropped. It previously held its own `Arc<UdpSocket>` clone and looped on `recv_from`
  indefinitely — dropping the `SrtSocket` released only the driver's own reference, so the local
  UDP port stayed bound and a later attempt to bind it again failed with `AddrInUse`.
- A connection with no traffic at all from its peer (not even a Keep-Alive) for 5 seconds — libsrt's
  `SRTO_PEERIDLETIMEO` default — is now torn down instead of the driver task polling a dead
  connection forever.
- The async adapter's receiver-side Full ACK reported `avail_buf_size: 0` (a deliberately
  unfabricated placeholder) unconditionally, which a real libsrt Caller reads as "no receive buffer
  space at all": the handshake completed and Keep-Alives kept flowing, but the Caller silently
  withheld every DATA packet forever. Now reports the negotiated Maximum Flow Window Size, the most
  this receiver will ever have staged ahead of its delivery cursor (the flow-window overflow guard
  enforces that cap independently, so this is never an overstatement).
- The caller-side handshake's CONCLUSION now sends Destination Socket ID `0` (matching a real
  libsrt Caller) instead of the Listener's own captured Socket ID, and takes the negotiated peer
  Socket ID from the CONCLUSION response itself rather than the earlier INDUCTION response —
  sending the captured ID made a real libsrt Listener silently drop the CONCLUSION, stalling the
  handshake forever (libsrt interop).
- `SrtSocket::connect`'s handshake loop no longer fails the whole connect attempt on a stray
  packet from an unrelated source, or one that doesn't parse as a well-formed handshake reply right
  now — only a genuine rejection or retransmit-budget timeout does that.
- ACK/NAK/ACKACK/Keep-Alive control feedback could get queued behind a not-yet-due, LiveCC-paced
  DATA packet in the adapter's single outbound queue and wait out that packet's pacing delay before
  being sent — defeating the point of never pacing control traffic. Outbound DATA and control now
  use separate queues, so control is always flushed in full before DATA pacing is even considered.
- The Message Number counter now wraps to `1`, not `0`: libsrt's public header reserves `0`
  (`SRT_MSGNO_CONTROL`) for its own packet-filter control messages, so a data packet wrapping to
  `0` would have been misread as a filter-control message by a real libsrt peer once every 2^26
  messages.
- A Key Material message's `Salt` over 1020 bytes (`SLen/4` past the 8-bit field's 255 max) no
  longer shifts into the reserved `Resv3` bits — `serialize_into` now rejects it instead of
  emitting a misframed message with `Ok` (#1129).
- Keep-Alive/Congestion Warning/Shutdown/ACKACK/Peer Error control packets now accept the 4-byte
  zero pad a real libsrt peer always appends to these types, instead of rejecting them as
  `UnexpectedTrailingBytes`; we now emit that same pad ourselves for wire compatibility (#1060).
- The async adapter's `flush_outbound` no longer `tokio::time::sleep`s per DATA packet for LiveCC
  pacing — a real sleep, even for a sub-millisecond computed period, blocked for tokio's real
  timer resolution and capped throughput at roughly 1000 pkt/s regardless of the configured
  `MAX_BW`, while also stalling RX for the same window. Replaced with a token-bucket schedule
  serviced by its own non-blocking `select!` arm (#1061).
- The 31-bit Packet Sequence Number and 26-bit Message Number counters now wrap at their own wire
  field width instead of at `u32::MAX` — the old `wrapping_add(1)` let both counters walk past
  their field width (after ~20 h of continuous sending, or immediately with a high initial
  sequence number; after ~67 million messages), after which every packet's
  `DataPacket::serialize_into` returned `Error::FieldTooWide` and panicked the
  `.expect("buffer sized from serialized_len")` call sites in `arq::sender` that assumed only a
  too-small buffer could fail (#1062).
- The wire `Timestamp` field (and its receiver-side `TsbpdScheduler` handling) now wraps modulo
  `2^32` microseconds (~71.58 min) instead of clamping at `u32::MAX` on the sender side, and now
  correctly *un*wraps a real wraparound into an always-increasing value on the receiver side
  instead of naively widening the raw `u32` to `u64` — the old behavior made every packet sent (or
  received from a peer) after that point look impossibly far in the past, so Too-Late-Packet-Drop
  discarded it forever (#1063).
- `SrtListener` no longer shares its bound socket's `recv_from` across `accept()` and every
  accepted connection's driver task, which could hand one connection's datagram to a completely
  different task (silently lost for its rightful recipient) whenever more than one connection (or
  a pending handshake) was active at once. A single routing pump now demultiplexes every inbound
  datagram by source address to the right connection (#1029).
- The Rendezvous cookie contest (`RendezvousHandshake::resolve_role`) now matches libsrt's actual
  `CUDT::backwardCompatibleCookieContest` semantics (a signed 32-bit difference, with a documented
  tie-break at the exact halfway point) instead of a plain unsigned `own_cookie > peer_cookie`
  compare, which disagreed with a real libsrt peer for roughly a quarter of all cookie pairs —
  whenever exactly one of the two cookies had its top bit set (#1064).

### Added
- `io::IoConfig` (`#[non_exhaustive]`, `with_*` builders): `max_datagram` (default 1500, clamped to `io::MIN_MAX_DATAGRAM` = 64 ..= `io::MAX_MAX_DATAGRAM` = 65535), `connect` (10 s: resolve + bind), `handshake` (5 s), `read_idle` (5 s), `write` (5 s: every `send_to`). New entry points `SrtSocket::connect_with`/`connect_from_with` and `SrtListener::bind_with`; the old ones use `IoConfig::default()`. `SrtSocket::send_bytes(Bytes)` hands a payload to the driver without a copy.
- `SocketStats::rx_oversize` and `SrtListener::accept_overflow_dropped()`; `arq::Receiver::next_timeout()` and `tsbpd::TsbpdScheduler::next_release_after()` (the `no_std` building blocks of the driver's deadline).
- `SrtSocket::stats()` (returning the new `SocketStats`) and `SrtListener::unrouted_dropped()`
  report datagrams a bounded internal channel dropped because it was full — this adapter's own
  backpressure, not wire-level loss ARQ/TLPKTDROP already account for.
- Typed handshake errors (#1084, r08-SRT-W12): `Error::Rejected(RejectionReason)` carries the
  peer's own reason (a wrong secret is distinguishable from a refused backlog),
  `Error::HandshakeTimedOut { stage }`, `Error::EncryptionUnsupported`, and
  `Error::Handshake { stage, source }`, which keeps the underlying parse/engine error as its
  source instead of flattening it.
- `arq::FeedOutcome::out_of_window` and `arq::Receiver::with_mtu` (r08-SRT-W2/W4); the receiver's
  periodic NAK is sized against the negotiated MTU.
- `tsbpd::TsbpdScheduler::time_base_us()` / `drift_us()` and the constants
  `tsbpd::DRIFT_SAMPLE_COUNT` / `tsbpd::DRIFT_MAX_US` (r08-SRT-W9).
- `handshake_sm::SecretBytes` (`crypto` feature): the type of a negotiated SEK, and the constants
  `handshake_sm::REJECTION_CODE_LIMIT` and `handshake_sm::DEFAULT_MAX_RETRIES`.
- `arq::seq::seq_in_closed_range(seq, first, last)`: circular inclusive-range membership (a
  `last` preceding `first` is an empty range and never matches).
- `io::SocketStats::late_dropped` and `tsbpd::TsbpdScheduler::tlpktdrop_enabled()`.
- `CryptoConfig` and `SecretBytes` implement `zeroize::Zeroize` / `ZeroizeOnDrop`. The `crypto`
  feature now depends on `zeroize` and `subtle`, both already in the workspace lock (#1142).

### Changed (breaking)
- `SrtSocket::recv` now returns `Option<bytes::Bytes>` (was `Option<Vec<u8>>`): each received datagram is one exactly-sized `Bytes` (deliberately not a view into a shared receive chunk, which would pin the whole chunk while any one packet is held) and the application's payload is a slice of it, so a packet is not copied again on the way up (SP6.5). `bytes` and `tokio-util` are new dependencies of the `tokio` feature only; the `no_std` core is unchanged.
- The `tokio` adapter's connection driver no longer ticks on a fixed 2 ms interval: it sleeps until its own next deadline (`Driver::poll_timeout`: next Full ACK/NAK, TSBPD release or too-late skip, keep-alive, peer-idle expiry, pacing slot) or until an event. An idle connection wakes 100 times a second (the 10 ms Full ACK is protocol, rule 11) instead of 500. A late wake now sends the paced packets whose slots passed (at most 16 per wake), so an idle backlog drains at ~16x the old one-packet-per-wake ceiling while pacing still holds.
- `SrtListener` handshakes now progress in a tracked background task: `accept()` only waits for a finished handshake, so a caller connects (and a lost CONCLUSION response is answered again) whether or not anyone is polling `accept()`. Send errors met while answering a peer are counted (`SrtListener::send_errors()`), never queued or returned from `accept()`, so a flood of them cannot displace finished connections. Once the handle is gone the task stops serving new handshakes but keeps the routing pump alive for connections already accepted. At most 64 finished handshakes wait for `accept()`; more are dropped and counted (`SrtListener::accept_overflow_dropped`).
- The `HANDSHAKE_TIMEOUT` (5 s) and `PEER_IDLE_TIMEOUT` (5 s) constants are now `IoConfig::handshake` / `IoConfig::read_idle` (same defaults).
- `tsbpd::TsbpdScheduler::new` takes the time base and the initial drift as signed `i64`
  microseconds (was `u64`): `TsbpdTimeBase = T_NOW - HSREQ_TIMESTAMP` is negative whenever the
  peer's clock is ahead (r08-SRT-W9).
- `NegotiatedParams::sek` is an `Option<SecretBytes>` (was `Option<Vec<u8>>`; it derefs to
  `&[u8]`), is never serialized by the `serde` feature, and `CryptoConfig`, `NegotiatedParams` and
  `KeyMaterial` no longer print passphrases, keys, wrapped keys or ICVs in `Debug` — only lengths
  (#1142). `CryptoConfig` now wipes itself on drop, so its fields can no longer be moved out of
  it, and compares secrets in constant time.
- `KeyMaterial::parse` and `serialize_into` both reject `KK = 00b` ("no SEK provided", which
  §3.2.2 calls invalid): the old parse accepted a message `serialize_into` could not reproduce
  (r08-SRT-W13).
- `RejectionReason::from_handshake_type` only recognises `1000..2^31` as a rejection; libsrt's
  negative `URQ_*` range (for instance `0xFFFF_FFFC`) is no longer reported as
  `Rejected(Reserved(..))` (r08-SRT-W14).
- `HandshakeConfig::default().max_retries` is 12 (was 5): twelve 250 ms retransmits are libsrt's
  3 s connect timeout.
- `handshake_sm::derive_cookie` is SipHash-2-4 keyed by a 128-bit `secret: u128` (was a `u64`
  fed to an unkeyed-strength splitmix mix), so every cookie value changes (r08-SRT-O5). The
  tokio listener draws that key from the OS and replaces it every minute; a handshake begun
  under the previous key still completes, because its pending entry keeps the cookie it was
  issued.
- The tokio adapter's connect/bind/accept errors are the new typed variants instead of
  `Error::InvalidField` (refused crypto is `EncryptionUnsupported`, a peer refusal is `Rejected`,
  an unanswered handshake is `HandshakeTimedOut`, an engine failure is `Handshake`).
- `SrtSocket::send` waits (bounded hand-off channel) while the sender already holds a full flow
  window of unacknowledged packets or the hand-off queue is full, instead of queueing without
  limit; it fails only once the connection has ended (r08-SRT-W6).
- A received Keep-Alive is no longer echoed back (each side now sends its own, §3.2.3).
- `arq::Sender::on_data` returns `Result<Vec<u8>>`: `Error::FieldTooWide` for a `seq` wider than 31
  bits or a `message_number` wider than 26 (nothing is buffered), and it expects `seq` to increase
  (checked by a `debug_assert!`). `on_nak` resolves ranges against the send buffer instead of
  expanding them, ignores a range whose end precedes its start, and examines at most 65 536
  sequence numbers per NAK datagram.
- `arq::Receiver::new` takes a third argument, `max_flow_window: u32` (the Available Buffer Size
  its Full ACK advertises, §3.2.1): `Receiver::new(dest_socket_id, initial_seq, max_flow_window)`.
- `arq::Receiver::feed_data` ignores (`FeedOutcome::out_of_window`) a sequence number wider than
  31 bits or further ahead of the ack point than the flow window (clamped to 262 144), and a
  first packet beyond the peer's ISN now reveals the gap before it.
- `NegotiatedParams` gains `mtu` and `max_flow_window_size`: the smaller of the two sides'
  advertised values (§3.2.1), computed by the Caller, Listener and Rendezvous engines.
- The sans-IO engines refuse a peer ISN wider than 31 bits (`Rejected(Rogue)`): it would seed the
  receive side out of range and stall the connection. The Rendezvous engine returns
  `HandshakeOutOfSequence` instead of panicking on a broken internal invariant.
- `crypto::derive_kek` and `crypto::unwrap_sek` return `Zeroizing<Vec<u8>>` (wiped on drop)
  instead of `Vec<u8>`; the `serde` feature no longer serializes a `KeyMaterial`'s salt, ICV or
  wrapped keys, and `Debug` redacts them (#1142).
- The Caller's Key Material request now carries `SE` = 2 (MPEG-TS/SRT) on the wire (was 0).
- The wire `Timestamp` of every packet the adapter and engines build wraps modulo 2^32 µs
  (~71.6 min) instead of saturating at `u32::MAX` (#1063, listed under Fixed below).
- `KeepAlivePacket`, `CongestionWarningPacket`, `ShutdownPacket`, `AckAckPacket`, and `PeerErrorPacket`
  now carry a `libsrt_pad: bool` field, so both the pure-spec 16-byte (empty CIF) and libsrt's 20-byte
  (4-byte zero-pad CIF) wire shapes round-trip byte-identically.
- `KeyMaterial::serialize_into` now returns `Error::FieldTooWide` instead of silently
  truncating, when a length does not fit its wire field (#1129).
- The tokio adapter's internal per-connection ingress channel, the listener's
  candidate-new-connection queue, and the delivered-payload channel to the application are now
  bounded (dropped and counted on full, via `try_send`) instead of unbounded — a fast peer, or a
  slow/stalled application, could previously grow this process's memory without bound purely from
  network input.

## [0.4.0] - 2026-08-11

### Fixed
- `io::SrtSocket::connect_from` (the tokio Caller adapter) no longer defaults
  the peer's `initial_seq_number` to `0` when it can't be extracted from the
  handshake bytes that just drove the connection to `Connected`. That
  fallback made a genuine peer ISN of 0 indistinguishable from an extraction
  failure, silently mis-seeding ARQ/TSBPD sequence tracking for the whole
  connection — a defect that would surface much later as inexplicable
  loss/reordering, far from its cause. The extraction is now
  `require_peer_isn`, which returns `Error::InvalidField` instead of `0` on
  any parse failure; `SrtSocket::connect`/`connect_from` propagate that error
  instead of silently continuing. No public API previously guaranteed the old
  default, so this is not expected to be observable as a behaviour change in
  practice — see the module's `isn_tests` for why the path is effectively
  unreachable today, and why the guard still matters for future refactors.

### Changed
- MSRV raised to **1.95.0** (issue #949). This removes the workspace's MSRV
  split: `webrtc-runtime`'s optional `media` feature needed rustc 1.88 (via
  `rcgen`), which had grown a dedicated CI job, six `--exclude` lanes and a
  guard script to contain. Adopting let-chains and `is_multiple_of` where the
  1.95 lints require them; no functional or API change.
### Changed (Breaking)
- `KeyParity` (`km_refresh`), `LossListEntry` (`packet::nak`) now carry
  `#[non_exhaustive]` (issue #806's non_exhaustive drift-guard audit). A
  downstream `match` on either of these now needs a wildcard arm.

### Added
- `tests/non_exhaustive_coverage.rs` drift guard (issue #806).
### Fixed
- Doc accuracy (#941 row 6): README install snippet corrected from `"0.2"`
  to `"0.3"` (the crate is 0.3.0).

## [0.3.0] - 2026-07-29

### Changed (BREAKING)
- **Requires `broadcast-common` 9.** No functional or API change of this
  crate's own; the bump exists solely to carry the new requirement.
  `broadcast-common` 9.0.0 changed `Encrypt::encrypt` to take `&mut self` (so a
  stateful implementor can own a running per-key IV counter — it fixes a
  duplicate-IV/two-time-pad defect), and its `Parse`/`Serialize` traits appear
  in this crate's public API, so a consumer cannot mix a `broadcast-common` 8
  build with this one. That makes it a breaking release even though no line of
  logic here moved.

## [0.2.0] - 2026-07-06

### Added

- **`filecc` — SRT File Transfer Congestion Control (FileCC), §5.2** (issue
  #620). [`filecc::FileCc`] is the file/bulk-transfer-mode sibling of
  [`livecc::LiveCC`] (§5.1): a two-phase hybrid AIMD window + pacing
  controller. Slow Start (§5.2.1.1) grows `CWND_SIZE` by the ACK
  sequence-number delta each full ACK, holding `PKT_SND_PERIOD` fixed at 1
  microsecond, until the first loss/timeout or `CWND_SIZE` exceeding
  `MAX_CWND_SIZE` ends it. Congestion Avoidance (§5.2.1.2) recomputes
  `CWND_SIZE` directly from `RECEIVING_RATE`/`RTT` each ACK, and runs the
  full NAK-driven rate-decrease state machine: the 2%-loss-ratio tolerance,
  the `LastDecSeq`-bounded congestion-period detection, the `1.03x`
  repeat-decrease backoff (bounded by `DecCount<=5`), the `AvgNAKNum` EWMA,
  and the `MAX_BW`-derived `MIN_PERIOD` clamp. Sans-IO, `no_std` (including
  `thumbv7em-none-eabi`): driven by `on_ack`/`on_loss`/`on_timeout`, no
  wall-clock reads. Curated at `private/specs-verified/rules/srt-congestion.md`, every
  constant/formula cited to a source line. The draft's two flagged gaps
  (the `RECEIVING_RATE`/`EST_LINK_CAPACITY` EWMA smoothing weight; the
  packet-pairs probing mechanics that would produce those inputs) are
  resolved with a documented choice in the module doc, not silently
  invented. `DecRandom` (Step 4's repeat-decrease staggering factor) is
  rounded to the nearest whole number — found by a pre-tag audit: a raw
  fractional draw made Step 4's `NAKCount == DecCount * DecRandom` gate a
  measure-zero float comparison, since both counters are integers. Also
  documented (not "fixed", since it's a property of the draft's own literal
  Step 4 pseudocode, verified against `libsrt`'s differing reference
  formulation): once the immediate post-reset check fails (`DecRandom != 1`),
  neither counter is touched again for the rest of the congestion period, so
  Step 4 fires at most once per period unless the drawn `DecRandom` rounds
  to exactly `1`.
- **Payload encryption wired into the handshake, plus a KM Refresh driver**
  (issue #621, `crypto` feature). `draft-sharabayko-srt-01` §6.1.5 Key
  Material Exchange is now piggybacked on the existing Caller-Listener
  CONCLUSION extension flow instead of a new wire message: opt-in
  `handshake_sm::CryptoConfig` (a pre-shared passphrase plus a
  caller-supplied fresh Salt/SEK — this crate's sans-IO core still never
  reads OS randomness, matching `derive_cookie`'s existing precedent) on
  `HandshakeConfig::crypto`. When set, `CallerHandshake` derives a KEK
  (`crypto::derive_kek`), wraps its SEK (`crypto::wrap_sek`), and sends it as
  a `packet::KeyMaterial` `SRT_CMD_KMREQ` extension on its CONCLUSION;
  `ListenerHandshake` unwraps it (`crypto::unwrap_sek`) and echoes the same
  Key Material back as `SRT_CMD_KMRSP` to confirm (§6.1.5: the responder
  sends the same KM message back as proof it derived the same SEK); the
  Caller verifies the echo before trusting it. The negotiated SEK/Salt are
  exposed via new `handshake_sm::NegotiatedParams::sek`/`salt` fields. A
  mismatched passphrase fails the RFC 3394 wrap-integrity check and rejects
  the connection (`RejectionReason::BadSecret`); one side configured for
  encryption and the other not rejects as `RejectionReason::Unsecure`.
  - New `km_refresh` module (`crypto` feature): a sans-IO §6.1.6 KM Refresh
    (SEK-rotation) driver, `km_refresh::KmRefreshDriver`. Driven by
    `on_packet_sent(n)`/`tick()` (no wall-clock reads), it fires
    `KmRefreshEvent::PreAnnounce` at `refresh_period - pre_announcement_period`
    packets, `Switchover` at `refresh_period`, and `Decommission` at
    `refresh_period + pre_announcement_period`, alternating `KeyParity`
    (`Even`/`Odd`) and keeping both keys valid through the transition window
    — the spec-recommended thresholds (`2^25` / `4000`) are
    `KmRefreshThresholds::RECOMMENDED`. The driver tracks state only; actual
    SEK generation/wrap/send in response to `PreAnnounce` is the caller's
    job, mirroring `CryptoConfig`'s caller-supplied-randomness design.
  - Wiring the negotiated SEK / `KmRefreshDriver` events into `io.rs`'s
    tokio adapter to actually encrypt/decrypt data-packet payloads
    end-to-end is the one remaining tracked follow-up (see README) — this
    release wires the handshake negotiation and ships the rotation state
    machine, both sans-IO and fully tested.
- **Tokio UDP socket adapter** (feature `tokio`, issue #611): real-socket async
  SRT connection over UDP that drives the existing sans-IO engines end-to-end:
  [`io::SrtSocket`] (caller `connect` / listener `accept`) and
  [`io::SrtListener`] (UDP bind + accept loop). Handshake (caller/listener) →
  ARQ data transfer with retransmit/ACK/NAK → TSBPD-ordered delivery with
  LiveCC pacing, all behind a single `send`/`recv` async interface. Behind a
  new non-default `tokio` feature (implies `std`); the sans-IO core stays
  `no_std` without it.
  - `io::SrtSocket::connect` — bind + HSv5 caller handshake to remote peer.
  - `io::SrtListener::bind` / `accept` — listen for incoming SRT Callers.
  - `SrtSocket::send` / `recv` — async application payload transfer.
  - `tests/io_loopback.rs` — full loopback integration test: listener binds
    ephemeral 127.0.0.1 port, caller connects, sends N≥20 distinct payloads,
    receiver gets ALL N in order (byte-identical), wrapped in
    `tokio::time::timeout` for fail-fast on deadlock.
- **Sans-IO TSBPD delivery scheduler + too-late packet drop** (§4.5/§4.6/§4.7
  of `draft-sharabayko-srt-01`; curated at `private/specs-verified/rules/srt-tsbpd.md`, issue
  #607):
  - `tsbpd::TsbpdScheduler` — receiver-side delivery scheduler: `feed_data`
    accepts a packet's sequence number and 32-bit timestamp, computes its
    `PktTsbpdTime` per the rule-9 formula; `tick` releases packets in
    sequence order when their play time has arrived.
  - `PktTsbpdTime = TsbpdTimeBase + PKT_TIMESTAMP + TsbpdDelay + Drift` with
    spec-cited constants: minimum `TsbpdDelay` 120 ms (rule 10),
    `TLPKTDROP_THRESHOLD` default `1.25 × TsbpdDelay` (rule 19).
  - Too-late drop on arrival: a packet whose `PktTsbpdTime` is already past
    `(now - TLPKTDROP_THRESHOLD)` is dropped immediately.
  - Too-late drop via release loop: buffered packets past the drop threshold
    are dropped when the gap ahead of them is filled (rule 21 pseudocode).
  - 32-bit timestamp wrapping handled via lossless u64 arithmetic — no
    wrapping-period TsbpdTimeBase adjustment (rule 16 is separate, driven by
    the handshake layer, not implemented here).
  - Sans-IO (`core::time::Duration`) throughout — no wall-clock read in the
    crate.
  - `tests/tsbpd_delivery.rs` — 12 integration tests: ordered/out-of-order
    delivery, withholding until play time, too-late drop on arrival, drop
    chain after gap fill, timestamp wrap, disabled drop, gap blocking,
    custom threshold, drift inclusion, gradual tick, duplicate suppression.
  - Explicit non-goals: drift estimation (§4.7), fake-ACK on receiver skip
    (rule 22), sender-side TLPKTDROP (rule 18-20), wrapping-period
    TsbpdTimeBase adjustment (rule 16).
- **Sans-IO LiveCC packet pacing controller** (§5.1 SRT Packet Pacing and Live
  Congestion Control; issue #610, curated at `private/specs-verified/rules/srt-livecc.md`):
  - `livecc::LiveCC` — sender-side pacing state: computes the inter-packet send
    period (`PKT_SND_PERIOD`) from the running EWMA average payload size
    (`AvgPayloadSize`) and the configured maximum bandwidth (`MAX_BW`), per the
    `§5.1.2` formulas.
  - `livecc::MaxBwConfig` — three bandwidth-configuration modes (`MAXBW_SET`,
    `INPUTBW_SET`, `INPUTBW_ESTIMATED`) plus `Infinite` (unbounded), per
    `§5.1.1`.
  - `on_data_packet` — updates the `AvgPayloadSize` EWMA (`7/8 * old + 1/8 *
    packet`, L3219).
  - `on_ack_received` — computes `PKT_SND_PERIOD = PktSize * 1000000 / MAX_BW`
    (L3234), returning `Duration::ZERO` for infinite bandwidth.
  - Initial `AvgPayloadSize` capped at 1456 bytes (L3222-3223); default
    `MAXBW_SET` at 1 Gbps (L3122-3123).
  - `tests/livecc_pacing.rs` — integration tests that assert hand-computed
    `PKT_SND_PERIOD` constants for known payload and bandwidth values; EWMA
    step-by-step convergence; all three bandwidth modes; runtime mode switching.
- **Sans-IO ARQ (Automatic Repeat reQuest) reliability engine** (§4.8
  Acknowledgement and Lost Packet Handling, §4.8.1 ACKs/ACKACKs, §4.8.2 NAKs,
  §4.10 Round-Trip Time Estimation; issue #606), driving the existing
  ACK/NAK/ACKACK/Data packet codecs — no wire format is re-encoded:
  - `arq::Sender` — buffers every sent data packet (rule 1); `on_nak`
    records a NAK's loss-list entries for prioritized retransmission (rules
    5, 15, 16, 18); `tick` drains the pending retransmit queue, setting the
    `R` flag and incrementing the resend counter; `on_ack` frees every
    packet acknowledged by the ACK's `n + 1` cumulative semantics (rule 8)
    and, for a Full ACK only, updates RTT/RTTVar from the ACK's carried
    value (rule 33) and returns the ACKACK reply (rules 3, 9).
  - `arq::Receiver` — tracks arrivals and a cumulative ack point;
    `feed_data` detects newly-opened sequence gaps and returns an immediate
    NAK (rules 4, 14) plus the sequence numbers that became
    in-order-deliverable as a result (`FeedOutcome::delivered`); `tick`
    emits a Full ACK every 10 ms (rule 11), a Light ACK once 64 packets have
    arrived since the last ACK (rule 12), and a periodic NAK once
    `NAKInterval = max((RTT + 4*RTTVar)/2, 20ms)` has elapsed and the loss
    list is non-empty (rules 21-22) — never a NAK when nothing is lost;
    `on_ackack` matches an ACKACK against its outstanding Full ACK and
    updates RTT/RTTVar from the measured round trip (rules 26-30).
  - `arq::rtt::RttEstimator` — the rule 29-31 RTT/RTTVar EWMA (`RTT = 7/8 *
    RTT + 1/8 * rtt`, `RTTVar = 3/4 * RTTVar + 1/4 * abs(RTT - rtt)`,
    microseconds, initial 100 ms / 50 ms), shared by both roles.
  - `arq::seq` — wrap-safe 31-bit sequence-number arithmetic (circular
    comparison/increment, comparable to RFC 1982 serial number arithmetic;
    the draft does not itself specify a comparison algorithm, so this is
    implementation-defined, documented as such).
  - Timing is entirely caller-driven (`now: core::time::Duration` passed to
    every `tick`/`feed_data`/`on_data`/`on_ack`/`on_ackack` call) — no
    wall-clock read anywhere in the crate.
  - `tests/arq_recovery.rs` — an in-memory `Sender`<->`Receiver` wiring (no
    sockets) that drops two packets in transit, asserts the receiver's NAK
    triggers sender retransmission, all packets are ultimately delivered in
    order, the ACK/ACKACK exchange advances the sender's acknowledged
    sequence and frees its send buffer, RTT converges toward an injected
    30 ms round trip on both sides, and a zero-loss run never emits a
    spurious NAK (from either the immediate or periodic path).
  - Explicit non-goals, unchanged from prior releases: TLPKTDROP fake-ACK
    skip handling, RTO-based/congestion-control retransmission, send-queue
    overflow sizing, TSBPD delivery timing.
- **§6 SRT payload encryption primitives** (issue #608), behind a new
  non-default `crypto` feature (zero new dependencies for the default/no_std
  packet-codec core):
  - `crypto::aes_ctr_apply` — AES-CTR payload encrypt/decrypt (self-inverse).
    The per-packet counter (`crypto::packet_counter`) is derived from the Key
    Material `Salt` and the data packet's Packet Sequence Number per the
    §6.2.2/§6.3.2 formula `IV = (MSB(112, Salt) << 2) XOR PktSeqNo` — the
    draft gives a second, textually different formula in §6.1.2 that this
    crate deliberately does *not* implement; both are transcribed and the
    conflict documented in `private/specs-verified/rules/srt-crypto.md` and the `crypto`
    module doc.
  - `crypto::wrap_sek` / `crypto::unwrap_sek` — RFC 3394 AES key wrap/unwrap
    of the SEK under the KEK (§6.1.5/§6.2.1/§6.3.1), split as
    `(icv, wrapped)` to match `packet::KeyMaterial`'s `icv`/`x_sek`/`o_sek`
    fields; supports wrapping one or two concatenated SEKs (`KK` = even/odd
    vs. both).
  - `crypto::derive_kek` — KEK derivation from a pre-shared passphrase via
    PBKDF2 (HMAC-SHA1, 2048 iterations) per §6.1.4/§6.2.1/§6.3.1, salted with
    the Key Material `Salt`'s low 64 bits (`LSB(64,Salt)`).
  - `crypto::select_sek` — picks the even/odd SEK for a data packet from its
    `KK` field (`packet::EncryptionKeyField`).
  - AES-128/192/256 (`KLen` 16/24/32 bytes) supported throughout, selected by
    key length at runtime.
  - Uses the `aes`/`ctr`/`aes-kw`/`pbkdf2`/`hmac`/`sha1` RustCrypto crates
    (all `no_std`) — no hand-rolled crypto.
  - `tests/crypto_vectors.rs` — external ground truth, not spec-vector-free
    self-checks: the RFC 3394 §4.1 worked key-wrap vector (byte-exact wrap
    *and* unwrap), the NIST SP 800-38A Appendix F.5.1 CTR-AES128 vector
    (byte-exact both directions), and an SRT-specific SEK+Salt+PktSeqNo
    payload round-trip including a wrong-SEK-does-not-recover negative case.
    `draft-sharabayko-srt-01` §6 has no test vectors of its own
    (`private/specs-verified/rules/srt-crypto.md`).
- **Sans-IO Rendezvous handshake state machine** (§4.3.2, issue #609, curated
  at `private/specs-verified/rules/srt-rendezvous.md`), reusing the same shared
  `handshake_sm` types and packet codecs as the Caller-Listener flow:
  - `rendezvous::RendezvousHandshake` — a single, symmetric engine: both
    peers run the same code. `start()` sends WAVEAHAND (Version 5, this
    side's own cookie); the **cookie contest** (greater cookie wins) resolves
    each side's `rendezvous::RendezvousRole` (`Initiator`/`Responder`) at
    runtime from the first inbound message's cookie. Drives the
    `Waving -> Attention -> Initiated -> Connected` states (Parallel
    Handshake Flow, §4.3.2.2) with the full Initiator/Responder transition
    tables, including the idempotent missing-packet recovery rules
    (§4.3.2.2: a Responder stuck in `Initiated` always re-sends HSRSP on a
    repeated HSREQ; may promote to `Connected` on non-handshake traffic via
    `on_recovery_trigger()`, modeling "as if it had received AGREEMENT").
    The Serial flow (§4.3.2.1) is handled by the same engine, not a separate
    state — see the module docs' "Serial vs Parallel flow" note for why.
  - Identical cookies are surfaced as `RejectionReason::RdvCookie` (Table 7
    code `1009`, "rendezvous cookie collision") rather than an internal
    retry loop.
  - `tests/rendezvous_round_trip.rs` — two `RendezvousHandshake` peers wired
    together in memory (no sockets), both reaching `Connected` with
    cross-matching negotiated socket ids and the greater-of-both latency;
    a deterministic cookie tie-break test; and a malformed-extension-mid-flow
    test asserting a structured rejection, never a panic.
  - `tests/no_panic.rs` extended to fuzz the Rendezvous engine at Waving,
    Attention, and Initiated.
  - Explicit non-goals, unchanged: TSBPD delivery, congestion control, a
    `tokio` socket adapter, and the Version-4 legacy Rendezvous path.
- **Sans-IO HSv5 Caller-Listener handshake state machine** (§4.3.1, issue
  #598), driving the existing packet codecs from #565 — no raw handshake
  bytes are hand-encoded:
  - `caller::CallerHandshake` — `start()` builds the INDUCTION handshake
    (Version 4, `Extension Field` `2` per §4.3.1.1's legacy UDT socket-type
    quirk); `feed()` consumes the Listener's INDUCTION response (validating
    Version 5 + the `0x4A17` SRT magic code), builds the CONCLUSION handshake
    (captured SYN Cookie, HSREQ + optional Stream ID / Group Membership
    extensions), then consumes the Listener's CONCLUSION response to reach
    `CallerHandshakeState::Connected` with a `handshake_sm::NegotiatedParams`.
  - `listener::ListenerHandshake` — the mirror: replies to INDUCTION with a
    cookie (`handshake_sm::derive_cookie` is a ready-made, non-standardized
    derivation helper — the draft specifies only the semantic inputs, not a
    wire algorithm); validates the Caller's CONCLUSION (`Handshake Type`,
    `Version`, the echoed SYN Cookie, and every extension block), replying
    with HSRSP + optional Group on success or a Table 7 rejection packet
    (`Handshake Type` = `1000 + code`) on failure.
  - `handshake_sm::RejectionReason` — the full §4.3 Table 7 Handshake
    Rejection Reason set, with `name()` + `Display` (issue #204 convention).
  - `handshake_sm::HandshakeConfig` / `NegotiatedParams` / `HandshakeOutput` —
    the negotiation input/output and driven-engine event type. Latency is
    negotiated as the greater of both parties' TSBPD delay (§4.3.1.2); flags
    as the bitwise AND of both parties' advertised `SRT Flags`.
  - Timeouts/retransmits are modeled as caller-driven `tick()` calls — no
    wall-clock read anywhere in the crate.
  - `tests/handshake_round_trip.rs` — a full in-memory Caller<->Listener
    handshake (no sockets, no bytes touching a network) reaching `Connected`
    on both sides with cross-matching negotiated version/latency/socket
    ids/Stream ID/Group; plus a forged-cookie rejection path asserting the
    Table 7 wire encoding on the rejection packet actually sent.
  - `tests/no_panic.rs` extended to feed arbitrary parsed handshake packets
    into both engines at every state that accepts inbound packets.
  - Explicit non-goals, unchanged from `0.1.0`: ARQ/loss, TSBPD delivery,
    congestion control, AES key-wrap/unwrap crypto, and a `tokio` socket
    adapter. (The Rendezvous handshake, §4.3.2, is no longer a non-goal —
    see above.)

### Fixed

- **Tokio UDP adapter (`io.rs`) — loss recovery now genuinely works end-to-end**
  (release-audit findings S1–S4). The adapter previously could not recover lost
  packets over a real socket; the driver loop, packet pacing, dest-socket-id,
  and error mapping were all wrong.
  - **Background driver task per connection (S2 root cause).** `SrtSocket` is now
    a handle over a background task that runs a `tokio::select!` loop
    (socket RX / application-send / periodic `tokio::time::interval` tick). The
    old pull-based `send`/`recv` only advanced the protocol while the app was
    inside a call, so a fire-and-forget sender went dormant and never drained
    inbound NAKs or emitted retransmissions — loss recovery deadlocked. The
    periodic tick arm keeps retransmit/ACK/NAK progressing regardless of
    application call timing. Retransmits (drained from the NAK loss list by
    `arq::Sender::tick`) are queued ahead of new first-time data each cycle,
    preserving the spec's loss-list-before-first-transmission priority
    (`draft-sharabayko-srt-01` §4.8.2, rules 5/15/16).
  - **Single in-order delivery cursor.** Delivery is now driven solely by the
    TSBPD scheduler; the ARQ receiver drives reliability (loss detection / NAK /
    ACK point) only. Previously both cursors delivered from one staging map and
    raced, reordering retransmitted packets. TLPKTDROP is disabled in the
    adapter so a NAK-recovered gap is waited for, not skipped — `recv` delivers
    every payload in order.
  - **LiveCC pacing applied to DATA packets only (S1).** `PKT_SND_PERIOD` (§5.1)
    now paces original/retransmitted DATA packets and never throttles
    ACK/NAK/ACKACK/Keep-Alive control feedback (which loss recovery rides on).
    `LiveCC` is fed payload sizes at each data send and the send period is read
    where a data packet is actually emitted, instead of being misapplied once
    per flush to every datagram.
  - **Correct peer socket id + real SYN cookie (S3).** Outgoing packets now use
    the peer's *negotiated SRT Socket ID* (`NegotiatedParams::peer_socket_id`)
    as `dest_socket_id`, not its initial sequence number. The listener's SYN
    cookie is derived via `handshake_sm::derive_cookie` from the peer address, a
    1-minute time bucket, and a per-listener random secret (§4.3.1.1), replacing
    the hard-coded `0xC0FFEE42` constant.
  - **I/O errors preserve context (S4).** A new `Error::Io { kind, context }`
    variant carries the `std::io::ErrorKind` and the failing call site
    (`bind`/`connect`/`recv`/`send`/…), so e.g. a bind failure is
    distinguishable from a mid-connection reset — replacing the previous
    flatten-everything-to-`InvalidField{reason:"io error"}`.
  - New `tests/io_loss_recovery.rs`: a loss-injecting UDP relay drops a
    deterministic subset of first-time DATA packets between caller and listener;
    the test sends 40 payloads and asserts all arrive in order, byte-identical,
    proving NAK→retransmit recovery *through `io.rs`* (wrapped in a 15 s
    `tokio::time::timeout`).
- **`#[non_exhaustive]` on forward-evolving public types** (release-audit
  dimension F): `livecc::MaxBwConfig`, `arq::FeedOutcome`, `tsbpd::TickOutcome`,
  and `rendezvous::RendezvousRole`.

## [0.1.0] - 2026-07-04

Initial scaffold — SRT ([`draft-sharabayko-srt-01`](https://datatracker.ietf.org/doc/html/draft-sharabayko-srt-01))
packet codecs (issue #565).

### Added

- **Packet dispatch** (`SrtPacket`) — parses the 16-byte SRT header's `F` bit
  to route to a data or control packet (§3, Figure 2).
- **Data packet** (`DataPacket`, §3.1) — sequence number, `PacketPosition`
  (First/Middle/Last/Solo), order flag, `EncryptionKeyField`, retransmitted
  flag, message number, and the opaque payload.
- **Control packets** (`ControlPacket`, §3.2), one struct per Table 1 type:
  - `HandshakePacket` (§3.2.1) — `EncryptionField`, `HandshakeType`, and a
    lazily-walked `HandshakeExtensions` loop (mirroring `dvb-si`'s descriptor
    loop convention) with typed decoders for the Handshake Extension Message
    (`HsExtMessage`, §3.2.1.1), Key Material (§3.2.1.2), Stream ID
    (`as_stream_id`, §3.2.1.3 — including the 32-bit-little-endian-word
    storage quirk), and Group Membership (`GroupMembershipExtension`,
    §3.2.1.4).
  - `KeyMaterial` (§3.2.2) — the full KEKI/Cipher/Auth/SE/Salt/ICV/xSEK/oSEK
    layout, with the `S`/`V`/`PT`/`Sign`/reserved fixed-value fields
    validated (not stored). Carries wrapped-key bytes opaquely — no AES
    key-wrap/unwrap.
  - `KeepAlivePacket`, `CongestionWarningPacket`, `ShutdownPacket` (§3.2.3,
    §3.2.6, §3.2.7).
  - `AckPacket` with `AckCif::{Full,Small,Light}` (§3.2.4), selected by CIF
    length.
  - `NakPacket` (§3.2.5) with lazy `LossListEntry` (Single/Range) decoding
    per Appendix A's sequence-number coding.
  - `AckAckPacket`, `DropReqPacket`, `PeerErrorPacket` (§3.2.8-§3.2.10).
  - `UserDefinedPacket` for Control Type `0x7FFF` / undefined types, with
    `as_key_material()` for the Key Material-over-control-packet delivery
    form.
- Every public spec/field enum (`PacketPosition`, `EncryptionKeyField`,
  `ControlType`, `EncryptionField`, `HandshakeType`, `ExtensionType`,
  `GroupType`, `KmKeyFlag`, `Cipher`, `KmAuth`, `StreamEncapsulation`) has a
  `name()` + `Display` (issue #204 convention), enforced by
  `tests/label_coverage.rs`.
- Reserved/fixed-value fields (`Subtype`, the header `Type-specific
  Information` word where unused, the Key Material fixed fields) are
  validated on parse and not stored — see the crate root's reserved-bit
  policy.
- `tests/no_panic.rs` — a deterministic-PRNG fuzz-smoke test feeding
  truncated/random bytes to every parser and lazy-loop iterator.
- `no_std` + `alloc` core (default `std` feature togglable); no `unsafe`
  (`#![forbid(unsafe_code)]`).

### Explicit non-goals for this release

- Handshake state machine (caller/listener/rendezvous, §4.3).
- ARQ/loss handling, TSBPD, congestion control (§4-§5).
- AES key-wrap/unwrap crypto (§6).
- `tokio` socket adapter.

[Unreleased]: https://github.com/fishloa/rust-broadcast/compare/main...HEAD
