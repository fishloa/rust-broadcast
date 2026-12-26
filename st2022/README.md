# st2022

[![crates.io](https://img.shields.io/crates/v/st2022.svg)](https://crates.io/crates/st2022)
[![docs.rs](https://docs.rs/st2022/badge.svg)](https://docs.rs/st2022)

SMPTE ST 2022-6 HBRMT (SDI-over-IP) RTP payload header parser and serializer, and the SMPTE ST 2022-7 seamless protection switching merger.
The [crate-root guide](https://docs.rs/st2022) has the quickstart and the
`How do I...` task index.

## Install

```toml
[dependencies]
st2022 = "0.7"
```

## What it does / what it does not

**Does:** parse and build the High Bit Rate Media Transport (HBRMT) payload header that sits between the RTP fixed header and the media payload in an ST 2022-6 datagram: the video source id (`VSID`), frame count, timestamp reference, scrambling, FEC usage, clock frequency, the optional video source format (MAP/FRAME/FRATE/SAMPLE), the optional video timestamp, and the optional header extension. Every field is typed and the header round-trips byte-for-byte. It is checked against a real HBRMT capture.

**Also does:** ST 2022-7 seamless protection switching (`seamless::SeamlessMerger`): a sans-IO merger that takes the RTP datagrams of two or more redundant paths and emits one stream in sequence order, using the first copy of each datagram and waiting on a hole for the path differential of the receiver class (Table 1), with a window of `ceil(PD x R)` packets for a stream of at most `R` packets per second. Each path is placed by its own extended sequence count, and a path is merged only once one of its datagrams has been found identical to the stream's at the same position and no other reading one wrap away fits the same datagram (§6: copies are identical); a leading path whose only match is an alias behind the output also waits for a distinguishing copy; an unresolved alias is reported, so a path lagging by whole wraps of the 16-bit sequence space, whose stale datagrams carry the live sequence numbers, is reported and never merged. The RTP timestamp is not read: the merge does not depend on the frame length, on timestamp jumps, or on the window being narrower than the sequence space. A new stream is adopted only after RFC 3550 §A.1 validation and an outage. Every run of packets no path delivered in time is reported, with its size, as a typed loss that converts into a `Damage`. It works for any RTP stream §4.5 names (ST 2022-1 to -6, ST 2110, AES67), not only HBRMT. `media-plane`'s `ByteMerge` offers it as `MergePolicy::Hitless2022_7`.

The limits, all stated in the module docs:

- A path is usable once it is confirmed, which takes as long as its lag or lead (at most `PD` inside the class; at once for the paths present at startup). Until then its packets fill no hole.
- A path further behind or ahead than the window is no part of the stream, and neither is one whose datagrams are not byte-identical copies.
- The sequence number counts a lost run only up to three quarters of its space: a run of 49 152 packets or more lost on every path at once is counted modulo 65 536, or, when every path was silent long enough to have lost that many, the stream is adopted again as a new one (`Resynchronised`). A silence on *every* path longer than four times `max_skew + max_gap` drops all path counts, so the next packets are validated and adopted with one `Resynchronised`, for every preset and window size. The count is carried by packets that passed RFC 3550 §A.1 validation (two in sequence), so a path delivering only isolated packets, each further apart than the window, does not carry it.
- Every adoption of a stream restarts the ordinals and is reported (`Resynchronised`), including a second one soon after the first: the output is in source order between two reports, never across one. A datagram equal to one emitted in the last wrap of output positions (each packet emitted or reported lost counting one) and within four times `max_skew + max_gap` of its arrival is a late copy (§7) and is dropped, from any path, before or after a resynchronisation. Beyond either bound an identical datagram cannot be told from a sender replaying or restarting with the same sequence numbers (Annex A): once the stream it copies has ended it is adopted as a new stream and reported, never merged into the stream it copies. The memory is two CRC-32s per datagram, not a keyed hash: a sender controlling the payload could forge a repeat of delivered content that is then dropped.

**Does not:** parse the RTP fixed header itself (it uses `rtp-packet`), interpret the SDI media payload (video, embedded audio, VANC/HANC), do ST 2022-5 FEC, or pace the merged output: its timing varies by up to the skew wait while a hole is waited on, and the caller's playout delay covers it.

Typical users: SDI-over-IP monitors, capture analysers, and test tooling for contribution links.

## Standards supported

| Standard | Edition | Scope | Status | Notes |
|---|---|---|---|---|
| SMPTE ST 2022-6 "Transport of High Bit Rate Media Signals over IP Networks (HBRMT)" | 2012 (vendored) | §6.4 High Bit Rate Media Payload Header (fixed 4 bytes, video source format, video timestamp, extension). §6.2/§6.3/§6.5 are transcribed in `docs/` but are RTP framing and opaque media payload | Full for the payload header | Reserved-bit and defined-code policy is documented on `PayloadHeader::validate` |
| SMPTE ST 2022-7 "Seamless Protection Switching of RTP Datagrams" | 2019 (vendored) | §4 definitions, §6 datagram copies, §7 receiver classes (Table 1) and startup `PT`; Annex A's (informative) timestamp correlation is not used, copies are matched by their identity (§6) | Reception (`seamless`), every Table 1 class at any packet rate and frame size | The selection method is the implementer's (§7 Note): first copy wins, a hole waits `max_skew`. Tested on two paths derived from a real ffmpeg RTP stream (with skew to the exact Table 1 edge, reordering and both wraps), a real ffmpeg ST 2110-20 stream, every preset at its packet rate, and synthetic streams checked against the source index each datagram carries: windows wider than half and than the whole sequence space, frames of up to 80 000 packets, an 8K stream at the class A edge, paths lagging by whole wraps, timestamp jumps in both directions, pauses, sender restarts, stray SSRCs and RTCP; no public ST 2022-7 capture exists. Spec grounding in `private/specs-verified/smpte/st2022/st2022-7-hitless.md` |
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
- `seamless::SeamlessMerger`: the ST 2022-7 merger, a `broadcast_core::stage::Stage` (`feed((PathId, datagram), now)`, `poll`, `next_deadline`, `on_deadline`, `finish`) generic over the caller's datagram type. `MergeBounds::for_stream(class, stream, packets_per_second)` takes `max_skew` from Table 1 (`ReceiverClass::max_path_differential`, `StreamClass::from_payload_bit_rate`), sets the window to `ceil(PD x packets_per_second)` and `max_gap` to the longer of `PD` and the packet interval; `MergeBounds::for_profile(profile, class, stream)` does the same at the profile's cited packet rate (`PACKET_RATE_EMBEDDED` 8 000: ST 2110-30 at 125 µs; `PACKET_RATE_DEVICE` 25 646: the fastest SBR stream as ST 2022-2 TS over RTP; `PACKET_RATE_SERVER` and `PACKET_RATE_HEADEND` 270 000: Annex A's 3G ST 2022-6 stream). `MergedPacket::ordinal` and `Loss::ordinal`/`count` number the output; `SeamlessMerger::outage_after` says when another stream may be adopted: `max_skew` plus twice a recent packet gap that never exceeds `MergeBounds::max_gap` and decays in proportion to elapsed time, so a sender's idle between frame bursts stays remembered through the next burst and a restarted sender is adopted at its second packet `max_skew + 2 x max_gap` or more after the old stream's last. `MergeBounds::max_waiting(paths)` is the most packets the merger holds.

### What the merger reports

- `MergeOutput::Lost`: a run of packets no path delivered within the skew wait, before a packet beyond the window needed the room, or by `finish`; one report per run with its count; it converts into a `Degraded` `MediaUnitDropped` `Damage` carrying the run's ordinal and count.
- `MergeOutput::Damage`, `Informational`: a datagram that is not RTP, an RTCP packet sharing the port (RFC 5761), a packet beyond the window that no second packet followed, and (named `RTP path`, once each time the path leaves the stream) a path whose datagrams carry another SSRC, lie further behind than the window, or are not copies of the stream within the window; a path entering trial after startup is reported as `RTP path trial`, and `confirmed_paths()` says which paths are confirmed copies.
- `MergeOutput::Damage`, `Degraded` `Resynchronised`: another stream (new SSRC, sender restart, or this SSRC from a path that is no confirmed copy) passed RFC 3550 §A.1 validation during an outage (no new packet for `outage_after`, or no path left that kept its count); the merger gives up what it held and starts again, and the ordinals restart.
- A datagram for a path the merger was not built with is a `MergeError`, not a report.

## Design notes

Zero-copy (`PayloadHeader<'a>` borrows the extension), symmetric `Parse`/`Serialize`, `#![forbid(unsafe_code)]`, no magic numbers, `#[non_exhaustive]` enums.

## Related crates

Depends on `broadcast-core`, `broadcast-common` (wrap arithmetic and the CRC-32 the merger keeps of delivered datagrams) and `rtp-packet` (the RTP header and the reorder buffer the merger is built on). `media-plane`'s `ByteMerge` wires the merger into the byte layer. Spec transcriptions are in `private/specs-verified/smpte/st2022/`.

## MSRV and licence

MSRV 1.95.0. Licensed under MIT OR Apache-2.0.
