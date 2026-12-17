# webrtc-runtime 0.12.1

_Released 2026-12-17._

Internal maintenance only (#4574): the `media` transport's tests moved into their own file and the ICE agent and DTLS configuration are each built by one function. No public API or behaviour changes.

## Changes in detail

### Changed

- Internal: the `media` transport's tests moved out of `src/media/transport.rs` into `src/media/transport/tests.rs`, and the ICE agent and DTLS configuration are built by one function each instead of once per role. No public API or behaviour changes (#4574).

---

Published from tag `webrtc-runtime-v0.12.1`.
