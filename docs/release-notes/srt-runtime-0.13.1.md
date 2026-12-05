# srt-runtime 0.13.1

_Released 2026-12-05._

## Upgrading

These changes can stop code that uses the named items from compiling. They ship in a patch release; adjust the call sites listed:

- `io::IoConfig::km_refresh_thresholds` and `IoConfig::with_km_refresh_thresholds` are now present in every feature configuration, not only with `crypto`; the type carries no crypto dependency. Conditional `#[cfg(feature = "crypto")]` code around the field must be removed (#4798).
- `io::IoConfig::new` takes `io::CloseTimings` as its final argument (new public field `io::IoConfig::close`); `CloseTimings::for_profile(Profile)` is an equal-value preset on all four profiles. A socket close now drains every sent-but-unacknowledged packet until the ACK arrives or the caller's linger expires, then sends SHUTDOWN; the expiry is a `Damage` on the event channel and from `SrtSocket::close`. Dropping the handle no longer aborts the driver or sends SHUTDOWN ahead of the tail (#4819).
- `SrtSocket::close(&mut self) -> Result<Option<Damage>>` and `link::Link::unacknowledged_count()` are added.

## Changes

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
