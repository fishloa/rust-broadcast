# ISO BMFF, QuickTime and HEIF box reference

[isobmff on docs.rs](https://docs.rs/isobmff) · [README][crate-readme] · [Index][index] · [Movie, tracks and media information][movie_and_tracks] · [Sample tables and sample groups][sample_tables] · [Movie fragments and event messages][fragments] · [Protection and encryption][encryption] · [Metadata and user data][metadata] · [Metadata tracks and timed events][metadata_tracks] · [Still images and items][still_images] · [QuickTime][quicktime] · [Hint tracks, file delivery and streaming formats][hint_and_delivery] · [Other boxes][other_boxes] · [Sample entries][sample_entries] · [Codec configuration records and sample-entry children][codec_config] · [Sample groups][sample_groups] · [Identifiers typed as enums][identifiers] · [What is held but not typed][not_typed]

What the [`isobmff`][crate-readme] crate types: every box, sample entry, item property, sample group and codec configuration record, with its four-character code, Rust type, fields and standard. Generated from the crate's source; do not edit by hand (`python3 tools/gen-mp4-boxes-doc.py`, checked by `--check` in CI).

<!-- BEGIN GENERATED: mp4-boxes-index (tools/gen-mp4-boxes-doc.py) -->
## Totals

- **732** four-character codes are *structures*: a Rust type parses and writes the box, entry, property or group, field by field.
- **367** are *identifiers*: a value of a typed enum (a brand, a handler type, a scheme, an item or grouping type) that names something, with no body of its own.
- 1 listed in the coverage tables are *not typed* by anything the generator can find; [the not-typed page][not_typed] says which and why.
- The MP4 Registration Authority publishes 1566 codes in 30 tables. 1034 of those rows are typed by the crate, 155 are not ISOBMFF structures (reserved, removed) and 377 are defined by documents this repository does not hold. 58 more typed codes are in no table (a vendor or specification-only code), and a few codes play two roles (a box that is also a QuickTime atom), so the 1100 entries below are counted per role.
- 176 box types are in `isobmff::coverage::TYPED_BOXES`, each with a parse proof (`tests/it/coverage.rs`): the 167 of ISO/IEC 14496-12:2026, `iods` and the spec-only boxes.
- 13 codes are typed from the specification alone, because no real file carrying them was available: `ID32`, `av3a`, `avst`, `ccid`, `cstb`, `cuvv`, `cvru`, `evti`, `g719`, `lrcu`, `suep`, `v3cC`, `wmpi`.

| What | Entries | Structures | Identifiers | Not typed |
|---|---|---|---|---|
| boxes | 291 | 291 | 0 | 0 |
| QuickTime atoms | 5 | 5 | 0 | 0 |
| user-data atoms | 24 | 24 | 0 | 0 |
| sample entries | 190 | 189 | 0 | 1 |
| sample-entry children | 83 | 83 | 0 | 0 |
| item properties | 64 | 64 | 0 | 0 |
| item types | 25 | 19 | 6 | 0 |
| item references | 20 | 4 | 16 | 0 |
| entity groups | 25 | 9 | 16 | 0 |
| sample groups | 60 | 44 | 16 | 0 |
| brands | 183 | 0 | 183 | 0 |
| handler types | 40 | 0 | 40 | 0 |
| track references | 45 | 0 | 45 | 0 |
| track groups | 5 | 0 | 5 | 0 |
| track selection attributes | 17 | 0 | 17 | 0 |
| key namespaces | 4 | 0 | 4 | 0 |
| schemes | 8 | 0 | 8 | 0 |
| auxiliary information types | 2 | 0 | 2 | 0 |
| colour types | 5 | 0 | 5 | 0 |
| data references | 4 | 0 | 4 | 0 |
| **all** | **1100** | **732** | **367** | **1** |

*Structures* are named by the type that parses them, found from the crate's own sample-entry and box dispatch, its macros and its documentation. *Identifiers* are enum values (a variant of the item-type, grouping-type or reference-type enum, a brand, a handler type) and are listed with the structure that carries them where there is one.

## Pages

| Page | Covers | Rows |
|---|---|---|
| [Movie, tracks and media information][movie_and_tracks] | Boxes that describe the movie, its tracks, their timing and the media information tree. | 70 |
| [Sample tables and sample groups][sample_tables] | Boxes that locate, time and group samples; the group entries are on the sample-groups page. | 26 |
| [Movie fragments and event messages][fragments] | Boxes of fragmented files, segment indexes and in-band events. | 8 |
| [Protection and encryption][encryption] | Common encryption, protection scheme and DRM-system boxes. | 33 |
| [Metadata and user data][metadata] | `udta`, `meta`, iTunes-style atoms, GoPro and camera metadata. | 32 |
| [Metadata tracks and timed events][metadata_tracks] | Boxes of metadata and event tracks. | 13 |
| [Still images and items][still_images] | HEIF, AVIF, JPEG 2000 and JPEG XL: item boxes, item properties, item types, references and entity groups. | 172 |
| [QuickTime][quicktime] | Atoms a `.mov` carries. | 13 |
| [Hint tracks, file delivery and streaming formats][hint_and_delivery] | RTP/MPEG-2 hint tracks, FLUTE file delivery, Smooth, PIFF and DVB file formats. | 49 |
| [Other boxes][other_boxes] | Boxes in modules that are not grouped above, listed with the module that holds them. | 38 |
| [Sample entries][sample_entries] | The `stsd` entries: one per codec or timed-data format. | 189 |
| [Codec configuration records and sample-entry children][codec_config] | Boxes that live inside a sample entry: codec configuration, colour, aspect, bit rate, spatial, 3D. | 83 |
| [Sample groups][sample_groups] | `grouping_type` values of `sbgp`/`sgpd`. | 60 |
| [Identifiers typed as enums][identifiers] | Brands, handler types, track references, track groups, track selection attributes, key namespaces, schemes, auxiliary information types, colour types and data references. | 313 |
| [What is held but not typed][not_typed] | MP4RA codes the crate does not type, and why. | 532 |

## What "typed" means here

- Fields are shown as `name`: Rust type, the type linked where it is one of the crate's. Fields that only carry what an exact round trip needs (reserved bits, `bits`, `trailing` bytes, `order`) come last, in small type, after *round trip*: ignore them when reading a layout. A struct whose fields are private lists its accessors with their return types instead.
- A box is typed when the crate parses it into a Rust struct whose public fields are the box's syntax elements and writes it back byte for byte. A field of type `Vec<u8>` or `&[u8]` is kept as bytes because the standard leaves it to another specification (a codec bitstream, a private payload); a row whose note says *payload kept as bytes* has no typed fields beyond the box header.
- *Read/write*: `read + write` means the type implements `Parse` (or `ParseWith`, or an inherent parse function) and `Serialize` (or an inherent writer); *via parent* means it is read and written as part of the box that contains it.
- *Typed from the specification only*: no real file with the code was found, so the type is checked against the clause and a hand-built box only. The evidence for the other codes is in [`isobmff/docs/COVERAGE.md`](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/COVERAGE.md).
- The Rust type links go to docs.rs at the latest published `isobmff`; a type added since the last release is not there yet.
<!-- END GENERATED: mp4-boxes-index -->

[codec_config]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/codec-config.md
[crate-readme]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/README.md
[encryption]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/encryption.md
[fragments]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/fragments.md
[hint_and_delivery]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/hint-and-delivery.md
[identifiers]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/identifiers.md
[index]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/BOXES.md
[metadata]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/metadata.md
[metadata_tracks]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/metadata-tracks.md
[movie_and_tracks]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/movie-and-tracks.md
[not_typed]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/not-typed.md
[other_boxes]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/other-boxes.md
[quicktime]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/quicktime.md
[sample_entries]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-entries.md
[sample_groups]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-groups.md
[sample_tables]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-tables.md
[still_images]: https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/still-images.md
