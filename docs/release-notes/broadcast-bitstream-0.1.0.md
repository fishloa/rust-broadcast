# broadcast-bitstream 0.1.0

_Released 2026-12-04._

This is the first release of `broadcast-bitstream`, the codec bitstream layer below `transmux`: exp-Golomb/RBSP reading, NAL and Annex B handling, H.264/H.265/H.266 parameter sets and slice headers, interlace and display facts, HDR metadata, and the frame sync walks for AAC, MPEG audio, AC-3/E-AC-3, DTS and AC-4. It follows no published version and is non-breaking for a new caller; the entries below record the caller bounds and moved APIs a caller from `transmux` meets. The crate is `no_std` + `alloc`, with per-codec features on by default.

## Highlights

- `slice_header::avc_slice_header_len` and `hevc_slice_header::hevc_slice_header_len` return the whole header length through the last syntax element before slice data, counting emulation-prevention bytes. They are verified against 480 slice headers of seven clips and the clear runs Bento4 and GPAC write under `cbcs` (#4688).
- `sps` decodes AVC, HEVC and VVC parameter sets with profile/tier/level, dimensions, chroma, bit depth and VUI timing; `decode_avc_display_facts` and `decode_hevc_display_facts` return `SpsDisplayFacts`, and `facts` holds the coded-picture enums with private fields and spec labels.
- `frame` is the one audio frame sync walk: `split_frames_with_tail`, `find_sync`, `adts_frame_payload`, `FrameSync` and `SyncParse` for ADTS, MPEG audio, AC-3, E-AC-3 and DTS. An unfinished tail is reported for the caller to carry into the next payload.
- `nal` owns random-access classification (`RapKind`, `rap_kind_of_access_unit`, `avc_recovery_point`, `is_leading_picture`), parameter-set validation, the PPS/SPS id readers and the ATSC A/53 caption and SEI walks. `user_data` decodes T.35 and GA94 AFD and bar data for H.262, AVC and HEVC.
- `ac4_syncframe` parses and builds ETSI TS 103 190-1 Annex G sync frames and reads Table E.1 timing; `mpeg_audio` gained the LAME/Xing `Info` tag with encoder delay and padding, and `MpegAudioVersion` is typed.
- `codec_config_ext` builds ISOBMFF configuration records: `avc_config_from_sps_pps`, `hevc_config_from_sps_pps_vps` and `vvc_config_from_parameter_sets`, with VVC PTL, chroma and bit depth written as GPAC and FFmpeg do (#4548).
- Tolerant parsers take a `Findings` collector and convert each skip to `broadcast_core::damage::Damage`: SEI messages, caption data, HDR metadata, AC-3 splitters and the access-unit splitter record findings instead of dropping broken structures.
- Examples (`split_annexb`, `annexb_to_avcc`, `print_adts_headers`, `print_mpeg_audio_headers`, `split_audio_frames`, `decode_capture_sps`, `print_capture_slices`) run on committed fixtures, and fuzz targets cover SPS, slice headers, frame walks, HDR10+ and the audio parsers.

```rust
use broadcast_bitstream::frame::{AdtsSync, FrameSync, adts_frame_payload};
use broadcast_bitstream::{Findings, split_frames_with_tail};

let mut findings = Findings::new();
let split = split_frames_with_tail::<AdtsSync>(bytes, &mut findings);
for (_, (_, frame, header)) in split.frames().iter().enumerate() {
    let _payload = adts_frame_payload(header, frame);
}
```

## Breaking changes and migration

No published version exists. A caller of the code moved out of `transmux`, or of the pre-publication API, meets the following; see `docs/history/MIGRATION-2026-12.md` sections 9, 10 and 11.

### Caller-owned bounds and scratch space

`AccessUnitSplitter::new(codec, max_open_nal_bytes)` replaces `new(codec)` and `with_max_open_nal_bytes`; there is no unlimited form. `avc_slice_header_len`, `hevc_slice_header_len`, `AvcParamSets::slice_header_len` and `HevcParamSets::slice_header_len` take a final `scratch: &mut Vec<u8>` for unescaped header bytes; reuse one buffer across NAL units (#4696).

```rust
// before
let len = sets.slice_header_len(nal, window)?;
// after
let mut scratch = Vec::new();
let len = sets.slice_header_len(nal, window, &mut scratch)?;
```

### Moved and deleted APIs

`AvcSlicePps::new` is removed: `decode_avc_slice_pps` is the constructor. `AvcSequenceParameterSet`/`AvcPictureParameterSet` typed wrappers convert to `isobmff` configuration newtypes behind `isobmff`. The SPS, slice-header, HDR, codec-config, audio and user-data modules moved here from `transmux`; import from `broadcast_bitstream` rather than `transmux`. `annexb::start_code_positions` is crate-private; `find_start_code_prefix` stays public. `bitreader::{bit_error, bytes_needed, write_bits_checked}` are deleted in favour of `broadcast_core::bits` (#4248). `AvcRecoveryPoint`, `RapKind`, `VvcSpsInfo` and `HevcReorderDepth` carry new fields and accessors; `Hdr10PlusMetadata::from_hevc_sei_nal` returns `Option<Self>` and reports a bad body through `Findings`.

### Contract and errors

`Parse`, `Serialize` and the rest of the wire contract come from `broadcast_core`; `BitError` carries the shared kinds and `into_error()` is lossless. `ScramblingControl::Reserved` and the AAC reserved arms carry `broadcast_core::reserved::FieldValue<..>` instead of `u8` (#4632). `Error::Unsupported` names syntax the parser does not implement, and `Error` drops `Eq` because the optional `isobmff` glue wraps the box layer's error.

## Fixed

- **Configuration records** (#4713): the AVC/HEVC/VVC builders return an error instead of a record their own serialiser cannot write (an SPS bit depth beyond `avcC`'s trailer, or a parameter set longer than its 16-bit length), so the TS demuxer leaves the track unconfigured until a usable set arrives.
- **Allocation per NAL** (#4696, #4697): slice-header parsing reuses a scratch buffer, the parameter-set caches use a small id table, and `iter_length_prefixed_nals` sizes its list from a first walk. A re-sent SPS/PPS that fails to decode removes its cached entry.
- **VVC records** (#4548): `vvcC` writes the constraint-info and PTL forms real files carry; profile, chroma and bit depth no longer disappear.
- **Checked widths** (#4624, #4630): `AudioSpecificConfig` refuses over-wide fields with `FieldOverflow`; codec-config builders fill reserved fields instead of writing invalid boxes.
- **Buffer walks**: E-AC-3 `parse_at` and the HEVC SPS/PPS id readers return `BufferTooShort`/`None` instead of panicking; the frame walk reports an unfinished tail instead of reading past it. Found by fuzz smoke runs and pinned in `tests/frame_fuzz_regression.rs`.
- **Feature gating and lacing** (#4348): `frame` builds under every codec combination, `AccessUnitSplitter::push` compacts in place, Annex B scanning uses `memchr` again, and a zero `horizontal_size_value`/`vertical_size_value` in an MPEG-2 sequence header is `Error::InvalidValue`.

## Full changelog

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

---

Published from tag `broadcast-bitstream-v0.1.0`.
