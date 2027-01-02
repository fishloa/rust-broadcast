# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project
adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html) with the
0.x caveat that the API is expected to grow.

## [Unreleased]

### Documentation

- Links between the pages of the documentation stay on docs.rs (#5417).

## [0.2.3] - 2027-01-01
### Added

- H.266 models with byte-exact writers: `vvc::VvcSequenceParameterSet`, `vvc::VvcPps`, `vvc::VvcVideoParameterSet` (ITU-T H.266 §7.3.2.3 to §7.3.2.5, every syntax element, including picture headers and slice headers through `vvc::VvcSliceHeader`), and the slice-header length `vvc::vvc_slice_header_len` / `vvc::VvcParamSets` (the tile and slice derivations of §6.5.1, `NumEntryPoints` of equation 141). Verified against GPAC 26.07's cbcs clear runs: the CENC slice header of every sample of `mp4/frag/vvc.frag.mp4` is the one GPAC writes (#5283).
- H.264 and H.265 parameter-set models with byte-exact writers: `avc_params::{AvcSequenceParameterSet, AvcPictureParameterSet}` (SPS with scaling lists and full VUI, PPS with its 8x8 and scaling-list extension) and `hevc_params::{HevcVideoParameterSet, HevcSequenceParameterSet, HevcPictureParameterSet}` (SPS with `st_ref_pic_set`, `scaling_list_data` and full VUI, PPS with tiles and range extension). Every parameter set of the corpus round-trips byte-identically; the H.264 SPS and PPS facts decoders read the same model (#5283).
- `dts_hd`: ETSI TS 102 114 §7.5.2 and §7.5.3, the DTS-HD extension substream header and audio asset descriptors (`DtsHdExtensionSubstream`, `DtsHdAsset`): channel count, sample rate, bit depth, lossless flag, frame duration, stream construction (Table E-2), and `into_ddts` (`isobmff`) for the `ddts` box (#5283).
- The access-unit splitter cuts H.266 byte streams without access unit delimiters into pictures (H.266 §7.4.2.4.4): a slice carrying its picture header and a slice after a `PH_NUT` open a new picture (#5283).
- `BitReader::more_rbsp_data`, `BitReader::expect_trailing_bits` and `BitReader::rbsp`.
- `hrd`: the CPB bit rate and size of a VUI `hrd_parameters()`, `SpsDisplayFacts::hrd` for H.264 and H.265 SPS (`HrdParameters::{nal, vcl}` of `CpbSpec { bit_rate, cpb_size, cbr }`; H.264 equations E-81/E-82, H.265 E-87/E-88; the highest sub-layer for H.265). A CPB whose scaled value does not fit 64 bits is left out; the VUI walk is unchanged (#5283).
- AC-3 and E-AC-3 level and downmix fields (`ac3_levels`, ETSI TS 102 366 §4.4.2.4 to §4.4.2.10, Tables 4.4 to 4.6, Annex D.1.3 and Tables D.1.1 to D.1.5): `Ac3SyncframeInfo::{dialnorm, dialnorm_db, compr, centre_mix_level, surround_mix_level, dolby_surround_mode, downmix}` (the Annex D `xbsi1e` levels when `bsid` is 6) and `Ec3SyncframeInfo::{dialnorm, dialnorm_db, compr, downmix, dolby_surround_mode}` (the `mixmdate` levels and the `infomdate` `dsurmod`); a frame that ends inside them keeps the fields before the end (#5283).
- `timecode`: the H.265 time code SEI message (payloadType 136, §D.2.27/§D.3.27): `TimeCodeSei::parse` and `time_codes_from_hevc_sei_nal` return each stated `ClockTimestamp` (frame count, seconds/minutes/hours when present, `CountingType` of Table D.11, discontinuity and dropped-count flags, signed time offset); a damaged message is a finding and costs only itself (#5283).
- `timecode`: the clock timestamps of the H.264 picture timing SEI message (payloadType 1, ITU-T H.264 §D.1.3, §D.2.3): `parse_avc_picture_timing` and `picture_timing_from_avc_sei_nal` return a `PictureTimingSei` of `ClockTimestamp`s in the H.265 time code type, each with `ct_type` (`CtType`, Table D-2, `NotStated` for the H.265 message). The delays before `pic_struct` and the `time_offset` width come from the parsed SPS (`AvcPicTimingLayout::{delay_bits, time_offset_length}`; `time_offset_length` is inferred 24 per §E.2.2 when no HRD states it); the sets per `pic_struct` follow Table D-1; a damaged message is a finding and costs only itself. `timecode` builds under `h264` alone as well as `hevc` (#5283).
- MPEG-2 video (`h262`): `SequenceHeaderGeometry::sequence_extension` (`SequenceExtension`: `profile`/`level` as `Mpeg2Profile`/`Mpeg2Level` from Tables 8-1 to 8-3, `progressive_sequence`, `chroma_format` as `ChromaFormat`; H.262 §6.2.2.3), `parse_picture_at` (`PictureHeader`: `temporal_reference`, `PictureCodingType`, and `PictureCodingExtension` with `picture_structure`, `top_field_first`, `repeat_first_field`, `progressive_frame`; §6.2.3, §6.2.3.1) and `find_group_of_pictures_header`/`parse_group_of_pictures_at` (`GroupOfPicturesHeader`: `GopTimeCode` of Table 6-11, `closed_gop`, `broken_link`; §6.2.2.6) (#5283).
- H.266 SPS: `VvcSpsInfo::timing` (`VvcTiming`: `num_units_in_tick` and `time_scale` of `general_timing_hrd_parameters()`, the highest sub-layer's `elemental_duration_in_tc`, and `picture_rate()` as an exact fraction when the picture interval is fixed; H.266 §7.3.5.1, §7.3.5.2, §7.4.6), `VvcColourDescription::full_range` (`vui_full_range_flag`) and `VvcSpsInfo::vui_aspect_ratio` (`VvcAspectRatio`: the wire `vui_aspect_ratio_idc` and the extended SAR; the table that names the other codes is H.274, not held, so no ratio is derived) (#5283).
- HDR10 static metadata from H.264 SEI messages (`HdrStaticMetadata::absorb_avc_sei_nal`, mastering display colour volume and content light level, ITU-T H.264 D.1.29, D.1.31) and from AV1 `OBU_METADATA` (`av1::parse_metadata_obu`: `MetadataObu::{HdrCll, HdrMdcv, ItuT35, Other}`, the wire fixed-point values; `HdrStaticMetadata::absorb_av1_metadata_obu` converts them to the `mdcv`/`clli` units, rounded half up, puts AV1's red, green, blue primaries (AV1 §6.7.4) in the `mdcv` order of green, blue, red (H.265 D.2.28), and reports a value that does not fit instead of clamping); HDR10+ from AV1 (`Hdr10PlusMetadata::from_av1_metadata_obu`, the T.35 payload of the HDR10+ AV1 Metadata Handling Specification 1.0.1 §2.1) (#5283).
- AV1 sample walks for HDR metadata: `av1::metadata_obus` yields the payloads of the `OBU_METADATA` OBUs of a low-overhead bitstream (a sample or an `av1C` `configOBUs`), `HdrStaticMetadata::absorb_av1_obus` folds them in and `Hdr10PlusMetadata::av1_sample_carries_hdr10plus` tests HDR10+ presence; `av1::sequence_colour_config` yields the colour description of the first sequence header (`Av1Limits`-free: the operating-point count ceiling is the 5-bit field's own, §5.5.1). One low-overhead OBU walk (`av1::LowOverheadObus`) serves `walk_low_overhead`, `metadata_obus` and `sequence_colour_config` (#5283).
- `HdrStaticMetadata` reads the alternative transfer characteristics SEI message (payloadType 147, ITU-T H.264 D.1.32 / H.265 D.2.38) from H.264 (`absorb_avc_sei_nal`) and H.265 NAL units: `preferred_transfer()`, `with_preferred_transfer`, and `effective_transfer(vui)`, the `transferCharacteristics` of H.265 D.3.38 (the preferred value replaces the VUI one). `to_hevc_declarative_sei_nal` writes it back (#5283).
- `ac4_toc::ChannelMode::from_ch_mode`: the channel layout of a `ch_mode` index, the inverse of `ch_mode`.
- `ac4_toc::Ac4Toc` holds the whole `ac4_toc()` (ETSI TS 103 190-2 V1.3.1 §6.2.1) and implements `Serialize` (and the `Parse` trait beside its `parse`): a TOC that was read is written back byte for byte, reserved data, sizes extended by zero and padding bits included, and counts and lengths are written from the data they count. New accessors for every element that was dropped: substream indices, EMDF reserved data, the language tag, the object and bed assignment, `oamd_common_data()` with trim, bed render and headphone data, `presentation_config_ext_info()`, the form of `bitrate_indicator`, the `channel_mode` code.
- `Ac4Toc::parse` reads `bitstream_version` 0 and 1 (`ac4_presentation_info()`, ETSI TS 103 190-1 V1.4.1 §4.2.3), which were `Error::Unsupported`: `Ac4Toc::presentation_infos`, `Ac4PresentationInfo`, `Ac4SubstreamInfo`. `presentations()` is empty for them and `Ac4DsiV1::from_toc` lists no presentation. Built from the specification alone; no real stream with these versions was available.
- `hevc_vps_id` and `hevc_pps_id`: the `vps_video_parameter_set_id` of an H.265 VPS and the `pps_pic_parameter_set_id` of a PPS, base layer only. `avc_sps_id` no longer needs the `h264` feature.

### Changed

- Documentation: the standards table says what of each standard can be used, whether it is read or written, and what is still missing (#5269).
- The exp-Golomb reader (`BitReader::read_bits`, `read_ue`, `read_se`) reads whole bytes and finds the leading zeros of a `ue(v)` by counting them, instead of one reader per bit: CENC slice-header location 18 % faster on real H.264, 44 % on access units of many NAL units. Same values, cursor and errors, pinned by a differential test against the bit-by-bit definition (#5220).

### Fixed

- `vvc::VvcPictureHeader` read the picture-header tail (`ph_qp_delta`, `ph_joint_cbcr_sign_flag`, the PH SAO and deblocking fields, ITU-T H.266 §7.3.2.8) only inside `if (ph_inter_slice_allowed_flag)`: it now reads them for every picture, as the syntax places them after that block. Found by ffmpeg `trace_headers`: the slice header length of `RA_BodeMuseum_pase_unused_1280x720_qp37.mp4` was 8 bits short.
- `dts_hd::DtsHdExtensionSubstream::parse` read the next audio asset descriptor straight after the fields of the previous one; a descriptor is navigated by its `nuAssetDescriptFsize` (ETSI TS 102 114 §7.5.3.2), which skips the reserved bits and `ZeroPadForFsize` before the next one.
- `h262::SequenceHeaderGeometry::frame_rate` applies the `frame_rate_extension_n` and `frame_rate_extension_d` of the `sequence_extension()` (ITU-T H.262 §6.2.2.3, §6.3.3, `frame_rate_value * (n + 1) / (d + 1)`); it returned the Table 6-4 rate alone, wrong for a stream that uses the extension. New accessor `frame_rate_extension()` (#5283).
- `Ac4Toc::parse` misread four kinds of table of contents, or refused them: `presentation_config` 1 and 4, which have one `ac4_sgi_specifier()` more than `n_substream_groups` counts; the 8 and 9 bit `channel_mode` codes of 7.x.4, 9.x.4 and 22.2; substream groups that several presentations share, or whose indices have a gap (there are as many groups as the largest `group_index` plus one); and `oamd_common_data()` with additional data. A `variable_bits` count no longer reserves memory before its elements are read. `Ac4DsiV1::from_toc` is unchanged for a TOC that was read correctly, the real stream's among them.
- The AC-4 table of contents parser refuses a `variable_bits` value above 31 bits. A forged extension near 2^64 overflowed when the base value was added: a panic with overflow checks, a wrong small value without them. Found by the `broadcast_bitstream_ac4_toc` fuzz target.
- `avc_access_unit_parameter_sets` keeps one SPS per `seq_parameter_set_id` (0..=31) and one PPS per `pic_parameter_set_id` (0..=255), a later one replacing an earlier one of its id, and ignores a set whose id does not decode; the lists were unbounded.
- `hevc_pps_ids` and `hevc_slice_pps_id` accept `pps_pic_parameter_set_id` up to 63 (ITU-T H.265 §7.4.3.3.1); they stopped at 15. The base-layer check of the H.265 id readers reads the whole `nuh_layer_id`, not its high bit alone.
- `codec_config_ext::hevc_config_from_sps_pps_vps` fills `numTemporalLayers` and `temporalIdNested` from the SPS (`sps_max_sub_layers_minus1 + 1`, `sps_temporal_id_nesting_flag`). It wrote 1 and 0 for every stream, so a temporally scalable one was declared not scalable (#5132).
- `hevc`, `vvc` and `ac4` each build without the other codec features. `hevc` alone failed because `SpsDisplayFacts` and an HRD limit lived in the `h264` module; `vvc` alone lacked an import; `ac4` alone left an unused function (#5145).
- The H.265 `hrd_parameters()` parser (VUI and VPS, now one) and the H.266 `general_timing_hrd_parameters()` parser refuse a `cpb_cnt_minus1` / `hrd_cpb_cnt_minus1` above 31, as the H.264 parser and the display-facts walkers already did; they accepted any 32-bit value (#5347).

## [0.2.2] - 2026-12-19

### Added

- `ac3_syncframe::frame_crc_ok`: whether a whole AC-3 or E-AC-3 syncframe's `crc2` checks out (ATSC A/52-2018 / ETSI TS 102 366 §4.4.5.2, §E.2.2; the CRC after the 16-bit syncword drives the register to zero) — the predicate a demuxer uses to keep a CRC-valid syncframe from a damaged PES unit (#5053, #5057). It is reached through the module path only, not re-exported at the crate root.
- VVC SPS `profile_tier_level()` decode (#5061): `VvcSpsInfo::ptl()` returns the whole `VvcPtl` record of ITU-T H.266 §7.3.3.1 (profile, tier, level, both constraint flags, the `general_constraints_info()` bytes of §7.3.3.2, the sub-layer level flags and levels and the sub profiles), and `VvcSpsInfo` adds the VUI facts of the SPS VUI payload (§7.3.2.21, H.274 `vui_parameters()`): `vui_progressive_source_flag`, `vui_interlaced_source_flag`, `vui_non_packed_constraint_flag`, `colour_description()` (the `VvcColourDescription` H.273 wire triple) and `sps_field_seq_flag()`, plus the conformance-window output size (`display_width()`/`display_height()`). `codec_config_ext::vvc_config_from_parameter_sets` now fills the `VvcPTLRecord` from the SPS PTL and writes a record byte-identical to what FFmpeg writes for the same parameter sets; `vvc_config_from_parameter_sets_with` and `VvcConfigOptions` (`ffmpeg()`/`gpac(length_size_minus_one)`) take the writer's free field choices so GPAC's record is reproduced too.

### Changed

- Technically breaking: `eac3_frame_crc_ok` (module function and crate-root re-export) is deleted, with no deprecated alias. The one CRC rule covers both families, so the workspace keeps one function: call `broadcast_bitstream::ac3_syncframe::frame_crc_ok` instead (same argument, same result) (#5057).

- AC-4 `ac4_toc()` (`ac4_toc::Ac4Toc`, ETSI TS 103 190-2 V1.3.1 §6.2.1) for the `bitstream_version > 1` TOC: the header fields, the program identification, `ac4_presentation_v1_info()` with its frame-rate info, EMDF info, filter and group-index list, the `ac4_substream_group_info()` records with their channel-coded / A-JOC / object substream info and `content_type`, and `substream_index_table()`; plus the `pres_ch_mode` helper (pseudocode 25). A `bitstream_version <= 1` TOC is `Error::Unsupported`.
- AC-4 `ac4_dsi_v1()` (`ac4_dsi::Ac4DsiV1`): the Annex E decoder-specific information the ISOBMFF `dac4` box carries, with `parse` and a byte-exact `to_bytes`. `Ac4DsiV1::from_toc` builds it from a parsed TOC field by field per Annex E Tables E.6–E.15 (pseudocode E.3 channel groups, pseudocode 26 `pres_ch_mode_core`); the fields with no TOC source (`bit_rate`, `bit_rate_precision` as the "unknown" values of Table E.7, and `de_indicator`/`immersive_audio_indicator` as false) are named in `UNSOURCED_DSI_FIELDS` and `Ac4DsiBuild::unsourced_fields`. On `fixtures/ts/ac4/ac4-channel.ac4` the built DSI matches GPAC's `dac4` except for two documented GPAC deviations: GPAC writes `b_presentation_core_differs = 0` where Table E.11 requires 1, and `de_indicator` has no TOC source here where GPAC writes 1 unconditionally.

### Fixed

- AC-4 `ac4_dsi_v1()` built from a TOC now sets the LFE channel group (index 6, ETSI TS 103 190-2 Table A.27 speaker index 11) for the `pres_ch_mode` values whose Table 56 `channel_mode` layout carries an LFE channel (5.1, 7.1 3/4/0.1, 7.1 5/2/0.1, 7.1 3/2/2.1, 7.1.4, 9.1.4, 22.2), following the owner decision of 2026-12-19; pseudocode E.3 has no term for it, so a 5.1 stream previously wrote `0b111` where GPAC writes `0b1000111`. `b_presentation_core_differs` and `de_indicator` stay spec-literal (#5071).

## [0.2.1] - 2026-12-17
### Changed

- H.264 access-unit classification skips the full slice-header walk when the SPS has `frame_mbs_only_flag = 1`: `field_pic_flag` is absent then, so a progressive picture is always a frame. A malformed slice under such an SPS now classifies as `Frame` rather than `Unknown`, because no header is walked; field/MBAFF classification and every fixture test are unchanged. The TS read path retires 12.3% fewer instructions on the progressive capture (#4950).
- RBSP emulation-prevention unescape and escape copy clean spans between byte-pattern matches instead of pushing one byte at a time (64 KiB NAL: unescape 423 µs → 15.5 µs, −96%; escape 176 µs → 39.7 µs, −69%; byte-identical output).
- AC-3 and DTS first-syncword searches use SIMD-backed byte-pattern matching instead of a bounds-checked read at every offset (no dedicated bench; one scan per buffer instead of one cursor construction per byte, byte-identical offsets).
- Annex B NAL iteration is lazy and length-prefixed conversion can visit each NAL in the same scan, replacing a second position list and scan on the TS → CMAF video path (`h264-aac-40s.ts` conversion 144.9 → 78.7 µs, 45.7% faster; smaller fixtures within noise); trailing zero-byte stripping and every existing signature are unchanged.

### Added

- `nal::sei_messages_in` walks SEI payloads into caller-owned unescape storage, yielding borrowed payloads; `nal::sei_messages` keeps its owned shape and is now a thin wrapper. With transmux's reused display-tracker scratch, `read_ts` fell from 4.99 to 3.90 and `read_ps` from 13.50 to 7.46 allocations per sample (#4951).
- VP9 frame and superframe facts (`vp9`, default-on, #4543): de facto (VP9
  spec v0.6, pinned by libvpx test vectors) `uncompressed_header()` with
  caller-threaded reference state, an Annex B superframe index parser and
  serializer, and caller-supplied `Vp9Limits`. Frame parsing takes a
  caller-held `Vp9StreamState`: every frame applies `refresh_frame_flags`, an
  inter frame naming an unknown reference is a typed error, inferred colour
  leaves `color_range` unknown, and segmentation probabilities and feature
  data are kept. Superframe frame sizes are read least-significant byte first,
  as libvpx writes them and FFmpeg's `vp9_superframe_split` reads them (the
  draft's text disagrees; the serializer matches the vectors), a
  `header_size_in_bytes` of 0 follows the §6.1 padding path, a marker without
  a repeated index header is one frame, and a malformed index is a typed error
  with every frame marker checked.
- `av1::tile_data_ranges` reports every `decode_tile()` byte range of a
  temporal unit in low-overhead OBU format, including `OBU_FRAME`, multiple
  tile groups and multiple frames, for the AV1 CENC subsample map of binding
  1.3.0 §4.1 (#4659).
- AV1 coded-size lookups for FLV/RTMP `av1C` records (#4534): callers use the
  sequence header facts in this crate's `av1` module instead of a separate
  max-frame-size reader.
- AV1 OBU and header facts (`av1`, default-on, #4543): bounded `leb128()`
  (stops after eight bytes, refuses values above `2^32 - 1`) and byte-exact
  OBU header round trips with `Obu::payload_offset`; low-overhead and Annex B
  OBU walkers that report damage (including an Annex B `obu_size` that
  disagrees with `obu_length`) as findings and skip an OBU above the caller's
  byte cap, whose presets admit the largest conforming frame of the Annex A
  levels each profile targets; sequence-header profile, timing, decoder-model,
  operating-point, frame-size-width and colour facts (`seq_force_*` keep the
  `SELECT` value 2); the whole §5.9.2 `uncompressed_header()` through
  `FrameHeader::parse`, with a caller-threaded `DecoderState` updated by the
  §7.20/§7.21 reference frame processes (slot frame type, order hints, sizes,
  frame ids, global motion, loop filter and segmentation parameters), so
  `frame_size_with_refs`, `skip_mode_params`, `set_frame_refs` and
  `CodedLossless` are read exactly and a fact needing an unknown slot is
  `None`; `FrameSize`, `TileInfo` and `header_bits()`/`header_bytes()`;
  `TileGroupLayout` (`parse` for `OBU_TILE_GROUP`, `parse_frame` for
  `OBU_FRAME` after `byte_alignment()`) with `tg_start`/`tg_end` and every
  tile's size-field and data offsets; `MetadataType` per §6.7.1; and
  `FrameTracker` and `classify_temporal_units`, the §7.5 random-access rule
  plus the type of a frame shown by `show_existing_frame`, where a malformed
  header is a finding and the walk goes on, as is a broken tile-group
  conformance requirement (§6.10.1: tile-group order, a frame ending at its
  last tile, an `OBU_FRAME` carrying all its tiles, `context_update_tile_id`
  within the frame). Verified frame by frame against
  FFmpeg's `trace_headers` on 12 streams of 10 libaom vectors (IVF,
  Matroska, and two of them re-wrapped as Annex B), run in CI.
- `annexb::annexb_to_length_prefixed_with` converts an access unit to length-prefixed form and visits each NAL in the same scan, so a caller that also needs a per-access-unit flag does not walk the NALs twice.

### Fixed

- H.264 slice-header id, slice-type and full-prefix reads use the bit reader's inline storage, so id peeks, `parse_slice` and access-unit classification allocate no RBSP buffer per picture; one bit-read implementation serves inline and owned readers, NAL length no longer changes an id peek, and `AvcParamSets` stays `Send + Sync` (#4949).
- The Annex B access-unit splitter emits each AU at its final size from a reused working buffer and reuses its scan index vectors, instead of rebuilding both on every access unit and push (#4952).
- The Annex B access-unit splitter no longer rescans or retains leading junk before the first start code: the scan resumes across pushes, only the bytes that could begin a start code are held, a clean start code reports no finding, dropped zeros are restored only when contiguous with the first code, leading bytes still count toward the caller's cap, and the reported offset matches a one-shot split (#4933).
- The crate builds with `aac` off and another codec enabled: the frame walker's `ControlFlow` import is no longer gated on `aac` (#4873).

## [0.2.0] - 2026-12-08

### Changed
- Now depends on `isobmff` 0.2 (was 0.1), matching the rest of the 2026-12-08 release. Older releases of this crate stay on the previous lines and clash with that release's crates. No API change of its own.

## [0.1.1] - 2026-12-05

### Added

- `annexb::parameter_sets(codec, au)` returns the VPS/SPS/PPS NAL units of one Annex B access unit as `ParameterSets` (empty when it carries none; a damaged set is skipped), and behind `isobmff` `codec_config_ext::config_from_annexb_au(codec, au)` builds the `avcC`/`hvcC`/`vvcC` box (`AnnexBConfig`) from them through the existing builders, `None` when the access unit lacks what the record needs. The box equals the one `transmux`'s TS demuxer announces for the same stream (#4772).

### Fixed

- The Annex B access-unit scanner advances past a start code by its named prefix length (#4774).
- The crate builds with `vvc` enabled and `hevc` off (the temporal-id mask the VVC parameter-set check shares was gated on `hevc`) (#4773).

## [0.1.0] - 2026-12-04
This crate has never been published: there is no earlier release to migrate from, so nothing here is a breaking change for a caller, and the entries record how the first release came to be what it is.

### Breaking

- `avc_slice_header_len`, `hevc_slice_header_len` and `AvcParamSets::slice_header_len` / `HevcParamSets::slice_header_len` take a last argument, `scratch: &mut Vec<u8>`, the buffer the unescaped slice header bytes go into: a caller that reads many NAL units passes the same one and allocates once (R4-5, #4696). `BitReader::with_unescape_in` and `release_into`, and `rbsp::unescape_into`, are the pieces.
- `AvcSlicePps::new` is removed: `decode_avc_slice_pps` is the one constructor, and the type holds more fields than the argument list could carry.

### Added

- `slice_header::avc_slice_header_len` and `AvcParamSets::slice_header_len`: the length of an H.264 slice header through the last syntax element before `slice_data()` (`ref_pic_list_modification()`, `pred_weight_table()` and `dec_ref_pic_marking()` included), as the NAL bytes (emulation-prevention bytes counted) that hold it, with `AvcSliceHeaderLen`; the one slice-header walker now serves this and the prefix parse. `AvcSlicePps` gained the slice-group, default reference count, weighted prediction and deblocking-control fields and `AvcSliceSps` gained `chroma_array_type` and `pic_size_in_map_units`. Slice extensions (`nal_unit_type` 20, 21) and data partitions are `Error::Unsupported`. Syntax: `private/specs-verified/mpeg/transmux/codec/h264-slice-header-full.md` (ITU-T H.264 (V15) (08/2024)); verified against 480 slice headers of seven clips, equal to the clear run Bento4 `mp4encrypt` 1.6.0.0 and GPAC 26.07 both write under `cbcs` (#4688).
- `hevc_slice_header` (`hevc`): `HevcParamSets`, `HevcSlicePps`, `decode_hevc_slice_pps`, `hevc_slice_header_len` and `HevcSliceHeaderLen`, the length of an H.265 slice segment header through `byte_alignment()`; `sps::HevcSliceSps` and `decode_hevc_slice_sps` carry the SPS side. The SPS walk now reads the whole VUI and the extension flags, and `st_ref_pic_set()` and `scaling_list_data()` are single shared readers (the SPS walk and the slice header use them). One layer without screen-content coding: a multilayer, 3D or screen-content SPS or PPS extension, a non-base layer and a non-slice NAL unit are `Error::Unsupported`. Syntax: `private/specs-verified/mpeg/transmux/codec/h265-slice-segment-header.md` (ITU-T H.265 (V11) (01/2026)); verified against the clear run of Bento4 and GPAC `cbcs` maps for seven clips and MPEG's conformance files (#4688).
- `Error::Unsupported`: syntax the parser does not implement; `BitReader::bit_position`; `rbsp::escaped_len_of_rbsp_prefix`.
- Fuzz targets `broadcast_bitstream_avc_slice_header_len` and `broadcast_bitstream_hevc_slice_header_len`.
- `nal::is_vcl_nal(codec, nal)`: whether a NAL unit carries coded slice data (AVC types 1 to 5 and 19, HEVC 0 to 31, VVC 0 to 11).
- `VvcSpsInfo::{max_sublayers_minus1, ptl_frame_only_constraint_flag, ptl_multilayer_enabled_flag, bit_depth_minus8}`; `decode_vvc_sps` now reads through `sps_bitdepth_minus8` (an SPS that ends earlier still decodes, with no bit depth).
- `sps::decode_hevc_reorder_depth` and `HevcReorderDepth`: the H.265 `sps_max_num_reorder_pics` per sub-layer, with `depth()` for `HighestTid` (the mandatory counterpart of `decode_avc_reorder_depth`); lower sub-layers take the highest one's value when the SPS states no per-sub-layer ordering (#4584).
- `ac4_syncframe` (feature `ac4`, default): the AC-4 sync frame of ETSI TS 103 190-1 Annex G (`Ac4SyncHeader`, `Ac4SyncFrame`, `parse_syncframe`, `split_syncframes`, `build_syncframe`, CRC check) and `Ac4FrameTiming::from_dsi` (Table E.1 media time scale and `sample_delta`); `frame::Ac4Sync` plugs it into the frame walker.
- `codec_config_ext::vvc_config_from_parameter_sets`: a `vvcC` from in-band VPS/SPS/PPS with `ptl_present_flag` 0; `nal::parameter_set_is_valid` accepts VVC parameter sets.
- `nal::pps_pic_parameter_set_id(codec, nal)`: the whole `pic_parameter_set_id` of an H.264 or H.265 PPS as a `u64`, for a caller that keys by the id a damaged stream may code above the legal range (#4420).
- `nal::{parameter_set_is_valid, MAX_PARAMETER_SET_LEN, HEVC_VPS_NUT, HEVC_SPS_NUT, HEVC_PPS_NUT}`: the parameter-set validity check (header, size, stop bit, decodable SPS geometry; the role is the NAL's own `nal_unit_type`) moved here from `transmux::nal_params`, with its tests; `h262::find_picture_start`; `ac3_syncframe::find_syncword` is public (#4420).
- `codec_config_ext::hevc_config_from_sps_pps_vps`: the `hvcC` builder beside `avc_config_from_sps_pps` (profile/tier/level, chroma format and bit depths from the SPS; VPS, PPS and declarative prefix-SEI arrays), for the demuxers that built it by hand (#4416).
- `au::AccessUnitSplitter::first_start_offset`: the offset of the first start code, so a caller does not keep its own copy of the bytes before it (#4349).
- The random-access-point classification, moved from `transmux`'s live-join
  helper: `nal::RapKind` (IDR / BLA / CRA / recovery point / SPS+I, with
  `is_self_contained()` and `name()`), `nal::rap_kind_of_access_unit` (the kind
  a canonical 4-byte length-prefixed access unit opens, or `None`),
  `nal::AvcRecoveryPoint` (with `new` and accessors) and `nal::avc_recovery_point`
  (the fields of an H.264 SEI NAL's `recovery_point` message, found by
  `recovery_point_sei`'s own walk), and `nal::is_leading_picture` (an H.265
  RASL-only picture, or a picture preceding the join point in output order).
  The demuxers and `broadcast-client` share them.
- `h262::mpeg2_is_sync` and `h262::PICTURE_CODING_TYPE_I`, moved from
  `transmux`'s transport demuxer: whether a decoded MPEG-2 video access unit is
  a random-access point (it opens a `sequence_header()`, or its
  `picture_header()` codes an I picture — H.262 §6.2.2.1 / §6.3.9). Both
  demuxers, and the display tracker, now ask this one scan.
- `nal` gains the parameter-set and slice-id readers, moved from `transmux`'s
  display tracker: `avc_sps_id`, `avc_pps_ids`, `avc_slice_pps_id` (`h264`),
  `hevc_sps_id`, `hevc_pps_ids` and `hevc_slice_pps_id` (`hevc`), each
  `None` when the NAL does not decode (or, for H.265, is not base-layer), and
  `AVC_NAL_HEADER_LEN`. They read only the RBSP prefix a few Exp-Golomb codes
  need, so an id costs no copy of the slice that carries it.
- A `split_audio_frames` example that cuts `fixtures/audio/aac.adts` and one
  committed AC-3 stream with the shared sync walk.
- `frame`, the one audio-frame sync walk, moved from `transmux`'s transport
  demuxer: `split_frames_with_tail` / `split_frames_with_tail_scanning` (cut a
  payload into whole frames by each framing's own header length, resyncing
  past garbage, and report the unfinished tail a caller carries into the next
  payload), `find_sync` (the first frame header in a buffer, for a config
  probe), `adts_frame_payload` (a whole ADTS frame's `raw_data_block()` bytes,
  the CRC and position table removed) and the `FrameSync` implementations
  `MpegAudioSync`, `AdtsSync`, `Ac3Sync`, `Eac3Sync` and `DtsSync`
  (`mpeg-audio` / `aac` / `ac3` / `dts`). `FrameScan` is the byte-probe
  channel a walk reports through and a caller can stop; `SyncParse` and
  `FrameSplit` (with `frames()`/`tail_start()` accessors, private fields) are
  its vocabulary. `adts_frame_payload` and `FrameScan` are also re-exported at
  the crate root.
- `ac3_syncframe::AC3_SYNCWORD_WIRE_BYTES` (re-exported at the crate root):
  the `0x0B77` syncword in the byte form a buffer walk matches.
- `annexb::annexb_from_nals`: the Annex B byte stream for a codec's parameter
  sets (a 4-byte start code before each NAL, in the order given), the wire form
  of an `avcC`/`hvcC` parameter-set array. `transmux`'s Smooth
  `CodecPrivateData` builder and its empty NAL-list case share the start code.
- `user_data` owns the `'GA94'` MPEG-2 picture user-data messages
  (`mpeg2` feature), moved from `transmux`'s caption and display paths:
  `mpeg2_cc_data` (every `MPEG_cc_data()` of an access unit's picture user
  data, concatenated), `ga94_cc_data` (one payload's `MPEG_cc_data()`) and
  `bar_data_from_picture_user_data` (one payload's `bar_data()`, `Some(None)`
  for a message with no bar flag set), plus the
  `GA94_MPEG_CC_DATA_USER_DATA_TYPE_CODE` constant. Both walks go through
  `h262::picture_user_data_payloads`, and `transmux`'s own copies are deleted.
- `findings`: the report of what a tolerant parser skipped, in the workspace's
  one damage vocabulary. `ParseFinding` names the class (a rejected parameter
  set, a malformed SEI, unparsable HDR metadata, an access unit the splitter
  cannot delimit, an audio frame header, a LAME tag) with the offset the parser
  knows, and `From<ParseFinding> for Damage` converts it into
  `broadcast_core::damage::Damage`. `Findings` is the collector a parser is
  handed. The parsers that can continue past a broken structure now record one
  finding per skip instead of dropping it silently: `nal::sei_messages`,
  `nal::caption_cc_data`, `hdr::HdrStaticMetadata::absorb_hevc_sei_nal`/
  `from_hevc_record`, `hdr10plus::{Hdr10PlusMetadata::hevc_sei_nal_payloads,
  from_hevc_sei_nal}`, the AC-3/E-AC-3 splitters, and `au::split_access_units`/
  `AccessUnitSplitter::take_findings`.
- `mpeg_audio::{LameTag, parse_lame_tag}`: the LAME/Xing `Info` tag in the
  first MPEG Layer III frame, with the 9-byte encoder version string and, for a
  LAME-family encoder (`LAME`/`Lavf`/`Lavc`), the 12-bit encoder delay and
  padding. The layout is a de-facto format, cited in the module with its
  public document and the LAME/FFmpeg readers that define the offsets.
  `MpegAudioFrameHeader::xing_offset` locates the magic for a frame's version
  and channel mode.
- The MPEG-2 video sequence layer (`mpeg2` feature), moved from `transmux`:
  `mpeg2::{Mpeg2SeqHeader, SEQUENCE_HEADER_CODE}` (private fields with
  `width()`/`height()` accessors) and `h262::{SequenceHeaderGeometry,
  SequenceDisplayExtension}` with their parsers
  (`find_sequence_header`, `parse_sequence_at`, `sample_aspect_ratio`) and the
  `extension_and_user_data(2)` walk (`picture_user_data_payloads`,
  `afd_from_mpeg2_user_data`). The presentational `DisplayGeometry` conversion
  stays in `transmux`.
- `user_data` (no codec feature), moved from `transmux`: `AfdSignal`,
  `PictureUserData` (private fields with accessors and a constructor), the
  T.35 / GA94 identifiers and field constants, and the one AFD / bar-data
  decoder each (`afd_from_t35_payload`, `bar_data_from_t35_payload`,
  `bar_data_from_ga94_payload`). The H.262, AVC and HEVC display paths share
  them.
- The MPEG-1/2/2.5 audio layer (`mpeg_audio`, feature `mpeg-audio`), moved
  from `transmux`'s `mpeg_legacy`: `MpegAudioLayer`, `MpegAudioFrameHeader`
  (private fields with accessors) and `MpegAudioFrameHeader::parse`, plus
  `MPEG_AUDIO_SYNCWORD`. The frame header now exposes the MPEG version it
  already decoded as the typed `MpegAudioVersion` (MPEG-1 / MPEG-2 / MPEG-2.5,
  spec labels with `name()` + `Display`).
- The AAC layer (`aac_asc`, `aac` feature), moved from `transmux`:
  `AudioObjectType`, `SamplingFrequencyIndex`, `ChannelConfiguration` (spec
  labels with `name()` + `Display`), `AudioSpecificConfig` with its `Parse` /
  `Serialize` round trip and private fields, `HeAacSignaling`, `HeAacProfile`,
  and `AdtsHeader` with `parse_adts_header`, `build_adts_header`,
  `to_adts_header` and `adts_header_len`. `EsdsBoxCodecInfo` moved to
  `codec_config_ext` (`isobmff` + `aac`).
- The AC-3 / E-AC-3 layer (`ac3_syncframe`, `ac3` feature), moved from
  `transmux`: `Ac3SyncframeInfo`, `Ec3SyncframeInfo`, `Ec3SplitFrame`, the
  frame/access-unit splitters, the CRC helpers, and
  `ec3_specific_box_from_syncframes` / `into_dac3` / `into_dec3` behind
  `isobmff`.
- The DTS core layer (`dts_core`, `dts` feature), moved from `transmux`:
  `DtsCoreFrameInfo`, `DtsCoreFrame`, `split_dts_core_frames`, and `into_ddts`
  behind `isobmff`.
- The MPEG-H Audio Stream framing (`mhas`, `mpegh` feature), moved from
  `transmux`: `walk_mhas_packets` and `find_mpegh3da_config`.
- A `print_mpeg_audio_headers` example over `fixtures/audio/audio.mp3`: each
  frame's version, layer, bitrate, sample rate and length, then the frame count.
- A `legacy_fixtures` test over real captures: the committed MPEG-2 transport
  stream's sequence header (320x240, 4:3, 25 Hz), a capture carrying two
  sequence display descriptions plus AFD in MPEG-2 picture user data, and the
  MP3 fixture as a 44-frame chain walked to its last byte.
- A `print_adts_headers` example over `fixtures/audio/aac.adts`, an
  `audio_fixtures` test that walks that ADTS chain, a broadcast capture's AAC
  track and one committed AC-3 / E-AC-3 / DTS stream frame by frame, and the
  `broadcast_bitstream_aac_asc`, `broadcast_bitstream_adts`,
  `broadcast_bitstream_ac3`, `broadcast_bitstream_eac3`,
  `broadcast_bitstream_dts_core` and `broadcast_bitstream_mhas` fuzz targets,
  plus `broadcast_bitstream_mpeg2`, `broadcast_bitstream_mpeg_audio` and
  `broadcast_bitstream_user_data`.
- `annexb::start_code_positions` is crate-private: nothing outside the crate
  needs the allocation. `annexb::find_start_code_prefix` stays the one public
  scan primitive, so external callers lose no capability.
- The H.264 slice-header layer (`slice_header`, `h264` feature), moved from
  `transmux`: `AvcSliceHeader`, `AvcSlicePps`, `AvcPicture`, `AvcFieldInfo` and
  the `AvcParamSets` SPS/PPS cache with `decode_avc_slice_pps`,
  `parse_avc_slice_header`, `classify_au`/`classify_nals` and `parse_slice`.
  Private fields with accessors and `#[non_exhaustive]` throughout.
- The coded interlace facts (`interlace`, `h264`/`hevc`): `VideoScan`,
  `PicStruct`, `SourceScanType` and `PictureFacts`, and the public
  `avc_facts`/`hevc_facts` decoders over one access unit's NAL units.
- The HDR10+ dynamic metadata model (`hdr10plus`, `hevc`), moved from
  `transmux`: the ST 2094-40 Application #4 types with their `Parse`/
  `Serialize` round trip, `Hdr10PlusMetadata` (constructor plus `with_*`
  setters), a `WindowRegion` builder, and the SEI/T.35 walkers.
- The HDR10 static metadata type (`hdr`, `hevc` + `isobmff`), moved from
  `transmux`: `HdrStaticMetadata` with constructor and accessors, the prefix
  SEI absorb/emit codec, and the `mdcv`/`clli` sample-entry glue.
- The ISOBMFF codec-configuration glue (`isobmff`): `nalu_ext`
  (`AvcSpsCodecInfo`, `HevcNalUnitCodecInfo`), `codec_config_ext`
  (`HevcRecordCodecInfo`, `VvcRecordCodecInfo`) and
  `avc_config_from_sps_pps`, all moved from `transmux`.
- `nal` gains `AVC_NAL_SLICE`, `AVC_NAL_AUD` and `AVC_NAL_HEADER_LEN`.
- `Error::OutputBufferTooSmall` (a serialization target too small) and, behind
  `isobmff`, `Error::Isobmff`.
- A `print_capture_slices` example and `h264_capture_slices` real-fixture test
  that read every coded picture's slice type and frame/field flag out of
  `fixtures/ts/h264-aac.ts`; `broadcast_bitstream_slice_header` and
  `broadcast_bitstream_hdr10plus` fuzz targets.

### Fixed

- `avc_config_from_sps_pps`, `hevc_config_from_sps_pps_vps` and `vvc_config_from_parameter_sets` return an error instead of a configuration box their own serializer cannot write (an SPS bit depth beyond the 0 to 4 an `avcC` trailer holds, though H.264 allows 6; a parameter set longer than its 16-bit length). The TS demuxer built such a record from in-band parameter sets and announced a track whose `avcC` failed to serialize; it now leaves the track unconfigured until a usable set arrives. Found by the `transmux_ts_demux_packets` fuzz target (#4713).
- Reading a slice header allocated per NAL unit (a PPS id peek, the unescaped copy per probe round, two vectors per H.265 `pred_weight_table` list); none remains, and the parameter-set caches keep their few entries in a small id table instead of a tree node sized for eleven. `iter_length_prefixed_nals` sizes its list from a first walk of the length fields instead of growing it (R4-5, #4696).
- `AvcParamSets::observe_nal` and `HevcParamSets::observe_nal` keep the previous entry for an id when a re-sent SPS or PPS fails to decode; they now remove it (the id is read from the unusable NAL unit when it can be), so the slices that follow are not measured against a set the stream replaced and are counted as unlocated instead (R4-7, #4697).
- `vvc_config_from_parameter_sets` writes `num_bytes_constraint_info` 1 with a zero `general_constraint_info` byte (the form FFmpeg and MPEG's conformance files carry; GPAC writes 12), where it wrote 0 that no evidence writer produces. The GPAC comparison test now compares `general_constraint_info` and a tool-free test pins the length against the muxer's own record (`private/specs-verified/de-facto/isobmff/nal-video-isobmff.md`).
- `vvc_config_from_parameter_sets` writes `ptl_present_flag` 1 with the PTL record, chroma format, bit depth, maximum picture size and sublayer count read from the SPS, as GPAC and FFmpeg do; the old record (parameter sets only) left GPAC without profile, chroma or bit depth. An SPS with subpicture information before its bit depth keeps the old form (#4548).
- `AudioSpecificConfig::serialize_into` refuses an object type, sampling-frequency index, channel configuration, explicit rate or trailing bits wider than their fields with `FieldOverflow` instead of masking them (#4624).
- `AccessUnitSplitter::push` compacts the retained open NAL in place; a push that completes nothing no longer copies it, so a large NAL fed in small pieces is copied a bounded number of times (#4348).
- `frame` compiles under every feature combination: each framing's `FrameSync`
  implementation, helper and import is gated on its own codec feature, so a
  build with only `aac` and `mpeg-audio` (as `container-probe` takes) no longer
  fails on the AC-3 and DTS modules.
- `Ec3SyncframeInfo::parse_at` rejects a buffer that ends one byte short of the
  syncword with `BufferTooShort` instead of panicking on the byte past its end.
  Found by the new `broadcast_bitstream_rap` fuzz smoke run.
- The frame walk no longer extends an E-AC-3 access unit past the buffer when a
  dependent substream it folds in runs short: the unit is reported as the
  unfinished tail instead. Found by the new `broadcast_bitstream_frame` fuzz
  smoke run, whose inputs are pinned in `tests/frame_fuzz_regression.rs`.
- `nal::hevc_sps_id`/`hevc_pps_ids` return `None` for an empty input instead of
  panicking. Found by the new `broadcast_bitstream_rap` fuzz smoke run.
- An MPEG-2 video `sequence_header()` carrying a zero `horizontal_size_value`
  or `vertical_size_value` is rejected with `Error::InvalidValue` instead of
  yielding a zero geometry no decoder can use. H.262 §6.3.3 forbids either
  value being zero (a zero would emulate a start-code prefix).
  `Mpeg2SeqHeader::find` and `h262::parse_sequence_at` share the check, and
  `broadcast-bitstream/tests/mpeg2_sequence_size_zero.rs` pins it with the
  bytes that failed the fuzz smoke run.

### Changed

- `into_dac3` and `into_dec3` fill the new `isobmff` reserved fields with their zero default (#4619).
- MHAS framing cites ETSI TS 101 154 V2.10.1 clauses 6.8.3 and 6.8.4.1 (the RAP packet order was read from the draft of V2.7.1; the published order starts with `PACTYP_SYNC`). No behaviour change (#4548).
- Every wire field is read (and written) through the checked
  `broadcast_core::wire` family (`Reader`, `Writer`, `field`) instead of the
  panicking `*_at` readers (`dts_core`'s local `read_be_u32` is gone); accepted input and error values are
  unchanged (owner decision Q5).
- A finding's typed cause is `broadcast_core::error::WireError` (formerly
  `broadcast_core::damage::DamageCause`).
- `annexb::annexb_from_nals` is behind the `h264` feature (its caller is the
  H.264 path), so a build without it neither carries the helper nor its
  constant.
- The Annex B start-code scan (`annexb::find_start_code_prefix`) finds each `01`
  byte with `memchr` again, so a scan over a multi-megabyte access unit stays
  vectorised. The crate now depends on `memchr` (`default-features = false`).
- Feature `vvc` added (default on) for the H.266 decoders.
- `Error` drops the `Eq` derive (it keeps `PartialEq`): the optional `isobmff`
  glue wraps the box layer's error, which carries none.
- Initial contents: the exp-Golomb/RBSP bit reader (`bitreader`), RBSP
  emulation-prevention handling (`rbsp`), `NalCodec`, `AvcNalUnitType`,
  `HevcNalUnitType`, key-frame/IRAP and random-access-point classification, the
  SEI message walk and ATSC A/53 caption extraction (`nal`), Annex B and
  length-prefixed NAL iteration and conversion (`annexb`), and the incremental
  `AccessUnitSplitter` (`au`).
- `AvcSequenceParameterSet`/`AvcPictureParameterSet` typed wrappers, with
  conversions to `isobmff` decoder-configuration newtypes behind the `isobmff`
  feature.
- The access-unit splitter's open-NAL bound is the caller's (`AccessUnitSplitter::new(codec, max_open_nal_bytes)`); there is no default.
- `split_annexb` and `annexb_to_avcc` examples over a real committed Annex B
  fixture.
- The sequence parameter set decoders (`sps`), moved from `transmux`:
  `decode_avc_sps`, `decode_hevc_sps`, `decode_vvc_sps` (new `vvc` feature) with
  their profile/tier/level, dimension, chroma, bit-depth and VUI timing facts;
  `decode_avc_vui_timing`, `decode_hevc_vui_timing`, `decode_hevc_vps_timing`,
  `decode_avc_reorder_depth`, `decode_avc_slice_sps` and
  `decode_hevc_interlace_sps`; `decode_ptl` and `is_high_profile`; and the
  display-facts entry points `decode_avc_display_facts` /
  `decode_hevc_display_facts` returning the new `SpsDisplayFacts`.
- The coded picture facts (`facts`), moved from `transmux`'s display-geometry
  module: `AspectRatioIdc`, `SampleAspectRatio`, `PictureRect`, `VideoFormat`,
  `ColourPrimaries`, `TransferCharacteristics`, `MatrixCoefficients`,
  `ColourDescription`, `VideoSignalType`, `ActiveFormatDescription`, `BarData`
  and `EXTENDED_SAR_IDC`, with private fields and accessors throughout.
- The per-codec RFC 6381 helpers (`rfc6381`): `rfc6381_avc1`,
  `rfc6381_hvc1`, `rfc6381_vvc1` and `rfc6381_mp4a` (the last ungated, since it
  describes an audio configuration).
- A `decode_capture_sps` example over a real transport-stream capture, and a
  real-fixture test that walks `fixtures/ts/h264-aac.ts` to its first IDR's SPS.
- A `broadcast_bitstream_sps` fuzz target over every SPS decoder.
- `Ac3SyncframeInfo::into_dac3` and `DtsCoreFrameInfo::into_ddts` build the boxes with the new `isobmff` fields left empty (#4630).
- `AudioObjectType::Reserved`, `SamplingFrequencyIndex::Reserved` and `ChannelConfiguration::Reserved` carry a `broadcast_core::reserved::FieldValue` (5, 4 and 4 bits) instead of a `u8`: an out-of-range value is refused when the arm is built and `raw` no longer masks one into a different value. Build the arm with `From<u8>` (#4632).
- `AccessUnitSplitter::new(codec, max_open_nal_bytes)` takes the bound a still-open NAL or assembled access unit may reach; the unlimited `new(codec)` is gone and `with_max_open_nal_bytes` is deleted (it is `new`).
- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `annexb::normalise_nal_length_size` returns `Cow<'_, [u8]>`: a 4-byte-length access unit is borrowed after its framing is validated, not copied (#4352).
- `bitreader::bit_error`, `bitreader::bytes_needed` and
  `bitreader::write_bits_checked` are deleted: they were copies of the
  bit-field glue that now lives once in `broadcast_core::bits`
  (`BitError::into_error`, `bytes_needed`, `BitWriter::write_field`), with the
  same error values (#4248).
- The tolerant parsers take the `Findings` collector their findings go into:
  `nal::sei_messages`, `nal::caption_cc_data`,
  `hdr::HdrStaticMetadata::absorb_hevc_sei_nal`/`from_hevc_record`,
  `hdr10plus::{Hdr10PlusMetadata::hevc_sei_nal_payloads, from_hevc_sei_nal}`,
  `ac3_syncframe::{split_ac3_syncframes, split_ac3_syncframes_resyncing,
  split_ac3_syncframe_ranges, split_eac3_syncframes,
  split_eac3_syncframe_ranges}` and `au::split_access_units`. A caller with no
  channel for the reports passes a `Findings` it drops.
- `Hdr10PlusMetadata::from_hevc_sei_nal` returns `Option<Self>`: a message
  whose body does not parse is recorded in its `Findings` argument instead of
  being returned as an inner `Err`.
