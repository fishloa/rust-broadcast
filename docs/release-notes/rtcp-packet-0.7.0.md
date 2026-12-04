# rtcp-packet 0.7.0

`rtcp-packet` moved to `rtp-packet` as `rtp_packet::rtcp` when the RTCP wire formats were consolidated into the RTP packet crate. The old crates.io page gave no hint of the move, so this final tombstone release exists to point readers at the new home; the crate now contains documentation only, with no dependencies or code. Migrate by adding `rtp-packet` and replacing `rtcp_packet::` imports with `rtp_packet::rtcp::`.

Version 0.6.0 was published and later yanked ([its note](./rtcp-packet-0.6.0.md)), and crates.io never reuses a version, so the tombstone is 0.7.0.

## Migration

```rust,ignore
// Before (rtcp-packet 0.5):
use rtcp_packet::{CommonHeader, RtcpPacket};
let packet = RtcpPacket::parse(bytes)?;

// After (rtp-packet):
use rtp_packet::rtcp::{CommonHeader, RtcpPacket};
let packet = RtcpPacket::parse(bytes)?;
```

See the [rtp-packet RTCP documentation](https://docs.rs/rtp-packet/latest/rtp_packet/rtcp/) and the [full changelog](https://github.com/fishloa/rust-broadcast/blob/main/tombstones/rtcp-packet/CHANGELOG.md), which carries the history of the absorbed crate.
