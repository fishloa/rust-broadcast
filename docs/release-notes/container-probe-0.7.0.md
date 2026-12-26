# container-probe 0.7.0

_Released 2026-12-04._

`container-probe` 0.7.0 follows `container-probe` 0.6.0 and is breaking. It now uses the workspace's single ADTS and MPEG audio frame-header parsers from `broadcast-bitstream`, and the read-more loop has a caller-supplied prefix ceiling so a hostile ID3 size cannot ask for hundreds of MiB. Identification scoring, the M2TS lattice search and the prober's verdict vocabulary are unchanged.

## Highlights

- `probe_within(data, budget, max_prefix)` is `probe_with_budget` with a ceiling: it answers `Unknown` when `need_at_least` passes `max_prefix`. The README read-more loop uses it (#4350).
- `BRAND_LEN` is public: the byte length of an ISO/IEC 14496-12 major brand, already the type of `Detail::Isobmff`'s `major_brand` field. It is no longer re-exported from `isobmff`.
- The ADTS and MPEG audio header parsers come from `broadcast_bitstream` (features `aac` and `mpeg-audio`): `parse_adts_header` and `MpegAudioFrameHeader::parse` are the workspace's one copy, so a probe cannot disagree with a demuxer about a frame header.
- The chain walk, evidence scores and the synthetic fixture builder stay here; the drift guard pins the 192-byte M2TS and 204-byte Reed-Solomon strides against `mpeg_ts::resync` as well as the sync byte and 188-byte packet (#4247).
- Four-character codes use `broadcast_core::wire::FOURCC_LEN`; the crate's private copy is gone. Every wire field is read and written through the checked `broadcast_core::wire` family, with accepted input and errors unchanged.

```rust
use container_probe::{probe_within, DEFAULT_BUDGET};

let verdict = probe_within(&prefix, DEFAULT_BUDGET, max_prefix);
```

## Breaking changes and migration

- `BRAND_LEN` is imported from `container_probe`, not re-exported through `isobmff` (see `docs/history/MIGRATION-2026-12.md` section 5).
- `broadcast-bitstream` (features `aac` + `mpeg-audio`) is a second runtime dependency. A probe that only needs a container verdict now links those parsers as well; the chain walk, scoring, ID3v2 skip and fixture builder stay here.
- `Parse`, `Serialize` and the rest of the wire contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) come from `broadcast_core`; use `use broadcast_core::{Parse, Serialize};` for this crate's types.

## Fixed

- **MP3 frame length**: the `padding_bit` is bit 1 of the header's third byte, not of the fourth (whose bit 1 is the low bit of `emphasis`). Sharing the workspace parser corrects the length, so a frame whose `emphasis` is 2 or 3 no longer gains a spurious byte.

## Full changelog

### Breaking

- `BRAND_LEN` is no longer re-exported from `isobmff`: import it from there.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- `broadcast-bitstream` (features `aac` + `mpeg-audio`) is a second runtime
  dependency: the ADTS and MPEG audio header parsers are the workspace's one
  copy (`broadcast_bitstream::aac_asc::parse_adts_header` and
  `broadcast_bitstream::mpeg_audio::MpegAudioFrameHeader::parse`) instead of
  this crate's own. The chain walk, the scoring, the ID3v2 skip and the
  synthetic fixture builder stay. A probe that only needs a container verdict
  now links the parsers as well.

### Added

- `probe_within(data, budget, max_prefix)`: `probe_with_budget` that answers `Unknown` when `need_at_least` passes the caller's `max_prefix`, so a header (an ID3 size field) cannot make the documented read-more loop read hundreds of MiB. The README loop uses it (#4350).
- `BRAND_LEN`: the byte length of an ISO/IEC 14496-12 major brand, already the type of `Detail::Isobmff`'s `major_brand` field, is now public so callers can name it.

### Changed

- Every wire field is read (and written) through the checked
  `broadcast_core::wire` family (`Reader`, `Writer`, `field`) instead of the
  panicking `*_at` readers; accepted input and error values are
  unchanged (owner decision Q5).
- The drift guard pins the M2TS (192) and Reed-Solomon (204) strides to `mpeg_ts::resync` as well as the sync byte and 188-byte packet; the constants stay private because `mpeg-ts` would be a new runtime dependency (#4247).
- The four-character-code width is `broadcast_core::wire::FOURCC_LEN` (the crate-private copy is gone).

### Fixed

- MP3 frame length: the `padding_bit` is bit 1 of the header's third byte, not
  of the fourth (whose bit 1 is the low bit of `emphasis`). Sharing the
  workspace parser corrects it, so a frame whose `emphasis` is 2 or 3 no longer
  gains a spurious byte.

---

Published from tag `container-probe-v0.7.0`.
