# broadcast-matroska

[![license](https://img.shields.io/crates/l/broadcast-matroska.svg)](#license)

EBML (RFC 8794) and Matroska/WebM (RFC 9559) **element syntax** plus the
sans-IO reader and writer over it, `no_std` + `alloc`, depending on
`broadcast-core`, `thiserror` and `bytes` (optional `serde`).

This crate is the element layer below the `transmux` muxing hub: it parses and
serializes the EBML element framing (Element IDs, Element Data Sizes including
the unknown size, the EBML header, `Void` and `CRC-32`), the scalar payload
types, and every Matroska master and leaf element, including the `SimpleBlock`
and `Block` header with all four lacing forms. A piece-at-a-time `Reader`
answers byte demands and yields one Cluster header, one Block or one metadata
unit at a time; a `Writer` emits the EBML header, Tracks, Clusters, Cues and the
`Info.Duration` patch. It never knows the media IR or a codec bitstream.

A file read and rewritten through this crate comes back byte for byte: the
encoded width of every size and integer is preserved, child order is the file's
order, and an element the crate does not name keeps its id and payload.

## Coverage

| Module | Elements |
|---|---|
| `ebml::vint` | Element ID (1–4 octets), Element Data Size (1–8 octets, known and unknown) |
| `ebml::header` | element header, the size-driven element walker |
| `ebml::scalar` | unsigned/signed integer, float (4/8), string, UTF-8, date, binary |
| `ebml::document` | the EBML header (`EBMLVersion`, `DocType`, `DocTypeVersion`, …) |
| `ebml::global` | `Void`, `CRC-32` |
| `matroska::ids` | every Matroska element ID, its EBML type and its parent (RFC 9559 §5, §27.1) |
| `matroska::element` | `Segment`, `SeekHead`/`Seek`, `Info`, `Tracks`/`TrackEntry` (`Video` with `Colour`/`Projection`, `Audio`, `ContentEncodings`), `Cluster`, `Cues`, `Chapters`, `Tags`, `Attachments`, and the rest of the registry |
| `matroska::block` | `SimpleBlock` / `Block` (track VINT, relative timestamp, flags, none/Xiph/EBML/fixed lacing) |
| `matroska::accessors` | typed field accessors (`track_type`, `pixel_width`, `cluster_position`, …) |
| `matroska::statistics`, `matroska::types` | typed tag statistics (`Tag::statistics`, `Tags::statistics_for_track`) and the value types they share |
| `reader::TrackInfo` | per-track codec delay and seek pre-roll in nanoseconds and the `is_content_encrypted` flag beside the codec identity |
| `reader` | sans-IO reader: `step`/`supply`, `Info`/`Tracks`/`Cues`, one Block frame at a time, Cues seeking |
| `writer` | sans-IO writer: EBML header, unknown-size `Segment`, Clusters, Cues, `Info.Duration` patch |
| `driver` | blocking `FileReader`/`ForwardReader` (feature `std`) |
| `limits` | hostile-input caps (`Limits`) for depth, element size, child/track/lace/Cues/Cluster counts and reads |

## Tests

The round-trip gate walks every committed fixture (`fixtures/mkv/*`, six files
across H.264/HEVC, VP8/VP9 and Opus/Vorbis) to the end and re-serializes it
byte for byte, element by element. Differentially, the reader reproduces
`origin/main`'s `transmux::WebmDemux` track/sample counts, timestamps and
sample-byte hashes through both drivers at several supply sizes, and the writer
reproduces `transmux::MkvMuxStage`'s output length and hash byte for byte; both
goldens are recorded with PROVENANCE (`fixtures/mkv/golden/PROVENANCE.md`). The fixtures are genuine ffmpeg `-c copy`
remuxes of committed captures (see `fixtures/mkv/PROVENANCE.md`), so ffmpeg is
the independent oracle for the frame bytes; the element syntax is pinned to the
RFC 9559 transcription loaded from the private repo at test time.

## Install

```toml
[dependencies]
broadcast-matroska = "0.2.0"
```

The default `std` feature links `std` and enables the blocking drivers (it
also forwards `std` to `bytes` and `serde`); without it the crate is `no_std` +
`alloc`. The optional `serde` feature derives `serde::Serialize` on the element
types.

## Spec citations

- **EBML**: RFC 8794 (`private/specs-verified/ietf/specs/rfc8794_ebml.txt`) —
  §4 VINT, §5 Element ID, §6 Element Data Size, §7 element types, §8 document
  structure, §11.2 the EBML header, §11.3 global elements.
- **Matroska**: RFC 9559 (`private/specs-verified/ietf/specs/rfc9559_matroska.txt`)
  — §5 element definitions, §6 Segment, §11 timestamps, §12 Block structure,
  §27.1 the element-ID registry. The demux-relevant subset is transcribed at
  `private/specs-verified/mpeg/transmux/webm/ebml-matroska.md`.

## Examples

```text
cargo run -p broadcast-matroska --example dump_elements -- fixtures/mkv/vp9-opus.webm
cargo run -p broadcast-matroska --example list_tracks -- fixtures/mkv/vp9-opus.webm
cargo run -p broadcast-matroska --example list_samples -- fixtures/mkv/vp9-opus.webm
cargo run -p broadcast-matroska --example seek -- fixtures/mkv/vp9-opus.webm
cargo run -p broadcast-matroska --example remux -- fixtures/mkv/vp9-opus.webm out.mkv
```

The reader and writer are sans-IO and `no_std` + `alloc`: the caller feeds
structure bytes and receives byte ranges, so neither ever holds the file. The
`std` feature adds the blocking drivers and links `std`.

## License

MIT OR Apache-2.0.
