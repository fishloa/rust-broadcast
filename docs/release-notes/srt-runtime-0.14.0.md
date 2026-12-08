# srt-runtime 0.14.0

_Released 2026-12-08._

### Changed

- Technically breaking: `ArqBounds`, `ReceiverBounds`, `SenderBounds`, `CloseTimings`, `ListenerLimits` are `#[non_exhaustive]`. Build each with `for_profile(profile)` and the `with_*` setters (now `const fn` where the body allows) instead of a struct literal, so a field added later takes its preset value instead of breaking the caller.
- Technically breaking: `io::IoConfig::new` and `io::CloseTimings::new` are removed and `HandshakeConfig::new` is crate-private. Build each with `for_profile(profile)` and its setters; `IoConfig` gains `with_cadence`, `with_listener`, `with_arq`, `with_drift_sample_count`, `with_channels`, `with_max_bw` and `with_close`, and `IoConfig::validate` still runs on every connect and bind.

### Fixed

- A sender now retransmits packets that stay unacknowledged for the §5.1 retransmission timeout (`RTO = RexmitCount * (RTT + 4 * RTTVar + 2 * SYN) + SYN`, backing off on each consecutive timeout). Before, a lost tail (the last packets of a burst, with no later packet to show the receiver a gap) was never NAKed and never resent, so the receiver stalled silently until the peer closed (#4846). `arq::Sender` gains `next_deadline`, and `Link::next_deadline` includes it.

---

Published from tag `srt-runtime-v0.14.0`.
