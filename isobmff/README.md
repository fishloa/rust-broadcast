# isobmff

ISO/IEC 14496-12:2026 ISO Base Media File Format box syntax. `no_std` + `alloc`,
depends on `broadcast-core` and `thiserror` (optional `serde`), and sits below
the `transmux` container hub: box headers, sample tables, fragments, CENC
protection, DASH `emsg`, still images and QuickTime atoms, never a media IR or
codec bitstream.

## What is typed

<!-- BEGIN GENERATED: mp4-boxes-readme (tools/gen-mp4-boxes-doc.py) -->
**700** four-character codes are typed as structures (a Rust type parses and writes the box field by field) and **399** as identifiers (values of a typed enum: brands, handler types, item and grouping types). 1 listed in the coverage tables are not typed by anything. Of the 1566 codes the MP4 Registration Authority publishes, 1034 are typed, 155 are not ISOBMFF structures and 377 are defined by documents this repository does not hold; 58 typed codes are in no registry table. A field kept as bytes is shown with its type. Rust type, fields and standard clause for each code, generated from the source: [BOXES.md](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/BOXES.md).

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

## Quickstart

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

Every type implements the workspace `Parse` / `Serialize` pair, so a parse →
serialize round-trip is byte-identical.

## Coverage and evidence

Typed-box registry, MP4RA partitions, tier evidence and unregistered codes:
[isobmff/docs/COVERAGE.md](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/COVERAGE.md). Codes marked *spec-only* are typed from a
held final specification alone, with no real file available to verify them against.

## Spec citations

- Box / FullBox: ISO/IEC 14496-12:2026 §4.2; box order §7.3.4.
- CENC: ISO/IEC 23001-7 and ISO/IEC 23001-7:2016/Amd 1:2019 for multi-key `senc`.
- `emsg`: ISO/IEC 23009-1 §5.10.3.3; DASH-IF IOP Part 10 §6.1.
- Item layer: ISO/IEC 14496-12:2026 §8.11/§8.15; ISO/IEC 23008-12:2025 clauses 6, 7, 8, 10 and 11 with Amendment 1; AVIF v1.2.0.

