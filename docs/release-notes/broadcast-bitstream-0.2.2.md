# broadcast-bitstream 0.2.2

_Released 2026-12-19._

AC-4 and VVC stream facts: a TOC and Annex E DSI builder for AC-4, the VVC SPS profile/tier/level and VUI facts that fill a `vvcC` record, and one CRC check for AC-3 and E-AC-3 syncframes that a demuxer can use to salvage damaged audio.

## Highlights

- **AC-4 TOC and DSI** (#5061): `ac4_toc()` parses the `bitstream_version > 1` TOC (ETSI TS 103 190-2 §6.2.1) and `ac4_dsi_v1()` parses, serialises and builds the Annex E DSI from it (`Ac4DsiV1::from_toc`). The DSI built from a TOC sets the LFE channel group where the layout carries one (#5074).
- **VVC SPS `profile_tier_level()`** (#5061): `VvcSpsInfo::ptl()` returns the full ITU-T H.266 §7.3.3.1 record, the SPS VUI facts are exposed, and `codec_config_ext::vvc_config_from_parameter_sets` fills `VvcPTLRecord` from them, writing the same record as FFmpeg for the same parameter sets; `vvc_config_from_parameter_sets_with` and `VvcConfigOptions` reproduce GPAC's choices too.
- **One syncframe CRC** (#5053, #5057): `ac3_syncframe::frame_crc_ok` is the one predicate for a whole AC-3 or E-AC-3 syncframe's `crc2`, reached by module path.

## Upgrading

`eac3_frame_crc_ok` (and its crate-root re-export) is removed. Its replacement takes the same argument and returns the same answer:

```rust
// before
let ok = broadcast_bitstream::eac3_frame_crc_ok(frame);
// after
let ok = broadcast_bitstream::ac3_syncframe::frame_crc_ok(frame);
```

`ac3_frame_crc_ok` is not published in any release and is not offered either. This is technically breaking and ships as a patch under the workspace's 0.x policy.

## Changes in detail

### Added

- `ac3_syncframe::frame_crc_ok`: whether a whole AC-3 or E-AC-3 syncframe's `crc2` checks out (ATSC A/52-2018 / ETSI TS 102 366 §4.4.5.2, §E.2.2; the CRC after the 16-bit syncword drives the register to zero) — the predicate a demuxer uses to keep a CRC-valid syncframe from a damaged PES unit (#5053, #5057). It is reached through the module path only, not re-exported at the crate root.
- VVC SPS `profile_tier_level()` decode (#5061): `VvcSpsInfo::ptl()` returns the whole `VvcPtl` record of ITU-T H.266 §7.3.3.1 (profile, tier, level, both constraint flags, the `general_constraints_info()` bytes of §7.3.3.2, the sub-layer level flags and levels and the sub profiles), and `VvcSpsInfo` adds the VUI facts of the SPS VUI payload (§7.3.2.21, H.274 `vui_parameters()`): `vui_progressive_source_flag`, `vui_interlaced_source_flag`, `vui_non_packed_constraint_flag`, `colour_description()` (the `VvcColourDescription` H.273 wire triple) and `sps_field_seq_flag()`, plus the conformance-window output size (`display_width()`/`display_height()`). `codec_config_ext::vvc_config_from_parameter_sets` now fills the `VvcPTLRecord` from the SPS PTL and writes a record byte-identical to what FFmpeg writes for the same parameter sets; `vvc_config_from_parameter_sets_with` and `VvcConfigOptions` (`ffmpeg()`/`gpac(length_size_minus_one)`) take the writer's free field choices so GPAC's record is reproduced too.

### Changed

- Technically breaking: `eac3_frame_crc_ok` (module function and crate-root re-export) is deleted, with no deprecated alias. The one CRC rule covers both families, so the workspace keeps one function: call `broadcast_bitstream::ac3_syncframe::frame_crc_ok` instead (same argument, same result) (#5057).
- AC-4 `ac4_toc()` (`ac4_toc::Ac4Toc`, ETSI TS 103 190-2 V1.3.1 §6.2.1) for the `bitstream_version > 1` TOC: the header fields, the program identification, `ac4_presentation_v1_info()` with its frame-rate info, EMDF info, filter and group-index list, the `ac4_substream_group_info()` records with their channel-coded / A-JOC / object substream info and `content_type`, and `substream_index_table()`; plus the `pres_ch_mode` helper (pseudocode 25). A `bitstream_version <= 1` TOC is `Error::Unsupported`.
- AC-4 `ac4_dsi_v1()` (`ac4_dsi::Ac4DsiV1`): the Annex E decoder-specific information the ISOBMFF `dac4` box carries, with `parse` and a byte-exact `to_bytes`. `Ac4DsiV1::from_toc` builds it from a parsed TOC field by field per Annex E Tables E.6–E.15 (pseudocode E.3 channel groups, pseudocode 26 `pres_ch_mode_core`); the fields with no TOC source (`bit_rate`, `bit_rate_precision` as the "unknown" values of Table E.7, and `de_indicator`/`immersive_audio_indicator` as false) are named in `UNSOURCED_DSI_FIELDS` and `Ac4DsiBuild::unsourced_fields`. On `fixtures/ts/ac4/ac4-channel.ac4` the built DSI matches GPAC's `dac4` except for two documented GPAC deviations: GPAC writes `b_presentation_core_differs = 0` where Table E.11 requires 1, and `de_indicator` has no TOC source here where GPAC writes 1 unconditionally.

### Fixed

- AC-4 `ac4_dsi_v1()` built from a TOC now sets the LFE channel group (index 6, ETSI TS 103 190-2 Table A.27 speaker index 11) for the `pres_ch_mode` values whose Table 56 `channel_mode` layout carries an LFE channel (5.1, 7.1 3/4/0.1, 7.1 5/2/0.1, 7.1 3/2/2.1, 7.1.4, 9.1.4, 22.2), following the owner decision of 2026-12-19; pseudocode E.3 has no term for it, so a 5.1 stream previously wrote `0b111` where GPAC writes `0b1000111`. `b_presentation_core_differs` and `de_indicator` stay spec-literal (#5074).

---

Published from tag `broadcast-bitstream-v0.2.2`.
