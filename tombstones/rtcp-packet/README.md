# rtcp-packet (deprecated)

`rtcp-packet` moved to `rtp-packet` as [`rtp_packet::rtcp`](https://docs.rs/rtp-packet/latest/rtp_packet/rtcp/). The crate was absorbed into the RTP packet crate; its crates.io page gave no hint of the move, so this 0.6.0 release is a tombstone with documentation only and no dependencies or code.

Migrate by depending on `rtp-packet` and changing imports:

```rust,ignore
// Before (rtcp-packet 0.5):
use rtcp_packet::{CommonHeader, RtcpPacket};
let packet = RtcpPacket::parse(bytes)?;

// After (rtp-packet):
use rtp_packet::rtcp::{CommonHeader, RtcpPacket};
let packet = RtcpPacket::parse(bytes)?;
```

See the [rtp-packet documentation](https://docs.rs/rtp-packet/latest/rtp_packet/) and the [version 0.7.0 release note](https://github.com/fishloa/rust-broadcast/blob/main/docs/release-notes/rtcp-packet-0.7.0.md). The earlier changelog is in [CHANGELOG.md](https://github.com/fishloa/rust-broadcast/blob/main/tombstones/rtcp-packet/CHANGELOG.md).
