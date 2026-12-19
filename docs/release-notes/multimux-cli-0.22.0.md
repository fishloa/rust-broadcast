# multimux-cli 0.22.0

_Released 2026-12-19._

`--udp-push <URL>` quick-start flag: pushes the route's MPEG-2 TS to `udp://host:port` (raw TS) or `rtp://host:port` (RFC 2250 RTP) as a `udp_push` output (#5018). The push is paced by the PCR pacer, as every `multimux` TS push target is (see `multimux` 0.24.0).

## Changes in detail

### Added

- `--udp-push <URL>` quick-start flag: pushes the route's MPEG-2 TS to `udp://host:port` (raw TS) or `rtp://host:port` (RFC 2250 RTP) as a `udp_push` output (issue #5018).

---

Published from tag `multimux-cli-v0.22.0`.
