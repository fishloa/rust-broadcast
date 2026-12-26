# isobmff

[![crates.io](https://img.shields.io/crates/v/isobmff.svg)](https://crates.io/crates/isobmff)
[![docs.rs](https://img.shields.io/docsrs/isobmff)](https://docs.rs/isobmff)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#licence)
[![MSRV](https://img.shields.io/badge/MSRV-1.95.0-blue.svg)](#msrv)

Reads and writes the boxes of MP4, fragmented MP4 (CMAF), HEIF/AVIF still images and QuickTime files (ISO/IEC 14496-12:2026, the ISO Base Media File Format), and reads sample data from them through a reader that does no I/O of its own.

```toml
[dependencies]
isobmff = "0.2"
broadcast-core = "0.1"
```

## Quick start

Build an `ftyp` box, write it, parse it back and walk top-level boxes:

```rust
use broadcast_core::Serialize;
use isobmff::{BoxIter, Error};
use isobmff::segments::FileTypeBox;

let ftyp = FileTypeBox {
    major_brand: *b"iso5",
    minor_version: 0,
    compatible_brands: vec![*b"iso5", *b"iso6"],
};
let mut bytes = vec![0u8; ftyp.serialized_len()];
ftyp.serialize_into(&mut bytes)?;
assert_eq!(FileTypeBox::parse_box(&bytes)?, ftyp);
for item in BoxIter::new(&bytes) {
    assert!(item?.header.box_type.is(b"ftyp"));
}
# Ok::<(), Error>(())
```

## What is typed

<!-- BEGIN GENERATED: mp4-boxes-readme (tools/gen-mp4-boxes-doc.py) -->
**709** four-character codes are typed as structures (a Rust type parses and writes the box field by field) and **390** as identifiers (values of a typed enum: brands, handler types, item and grouping types). 1 listed in the coverage tables are not typed by anything. Of the 1566 codes the MP4 Registration Authority publishes, 1034 are typed, 155 are not ISOBMFF structures and 377 are defined by documents this repository does not hold; 58 typed codes are in no registry table. A field kept as bytes is shown with its type. Rust type, fields and standard clause for each code, generated from the source: [BOXES.md](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/BOXES.md).

| Area | Codes | Fields, types, standards |
|---|---|---|
| Movie, tracks and media information | 70 | [boxes/movie-and-tracks.md](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/movie-and-tracks.md) |
| Sample tables and sample groups | 26 | [boxes/sample-tables.md](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-tables.md) |
| Movie fragments and event messages | 8 | [boxes/fragments.md](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/fragments.md) |
| Protection and encryption | 33 | [boxes/encryption.md](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/encryption.md) |
| Metadata and user data | 32 | [boxes/metadata.md](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/metadata.md) |
| Metadata tracks and timed events | 13 | [boxes/metadata-tracks.md](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/metadata-tracks.md) |
| Still images and items | 172 | [boxes/still-images.md](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/still-images.md) |
| QuickTime | 13 | [boxes/quicktime.md](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/quicktime.md) |
| Hint tracks, file delivery and streaming formats | 49 | [boxes/hint-and-delivery.md](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/hint-and-delivery.md) |
| Other boxes | 38 | [boxes/other-boxes.md](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/other-boxes.md) |
| Sample entries | 189 | [boxes/sample-entries.md](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-entries.md) |
| Codec configuration records and sample-entry children | 83 | [boxes/codec-config.md](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/codec-config.md) |
| Sample groups | 60 | [boxes/sample-groups.md](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-groups.md) |
| Identifiers typed as enums | 313 | [boxes/identifiers.md](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/identifiers.md) |
<!-- END GENERATED: mp4-boxes-readme -->

## What it does

- Box syntax: headers (64-bit sizes, `uuid` types), the sample-table and timing boxes, movie fragments, codec configuration records (`avcC`, `hvcC`, `vvcC`, `av1C`, `esds`, `dac3`, `dec3`, `dac4`, `dOps` and others), every visual, audio and subtitle sample entry, CENC box syntax, DASH `emsg`, typed `udta` and `meta`, and QuickTime atoms.
- Still images: the item layer (`iloc`, `iinf`, `iref`, `iprp`) and image properties, read by `item_reader::ItemReader` and written by `item_writer::ItemWriter`.
- `reader::Reader` is a sans-IO state machine (`step` and `supply`); `driver` (feature `std`) answers it over `Read + Seek` and `Read`; `plan` indexes samples; `writer::Writer` writes fragmented, progressive and hybrid files.
- Best effort by default: what the reader skips is reported as `Damage`, and `Mode::Strict` is the validator's opt-in.
- `registry::BoxRegistry` lets an outside crate type its own box without editing this one.
- Every type implements `Parse` and `Serialize`, and parse then serialize is byte-identical.

## How do I...

- Walk top-level boxes: `BoxIter`; `examples/parse_boxes.rs`.
- List tracks and sample counts: `driver::FileReader`; `examples/list_samples.rs`.
- Read samples without I/O: `reader::Reader`; no example yet.
- Build a sample index: `plan::SamplePlan`; no example yet. Build a plan from descriptors: `plan::PlanBuilder`; `examples/write_progressive.rs`.
- Write fragmented media: `writer::Writer::fragmented`; `examples/write_fragmented.rs`.
- Write progressive MP4: `writer::Writer::progressive`; `examples/write_progressive.rs`.
- Read or write DASH `emsg`: `emsg::EmsgBox`; `examples/parse_emsg.rs`, `examples/build_emsg.rs`.
- Read HEIF/AVIF still images: `item_reader::ItemReader`; `examples/heif_info.rs`.
- Read a JPEG XL container and join its `jxlp` codestream: `jxl::JxlFile`; `examples/jxl_info.rs`.
- Read a JPEG 2000 HEIF item or image sequence: `j2k::J2kHeaderBox`, `j2k::J2kSampleEntry`; `examples/j2k_info.rs`.
- Read a CAMM camera-motion track: `camm::CammSample`; `examples/camm_info.rs`.
- Build a still-image file: `item_writer::ItemWriter`; `examples/build_avif.rs`.
- Read metadata: `metadata::Metadata`; `examples/read_tags.rs`.
- Register a private box: `registry::BoxRegistry`; no example yet.
- Read a file's samples with blocking drivers: `driver::FileReader`; `examples/list_samples.rs`.


## What it does not do

- It knows box syntax only: no media IR and no codec bitstream. Samples are opaque bytes. Codec parsing is `broadcast-bitstream`; the media model and muxing are `transmux`.
- It does not decrypt. The CENC box syntax and the sample-offset resolver are here; the cipher is in `transmux`.
- Some box codes are typed from a final specification alone, with no real file to check them against; they are marked *spec-only* in [docs/COVERAGE.md](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/COVERAGE.md).

## Standards

| Standard | Edition | Scope | Status |
|---|---|---|---|
| ISO/IEC 14496-12:2026 (ISOBMFF) | 2026 | §4.2 boxes, §7.3.4 order, §8.11 and §8.15 items, §8.15.4.1 preselection, §10.2 to §10.13 sample group description entries; the typed-box registry | Full for the registry's box types (the registry test pins them); see COVERAGE.md |
| ISO/IEC 23001-7 (CENC) | with Amd 1:2019 for multi-key `senc` | Box syntax | Typed-opaque: no cipher |
| ISO/IEC 23009-1 | as cited in the module | §5.10.3.3 `emsg` | Partial: the `emsg` box only |
| ISO/IEC 23008-12 with Amd 1, AVIF | 2025; v1.2.0 | Item layer and properties | Partial |

Registry counts, MP4RA partitions and evidence tables: [docs/COVERAGE.md](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/COVERAGE.md).

## Feature flags

| Feature | Default | Enables | Needs `std` |
|---|---|---|---|
| `std` | yes | The blocking `driver` and `std` on dependencies; without it the crate is `no_std` + `alloc` | yes |
| `serde` | no | `serde::Serialize` on the box types | no |
| `scan-counters` | no | Test instrumentation: a per-thread counter of `frag_offsets::mdat_ranges` calls | implies `std` |

## Related crates

Depends on `broadcast-core` and `thiserror`. Used by `transmux`, `broadcast-bitstream` (its `isobmff` flag) and `isobmff-tokio` (async driver). [Crate map](https://github.com/fishloa/rust-broadcast/blob/main/docs/CRATES.md).

## MSRV

Rust 1.95.0. In the CI bare-metal (`no_std`) build list.

## Licence

MIT OR Apache-2.0, at your option.
