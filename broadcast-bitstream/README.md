# broadcast-bitstream

[![crates.io](https://img.shields.io/crates/v/broadcast-bitstream.svg)](https://crates.io/crates/broadcast-bitstream)
[![docs.rs](https://img.shields.io/docsrs/broadcast-bitstream)](https://docs.rs/broadcast-bitstream)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#licence)
[![MSRV](https://img.shields.io/badge/MSRV-1.95.0-blue.svg)](#msrv)

Reads the facts a muxer or analyser needs from coded video and audio (NAL units, parameter sets, frame headers) and converts Annex B to length-prefixed streams, without decoding any media.

```toml
[dependencies]
broadcast-bitstream = "0.2"
```

## Quick start

Split an Annex B access unit, read its sequence parameter set, and repack
it as the 4-byte length-prefixed form an MP4 sample uses (the SPS and PPS
are the first two NAL units of `fixtures/candidates/h264.annexb`):

```rust
use broadcast_bitstream::rfc6381::rfc6381_avc1;
use broadcast_bitstream::{
    AvcNalUnitType, NalCodec, access_unit_is_keyframe, annexb_to_length_prefixed,
    decode_avc_sps, iter_annexb_nals, length_prefixed_to_annexb, nal_unit_type,
};

let annexb = [
    0x00, 0x00, 0x00, 0x01, 0x67, 0x4D, 0x40, 0x0D, 0xEC, 0xA0, 0xA0, 0xFD, 0x80, 0x88,
    0x00, 0x00, 0x03, 0x00, 0x08, 0x00, 0x00, 0x03, 0x01, 0x90, 0x78, 0xA1, 0x4C, 0xB0,
    0x00, 0x00, 0x00, 0x01, 0x68, 0xEB, 0xE3, 0xCB, 0x20,
    0x00, 0x00, 0x00, 0x01, 0x65, 0x88, 0x84, 0x00,
];

let kinds: Vec<AvcNalUnitType> = iter_annexb_nals(&annexb)
    .filter_map(|nal| nal_unit_type(NalCodec::Avc, nal))
    .map(AvcNalUnitType::from_u8)
    .collect();
assert_eq!(
    kinds,
    [AvcNalUnitType::Sps, AvcNalUnitType::Pps, AvcNalUnitType::CodedSliceIdr]
);
assert!(access_unit_is_keyframe(NalCodec::Avc, &annexb, false));

let sps = iter_annexb_nals(&annexb).next().expect("an SPS");
let info = decode_avc_sps(sps)?;
println!("{}x{}", info.width(), info.height());
let codecs = rfc6381_avc1(info.profile_idc(), info.constraint_flags(), info.level_idc());
assert_eq!(codecs, "avc1.4D400D");

let sample = annexb_to_length_prefixed(&annexb);
assert_eq!(&sample[..4], &[0, 0, 0, 24]);
let back = length_prefixed_to_annexb(&sample)?;
assert_eq!(iter_annexb_nals(&back).count(), 3);
# Ok::<(), broadcast_bitstream::Error>(())
```

## What it does

- Video: H.264, H.265 and H.266 NAL units, sequence parameter sets, H.264 and H.265 slice headers, interlace and HDR facts; AV1 OBUs and headers; VP9 frame headers and superframes; MPEG-2 video sequence headers.
- Audio: AAC (`AudioSpecificConfig`, ADTS), AC-3/E-AC-3, AC-4 (sync frames, the whole table of contents and the `ac4_dsi_v1` record, read and written), DTS core, MPEG-H MHAS, MPEG-1/2/2.5 audio frame headers.
- Stream formats: Annex B scanning and conversion, an incremental access-unit splitter, RFC 6381 codec strings, ATSC A/53 captions, AFD and bar data.
- With feature `isobmff`: `avcC`, `hvcC`, `vvcC` and audio configuration boxes built from parameter sets.
- Damaged input does not stop a splitter: it carries on and records what it skipped as a `ParseFinding`.

The module-by-module list is in [docs/MODULES.md](https://github.com/fishloa/rust-broadcast/blob/main/broadcast-bitstream/docs/MODULES.md). Runnable examples: [docs/EXAMPLES.md](https://github.com/fishloa/rust-broadcast/blob/main/broadcast-bitstream/docs/EXAMPLES.md).

## What it does not do

- It never decodes or encodes samples.
- Most parsers have no serializer. This version is facts-only for those, a recorded exception to the workspace round-trip rule (see [docs/FACTS-ONLY.md](https://github.com/fishloa/rust-broadcast/blob/main/broadcast-bitstream/docs/FACTS-ONLY.md)). `AudioSpecificConfig`, `Hdr10PlusMetadata`, AV1 OBU headers and the VP9 superframe index have byte-exact serializers.
- It does not read containers. Box syntax is `isobmff`; transport streams are `mpeg-ts`.

## Standards

Cited in the module documentation of each parser: ITU-T H.264, H.265, H.266 and H.262; ISO/IEC 14496-3 (AAC), 11172-3 and 13818-3 (MPEG audio), 23008-3 (MHAS); ETSI TS 102 366 (AC-3, E-AC-3), TS 103 190-1 and -2 (AC-4), TS 102 114 (DTS); AOMedia AV1 1.0.0 with Errata 1; VP9 bitstream specification v0.6 (de facto); SMPTE ST 2094-40 (HDR10+); RFC 6381. Editions and clauses per module: [docs/STANDARDS.md](https://github.com/fishloa/rust-broadcast/blob/main/broadcast-bitstream/docs/STANDARDS.md).

## Feature flags

| Feature | Default | Enables |
|---|---|---|
| `std` | yes | Forwards `std` to dependencies; the crate is `no_std` + `alloc` either way |
| `av1`, `vp9` | yes | AV1 and VP9 header facts |
| `h264`, `hevc`, `vvc` | yes | NAL types, SPS decoders, slice headers |
| `aac`, `ac3`, `ac4`, `dts`, `mpegh`, `mpeg-audio` | yes | The audio parsers, one flag each |
| `mpeg2` | yes | MPEG-2 video sequence header and extensions |
| `serde` | no | `Serialize` on spec and field types |
| `isobmff` | no | Codec configuration boxes over `isobmff` (implies `h264`) |

## Related crates

Depends on `broadcast-core`, `thiserror` and `memchr`; optional `serde` and `isobmff`. Used by `transmux` and `container-probe`. [Crate map](https://github.com/fishloa/rust-broadcast/blob/main/docs/CRATES.md).

## MSRV

Rust 1.95.0. `#![no_std]` + `alloc`; the crate is not in the CI bare-metal build list.

## Licence

MIT OR Apache-2.0, at your option.
