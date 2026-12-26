# ISO BMFF, QuickTime and HEIF box reference

[isobmff on docs.rs](https://docs.rs/isobmff) · [README](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/README.md) · [Index](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/BOXES.md) · [Movie, tracks and media information](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/movie-and-tracks.md) · [Sample tables and sample groups](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-tables.md) · [Movie fragments and event messages](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/fragments.md) · [Protection and encryption](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/encryption.md) · [Metadata and user data](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/metadata.md) · [Metadata tracks and timed events](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/metadata-tracks.md) · [Still images and items](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/still-images.md) · [QuickTime](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/quicktime.md) · [Hint tracks, file delivery and streaming formats](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/hint-and-delivery.md) · [Other boxes](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/other-boxes.md) · [Sample entries](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-entries.md) · [Codec configuration records and sample-entry children](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/codec-config.md) · [Sample groups](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-groups.md) · [Identifiers typed as enums](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/identifiers.md) · [What is held but not typed](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/not-typed.md)

What the [`isobmff`](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/README.md) crate types: every box, sample entry, item property, sample group and codec configuration record, with its four-character code, Rust type, fields and standard. Generated from the crate's source; do not edit by hand (`python3 tools/gen-mp4-boxes-doc.py`, checked by `--check` in CI).

<!-- BEGIN GENERATED: mp4-boxes-index (tools/gen-mp4-boxes-doc.py) -->
## Totals

- **1100** four-character codes and identifier values are typed, across 30 MP4 Registration Authority tables (`isobmff::coverage::mp4ra`, each with a proof in `tests/it/mp4ra.rs`).
- **176** registry box types are in `isobmff::coverage::TYPED_BOXES`, each with a parse proof (`tests/it/coverage.rs`).
- **1008** public structs and enums are declared in the crate; **131** of them carry fields or variants and have both a read and a write path.
- 58 typed codes are in no MP4RA table (a vendor or specification-only code); the pages mark each.
- 13 codes are typed from the specification alone, because no real file carrying them was available: `ID32`, `av3a`, `avst`, `ccid`, `cstb`, `cuvv`, `cvru`, `evti`, `g719`, `lrcu`, `suep`, `v3cC`, `wmpi`.

| What | Codes typed | With a named Rust type | Named in a module | Identifier only |
|---|---|---|---|---|
| boxes | 291 | 268 | 23 | 0 |
| QuickTime atoms | 5 | 3 | 2 | 0 |
| user-data atoms | 24 | 17 | 7 | 0 |
| sample entries | 190 | 87 | 103 | 0 |
| sample-entry children | 83 | 79 | 4 | 0 |
| item properties | 64 | 64 | 0 | 0 |
| item types | 25 | 14 | 11 | 0 |
| item references | 20 | 4 | 16 | 0 |
| entity groups | 25 | 8 | 17 | 0 |
| sample groups | 60 | 13 | 0 | 47 |
| brands | 183 | 0 | 0 | 183 |
| handler types | 40 | 0 | 0 | 40 |
| track references | 45 | 0 | 0 | 45 |
| track groups | 5 | 0 | 0 | 5 |
| track selection attributes | 17 | 0 | 0 | 17 |
| key namespaces | 4 | 0 | 0 | 4 |
| schemes | 8 | 0 | 0 | 8 |
| auxiliary information types | 2 | 0 | 0 | 2 |
| colour types | 5 | 0 | 0 | 5 |
| data references | 4 | 0 | 0 | 4 |
| **all** | **1100** | **557** | **183** | **360** |

*With a named Rust type*: the type's own documentation (or `TYPED_BOXES`) names the code. *Named in a module*: the four-CC appears in that module but no type's documentation names it, so no Rust type is claimed. *Identifier only*: a value of a typed enum (brand, handler, scheme, ...) with no structure behind it.

## Pages

| Page | Covers | Rows |
|---|---|---|
| [Movie, tracks and media information](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/movie-and-tracks.md) | Boxes that describe the movie, its tracks, their timing and the media information tree. | 70 |
| [Sample tables and sample groups](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-tables.md) | Boxes that locate, time and group samples; the group entries are on the sample-groups page. | 26 |
| [Movie fragments and event messages](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/fragments.md) | Boxes of fragmented files, segment indexes and in-band events. | 8 |
| [Protection and encryption](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/encryption.md) | Common encryption, protection scheme and DRM-system boxes. | 33 |
| [Metadata and user data](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/metadata.md) | `udta`, `meta`, iTunes-style atoms, GoPro and camera metadata. | 32 |
| [Metadata tracks and timed events](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/metadata-tracks.md) | Boxes of metadata and event tracks. | 13 |
| [Still images and items](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/still-images.md) | HEIF, AVIF, JPEG 2000 and JPEG XL: item boxes, item properties, item types, references and entity groups. | 172 |
| [QuickTime](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/quicktime.md) | Atoms a `.mov` carries. | 13 |
| [Hint tracks, file delivery and streaming formats](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/hint-and-delivery.md) | RTP/MPEG-2 hint tracks, FLUTE file delivery, Smooth, PIFF and DVB file formats. | 50 |
| [Other boxes](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/other-boxes.md) | Boxes in modules that are not grouped above, listed with the module that holds them. | 37 |
| [Sample entries](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-entries.md) | The `stsd` entries: one per codec or timed-data format. | 190 |
| [Codec configuration records and sample-entry children](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/codec-config.md) | Boxes that live inside a sample entry: codec configuration, colour, aspect, bit rate, spatial, 3D. | 83 |
| [Sample groups](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/sample-groups.md) | `grouping_type` values of `sbgp`/`sgpd`. | 60 |
| [Identifiers typed as enums](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/identifiers.md) | Brands, handler types, track references, track groups, track selection attributes, key namespaces, schemes, auxiliary information types, colour types and data references. | 313 |
| [What is held but not typed](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/boxes/not-typed.md) | MP4RA codes the crate does not type, and why. | 532 |

## What "typed" means here

- A box is typed when the crate parses it into a Rust struct whose public fields are the box's syntax elements and writes it back byte for byte. A field marked *(bytes)* is kept as bytes because the standard leaves it to another specification (a codec bitstream, a private payload); a row whose note says *payload kept as bytes* has no typed fields beyond the box header.
- *Read/write*: `read + write` means the type implements `Parse` (or `ParseWith`, or an inherent parse function) and `Serialize` (or an inherent writer); *via parent* means it is read and written as part of the box that contains it.
- *Typed from the specification only*: no real file with the code was found, so the type is checked against the clause and a hand-built box only. The evidence for the other codes is in [`isobmff/docs/COVERAGE.md`](https://github.com/fishloa/rust-broadcast/blob/main/isobmff/docs/COVERAGE.md).
- The Rust type links go to docs.rs at the latest published `isobmff`; a type added since the last release is not there yet.
<!-- END GENERATED: mp4-boxes-index -->
