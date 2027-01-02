# broadcast-matroska: how the crate is tested

[broadcast-matroska README][crate-readme] · [docs.rs](https://docs.rs/broadcast-matroska) · Other pages: [coverage][coverage] · [standards][standards]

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

[coverage]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-matroska/docs/COVERAGE.md
[crate-readme]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-matroska/README.md
[standards]: https://github.com/fishloa/rust-broadcast/blob/main/broadcast-matroska/docs/README.md
