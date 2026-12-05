# broadcast-bitstream 0.1.1

_Released 2026-12-05._

### Fixed

- The Annex B access-unit scanner advances past a start code by its named prefix length (#4774).
- The crate builds with `vvc` enabled and `hevc` off (the temporal-id mask the VVC parameter-set check shares was gated on `hevc`) (#4773).

### Added

- `annexb::parameter_sets(codec, au)` returns the VPS/SPS/PPS NAL units of one Annex B access unit as `ParameterSets` (empty when it carries none; a damaged set is skipped), and behind `isobmff` `codec_config_ext::config_from_annexb_au(codec, au)` builds the `avcC`/`hvcC`/`vvcC` box (`AnnexBConfig`) from them through the existing builders, `None` when the access unit lacks what the record needs. The box equals the one `transmux`'s TS demuxer announces for the same stream (#4772).

---

Published from tag `broadcast-bitstream-v0.1.1`.
