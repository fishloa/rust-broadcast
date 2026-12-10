# st2022

[![crates.io](https://img.shields.io/crates/v/st2022.svg)](https://crates.io/crates/st2022)
[![docs.rs](https://docs.rs/st2022/badge.svg)](https://docs.rs/st2022)

SMPTE ST 2022-6 HBRMT (SDI-over-IP) RTP payload header parser and serializer, and the SMPTE ST 2022-7 seamless protection switching merger.
The [crate-root guide](https://docs.rs/st2022) has the quickstart and the
`How do I...` task index.

## What it does / what it does not

**Does:** parse and build the High Bit Rate Media Transport (HBRMT) payload header that sits between the RTP fixed header and the media payload in an ST 2022-6 datagram: the video source id (`VSID`), frame count, timestamp reference, scrambling, FEC usage, clock frequency, the optional video source format (MAP/FRAME/FRATE/SAMPLE), the optional video timestamp, and the optional header extension. Every field is typed and the header round-trips byte-for-byte. It is checked against a real HBRMT capture.

**Also does:** ST 2022-7 seamless protection switching (`seamless::SeamlessMerger`): a sans-IO merger that takes the RTP datagrams of two or more redundant paths and emits one stream in sequence order, using the first copy of each datagram, waiting on a hole for the path differential of the receiver class (Table 1) with a window of `ceil(PD x R)` packets for a stream of at most `R` packets per second, matching copies by sequence number and, for windows wider than half the sequence space, by RTP timestamp (Annex A), adopting a new stream only after RFC 3550 §A.1 validation and an outage, and reporting every run of packets no path delivered, with its size, as a typed loss that converts into a `Damage`: every sequence number between two delivered packets is delivered or in exactly one reported run. It works for any RTP stream §4.5 names (ST 2022-1 to -6, ST 2110, AES67), not only HBRMT, with one limit: a stream with 16 384 or more packets per timestamp (ST 2110-20 frames at 4K 4:4:4 and above) is merged with a window of at most a quarter of the sequence space, since the timestamp cannot place a packet inside a frame. `media-plane`'s `ByteMerge` offers it as `MergePolicy::Hitless2022_7`.

**Does not:** parse the RTP fixed header itself (it uses `rtp-packet`), interpret the SDI media payload (video, embedded audio, VANC/HANC), do ST 2022-5 FEC, or pace the merged output: its timing varies by up to the skew wait while a hole is waited on, and the caller's playout delay covers it.

Typical users: SDI-over-IP monitors, capture analysers, and test tooling for contribution links.

## Standards supported

| Standard | Edition | Scope | Status | Notes |
|---|---|---|---|---|
| SMPTE ST 2022-6 "Transport of High Bit Rate Media Signals over IP Networks (HBRMT)" | 2012 (vendored) | §6.4 High Bit Rate Media Payload Header (fixed 4 bytes, video source format, video timestamp, extension). §6.2/§6.3/§6.5 are transcribed in `docs/` but are RTP framing and opaque media payload | Full for the payload header | Reserved-bit and defined-code policy is documented on `PayloadHeader::validate` |
| SMPTE ST 2022-7 "Seamless Protection Switching of RTP Datagrams" | 2019 (vendored) | §4 definitions, §6 datagram copies, §7 receiver classes (Table 1) and startup `PT`, Annex A timestamp correlation | Reception (`seamless`); a stream of 16 384 or more packets per timestamp gets a window of at most a quarter of the sequence space | The selection method is the implementer's (§7 Note): first copy wins, a hole waits `max_skew`. Tested on two paths derived from a real ffmpeg RTP stream (with skew to the exact Table 1 edge, reordering and both wraps), a real ffmpeg ST 2110-20 stream, every preset at its packet rate, and synthetic Annex A, video-frame, timestamp-jump, stray-SSRC and RTCP cases; no public ST 2022-7 capture exists. Spec grounding in `private/specs-verified/smpte/st2022/st2022-7-hitless.md` |
| SMPTE ST 2022-5 (FEC) | n/a | Referenced by ST 2022-6 §7.1 for interoperability limits only | Not implemented | |
| IETF RFC 3550 (RTP) | RFC 3550 | RTP fixed header | Not implemented here | Read through `rtp-packet` |

## Features

| Feature | Default | Description |
|---|---|---|
| `std` | yes | `std::error::Error` impl for `Error`. |
| `serde` | no | `Serialize` on the header and field enums. |

The crate is `#![no_std]` (it uses `alloc`) when default features are off.

## Quick start

Parse the 12-byte payload header from the committed real-capture fixture and write it back:

```rust
use broadcast_common::bounded::{Limit, read_file_bounded};
use broadcast_core::{Parse, Serialize};
use st2022::PayloadHeader;
use std::path::Path;

// One payload header; its fixed part and every extension fit well inside this.
const ONE_HEADER: Limit = Limit::new("HBRMT payload header file", 1500);

// First HBRMT payload header of the 1080i59.94 loopback capture.
let path = Path::new("../fixtures/rtp/st2022-6-hbrmt-payload-header.bin");
let bytes = read_file_bounded(path, ONE_HEADER).unwrap();
let header = PayloadHeader::parse(&bytes).unwrap();

assert_eq!(header.fr_count, 0);
let vsf = header.video_source_format.expect("this header carries a video source format");
println!("map={} frame={} frate={} sample={}",
    vsf.map.name(), vsf.frame.name(), vsf.frate.name(), vsf.sample.name());
println!("clock={} vsid={}", header.clock_frequency.name(), header.vsid.name());

assert_eq!(header.try_to_bytes().unwrap(), bytes);
```

## What is implemented

- `PayloadHeader`: the 4-byte fixed part plus optional 4-byte video source format, 4-byte video timestamp (a `VideoTimestamp`: ticks of the media clock `ClockFrequency` names) and header extension, with the `validate` rules the spec states.
- `VideoSourceFormat` with typed `MapStructure`, `FrameStructure`, `FrameRate`, `SampleStructure`.
- Typed enums `VideoSourceId`, `TimestampRef`, `Scrambling`, `FecUsage`, `ClockFrequency`. Each has `name()` and `Display`, and a reserved catch-all that keeps the wire value so unknown codes round-trip.
- `HeaderExtension` as a typed TLV view (`items()` yields `ExtensionItem::{Pad, Tlv}`). A malformed TLV chain still round-trips byte-identically and is reported by the item walk.
- Errors: `Error` is `#[non_exhaustive]` with `BufferTooShort`-style context.
- `seamless::SeamlessMerger`: the ST 2022-7 merger, a `broadcast_core::stage::Stage` (`feed((PathId, datagram), now)`, `poll`, `next_deadline`, `on_deadline`, `finish`) generic over the caller's datagram type. `MergeBounds::for_stream(class, stream, packets_per_second)` takes `max_skew` from Table 1 (`ReceiverClass::max_path_differential`, `StreamClass::from_payload_bit_rate`) and sets the window to `ceil(PD x packets_per_second)`; `MergeBounds::for_profile(profile, class, stream)` does the same at the profile's cited packet rate (`PACKET_RATE_EMBEDDED` 8 000: ST 2110-30 at 125 µs; `PACKET_RATE_DEVICE` 25 646: the fastest SBR stream as ST 2022-2 TS over RTP; `PACKET_RATE_SERVER` and `PACKET_RATE_HEADEND` 270 000: Annex A's 3G ST 2022-6 stream). `MergedPacket::ordinal` and `Loss::ordinal`/`count` number the output; `SeamlessMerger::outage_after` says when another stream may be adopted.

### What the merger reports

- `MergeOutput::Lost`: a run of packets no path delivered within the skew wait, before a packet beyond the window needed the room, or by `finish`; one report per run with its count; it converts into a `Degraded` `MediaUnitDropped` `Damage` carrying the run's ordinal and count.
- `MergeOutput::Damage`, `Informational`: a datagram that is not RTP, an RTCP packet sharing the port (RFC 5761), a path whose datagrams fall behind the window or carry another SSRC (once each time it leaves), and packets beyond the window that were never validated.
- `MergeOutput::Damage`, `Degraded` `Resynchronised`: another stream (new SSRC, sender restart) passed RFC 3550 §A.1 validation after nothing arrived inside the window for `outage_after`; the merger gives up what it held and starts again.
- A datagram for a path the merger was not built with is a `MergeError`, not a report.

## Design notes

Zero-copy (`PayloadHeader<'a>` borrows the extension), symmetric `Parse`/`Serialize`, `#![forbid(unsafe_code)]`, no magic numbers, `#[non_exhaustive]` enums.

## Related crates

Depends on `broadcast-core`, `broadcast-common` (wrap arithmetic) and `rtp-packet` (the RTP header and the reorder buffer the merger is built on). `media-plane`'s `ByteMerge` wires the merger into the byte layer. Spec transcriptions are in `private/specs-verified/smpte/st2022/`.

## MSRV and licence

MSRV 1.95.0. Licensed under MIT OR Apache-2.0.
