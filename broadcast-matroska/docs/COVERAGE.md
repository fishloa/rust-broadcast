# broadcast-matroska: coverage by module

[broadcast-matroska README][crate-readme] · [docs.rs](https://docs.rs/broadcast-matroska) · Other pages: [standards][standards] · [testing][testing]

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

[crate-readme]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-matroska/README.md
[standards]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-matroska/docs/README.md
[testing]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-matroska/docs/TESTING.md
