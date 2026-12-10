# st2022

[![crates.io](https://img.shields.io/crates/v/st2022.svg)](https://crates.io/crates/st2022)
[![docs.rs](https://docs.rs/st2022/badge.svg)](https://docs.rs/st2022)

SMPTE ST 2022-6 HBRMT (SDI-over-IP) RTP payload header parser and serializer, and the SMPTE ST 2022-7 seamless protection switching merger.
The [crate-root guide](https://docs.rs/st2022) has the quickstart and the
`How do I...` task index.

## What it does / what it does not

**Does:** parse and build the High Bit Rate Media Transport (HBRMT) payload header that sits between the RTP fixed header and the media payload in an ST 2022-6 datagram: the video source id (`VSID`), frame count, timestamp reference, scrambling, FEC usage, clock frequency, the optional video source format (MAP/FRAME/FRATE/SAMPLE), the optional video timestamp, and the optional header extension. Every field is typed and the header round-trips byte-for-byte. It is checked against a real HBRMT capture.

**Also does:** ST 2022-7 seamless protection switching (`seamless::SeamlessMerger`): a sans-IO merger that takes the RTP datagrams of two or more redundant paths and emits one stream in sequence order, using the first copy of each datagram, waiting on a hole for the path differential of the receiver class (Table 1), matching copies by sequence number and, for windows wider than half the sequence space, by RTP timestamp (Annex A), and reporting every run of packets no path delivered as a typed loss that converts into a `Damage`. It works for any RTP stream §4.5 names (ST 2022-1 to -6, ST 2110, AES67), not only HBRMT. `media-plane`'s `ByteMerge` offers it as `MergePolicy::Hitless2022_7`.

**Does not:** parse the RTP fixed header itself (it uses `rtp-packet`), interpret the SDI media payload (video, embedded audio, VANC/HANC), do ST 2022-5 FEC, or pace the merged output: its timing varies by up to the skew wait while a hole is waited on, and the caller's playout delay covers it.

Typical users: SDI-over-IP monitors, capture analysers, and test tooling for contribution links.

## Standards supported

| Standard | Edition | Scope | Status | Notes |
|---|---|---|---|---|
| SMPTE ST 2022-6 "Transport of High Bit Rate Media Signals over IP Networks (HBRMT)" | 2012 (vendored) | §6.4 High Bit Rate Media Payload Header (fixed 4 bytes, video source format, video timestamp, extension). §6.2/§6.3/§6.5 are transcribed in `docs/` but are RTP framing and opaque media payload | Full for the payload header | Reserved-bit and defined-code policy is documented on `PayloadHeader::validate` |
| SMPTE ST 2022-7 "Seamless Protection Switching of RTP Datagrams" | 2019 (vendored) | §4 definitions, §6 datagram copies, §7 receiver classes (Table 1) and startup `PT`, Annex A timestamp correlation | Full for reception (`seamless`) | The selection method is the implementer's (§7 Note): first copy wins, a hole waits `max_skew`. Tested on two paths derived from a real ffmpeg RTP stream with skew, reordering and both wraps; no public ST 2022-7 capture exists. Spec grounding in `private/specs-verified/smpte/st2022/st2022-7-hitless.md` |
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
- `seamless::SeamlessMerger`: the ST 2022-7 merger, a `broadcast_core::stage::Stage` (`feed((PathId, datagram), now)`, `poll`, `next_deadline`, `on_deadline`, `finish`) generic over the caller's datagram type. `MergeBounds::for_profile(profile, class, stream)` takes `max_skew` from Table 1 (`ReceiverClass::max_path_differential`, `StreamClass::from_payload_bit_rate`) and the packet window from the profile.

### What the merger reports

- `MergeOutput::Lost`: a run of packets no path delivered within the skew wait (or by `finish`), one report per run; it converts into a `Degraded` `MediaUnitDropped` `Damage`.
- `MergeOutput::Damage`, `Informational`: a datagram that is not RTP, and a path whose datagrams fall outside the window (or carry another SSRC), once each time it leaves.
- `MergeOutput::Damage`, `Degraded` `Resynchronised`: nothing arrived inside the window for `max_skew` and a packet outside it did (sender restart, every path cut); the merger gives up what it held and starts again.
- A datagram for a path the merger was not built with is a `MergeError`, not a report.

## Design notes

Zero-copy (`PayloadHeader<'a>` borrows the extension), symmetric `Parse`/`Serialize`, `#![forbid(unsafe_code)]`, no magic numbers, `#[non_exhaustive]` enums.

## Related crates

Depends on `broadcast-core`, `broadcast-common` (wrap arithmetic) and `rtp-packet` (the RTP header and the reorder buffer the merger is built on). `media-plane`'s `ByteMerge` wires the merger into the byte layer. Spec transcriptions are in `private/specs-verified/smpte/st2022/`.

## MSRV and licence

MSRV 1.95.0. Licensed under MIT OR Apache-2.0.
