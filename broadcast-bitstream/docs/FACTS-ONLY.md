# The facts-only exception

[broadcast-bitstream README](https://github.com/fishloa/rust-broadcast/blob/main/broadcast-bitstream/README.md) · [docs.rs](https://docs.rs/broadcast-bitstream) · Other pages: [examples](https://github.com/fishloa/rust-broadcast/blob/main/broadcast-bitstream/docs/EXAMPLES.md) · [modules](https://github.com/fishloa/rust-broadcast/blob/main/broadcast-bitstream/docs/MODULES.md) · [standards](https://github.com/fishloa/rust-broadcast/blob/main/broadcast-bitstream/docs/STANDARDS.md)

This crate is **facts-only in this version**. [CRATE-ACCEPTANCE.md](https://github.com/fishloa/rust-broadcast/blob/main/docs/CRATE-ACCEPTANCE.md) requires
a symmetric serializer and a byte-exact round trip for every parser; here that is
waived for the types that do not already carry one, in writing, in
`CRATE-ACCEPTANCE.md`. Real-fixture parse tests, fuzz targets and the spec-drift
tests are **not** waived.

The roadmap removes the exception type by type: lossless parse plus a writer for
H.264 SPS/PPS, HEVC VPS/SPS/PPS, AC-3/E-AC-3, DTS core, AV1 sequence headers and
MPEG-2 sequence headers, each landing as an additive release.
