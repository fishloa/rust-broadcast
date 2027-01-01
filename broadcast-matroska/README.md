# broadcast-matroska

[![crates.io](https://img.shields.io/crates/v/broadcast-matroska.svg)](https://crates.io/crates/broadcast-matroska)
[![docs.rs](https://img.shields.io/docsrs/broadcast-matroska)](https://docs.rs/broadcast-matroska)
[![License](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue.svg)](#licence)
[![MSRV](https://img.shields.io/badge/MSRV-1.95.0-blue.svg)](#msrv)

Reads and writes Matroska and WebM files (EBML, RFC 8794; Matroska, RFC 9559) one Cluster header and one Block at a time, without loading the file.

```toml
[dependencies]
broadcast-matroska = "0.2"
broadcast-core = "0.1"
```

## Quick start

Open a WebM file, list its tracks and read every frame (the path is a file from this repository's `fixtures/`; use your own):

```rust
use std::fs::File;

use broadcast_matroska::driver::{DriverStep, FileReader};
use broadcast_matroska::reader::Mode;
use broadcast_matroska::Limits;

let limits = Limits::for_profile(broadcast_core::Profile::Server).with_max_cues(1_000_000);
let file = File::open("../fixtures/mkv/vp9-opus.webm")?;
let mut driver = FileReader::new(file, Mode::Strict, limits)?;

let mut codecs = Vec::new();
let mut frame = Vec::new();
let mut frames = 0;
loop {
    match driver.step()? {
        DriverStep::Tracks { tracks, .. } => {
            codecs.extend(tracks.iter().map(|track| track.codec_id().to_owned()));
        }
        DriverStep::Block(block) => {
            driver.read_frame(&block, &mut frame)?;
            frames += 1;
        }
        DriverStep::Done => break,
        _ => {}
    }
}
assert_eq!(codecs, ["V_VP9", "A_OPUS"]);
assert!(frames > 0);
# Ok::<(), Box<dyn std::error::Error>>(())
```

## What it does

- Types every element of RFC 9559 (`Segment`, `SeekHead`, `Info`, `Tracks`, `Cluster`, `Cues`, `Chapters`, `Tags`, `Attachments`) and the `SimpleBlock`/`Block` header with all four lacing forms.
- Round-trips: a file read and rewritten comes back byte for byte (encoded widths and child order are kept; an element the crate does not name stays `Unknown` with its id and payload).
- `reader::Reader` is sans-IO (`step`/`supply`); it finds unknown-size `Segment` and `Cluster` boundaries by sibling id, seeks through the Cues, and reports what it skipped as a `Warning`.
- `writer::Writer` emits the EBML header, an unknown-size `Segment`, `SeekHead`, `Info`, `Tracks`, Clusters, `Cues` and the `Info.Duration` patch as `Write` values.
- With `std`, `driver::FileReader` (seekable) and `driver::ForwardReader` (no seeking back) answer the reader's demands.
- Every count, depth and size is checked against the caller's `Limits` first.

Module table: [docs/COVERAGE.md][coverage]. How it is tested: [docs/TESTING.md][testing].

## What it does not do

- It knows element syntax only: no media model, no codec bitstream, no decoding. `transmux` builds those on top.
- It does not mux or demux by itself into a media IR; `transmux::MatroskaDemux` and `MkvMuxStage` do.
- Encrypted content is flagged (`TrackInfo::is_content_encrypted`) but not decrypted.

## Standards

| Standard and edition | What you can use | Read / write | Still missing |
|---|---|---|---|
| RFC 8794 (EBML) | Element ID and size numbers (sections 4 to 6, known and unknown size), the element types (section 7), document structure (section 8), the EBML header and `Void`/`CRC-32` (sections 11.2 and 11.3) | both | none known (not compared with the text) |
| RFC 9559 (Matroska) | Every element of the registry as a typed element (section 5, ids in section 27.1): `Segment`, `SeekHead`, `Info`, `Tracks`, `Cluster`, `Cues`, `Chapters`, `Tags`, `Attachments`; the `SimpleBlock` and `Block` header with all four lacing forms (section 12) | both | an element the crate does not name stays untyped, with its id and bytes |
| RFC 9559 | Reading a file: `Info`, `Tracks` and `Cues`, one Cluster header and one Block at a time, unknown-size `Segment` and `Cluster`, seeking through the Cues | read | `Chapters`, `Tags` and `Attachments` are reported by their byte range and parsed on request; encrypted content is flagged, not decrypted |
| RFC 9559 | Writing a file: EBML header, unknown-size `Segment`, `SeekHead`, `Info`, `Tracks`, Clusters, `Cues` and the `Info.Duration` patch | write | writing `Chapters`, `Tags` and `Attachments` |

By design: no media model and no codec bitstream (`transmux`). Clause citations: [docs/README.md][standards].

## Feature flags

| Feature | Default | Enables | Needs `std` |
|---|---|---|---|
| `std` | yes | The blocking `driver`; forwards `std` to `bytes`, `serde`, `thiserror`, `broadcast-core` | yes |
| `serde` | no | `serde::Serialize` on the element types | no |

Without `std` the crate is `no_std` + `alloc`; `broadcast-matroska` is in the CI bare-metal build list.

## Examples

`dump_elements`, `list_tracks`, `list_samples`, `seek` and `remux`, for example `cargo run -p broadcast-matroska --example list_tracks -- fixtures/mkv/vp9-opus.webm`.

## Related crates

Depends on `broadcast-core`, `bytes` and `thiserror`. Used by `transmux`. [Crate map](https://github.com/fishloa/rust-broadcast/blob/main/docs/CRATES.md).

## MSRV

Rust 1.95.0.

## Licence

MIT OR Apache-2.0, at your option.

[coverage]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-matroska/docs/COVERAGE.md
[standards]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-matroska/docs/README.md
[testing]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-matroska/docs/TESTING.md
