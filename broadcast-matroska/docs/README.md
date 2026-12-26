# broadcast-matroska docs

[broadcast-matroska README](https://github.com/fishloa/rust-broadcast/blob/main/broadcast-matroska/README.md) · [docs.rs](https://docs.rs/broadcast-matroska) · Other pages: [coverage](https://github.com/fishloa/rust-broadcast/blob/main/broadcast-matroska/docs/COVERAGE.md) · [testing](https://github.com/fishloa/rust-broadcast/blob/main/broadcast-matroska/docs/TESTING.md)

- [COVERAGE.md](https://github.com/fishloa/rust-broadcast/blob/main/broadcast-matroska/docs/COVERAGE.md): modules and the elements each holds.
- [TESTING.md](https://github.com/fishloa/rust-broadcast/blob/main/broadcast-matroska/docs/TESTING.md): the round-trip gate and the oracles.

Standards:

- **EBML**: RFC 8794 (`private/specs-verified/ietf/specs/rfc8794_ebml.txt`) —
  §4 VINT, §5 Element ID, §6 Element Data Size, §7 element types, §8 document
  structure, §11.2 the EBML header, §11.3 global elements.
- **Matroska**: RFC 9559 (`private/specs-verified/ietf/specs/rfc9559_matroska.txt`)
  — §5 element definitions, §6 Segment, §11 timestamps, §12 Block structure,
  §27.1 the element-ID registry. The demux-relevant subset is transcribed at
  `private/specs-verified/mpeg/transmux/webm/ebml-matroska.md`.

The standards are transcribed in the private companion repository; nothing is copied into the public tree.
