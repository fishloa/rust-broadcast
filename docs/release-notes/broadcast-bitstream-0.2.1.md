# broadcast-bitstream 0.2.1

_Released 2026-12-17._

This release adds two codecs and removes per-picture allocations from the hot paths. It is a 0.x patch under the workspace version policy although it is largely additive.

- **AV1** (`av1`, default on): OBU walkers for low-overhead and Annex B streams, the whole `uncompressed_header()` with caller-threaded reference state, tile-group layout, temporal-unit classification and `tile_data_ranges` for CENC subsample maps; verified frame by frame against FFmpeg's `trace_headers` on twelve libaom streams.
- **VP9** (`vp9`, default on, de facto: VP9 bitstream v0.6 pinned by the libvpx test vectors): the uncompressed header with caller-held `Vp9StreamState` and `Vp9Limits`, and the Annex B superframe index read and written as libvpx lays it out.
- `nal::sei_messages_in` and inline slice-header reads remove the per-picture allocations of SEI and slice-id walks (#4949, #4951); the Annex B access-unit splitter no longer rescans leading junk or rebuilds its buffers (#4933, #4952); RBSP unescape is 96% faster on a 64 KiB NAL.
- An H.264 SPS with `frame_mbs_only_flag = 1` skips the slice-header walk, so a malformed slice under it classifies as `Frame` rather than `Unknown` (#4950).

Requires `broadcast-core` 0.1.2 for its LEB128 reader.

## Changes in detail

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

---

Published from tag `broadcast-bitstream-v0.2.1`.
