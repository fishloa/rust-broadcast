# mpeg-ps

[![Crates.io](https://img.shields.io/crates/v/mpeg-ps.svg)](https://crates.io/crates/mpeg-ps)
[![docs.rs](https://img.shields.io/docsrs/mpeg-ps)](https://docs.rs/mpeg-ps)

**MPEG-2 Program Stream framing: pack header, system header, program stream map, with PES parsed through `mpeg-pes`.**

## What it does / what it does not

Program Streams are the `.mpg` / `.vob` / DVD container: a sequence of *packs*,
each opened by a pack header (42-bit SCR + `program_mux_rate`), optionally
carrying a system header and a program stream map (PSM), followed by PES
packets. This crate parses and serializes that framing and hands each PES
packet to `mpeg-pes`. It is for demuxers, analyzers and container-detection
code.

It does not decode the elementary streams, does not mux a Program Stream from
scratch (it round-trips parsed structures), and does not support MPEG-1 System
Streams: an ISO/IEC 11172-1 pack (`'0010'` prefix) is recognised and rejected
with `Error::Mpeg1NotSupported`, never mis-parsed as corrupt data.

## Standards supported

What you can use of each standard, what is still missing from that part, and whether it is read or written.

| Standard and edition | What you can use | Read / write | Still missing |
|---|---|---|---|
| ITU-T H.222.0 / ISO/IEC 13818-1 (08/2023) | Pack header with the 42-bit SCR and mux rate (§2.5.3.3), system header with the per-stream P-STD buffer bounds (Table 2-40), `MPEG_program_end_code` | both | none known (not compared with the text) |
| ITU-T H.222.0 / ISO/IEC 13818-1 (08/2023) | Program Stream Map: version, stream types, elementary stream ids, `CRC_32` (§2.5.4, Table 2-41) | both | The descriptors (`program_stream_info` and per stream) are framed and kept as bytes, not typed (crate `dvb-si` types them) |
| ITU-T H.222.0 / ISO/IEC 13818-1 (08/2023) | Cut a stream into packs and PES packets, from a whole buffer or fed in pieces (`PsScanner`), resynchronising after damage | read | none known (not compared with the text) |
| DVD-Video `private_stream_1` substream header (de facto, no standard; two public descriptions and real files) | Substream kind (subpicture, AC-3, DTS, LPCM), frame header count, first access unit pointer, the LPCM parameter bytes; the payloads are not decoded | both | none known (not compared with the text) |

Not there at all: the Program Stream Directory; MPEG-1 System Streams (ISO/IEC 11172-1, text not held): an MPEG-1 pack is recognised and refused with `Error::Mpeg1NotSupported`.

By design: no elementary stream decoding, no muxing of a Program Stream from scratch.

## Feature flags

| Feature | Default | What it enables |
|---|---|---|
| `std` | yes | Links `std`; off gives `#![no_std]` + `alloc` |
| `serde` | no | `serde::Serialize` derives on the public types |

### Streaming

`mpeg_ps::PsScanner` is the sans-IO sibling of `program_stream::scan_packs`:
feed it bytes as they arrive and poll one structural unit at a time (a pack
header, a system header, a program stream map, or a complete PES packet). It
holds at most one incomplete unit, bounds a PES at the caller-supplied
`PsLimits::max_pes_bytes` (a plain literal; `MAX_PES_BYTES` names the 16-bit
PES maximum), and resynchronises on the next `pack_start_code` after damage,
reporting the skipped byte count.

```rust
use mpeg_ps::{PsEvent, PsLimits, PsScanner};

let bytes = [0x00, 0x00, 0x01, 0xB9];
let mut scanner = PsScanner::new(PsLimits::for_profile(broadcast_core::Profile::Server)
    .with_max_pes_bytes(mpeg_ps::MAX_PES_BYTES));
scanner.feed(&bytes);
while let Ok(Some(event)) = scanner.poll() {
    if let PsEvent::Pes { stream_id, packet } = event {
        println!("PES stream_id {stream_id:#04X}, {} bytes", packet.len());
    }
}
scanner.finish();
```

```toml
[dependencies]
mpeg-ps = "0.12"
```

## Quick start

```rust
use broadcast_core::Parse;
use mpeg_ps::{PackHeader, PsEvent, PsLimits, PsScanner};
use std::io::Read;

// A minimal pack header: start_code 0x000001BA, SCR = 0, mux_rate = 3, no stuffing.
let bytes = [
    0x00, 0x00, 0x01, 0xBA,
    0x44, 0x00, 0x04, 0x00, 0x04, 0x01,
    0x00, 0x00, 0x0F, 0x00,
];
let h = PackHeader::parse(&bytes)?;
assert_eq!(h.program_mux_rate, 3);
assert_eq!(h.scr.ticks(), 0);

// Walk a real capture (committed fixture; path is relative to the crate root),
// streamed in 64 KiB reads: the scanner holds at most one PES packet.
let mut file = std::fs::File::open("../fixtures/ps/ffmpeg-mpeg2-ps.mpg").unwrap();
let mut scanner = PsScanner::new(PsLimits::for_profile(broadcast_core::Profile::Server));
let mut chunk = vec![0u8; 64 << 10];
let (mut packs, mut pes_packets, mut resyncs) = (0, 0, 0);
loop {
    let read = file.read(&mut chunk).unwrap();
    if read == 0 {
        scanner.finish();
    } else {
        scanner.feed(&chunk[..read]);
    }
    while let Some(event) = scanner.poll()? {
        match event {
            PsEvent::Pack(pack) => {
                let _ = pack.scr.ticks();
                packs += 1;
            }
            PsEvent::Pes { .. } => pes_packets += 1,
            PsEvent::Resync { .. } => resyncs += 1,
            _ => {}
        }
    }
    if read == 0 {
        break;
    }
}
assert!(packs > 0 && pes_packets > 0);
assert_eq!(resyncs, 0);
# Ok::<(), mpeg_ps::Error>(())
```

`PsScanner` is the streaming walker. `program_stream::scan_packs` is its whole-buffer sibling for a
slice already in memory (one pack, a test vector). It returns a `PackScan`:
every pack that parsed (`packs`), every span it had to skip together with the
error (`skipped`, resynchronising on the next `pack_start_code`), and the
`remaining` tail; a damaged pack never discards the packs parsed before it.

Examples: `cargo run -p mpeg-ps --example parse_pack_header` and
`--example walk_ps`.

## What is implemented

| Area | Public API |
|---|---|
| Pack header | `PackHeader<'a>` (`Parse`/`Serialize`; `header_len`), `Scr` (42-bit @ 27 MHz; `ticks`, `seconds`), `PACK_START_CODE` |
| System header | `SystemHeader` (`rate_bound`, `audio_bound`, `video_bound`, lock/CSPS/fixed flags, `reserved_bits`; `Parse`/`Serialize`), `StdBufferBound`, `SYSTEM_HEADER_START_CODE` |
| Program stream map | `ProgramStreamMap<'a>` (`version`, `current_next_indicator`, `reserved_flag`, `reserved_bits`, `program_stream_info`, `elementary_stream_map: Vec<EsMapEntry>`, `crc`), `EsMapEntry<'a>`, `MAP_STREAM_ID` |
| Stream walking | `program_stream::{Pack, parse_pack, scan_packs, PackScan, SkippedRegion}` (one walker: `scan_packs` keeps every pack that parsed and reports each span it had to skip); `Pack` holds the pack header, optional system header, optional PSM and `pes_packets: Vec<mpeg_pes::PesPacket>` |
| Sans-IO scanning | `PsScanner::new(PsLimits)`, `PsEvent`, `PsLimits` (a plain literal holding the caller's `max_pes_bytes`), `MAX_PES_BYTES` (the 16-bit PES maximum) |
| DVD `private_stream_1` | `PrivateStream1Header`, `SubstreamId`, `private_stream::{LpcmParameters, LpcmQuantization, LpcmSampleFrequency, LpcmDynamicRange}`, byte-exact `Parse`/`Serialize` for the substream header |
| Constants / errors | `PROGRAM_END_CODE` (`PACKET_START_CODE_PREFIX` is defined in and imported from `mpeg-pes`, not re-exported here), `Error`, `Result` |

## Design notes

- **Zero-copy, symmetric.** Parsed types borrow the input and implement
  `Parse` + `Serialize`; serialize -> parse is the identity for the stream
  loop (invalid combinations are `Error::InvalidField`, not silently
  re-encoded differently).
- **Checked widths.** Every bit-field (SCR base/extension, `rate_bound`,
  `audio_bound`, `video_bound`, P-STD buffer size, `stream_id_extension`) is
  written with a checked `fit_bits` and returns `FieldOverflow` rather than
  masking.
- **Resynchronising scan.** `scan_packs` walks the whole stream and reports a
  skipped region instead of failing, so one damaged pack costs one span.
- `no_std` + `alloc`, `#![warn(missing_docs)]`.

## Related crates

Depends on `broadcast-common`, `broadcast-core`, `mpeg-pes`, `mpeg-ts` and `thiserror` (optional `serde`). Used by `container-probe` (to
recognise Program Streams) and `transmux` (PS demux). The TS counterpart is
`mpeg-ts`.

MSRV 1.95.0. Licensed under MIT OR Apache-2.0.
