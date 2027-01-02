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
**732** four-character codes are typed as structures (a Rust type parses and writes the box field by field) and **367** as identifiers (values of a typed enum: brands, handler types, item and grouping types). 1 listed in the coverage tables are not typed by anything. Of the 1566 codes the MP4 Registration Authority publishes, 1034 are typed, 155 are not ISOBMFF structures and 377 are defined by documents this repository does not hold; 58 typed codes are in no registry table. A field kept as bytes is shown with its type. Rust type, fields and standard clause for each code, generated from the source: [BOXES.md][index].

| Area | Codes | Fields, types, standards |
|---|---|---|
| Movie, tracks and media information | 70 | [boxes/movie-and-tracks.md][movie_and_tracks] |
| Sample tables and sample groups | 26 | [boxes/sample-tables.md][sample_tables] |
| Movie fragments and event messages | 8 | [boxes/fragments.md][fragments] |
| Protection and encryption | 33 | [boxes/encryption.md][encryption] |
| Metadata and user data | 32 | [boxes/metadata.md][metadata] |
| Metadata tracks and timed events | 13 | [boxes/metadata-tracks.md][metadata_tracks] |
| Still images and items | 172 | [boxes/still-images.md][still_images] |
| QuickTime | 13 | [boxes/quicktime.md][quicktime] |
| Hint tracks, file delivery and streaming formats | 49 | [boxes/hint-and-delivery.md][hint_and_delivery] |
| Other boxes | 38 | [boxes/other-boxes.md][other_boxes] |
| Sample entries | 189 | [boxes/sample-entries.md][sample_entries] |
| Codec configuration records and sample-entry children | 83 | [boxes/codec-config.md][codec_config] |
| Sample groups | 60 | [boxes/sample-groups.md][sample_groups] |
| Identifiers typed as enums | 313 | [boxes/identifiers.md][identifiers] |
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

| Standard and edition | What you can use | Read / write | Still missing |
|---|---|---|---|
| ISO/IEC 14496-12:2026 (ISOBMFF) | Every box type of the registry as a typed box (sections 4.2, 7.3.4, 8.11, 8.15: movie, track, sample table, fragments, items, sample group boxes, `emsg`), a streaming reader, and progressive and fragmented writers. Eight boxes of other specifications are typed from the text alone, no real file (listed in COVERAGE.md) | both | none known (not compared with the text) |
| ISO/IEC 14496-12:2026, clause 10 | Sample group descriptions: `roll`, `prol`, `rap `, `tele`, `sap `, `edrp`, `alst`, `it35`, `esgh` and `rash` field by field; the `prsl` preselection entity group | both | none known (not compared with the text) |
| ISO/IEC 14496-14:2003 | `iods` | both | the rest of the standard |
| ISO/IEC 14496-15:2017 | Configuration boxes `avcC`, `hvcC`, `vvcC` and the visual and audio sample entries that carry them | both | the 2022 and 2024 editions (not held); `vvcC` rests on GPAC and FFmpeg output and MPEG conformance files, not on the edition |
| ISO/IEC 14496-30:2018 | `stpp`, `wvtt` with `vttC`, `vttc`, `vtte`, `vtta`, `payl`, `sttg`, `iden`, checked against MPEG conformance files and GPAC | both | `vlab` is kept as bytes (one source); text not held, clause numbers from previews |
| ISO/IEC 23001-7 (edition not recorded; Amd 1:2019 for multi-key `senc`) | CENC boxes: `senc`, `saiz`, `saio`, `tenc`, `pssh`, `seig`, `ienc`, and the sample-offset resolver | both | by design: no cipher (in `transmux`); base text not held |
| ISO/IEC 23009-1:2026, section 5.10.3.3 | The `emsg` box, versions 0 and 1 | both | none known (not compared with the text) |
| ISO/IEC 23008-12:2025 with Amd 1, AVIF v1.2.0 | Still images: items (`iloc`, `iinf`, `iref`, `iprp`), properties, grids, overlays, derived images, groups, brands, regions, image sequences, an item reader and writer | both | only clauses 6, 7, 8, 10 and 11 are covered |
| ISO/IEC 23000-22 (MIAF; text not held) | The MIAF brand codes | names | MIAF constraints are not checked |
| ISO/IEC 23090-10 (V3C; text not held) | The V3C codes from the MP4RA tables | names | V3C boxes, entries and properties |
| ISO/IEC 23001-17:2024 (text not held; single-source on GPAC 26.07) | `uncv`, `cmpd`, `uncC`, `cpal`, `cpat`, `sbpm`, `cloc`, `fpac` | both | the other 23001-17 boxes |
| ISO/IEC 18181-2 (JPEG XL container; text not held, libjxl and `cjxl` 0.12.0) | `JXL `, `jxll`, `jxlc`, `jxlp` with codestream reassembly, `jxli`, `jbrd`, `brob`, `Exif` | both | `jhgm`, `jumb`, `jxpl`; the codestream stays bytes |
| ITU-T T.815 (06/2021), JPEG 2000 in HEIF | `j2kH`, `j2kL`, `j2kP`, `j2ki`, the `j2k1` item and brands | both | the 03/2025 edition (not held); `j2kL`, `j2kP`, `cmap`/`pclr` and `lsel` rest on hand-built values |
| Google CAMM (page of 2025-08-28) | The `camm` entry and packet types 0 to 7 | both | types 0, 1 and 4 rest on the page alone; `gps_fix_type` width is read after one writer |
| QuickTime atoms and GoPro GPMF (`udta`, `meta`) | Typed `udta` and `meta` metadata and the QuickTime atoms of a `.mov`; `GPMF` telemetry with `FIRM`, `LENS`, `CAME`, `MUID` | both | no edition recorded; MP4RA codes not held are listed in COVERAGE.md |

By design: box syntax only, no codec bitstream and no decryption.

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

[codec_config]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/codec-config.md
[encryption]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/encryption.md
[fragments]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/fragments.md
[hint_and_delivery]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/hint-and-delivery.md
[identifiers]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/identifiers.md
[index]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/BOXES.md
[metadata]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/metadata.md
[metadata_tracks]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/metadata-tracks.md
[movie_and_tracks]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/movie-and-tracks.md
[other_boxes]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/other-boxes.md
[quicktime]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/quicktime.md
[sample_entries]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-entries.md
[sample_groups]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-groups.md
[sample_tables]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-tables.md
[still_images]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/still-images.md
