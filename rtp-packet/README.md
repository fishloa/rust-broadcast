# rtp-packet

[![Crates.io](https://img.shields.io/crates/v/rtp-packet.svg)](https://crates.io/crates/rtp-packet)
[![docs.rs](https://img.shields.io/docsrs/rtp-packet)](https://docs.rs/rtp-packet)

RTP fixed header, CSRC list and generic header extension (RFC 3550 §5.1 / §5.3.1) and the RTCP control packets (§6, module `rtcp`): parse and serialize, `no_std`. Optional RFC 8285 extension elements and AV3A-AATF audio payload helpers.

The [crate-root guide](https://docs.rs/rtp-packet) has the quickstart, the `How do I...` task index with an example for each task, the module map and the feature flags.

```toml
[dependencies]
rtp-packet = "0.11"
```

## What it does / what it does not

**Does:** parse and build an RTP packet: version (checked `== 2`), padding (the trailing pad-count octet is stripped on parse and re-added on serialize), 0 to 15 CSRC identifiers, marker, payload type, sequence number, timestamp, SSRC, an optional generic header extension, and the payload as a borrowed slice. The `P`, `X` and `CC` bits and the extension length are derived from the typed data, so they cannot disagree with it.

**Does not:** map packets to container samples or decode media itself: the codec-agnostic packetisation helpers in `payload` (`h264`, `h265`, `aac`, `klv`, `mp2t`, `st2110_20`, `st2110_30`) do not own a media model, and RTCP Generic NACK is decoded here in `rtcp::GenericNack` / `rtcp::TransportFeedback`, not in `rist-runtime`. It does not schedule RTCP reports (RFC 3550 §6.2/§6.3), compute jitter or loss statistics, reorder or jitter-buffer packets, or run sockets. It is the one RTP header codec that the rest of the workspace (`transmux`, `dvb-stream`, `multimux`, `webrtc-runtime`, `st291`'s RTP transport) shares instead of each crate hand-rolling its own.

## Standards supported

| Standard and edition | What you can use | Read / write | Still missing |
|---|---|---|---|
| IETF RFC 3550 | RTP fixed header, CSRC list, padding, generic header extension (§5.1, §5.3.1) | both | nothing |
| IETF RFC 3550 | Sequence validity check (Appendix A.1) and, by rules of this crate, which of several sources a stream follows | check | SSRC collision and loop detection (§8.2); jitter and loss statistics (§6.4.1); RTCP send timing (§6.2, §6.3) |
| IETF RFC 8285 | One-byte and two-byte header extension elements (§4.2, §4.3), feature `rfc8285` | both | The `appbits` of the two-byte form (the caller sets and reads them in `HeaderExtension::profile_id`); `a=extmap` lines (§5); padding between elements is written back at the end |
| IETF RFC 3550 | RTCP sender report, receiver report and report block, BYE, APP, compound packets (§6.1, §6.4, §6.6, §6.7) | both | Of the compound packet rules only the first packet is checked, not that a CNAME is there or that only the last packet has padding (§6.1); the profile-specific extension of a report is kept as bytes |
| IETF RFC 3550 | RTCP source description (SDES): CNAME, NAME, EMAIL, PHONE, LOC, TOOL, NOTE, PRIV (§6.5) | both | The prefix and value of a PRIV item are kept as one text; an SDES packet with text that is not UTF-8 is kept as bytes |
| IETF RFC 4585 | Generic NACK feedback (§6.2.1, RTPFB format 1) and Picture Loss Indication (§6.3.1, PSFB format 1) | both | Other payload-specific feedback (slice loss, reference picture, application layer, §6.3), RFC 5104, RFC 3611 (XR) and REMB are kept as bytes; a PLI with a length field other than 2 or the padding bit set is refused (§6.3.1.2) |
| IETF RFC 4585 | When to ask for a keyframe with a PLI: `keyframe_request::KeyframeRequester`, a sans-IO policy per video SSRC with the caller's numbers | decision | The RTCP scheduling rules of §3.5 and the congestion-control caveat of §6.3.1.1/§7 |
| IETF RFC 5506 | A compound packet that starts with a feedback packet or an unknown packet type is accepted | read | none known (not compared with the text) |
| IETF RFC 6184 | H.264 single NAL unit, STAP-A and FU-A packets, access unit reassembly, `a=fmtp` line | both | Interleaved mode: STAP-B, MTAP, FU-B and the decoding order number; `a=fmtp` is written only, with `packetization-mode=1`, `profile-level-id` and `sprop-parameter-sets` |
| IETF RFC 7798 | H.265 single NAL unit, aggregation, fragmentation and PACI packets, access unit reassembly, `a=fmtp` with `sprop-vps/sps/pps`; tested on two real captures (ffmpeg, GPAC) | both | Decoding order numbers (`sprop-max-don-diff` above 0, §4.6), `tx-mode` MRST/MRMT, the TSCI extension (§4.5, kept as bytes); `a=fmtp` is written only, with those three parameters |
| IETF RFC 3640 | MPEG-4 generic payload, mode `AAC-hbr` without interleaving: AU headers, fragmentation, reassembly | both | none known (not compared with the text) |
| IETF RFC 6597 | SMPTE ST 336 KLV units, split across packets and joined | both | none known (not compared with the text) |
| IETF RFC 2250 §2 | MPEG-2 transport stream packets in RTP (payload type 33) | both | none known (not compared with the text) |
| SMPTE ST 2110-20:2022 on IETF RFC 4175 | Uncompressed video: payload header, pixel groups, General and Block Packing Modes, `a=fmtp` (§6.1.4, §6.2, §6.3, §7); checked against ffmpeg's RFC 4175 sender and tshark; 4:2:0, interlace and PsF, Key and 12/16-bit depth only against the spec tables | both | The samples inside a pixel group (a picture stays rows of packed bytes); the RFC 4175 samplings that ST 2110-20 does not have (`BGR`, `RGBA`, `BGRA`, `YCbCr-4:1:1`); writing more than three headers per packet (they are read) |
| SMPTE ST 2110-30:2025, RFC 3190, RFC 3551 | PCM audio: L16 and L24 framing, conformance levels (Tables 2 and 3), `channel-order` (§6.2.2); checked against an ffmpeg L24/48 kHz stream | both | 12-bit and 20-bit samples of RFC 3190; its DV channel orders and `emphasis` are kept as text; rules only AES67 states (AES67 is not held) |
| T/AI 109.7-2024 clause 10.1 | AV3A-AATF RTP payload: frame start, fragmentation to the MTU, reassembly, SDP `fmtp`, feature `av3a` | both | The `config` parameter is kept as bytes; CRC checking (the polynomial is not stated); audio codec ids 3 to 15 are refused |
| T/AI 109.3-2023 Annex A, Tables A.4 to A.7 | AATF frame header: general high-rate (0), lossless (1) and general full-rate (2), feature `av3a` | both | What the index values mean (channel layout, sampling rate, bit rate, Tables A.8 to A.20); the lossless header after the error check field, because the text does not say how the 8-bit `channel_number` follows the nibble; those bytes stay in `AatfFrame::body` |

Not there at all: static payload type numbers (RFC 3551; the payload type is a plain number up to 127), the other modes, interleaving and auxiliary data of RFC 3640, and the MPEG-1 and MPEG-2 video and audio payloads of RFC 2250 §3.

By design: no codec decoding; no sockets, clocks or RTCP scheduling. The packet bridge to container samples is in `transmux`.

## Features

| Feature | Default | Description |
|---|---|---|
| `std` | yes | Links the standard library. Without it the crate is `#![no_std]` and needs only `alloc`. |
| `serde` | no | `serde::Serialize` on the public types. |
| `rfc8285` | no | The `rfc8285` module: decode and encode one-byte and two-byte header-extension elements. |
| `av3a` | no | The `payload::av3a` module: AATF frame codec, `packetize` / `Av3aDepacketizer`, SDP `Av3aFmtp`. |

## Quick start

Parse a real 324-byte packet (produced by `transmux`'s RTP packetiser over the committed `h264-aac.ts` capture) and write it back byte-for-byte:

```rust
# #[cfg(feature = "std")]
# fn main() {
use broadcast_common::bounded::{Limit, read_file_bounded};
use broadcast_core::{Parse, Serialize};
use rtp_packet::{RtpPacket, SeqNo, Ssrc};
use std::path::Path;

// One datagram: a file larger than an Ethernet MTU is not a packet.
const ONE_PACKET: Limit = Limit::new("RTP packet file", 1500);

let wire = read_file_bounded(Path::new("../fixtures/rtp/rtp-simple.bin"), ONE_PACKET).unwrap();
let pkt = RtpPacket::parse(&wire).unwrap();
assert!(pkt.extension.is_none() && pkt.csrc.is_empty());
println!("pt={} seq={} ts={} ssrc={}",
    pkt.payload_type, pkt.sequence_number.get(), pkt.timestamp, pkt.ssrc);
assert_eq!(pkt.try_to_bytes().unwrap(), wire);

// Build one from fields.
let out = RtpPacket {
    marker: true,
    payload_type: 96,
    sequence_number: SeqNo::new(1),
    timestamp: 3600,
    ssrc: Ssrc::new(0x1234_5678),
    csrc: vec![],
    extension: None,
    padding: None,
    payload: &[0xDE, 0xAD, 0xBE, 0xEF],
};
let bytes = out.try_to_bytes().unwrap();
assert_eq!(RtpPacket::parse(&bytes).unwrap(), out);
# }
# #[cfg(not(feature = "std"))]
# fn main() {}
```

### RTCP

Parse the real Chromium compound (RR + PLI + REMB, 68 bytes), inspect each packet, and write it back unchanged:

```rust
# #[cfg(feature = "std")]
# fn main() {
use broadcast_common::bounded::{Limit, read_file_bounded};
use broadcast_core::{Parse, Serialize};
use rtp_packet::rtcp::{CompoundPacket, PayloadFeedback, RtcpPacket};
use std::path::Path;

const ONE_PACKET: Limit = Limit::new("RTCP compound packet file", 1500);

let path = Path::new("../fixtures/rtp/chrome-rr-pli-remb.bin");
let wire = read_file_bounded(path, ONE_PACKET).unwrap();
let compound = CompoundPacket::parse(&wire).unwrap();
assert_eq!(compound.packets.len(), 3);

match &compound.packets[0] {
    RtcpPacket::ReceiverReport(rr) => {
        assert_eq!(rr.report_blocks[0].ext_highest_seq.get(), 5146);
    }
    other => panic!("expected RR first, got {}", other.name()),
}
// The PLI is typed (RFC 4585 §6.3.1); the REMB is kept opaque, never dropped.
match &compound.packets[1] {
    RtcpPacket::PayloadFeedback(PayloadFeedback::PictureLossIndication(pli)) => {
        assert_eq!(pli.sender_ssrc.get(), 1);
        assert_eq!(pli.media_ssrc.get(), 0x407E_522F);
    }
    other => panic!("expected the typed PLI, got {}", other.name()),
}
assert!(matches!(compound.packets[2], RtcpPacket::PayloadFeedback(PayloadFeedback::Other(_))));

assert_eq!(compound.try_to_bytes().unwrap(), wire);
# }
# #[cfg(not(feature = "std"))]
# fn main() {}
```

Runnable programs: `build_packet`, `parse_packet`, `build_sender_report`, `parse_compound_packet`, `h264_fu_a`, `h265_fu`, `reorder_and_nack`, `ts_over_rtp` and `rfc8285_extensions` (with `--features rfc8285`), via `cargo run -p rtp-packet --example <name>`.

## What is implemented

- `RtpPacket` and `HeaderExtension` (16-bit profile id plus opaque data, with the 32-bit-word length derived).
- Limits as named constants: `RTP_VERSION`, `FIXED_HEADER_LEN`, `MAX_CSRC_COUNT` (15), `MAX_PADDING_COUNT`, `MAX_PAYLOAD_TYPE`.
- `rtcp`: `SenderReport` / `ReceiverReport` (constructors `new` and `with_profile_extensions`) and `ReportBlock`; `SourceDescription`, `SdesChunk`, `SdesItem`, `SdesItemType` with 32-bit chunk padding; `Bye`; `App`; `RtcpPacket` / `RtcpPacketType` for PT dispatch; `CompoundPacket` with byte-exact round-trip. Typed RTCP packets keep trailing `P` padding as `Option<RtcpPadding>` and re-serialize byte-identically; unpadded packets write `P = 0`. `GenericNack`, `TransportFeedback`, `OtherFeedback`, `LenientCompound` and `SubPackets` are typed; `Unknown` keeps an unmodelled body verbatim. A `cumulative_lost` outside the 24-bit signed range is `rtcp::Error::InvalidValue`, and SDES/BYE text is UTF-8 validated before allocation. `rtcp` has its own `Error`/`Result`, separate from the RTP header ones.
- `rfc8285`: `parse_extensions` returning `ExtensionElements::{OneByte, TwoByte}`, with validated `OneByteId` / `TwoByteId`.
- `payload`: `h264` (`stap_a`, `fu_a`, `reassemble`), `h265` (`Payload`, `ap`, `fu`, `reassemble`, `fmtp`), `aac` (`au_headers_section`, `fragments`, `reassemble`), `klv` (`fragments`, `reassemble`), `mp2t` (`Packetiser`, `is_aligned_ts`, `ts_payload`, `SyncCheck`, `rtpmap`); the packet bridge to a container's samples belongs to the adapter (`transmux`).
- `SourceSelector<T>` / `SourceLimits`: which SSRC a stream follows, with every other source on its own probation (RFC 3550 §8.2, §A.1); it never stalls when the followed source stops, settles on one of two that send at once, and counts each packet it discards. The caller states the bounds, and `SourceLimits` says what each costs: a plain restart is followed after its probation (2 packets) whatever the rest; the `silence` wait (128 packets: 5.1 s at 25 packets a second, 128 s at one a second) applies only when a source that was left comes back, and a flood of SSRCs is bounded by `candidates` and `held_packets` and can keep a real restart out for `silence` packets, no longer.
- `ReorderBuffer<T>` / `Skipped`: the RTP reorder and gap-skip core; the caller owns every policy (waiting, limits, source adoption).
- `rtcp::CommonHeader` (the §6.1 header codec), `rtcp::GenericNack` / `rtcp::NackFci`, `rtcp::PictureLossIndication` / `rtcp::PayloadFeedback` (§6.3.1).
- `keyframe_request::KeyframeRequester`: when to send a PLI to a video sender (no keyframe yet, a loss, no keyframe for the segment target; spacing, repeats; per media SSRC), every duration the caller's.
- `payload::av3a`: `AatfFrame`, `AatfFrameHeader`, `packetize`, `Av3aDepacketizer` (`new(max_frame_bytes)`: the caller supplies the cap), `Av3aFmtp`, `CodecNnId`.

## Design notes

Zero-copy `Parse`, symmetric `Serialize`, no magic numbers, `#[non_exhaustive]` `Error`, serializers that check lengths rather than casting, `no_std` + `alloc`. Padding, CSRC and extension cases are tested against spec-table vectors because no public pcap with those fields was available; the simple case is tested against the real fixture.

## Related crates

Depends only on `broadcast-common`, `broadcast-core` and `mpeg-ts`. Used by `transmux` (RTP/RTCP packetiser/depacketiser), `rist-runtime` (Generic/Range NACK, RTT echo, compound builders), `dvb-stream`, `webrtc-runtime`, `multimux` (WHEP) and `st291` (ST 2110-40 RTP). The `rtcp` module is the former `rtcp-packet` crate, extracted originally from `transmux::rtcp`; its pre-merge history is in `docs/history/rtcp-packet/CHANGELOG.md`.

## MSRV and licence

MSRV 1.95.0. Licensed under MIT OR Apache-2.0.
