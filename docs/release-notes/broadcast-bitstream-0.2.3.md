# broadcast-bitstream 0.2.3

_Released 2026-12-30._

For code that parses H.264, H.265, H.266, MPEG-2 video, AC-3/E-AC-3, DTS-HD, AV1 or AC-4 metadata: seven AC-4 tables of contents are now read, or refused, correctly; a VVC picture header is read in full for every picture; H.265 PPS ids above 15 are accepted; and the crate builds with `hevc`, `vvc` or `ac4` alone. On top of that the crate gains byte-exact writers for H.266 and H.264/H.265 parameter sets, DTS-HD asset descriptors, SEI time codes, HDR10 and HDR10+, HRD values, AC-3/E-AC-3 dialnorm and downmix fields, and a full AC-4 TOC reader and writer.

## New

- **H.266 (VVC) models with byte-exact writers**: `vvc::VvcSequenceParameterSet`, `vvc::VvcPps`, `vvc::VvcVideoParameterSet` (every syntax element, picture headers and slice headers through `vvc::VvcSliceHeader`), and the slice-header length `vvc::vvc_slice_header_len` / `vvc::VvcParamSets`. The CENC slice header of every sample of `mp4/frag/vvc.frag.mp4` matches GPAC's (#5283).
- **H.264 and H.265 parameter-set models with byte-exact writers**: `avc_params::{AvcSequenceParameterSet, AvcPictureParameterSet}` and `hevc_params::{HevcVideoParameterSet, HevcSequenceParameterSet, HevcPictureParameterSet}`. Every parameter set of the corpus round-trips byte-identically (#5283).
- **`dts_hd`**: the DTS-HD extension substream header and audio asset descriptors (`DtsHdExtensionSubstream`, `DtsHdAsset`), and `into_ddts` for the `ddts` box (#5283).
- **Access-unit splitter**: cuts H.266 byte streams without access unit delimiters into pictures (#5283).
- **`BitReader`**: `more_rbsp_data`, `expect_trailing_bits` and `rbsp`.
- **HRD**: `SpsDisplayFacts::hrd` for H.264 and H.265 SPS, `HrdParameters::{nal, vcl}` of `CpbSpec` (#5283).
- **AC-3 and E-AC-3 level and downmix fields**: `Ac3SyncframeInfo` and `Ec3SyncframeInfo` gain `dialnorm`, `dialnorm_db`, `compr`, `dolby_surround_mode`, `downmix` and (AC-3) the mix levels (#5283).
- **SEI time codes**: `TimeCodeSei::parse`, `time_codes_from_hevc_sei_nal` (H.265 time code), `parse_avc_picture_timing` and `picture_timing_from_avc_sei_nal` (H.264 picture timing), all returning `ClockTimestamp`s. `timecode` builds under `h264` alone as well as `hevc` (#5283).
- **MPEG-2 video (`h262`)**: `SequenceHeaderGeometry::sequence_extension`, `parse_picture_at`, `find_group_of_pictures_header`, `parse_group_of_pictures_at`, and `frame_rate_extension()` on the geometry (#5283).
- **H.266 SPS**: `VvcSpsInfo::timing`, `VvcColourDescription::full_range` and `VvcSpsInfo::vui_aspect_ratio` (#5283).
- **HDR10 and HDR10+**: `HdrStaticMetadata::absorb_avc_sei_nal`, `av1::parse_metadata_obu`, `HdrStaticMetadata::absorb_av1_metadata_obu`, `Hdr10PlusMetadata::from_av1_metadata_obu`, `av1::metadata_obus`, `HdrStaticMetadata::absorb_av1_obus`, `Hdr10PlusMetadata::av1_sample_carries_hdr10plus`, `av1::sequence_colour_config` (#5283).
- **Alternative transfer characteristics**: `HdrStaticMetadata` reads the SEI message from H.264 and H.265: `preferred_transfer()`, `with_preferred_transfer`, `effective_transfer(vui)`, `to_hevc_declarative_sei_nal` (#5283).
- **`ac4_toc::ChannelMode::from_ch_mode`**, the inverse of `ch_mode`.
- **`ac4_toc::Ac4Toc`** holds the whole TOC and implements `Serialize`; a TOC that was read is written back byte for byte. `Ac4Toc::parse` now reads `bitstream_version` 0 and 1 (`Ac4PresentationInfo`, `Ac4SubstreamInfo`; built from the specification alone) (#5283).
- **`hevc_vps_id` and `hevc_pps_id`**; `avc_sps_id` no longer needs the `h264` feature.

## Behaviour changes

- **VVC picture header**: `vvc::VvcPictureHeader` now reads the picture-header tail (`ph_qp_delta`, `ph_joint_cbcr_sign_flag`, the SAO and deblocking fields) for every picture, not only inter slices. A slice header that was 8 bits short on RA streams is now right.
- **H.265 PPS ids**: `hevc_pps_ids` and `hevc_slice_pps_id` accept ids up to 63, as the syntax allows. Code that relied on 15 being the top now sees the larger ids.
- **AVC parameter-set collection**: `avc_access_unit_parameter_sets` keeps at most one SPS per id and one PPS per id, the later replacing the earlier; the lists were unbounded.
- **HEVC configuration**: `codec_config_ext::hevc_config_from_sps_pps_vps` now fills `numTemporalLayers` and `temporalIdNested` from the SPS; it wrote 1 and 0, so a temporally scalable stream was declared not scalable.
- **MPEG-2 frame rate**: `h262::SequenceHeaderGeometry::frame_rate` applies the sequence extension's `frame_rate_extension_n` / `_d`; a stream that uses the extension now reports a different rate than before.
- **AC-4 table of contents**: `Ac4Toc::parse` now reads `presentation_config` 1 and 4, the 8 and 9 bit `channel_mode` codes, shared or gapped substream groups, and `oamd_common_data()` with additional data. A `variable_bits` value above 31 bits is refused (it could overflow and panic with overflow checks, found by the `broadcast_bitstream_ac4_toc` fuzz target). `Ac4DsiV1::from_toc` is unchanged for a TOC that was already read correctly.
- **DTS-HD**: `dts_hd::DtsHdExtensionSubstream::parse` now steps over each asset descriptor by its length, as the format says, instead of reading straight on.
- **HRD counts are bounded**: the H.265 `hrd_parameters()` parser (in the VUI and in the VPS, now one parser) and the H.266 `general_timing_hrd_parameters()` parser refuse a `cpb_cnt_minus1` or `hrd_cpb_cnt_minus1` above 31, as the H.264 parser and the display-facts walkers already did; they accepted any 32-bit value (#5347).
- **Bit reader speed**: the exp-Golomb reader (`BitReader::read_bits`, `read_ue`, `read_se`) reads whole bytes; same values, cursor and errors (#5220).

## Upgrading

No code change is needed for the fixes and the speed-up. New items are additive. Code that feeds H.265 or H.266 streams with an HRD count above 31 now gets an error. Code that used `hevc_pps_ids` assuming a 15 ceiling, or that relied on `VvcPictureHeader` skipping the tail on intra pictures, should be reviewed.

---

Published from tag `broadcast-bitstream-v0.2.3`.
