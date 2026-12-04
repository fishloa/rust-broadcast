# transmux 0.34.0

_Released 2026-12-04._

This release completes the move to stage-based, streaming media handling and splits out the codec bitstream, ISO BMFF box and runtime modules that used to live here. It follows transmux 0.33.0 and is the largest recent upgrade: every whole-buffer demux, mux and package path has a streaming stage counterpart, and almost every memory bound is now supplied by the caller. It is a breaking release; read the migration notes and plan a coordinated upgrade with the sibling crates named below.

## Highlights

- **Every input and output streams.** `Mp4Demux`, `StreamingTsDemux`, `StreamingFlvDemux`, `StreamingPsDemux`, `MatroskaDemux` and the new mux/segmenter/transform stages speak one `Stage` vocabulary. `MuxInput::{Track, Sample, Discontinuity, Flush, TrackRemoved}` goes in and `MuxOutput::{Bytes, BytesAt, Init, Segment, Discontinuity, Text}` comes out; no stage holds the samples it converts. CLI outputs now include Matroska, FLV, Smooth and LL-HLS.
- **One interleave point.** `InterleaveStage` merges tracks into exact cross-timescale decode order with caller-supplied `InterleaveLimits`; FLV and RTMP no longer reorder. A limit reaches the caller as `Damage` and the earliest held sample is released out of order rather than failing the run (#4423).
- **Damage is a first-class output.** `DemuxEvent::Damage` and `Output::Damage` carry the workspace's one report; a `DamagePolicy` decides whether to report or stop. TS, FLV, PS and Matroska demuxers now report units they used to drop silently, including lost PES units and resynchronised packs.
- **Caller-owned bounds everywhere.** TS, PS, FLV, RTP, Matroska, segmenter and interleave limits are required literals with no defaults or `#[non_exhaustive]`; damaged-unit policy, init windows, pending bytes, PCR fill, track holds and demux feeds are all explicit (#4334 to #4387, #4708).
- **Protection at sample level.** CENC and CBCS protection rides on `Sample::protection` and `TrackSpec::protection`; key rotation and multi-key `seig` groups pass through a CMAF/fMP4 repackage, and `CencDecryptStage` decrypts them from a caller-supplied `KeyMap`. `cens` and `cbc1` are supported, and AVC/HEVC slice headers stay clear under `cenc`, `cens` and `cbcs` (#4318, #4529, #4688).
- **Codec seam.** The optional `codec` feature adds `TranscodeStage`, which runs one track through a caller's `broadcast_codec::Decoder`/`Encoder` and announces it from the encoder's parameters. The crate names no codec implementation (#4424).
- **Codec bitstream parsing moved out.** SPS, NAL, Annex B, access-unit splitting, slice headers, HDR, codec-config glue and audio parsers now live in `broadcast-bitstream`; the box layer and writer live in `isobmff`. Import moved items from those crates rather than through this crate's root.

```rust
use transmux::UnitLossPolicy;

let policy = UnitLossPolicy::DeliverFlagged;
```

## Breaking changes and migration

### Stage pipeline and removed whole-buffer APIs

- `Media`, `Track`, `Fmp4Demux`, `ProgressiveDemux`, `TsDemux`, `FlvDemux`, `RtmpDemux`, `RtpDepacketiser`, `WebmDemux`, `PsDemux`, `ProgressiveMux`, `TsMux`, `CmafMux` and their `Package` impls are deleted. Drive the streaming stages instead: `Mp4Demux`, `StreamingTsDemux`, `StreamingFlvDemux`, `MatroskaDemux`, `StreamingPsDemux`, `CmafMuxStage`, `ProgressiveMuxStage`, `TsMuxStage`, `MkvMuxStage`, `FlvMuxStage`, `RtmpMuxStage`, `RtpPacketiserStage` and the segmenters. Tests collect through `test_harness::collect`.
- The whole-input CLI helpers (`run_bytes`, `run_bytes_with`, `Output`) and repackaging helpers (`Repackage::run_media`, `select_tracks*`, `trim`, `for_media`) are deleted. Use `cli::run_seekable`, `run_forward`, `run_seekable_with` and `test_harness::cli_run`.
- `cli::Emit` gains a required `rename_side(from, to)`; the TS-HLS, Smooth and manifest outputs place files with it (R4-1, #4697). `cli::Opts::data_identity` and `Args --data-identity` map an opaque data track's identity to another container family.
- `Repackage::trim`, the `Package` impls and inherent `push`/`take_ready*`/`flush` methods are replaced by `MuxInput` feeding and `feed`/`poll`/`finish`. `MuxInput::TrackRemoved` is the mux-side removal; a fixed-track-set muxer refuses it.
- `SmoothOrigin::from_tracks` takes `(Timescale, &[Sample])` items, and `SmoothPackager::package_track_fragment` takes `&TrackSpec` and `&[Sample]`. `flv::on_metadata_body` takes `&[TrackSpec]`, and the FLV tag-body syntax lives in `rtmp_runtime::flv`.

### Caller-supplied limits and policies

- Change limit-less constructors to literals: `TsDemuxLimits::new` now takes `max_degraded_events`, `max_programs`, `max_es_pids` and `max_pes_total_bytes` (#4708); `PsDemuxLimits::new` takes `max_total_held_bytes`, `max_streams` and `fallback_frame_duration` (#4583); `StreamingFlvDemux::new` takes `FlvDemuxLimits` with `max_resync_bytes` (#4648); `RtpStreamLimits::new` takes `max_track_wall_skew`; `MatroskaDemuxConfig::new` takes `max_held_bytes`.
- `segmenter::PendingLimits { max_samples, max_bytes }` is a required last argument of every segmenter constructor (#4379). `InterleaveStage::new(InterleaveLimits, InterleaveOrder)` takes the caller's caps (#4423). `RtpPacketiserStage::new(mtu)`, `TrackAligner::new(tracks, max_held_samples)`, `TimelineJumpConfig::new(backward, forward_slack)` and `DashPackager::new(min_buffer_time)` replace defaults and `with_*` setters (#4560).
- `UnitLossPolicy` chooses what a damaged TS unit becomes: `Drop` (the `new` default) drops and reports; `DeliverFlagged` delivers it with `SampleFlags::damaged` (#4717). `SampleFlags` gains `damaged`; its `Debug` names the field only when set.
- `TsMuxStage::new` takes `max_pcr_fill`, and the TS-HLS segmenter takes `TsHlsTimings { max_pcr_fill, catch_up_hold }`; a gap past the caller's bound becomes a discontinuity and a report (#4668).
- `validate_media_segment`, `validate_cmaf_track` and `cenc_segment::protect_init_segment` take `&isobmff::Limits`.

### Error, identity and damage types

- Typed errors replace strings and generic variants: `InvalidConfig`, `FedAfterFinish`, `InputModeMismatch`, `TrackSetFixed`, `TrackRemovalNotCarried`, `DuplicateTrack`, `NoTracks`, `PidSpaceExhausted`, `UnannouncedTrack`, `TrackAlreadyStarted`, `UnsupportedTsCodec`, `UnsupportedSmoothCodec`, `SampleTimeOutOfRange` and `CencKeyNotFound` (#4700, #4701, #4729). Match the variant rather than `Display` text.
- `TrackId` is deleted from this crate: use `broadcast_core::ids::TrackId`. A demuxer that runs out of ids reports `FieldOverflow` or `TrackDropped` instead of wrapping.
- CENC/CBCS protection now rides on each sample; `Track::encryption`, `TrackEncryption`, `CencEncryptor`, `CencDecryptor`, `KEY_LEN`, `ExtXKey` and `HlsEncryptionMethod` are gone. Use `CencEncryptStage`, `CencDecryptStage`, `SampleAesStage`, `broadcast_hls::SessionKey` and `isobmff::cenc::KEY_LEN`.
- `CodecConfig::Data` is a struct variant over `DataIdentity`; `CodecConfig::Vp8` gains `config`, and `SampleProtection` gains `key_group` and `keyed_entry`, so literals and exhaustive patterns need the new fields.
- `Severity` gains `Info`; several CMAF checks are downgraded and three brand checks are removed. No check cites ISO/IEC 23000-19; the model cites the editions actually held (#4548, #4649).
- Struct-like error variants are `#[non_exhaustive]`: use `..` in patterns and constructors from other crates.
### Moved modules and imports

- Bitstream parsing moved to `broadcast-bitstream`: `sps`, `bitreader`, `rbsp`, `nal`, `annexb`, `au`, `slice_header`, `interlace`, `hdr`, `hdr10plus`, `user_data`, `mpeg2`/`h262`, `mpeg-audio`, `aac_asc`, `ac3_syncframe`, `dts_core`, `mhas`, `nalu_ext`, `codec_config_ext` and `rfc6381`. Field access becomes accessor methods and struct literals become constructors; `DisplayFacts` is now `SpsDisplayFacts`. `DisplayGeometry`, `ActiveFormat` and the display trackers stay here.
- The ISO BMFF box layer moved to `isobmff`: box headers and iterators, codec configuration boxes, sample entries, `moov` tree, `emsg`, `cenc`, `smooth` and `dovi`. Import them from `isobmff`; sample-entry protection policy and `dovi_config` conversions stay here.
- Runtime modules moved to `broadcast-net`: `abr`, `backoff`, `timeouts`, `net`, `range`, `range_request`, `content_range`, `http_date`, `url_ref`, `weighted_queue`, `MonoUtc`. The failure counter is `broadcast_net::failures` (#4403).
- `rtp_packet::payload` now owns the RTP payload formats; `broadcast_smooth::FourCc` and `broadcast_smooth::SmoothManifest::protection` replace string constants and a second XML walk (#4245, #4246).
- Each container spoke is a default-on feature: `flv`, `rtp`, `ps`, `matroska`, `hls` and `captions`. `default-features = false` keeps the IR and MP4/TS paths. `dvb-si` stays unconditional.
- Wire-contract items (`Parse`, `Serialize`, `len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) come from `broadcast_core`, not `broadcast_common`. Re-exports of `CencScheme`, `KlvItem`, `rtcp`, `SMOOTH_TIMESCALE`, `FOURCC_*` and `live_join::RapKind` are deleted; use the owning crate.

### Contract

- Follows the broadcast-core 0.1 contract: shared error kinds are `#[non_exhaustive]` with `Kind::new(..)`, bit writes past the end are `OutputBufferTooSmall`, `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns `Result`, `Demand` is an enum and damage reports carry `broadcast_core::ids::TrackId` with `with_*` builders.

## Fixed

- **TS demux and resourcing:** a PES header split across TS packets now keeps its declared length; a continuity-gap section and scrambled packets are no longer welded into data; a programme removed from the PAT releases its tracks and PIDs; a programme's PCR lift reaches a PID first stamped after a discontinuity (#4708). Packets held before the PMT now use the same scrambling and loss logic as live packets.
- **TS memory and speed:** promotion runs only when a waiting PID receives a packet or a stepped-over head times out, instead of after every null packet; probe backlog entries charge their slot; the pre-PMT queue no longer keeps an entry per replayed payload (#4708).
- **Mux timing:** `TsMuxStage` keeps each track's original PID and `stream_id`, writes a changed PAT/PMT at the point of the change, and reports a decode time clamped to the stream origin (#4729). An AC-4 frame over 16 KiB across two PES packets is carried with a per-codec bound and a damage report (#4708).
- **Segmenters:** LL-HLS closes the open segment only for a track with samples and no pending break; no sample, part or `EXTINF` measures a span across a break of its own track (#4732, #4743). DASH keeps a track whose first segment opens at a recorded break, so the MPD names every Represented track (#4732).
- **Other containers:** Matroska refuses an out-of-range sample time instead of writing a wrapped value; Program Stream caps a 32-bit duration overflow and reports it; a TS-HLS `tsanalyze` oracle now parses the dot-padded `Unexpect:` count instead of always seeing zero (#4729, #4731).
- **MP4 and protection:** an unrepresentable edit shift is reported and the track plays unshifted; a multi-key sample with a guessed key-index width is refused; `cens`/`cbc1` and multi-key pass-through have tool-backed and conformance-file checks (#4529, #4559).
- **CMAF brands:** the fragmented `ftyp` is `iso6` with `iso6` compatible, matching the `default-base-is-moof`, `tfdt` and version 1 `trun` features the fragments use (#4704).

## Full changelog

- SCTE 35 `emsg` examples and tests use version 1 with a PeriodStart-relative `presentation_time` (ANSI/SCTE 214-1:2024 §7.7.1(2), §7.7.3, `private/specs-verified/scte/dash/scte-214-1-2024.md`).

### Breaking

- Caller configuration mistakes, stage-misuse conditions, caller caps and a missing CENC key are typed: `Error::InvalidConfig { field, rule }`, `Error::FedAfterFinish`, `Error::InputModeMismatch`, `Error::TrackSetFixed`, `Error::TrackRemovalNotCarried`, the shared `Error::LimitExceeded` and `Error::CencKeyNotFound { track, kid }`. They replace `InvalidInput`/`UnsupportedFeature` strings for target durations, part targets, windows, MTUs, plan bounds, post-finish feeds, input modes, fixed track sets, reorder/pending/PT caps and a missing `default_KID` key. Match the variant, not the text (#4700 R5-2, #4701 item 8).
- The stage conditions formerly returned as `Error::InvalidInput("duplicate track_id")` / `"... no tracks"` / `"too many tracks: elementary PID exceeds 0x1FFF"` are typed: `Error::DuplicateTrack { track }`, `Error::NoTracks` and `Error::PidSpaceExhausted`. Match the variant; the strings are deleted (#4700, #4701 item 8).
- `TsDemuxLimits` has a last field, `damaged_units: UnitLossPolicy`; `TsDemuxLimits::new` keeps its arguments and sets `Drop`, `with_damaged_units` states it. A packet buffered before the PMT and a live packet follow the one policy: under the default `Drop` a unit that lost packets (a continuity gap inside it) or is short of its declared length is dropped and reported for both, so a capture whose units are all damaged (the public `m6-single.ts` E-AC-3 PIDs) announces no track for them; `DeliverFlagged` delivers them (#4717).
- `SampleFlags` has a `damaged` field; its `Debug` text names it only when set, so every existing golden of an undamaged sample is unchanged (#4717).
- `TsDemuxLimits::new` takes three more arguments, and the struct three more fields, all the caller's: `max_programs` (programmes the PAT may name, past which each is reported as `DamageKind::LimitReached` and not followed), `max_es_pids` (elementary PIDs the PMTs may declare, likewise) and `max_pes_total_bytes` (bytes allocated by every PID's in-progress PES buffer together, counted by capacity; past it the PID whose buffer grew loses its unit with a `DiscontinuityKind::BudgetExceeded` and damage, and resynchronises at its next PUSI). The `transmux` binary, `media-doctor` and `multimux` hold 512, 2048 and 64 MiB (audit R9-2, R9-6, #4708).
- `PsDemuxLimits::new` takes two more bounds after `max_held_bytes`: `max_total_held_bytes` (what all streams together hold before announcement, each held sample charged its record as well as its payload; past it the stream that grew the hold is dropped with `TrackDropped`) and `max_streams` (distinct streams tracked; the rest share one skipped stream and are reported as `LimitReached`). The `transmux` CLI and multimux use 512 MiB and 256 (#4708).
- The `ftyp` of every CMAF/fMP4 initialisation segment is major `iso6`, compatible `iso6` (it was `iso5` with `iso5`, `iso6` and `mp41` compatible): the fragments use `default-base-is-moof`, `tfdt` and version 1 `trun`, which `iso5` and `mp41` do not cover (`isobmff::writer::FileType::fragmented`, #4704).
- `cli::Emit` has a required method `rename_side(from, to)`, which moves a file written with `side` to a path (subdirectories allowed); the `transmux` binary's Smooth output places each fragment with it once the quality levels' bitrates are known (R4-1, #4697).
- `TsMuxStage::new` takes a third argument, `max_pcr_fill: Duration`, and `StreamingTsHlsSegmenter::new`/`with_start_sequence` take a last one: the largest gap between two PCR stamps the muxer fills with PCR-only packets. A decode-time jump or sample duration past it is no longer filled (a 2^36-tick jump asked for about 3.6 GB inside one segment); the packet after the gap carries `discontinuity_indicator` (ISO/IEC 13818-1 §2.4.3.5) and `take_damage()` on either type reports a `DamageKind::LimitReached` (#4668). The `transmux` binary uses 10 s.
- `SmoothPackager::stream_bitrates` is replaced by `stream_quality_levels` (the `QualityLevel` each stream states), which the CLI expands the fragment path from.
- `Error::UnannouncedTrack { track }` is the one error for a sample (or `set_start_decode_time`) naming a track the stage was never told about, raised by every segmenter, mux, packetiser and transform stage. It replaces `RebaseUnannouncedTrack`, `InterleaveUnannouncedTrack`, `CencUnannouncedTrack`, `FlvError::UnknownTrack` and the untyped `Error::InvalidInput("... unknown track_id" / "... unannounced track")` strings, which carried no track id.
- `set_start_decode_time` on `Segmenter`, `StreamingTsHlsSegmenter` and `LlHlsSegmenter` is set once per track, before the track's first sample: once the track has taken a sample it returns the new `Error::TrackAlreadyStarted { track }` instead of silently rewinding the clock between segments. `set_start_time` stays a no-op once any track has started (it used to test for pending samples, which a finished segment empties).
- `StreamingTsHlsSegmenter::new` and `with_start_sequence` take a `TsHlsTimings { max_pcr_fill, catch_up_hold }` instead of the bare `max_pcr_fill` `Duration`: the 1 s hold for a cut waiting on lagging audio was a library-chosen constant and is now the caller's. `transmux`'s CLI holds 1 s.
- `FlvDemuxLimits`, `PsDemuxLimits`, `RtpStreamLimits` and `TsDemuxLimits` are no longer `#[non_exhaustive]`: a caller builds them as a literal, as `docs/API-CONVENTIONS.md` says of every `*Limits` value struct.
- `StreamingFlvDemux::new` and `strict` take a `FlvDemuxLimits { amf0, max_resync_bytes }` (a `NonZeroUsize`) in place of `Amf0Limits`, and `with_max_resync_bytes(Option<NonZeroUsize>)` is deleted: the scan behind a damaged header had no bound by default. The `transmux` CLI examines at most 1 MiB per feed (#4648).
- `Severity` gains `Info`. The CMAF checks only some writers follow are `Info`, worded as the validator's reading: `init.cmf2.edit-list`, `media.cmf2.trun-version`, `media.cmf2.sample-duration`, `media.cmf2.sample-size`, `media.cmf2.sample-flags` (were `Error`), `media.styp.missing` and `media.moof.multi-traf` (were `Warning`). `track.tfdt.discontinuity` is an `Error` only for an overlap (14496-12:2026 8.8.12.1) and a `Warning` for a gap. The `init.ftyp.cmaf-segment-brand`, `init.ftyp.cmaf-minor-version` and `media.styp.cmaf-minor-version` checks are removed with `isobmff`'s brand findings. No check cites ISO/IEC 23000-19 any more: the text is not held, and `media.tfhd.default-base-is-moof`, `media.sample.non-sync-first` and `media.tfdt.missing` cite DASH-IF IOP v4.3 and the writers' evidence (`private/specs-verified/de-facto/isobmff/cmaf.md`) (#4548, #4649).
- Follows `isobmff`: `OpusSpecificBox` and `Vp9ConfigurationBox` literals carry the new `trailing` field (#4630).
- `Error` gains `ProtectionNotCarried`; `ProgressiveMuxStage`/`PlanPass`, `TsMuxStage`, `StreamingTsHlsSegmenter`, `MkvMuxStage`, `FlvMuxStage`, `RtmpMuxStage`, `RtpPacketiserStage` and `SmoothSegmenter` refuse a protected track or sample with it instead of writing ciphertext labelled as clear media (`MuxInput::require_clear` is the one check). `TrickPlayStage` no longer clears `Sample::protection` (#4608).
- `video_picture_facts` takes a `&Sample` instead of its bytes, so a protected sample is read only where its subsample map leaves bytes in the clear. `TrackSpec` gains `unrecognised_protection`; the `Error` enum gains `UnrecognisedProtectionScheme`; `AbandonReason` gains `ContentEncrypted` (#4599).
- Follows the broadcast-core 0.1 contract: the shared error kinds are `#[non_exhaustive]` and built with `Kind::new(..)` (a pattern on one needs `..`), `BitError` carries the shared kinds (a bit write past the end is `OutputBufferTooSmall`), `stage::Instant` counts nanoseconds, `Stage::on_deadline` returns a `Result`, `Demand` is an enum, and a damage report's track is a `broadcast_core::ids::TrackId` with `with_*` builders; any public item here that takes or returns those types follows them.
- `TrackId` (and `ir::TrackId`, with its conversions to and from the box layer's) is deleted: use `broadcast_core::ids::TrackId`. A demuxer that runs out of track ids reports it (`FieldOverflow` from the TS and FLV demuxers, a `TrackDropped` damage report from the PS demuxer) instead of wrapping. `RebaseStage::on_deadline` returns the release failure it used to drop.
- `PsDemuxLimits::new` takes `fallback_frame_duration` (90 kHz ticks) for a video frame whose spacing cannot be measured; the 3600 default is gone (#4583).
- `RtpStreamLimits::new` takes `max_track_wall_skew` (a `Duration`); the one-hour bound is the caller's (#4583).
- `RtpPacketiserStage::new(mtu)` takes the payload budget; `with_mtu`, `Default` for the stage and `DEFAULT_MTU` are removed (#4583).
- `rtp::sdp_media` returns a `broadcast_common::sdp::SdpMedia` and `rtp_sdp::{sdp_track, first_encoding_name, attribute_of_payload}` take one, instead of an `sdp_types::Media`; the crate no longer depends on `sdp-types` (a release of it is not a release of this crate).
- `DashPackager` has no `Default`: `DashPackager::new(min_buffer_time)` takes `MPD@minBufferTime`, and the `min_buffer_time` field is public; `LlDashPackager::new` takes it too (after `latency_target`). The packager wrote 2 s into every MPD before; callers passing 2 s render the same bytes (#4560).
- `ps_demux::{MAX_PES_BYTES, PsLimits}` are no longer re-exported; use `mpeg_ps::{MAX_PES_BYTES, PsLimits}` (#4560).
- `Repackage` and `RepackageOutput` (the whole-buffer `run`/`run_transformed` driver) are removed from the public API and live in `test-harness` as `test_harness::repackage`; the public form is the stage chain (`Mp4Demux`, `MuxChain`, `Segmenter`). `mux_stage::Passthrough` (crate-private) moved with it (#4560).
- The root no longer re-exports `CencScheme`, `KlvItem`, the `rtcp` module and its types, `SMOOTH_TIMESCALE` or `SMOOTH_DEFAULT_TIMESCALE`, nor `cenc_decrypt::CencScheme`; import them from `broadcast_core`, `broadcast_common::klv`, `rtp_packet::rtcp` and `broadcast_smooth` (#4560).
- `timeline::TimelineJumpConfig::new(backward, forward_slack)` replaces `Default`, `with_backward`, `with_forward_slack`, `DEFAULT_JUMP_BACKWARD` and `DEFAULT_JUMP_FORWARD_SLACK`; the caller supplies both thresholds (#4560).
- RTMP/FLV limits are the caller's: `StreamingFlvDemux::new(Amf0Limits)` and `strict(Amf0Limits)` (no `Default`), `RtmpMuxStage::new(ChunkLimits)` and `with_chunk_size(size, ChunkLimits)` (no `Default`; the chunk and message ceilings are the peer's), and `on_metadata_body`'s `source` carries its `Amf0Limits`. The `cli` binary holds its own values.
- `SampleProtection` gained `keyed_entry` (the keyed IVs and subsamples of a multi-key `seig` group, `Option<Arc<MultiKeySampleInfo>>`); a literal needs the field. `Error::CencKeyNotFound { track, kid }` is new (#4318).
- `CencDecryptStage` no longer refuses a sample that names a `seig` group with `KeyRotationNotCarried`: it decrypts it (see Added), and a sample whose key the set lacks is `CencKeyNotFound` naming the KID (#4318).
- `CodecConfig::Vp8` gained `config` (the `vpcC` record, `isobmff::vp9::Vp9ConfigurationBox`); a literal or exhaustive pattern needs the field. The WebM demuxer fills it with `matroska_demux::webm_vpcc()` (profile 0, 8-bit 4:2:0, level and colour unspecified). The IR `Debug` of a VP8 track changes with it, so the `vp8-opus.webm` hash in `sweep_output_golden` is re-pinned (`0x44663f064ecc766b` to `0xc16795161aa8e4d4`); no sample byte, timestamp or flag moved, and every other fixture hash is unchanged.
- `TsMuxStage` (and the TS HLS, `cli` TS outputs through it) now fails with the new `Error::UnsupportedTsCodec { codec, reason }` instead of `Error::InvalidInput` when no announced track is carriable and one is AV1, Opus or VP9.
- `SampleProtection` gained `key_group` (the `seig` entry naming a rotated key, IV width and pattern); a literal needs the field. `Error::KeyRotationNotCarried { track, stage }` is new.
- `ps_demux::MAX_PES_BYTES` is re-exported beside `PsLimits`, which is now built as a literal (`mpeg_ps::PsLimits` has no `new`/`Default`) (#4489).
- `mux_stage::InterleaveStage` is the one sample interleave (#4423). `cli::Reorder` and `CliError::InterleaveBufferFull` are deleted: the CLI puts the stage in front of its muxer and holds 65,536 samples and 16 MiB as its own limits; when a limit is reached the earliest held sample is released out of order and reported through `take_damage`/`degraded_releases` (the CLI prints one warning at the end) instead of failing the run. `FlvMuxStage` and `RtmpMuxStage` no longer reorder: they write samples in the order they are fed, so input must already be in decode order across tracks (put an `InterleaveStage` in front); `MuxInput::Flush` is a no-op for them. `Error::InterleaveUnannouncedTrack` is added.
- `SpliceTrack::samples` (a `Vec<SpliceSample>`, about 40 bytes a sample) is replaced by a run-length index: `sample_count`, `sample`, `first_sample`, `last_sample`, `samples()` (regenerated), `duration_before`, `index_at_duration` and `run_count`. A constant-rate track is one run and a video track about two runs per sync sample, so two million samples hold about 4 MB live instead of 134 MB. A sample's `pts` is `None` where the index cannot state it exactly (a video track keeps it at the first sample of each run, which includes every sync sample, the only place the planner reads it); plans are unchanged (#4360).
- The CLI core streams (#4354): `cli::Emit` (the output sink), `cli::run_seekable`, `cli::run_forward` and `cli::run_seekable_with(reader, container, total_len, opts, emit, transform, hold_limit)` are public; the whole-input, whole-output `cli::run_bytes`, `cli::run_bytes_with` and `cli::Output` are deleted and live on as test bridges in `test-harness` (`cli_run`). A `bounded_input` guard bans the names from production source.
- `TsDemuxLimits::new` takes a fifth argument, `max_degraded_events`, and `StreamingTsDemux::with_max_degraded_events` is deleted: the cap on queued `InputDegraded` events is a required field, never unbounded (#4378). The `transmux` binary and `media-doctor` hold 1,048,576.
- The un-cut hold of every segmenter is the caller's (#4379): `segmenter::PendingLimits { max_samples, max_bytes }` (no `Default`) is a required last argument of `Segmenter::new`, `StreamingTsHlsSegmenter::new`/`with_start_sequence`, `LlHlsSegmenter::with_part_target`/`with_part_target_at`, `LlSegmenter::new`, `SmoothSegmenter::new` and `Repackage::new`; `segmenter::MAX_PENDING_SAMPLES_PER_TRACK` is deleted. The bound now covers coded bytes as well as samples; a track with an empty buffer always accepts one sample. The `transmux` binary holds 7200 samples and 512 MiB as `CLI_PENDING_LIMITS`.
- `Repackage::trim(start, end, max_hold_bytes)` takes the cap on the window's hold; `Repackage::window_hold` and the unbounded default are removed (#4378).
- The hostile-input caps of the MP4 paths are the caller's (#4377): `Mp4DemuxConfig::new(limits)` replaces its `Default`; `CmafMuxStage::new`, `ProgressiveMuxStage::new` and `PlanPass::new` take an `isobmff::Limits`; `SegmentDemux::new(init, limits)` and `Repackage::new(duration, limits)` take one; `CencDecryptStage::new(keys, max_pending_bytes)` replaces `with_max_pending_bytes`. `build_init_segment` takes none (nothing is buffered). The `transmux` binary holds today's values as `ISOBMFF_LIMITS`.
- `display_track::SpsTracker::observe_nals` observes a NAL list directly; the in-band display tagger no longer rewrites every AVC/HEVC sample into Annex B, and the Matroska demuxer shares a 4-byte-length Block's bytes instead of copying them (#4352).
- `MatroskaDemuxConfig::new(limits)` replaces its `Default`: the `broadcast-matroska` caps are the caller's (`transmux::cli` states its own documented defaults) (#4385).
- `TsDemuxLimits::max_pes_unit_bytes` is a `NonZeroUsize`, not an `Option`: there is no "no ceiling" value, the caller states one (`NonZeroUsize::MAX` is the explicit way to hold a unit without one). `StreamingTsDemux::max_pes_unit_bytes` returns the `NonZeroUsize`. The stuck-head step-over window is no longer a fixed 4 MiB of input: it is the packets the caller's `max_probe_backlog_bytes` spans (#4378).
- `Mp4DemuxConfig` has no `Default` and no `with_limits`: `Mp4DemuxConfig::new(limits)` takes the hostile-input caps, so none is chosen for the caller (#4378).
- `MatroskaDemuxConfig::new(limits, max_held_bytes, max_unspaced_hold_bytes)` takes a third bound: the most bytes of Blocks all tracks together may hold while no spacing between Blocks is known. It replaces the per-track `max_element_bytes` hold, which let 256 tracks hold 256 times the element cap (#4340).
- Held-output limits are required arguments, none defaults to unbounded: `MuxChain::new(transform, expected, hold_limit)` (`hold_limit` is gone; every held item now counts, not only samples), `TranscodeStage::new(.., pending_limit)` (`pending_limit` is gone), `Repackage::run_transformed(fmp4, transform, hold_limit)` and `cli::run_bytes_with(input, opts, transform, hold_limit)` (#4379).
- `TsMuxStage::new(psi_interval, held_limit_bytes)`: the most it holds back while the PCR track has produced nothing is the caller's; past it the oldest packets are written without a PCR instead of the hold growing until `finish` (#4361).
- `SegmentSummaryLog::new()` and the `Default` of `SegmentSummaryLog` and `LogCapacity` are gone: the capacity is always the caller's (`SegmentSummaryLog::with_capacity`), and `LlSegmenter::new` takes the `LogCapacity` of its log (`with_log_capacity` is gone). A windowed log now also drops the period boundaries older than its oldest kept segment (#4359).
- `rtp::depacketise_klv` returns `rtp_packet::payload::Reassembly<Vec<u8>>` (the units and a damage report) instead of a bare `Vec` (#4482). The RTP stream depacketiser reports an H.264 access unit discarded for an unsupported packet type as `RtpLossEvent::DamagedAccessUnit` (#4481).
- `Error::LimitExceeded` is the shared `broadcast_core::error::LimitExceeded { what, limit, value }` (`#[from]`) instead of its own `{ what, limit }`.
- The shared error kinds changed under this crate's error type: `OutputBufferTooSmall` (the shared error kind its error type carries) has a `what` field naming the structure being written, and `broadcast_core::len::need_out` takes it; `UnsupportedVersion::found` is `u32`.
- `RtpStreamLimits::max_loss_events: NonZeroUsize` (a fourth `RtpStreamLimits::new` argument): past it the oldest pending loss signal is discarded and counted in `dropped_loss_events` (#4345).
- `RtpStreamDepacketiser::new(tracks, limits)` takes the caller's `RtpStreamLimits` (`max_au_bytes`, `max_reorder_window`, `reorder_depth`, `max_loss_events`; no default): the 4 MiB access-unit cap and the 256-unit reorder window were library constants, and `DEFAULT_REORDER_DEPTH` is removed (a track without `with_reorder_depth` takes `RtpStreamLimits::reorder_depth`). `TrackAligner::new(tracks, max_held_samples)` takes the hold bound that was a 256-sample constant (#4378).
- `StreamingTsDemux::new(limits)` takes the caller's `TsDemuxLimits` (`max_pes_unit_bytes`, `max_probe_backlog_bytes`, `max_probe_backlog_total_bytes`, `max_unattributed_bytes`; no default, `None` PES ceiling only by saying so); `Default for StreamingTsDemux` and `StreamingTsDemux::with_max_pes_unit_bytes` are removed. The 4 MiB per-PID probe backlog and 4 MiB unattributed buffer were library constants; the CLI keeps them, with a 64 MiB total (#4338, #4378).
- `MatroskaDemuxConfig` has no `Default`: `MatroskaDemuxConfig::new(max_held_bytes)` takes the caller's bound on Blocks held while an earlier-declared track has not been announced (#4339).
- `CaptionDetector::observe(sample_data, findings)` adds the caption SEI structures it could not parse in that sample to the caller's `findings`; the detector keeps none, and `CaptionDetector::take_findings` is removed (#4346).
- `StreamingPsDemux::new` takes the caller's `PsDemuxLimits` (`with_limits` and `Default` are removed), and `PsDemuxLimits` has no default: `PsDemuxLimits::new(max_probe_bytes, max_held_samples, max_held_bytes, max_unit_bytes, scanner)` takes every bound. `max_held_bytes` and `max_unit_bytes` are new; the 64 MiB access-unit cap is now `max_unit_bytes`. `ps_demux::PsLimits` re-exports the scanner bounds (#4334, #4335, #4336, #4337).
- `flv` keeps only the IR bridge: the FLV tag-body syntax (typed video and
  audio tag headers, `read_si24`, `OnMetadata`/`parse_on_metadata`) is now
  `rtmp_runtime::flv`'s (issue #4237). `transmux::on_metadata_body` takes the
  source's script tag and stated file size as well
  (`tracks, duration, source, file_size`), and `StreamingFlvDemux::on_metadata`
  returns `rtmp_runtime::flv::OnMetadata`.
- The MP4 demuxer reports a fragment's `traf` for a track its init never
  declared as one `DemuxEvent::Damage` (`MediaUnitDropped`, `Degraded`, located
  at the track) per fragment per track, from `isobmff`'s new
  `Warning::UndeclaredTrack`. Previously the samples were dropped silently.
- `DemuxEvent::Damage(broadcast_core::damage::Damage)`: every skip the
  streaming demuxers tolerate reaches the caller as the workspace's one
  damage report (see `broadcast_core::damage` and
  `docs/API-CONVENTIONS.md`). `InputDegradation::to_damage` converts the
  existing degradation vocabulary into it. The TS demuxer now also reports
  the PES units it used to drop without a word (a unit whose header does not
  parse, a unit lost to a continuity gap, a bounded unit cut short at end of
  input) and the access units dropped by the caller's PES unit limit, with
  their byte range, track and media time.
- Every streaming demuxer takes a `DamagePolicy`
  (`with_damage_policy`): `Disposition::Fail` stops the run with `Error::Damage`
  (`FlvError::Damage` for the FLV stage) carrying the same report, and the
  default reports everything and fails on nothing. The FLV, Program Stream and
  Matroska demuxers now publish `DemuxEvent::Damage` beside their existing
  finding channels: a dropped FLV tag or damaged span, an unparsable PES or a
  resynchronised Program Stream pack, a Matroska reader warning (its `Warning`
  converts into a `Damage`), a Block whose NAL lengths do not fit, and a track
  dropped at end of input. `StreamingPsDemux` also reports the bytes an input
  leaves incomplete at end of stream as a truncation instead of dropping them
  silently.
- **Breaking:** `transmux::dovi_descriptor` and the root re-export `DoviVideoStreamDescriptor` are removed; the descriptor is `dvb_si::descriptors::dovi_video_stream::DoviVideoStreamDescriptor`, whose `parse`/`try_to_bytes` take and give the whole `descriptor()` (tag and length included) and whose `find`/`is_registered` replace `find_video_stream_descriptor`/`has_registration_descriptor` (`video_stream_descriptor_bytes` is `try_to_bytes`). The raw descriptor-loop walks in the TS demuxer and muxer are `mpeg_ts::descriptor_loop::RawDescriptorLoop` (#4238).
- The MISB ST 0601 decoder is gone from this crate, together with its
  `motion-imagery-metadata` feature. The `klv` module (the UAS Datalink Local
  Set type, its item type, the Universal Label and tag constants, the checksum
  and the BER-OID key codec) and its crate-root re-exports, the ST 0601 payload
  plug-in and the typed item-value accessor on the item type are removed.
  ST 0601 now comes from the third-party `misb` crate alone (the framing and
  the local-set decode), reached through `media-doctor`'s plugin for the
  read-out; the workspace keeps no ST 0601 code. KLV-over-RTP
  (`packetise_klv`/`depacketise_klv`, RFC 6597) and `Error::Klv` are
  unchanged.
- `live_join::RapKind` moves to `broadcast_bitstream::RapKind` (with its
  classifier `rap_kind_of_access_unit`, the SEI fields `AvcRecoveryPoint` and
  `is_leading_picture`); it is no longer re-exported here.
  `RapKind::RecoveryPoint` becomes a tuple variant holding that `AvcRecoveryPoint`
  rather than inline fields.
- `sample_aes::ExtXKey`, `sample_aes::HlsEncryptionMethod` and
  `sample_aes::format_iv` are removed. The `#EXT-X-KEY` tag is HLS playlist
  syntax, so `broadcast-hls` renders it (`MediaKey`, i.e. `SessionKey`, and
  its `to_tag_line`/`parse`); the AES encryption and the IV derivation
  (`iv_from_sequence_number`) stay here.
- An MP3 track's `TrackSpec::padding` is now the LAME tag's own encoder delay
  and padding, not a mapping that folded the MP3 decoder's 529-sample warm-up
  into it: the fixture is 576/960, where it was 1105/431. A decoder
  implementation declares its intrinsic delay through `broadcast-codec`, so a
  provider that compensates and one that does not both trim correctly.
- The codec-seam conversions carry a track's decoder pre-roll both ways
  (`TrackSpec::pre_roll` <-> `CodecParameters::pre_roll`), and
  `TranscodeStage` tells its decoder about a `MuxInput::Discontinuity` so the
  seam can drop the settling output after a splice.
- Every non-ISOBMFF demuxer is best-effort by default: a damaged input plays
  as far as it can. `StreamingFlvDemux` no longer returns `BadSignature` /
  `HeaderTooLarge` / `Header` when a tag chain survives a damaged header, and a
  backwards timestamp or too-large span is re-anchored with a
  `DemuxEvent::DamagedSpan` finding. A truncated FLV tail is reported, not
  silently dropped. `StreamingPsDemux` re-anchors every elementary-stream
  splitter after a scanner resync (so the timeline stays monotonic) and
  `MatroskaDemux` reports (instead of failing) a corrupt `TrackEntry`, a
  Block outside a Cluster, an oversized element, a bad `Cluster/Timestamp`
  and a Block whose NAL lengths do not fit. A `MatroskaDemux` track whose
  known codec config is corrupt is `TrackAbandoned` when another track
  survives, and a damaged gapless element (`CodecDelay`, `SeekPreRoll`,
  `DiscardPadding`) costs that field, reported, rather than the track. See
  `docs/demux-damage-matrix.md`.
- The MPEG-2 video sequence layer moved to `broadcast-bitstream`:
  `transmux::{mpeg_legacy, h262}` are deleted with `Mpeg2SeqHeader`,
  `SEQUENCE_HEADER_CODE`, `SequenceHeaderGeometry` and
  `SequenceDisplayExtension`. Import `Mpeg2SeqHeader` and
  `SEQUENCE_HEADER_CODE` from `broadcast_bitstream::mpeg2`, and the sequence
  walk (`find_sequence_header`, `parse_sequence_at`,
  `picture_user_data_payloads`, `afd_from_mpeg2_user_data`) and the geometry
  types from `broadcast_bitstream::h262` (feature `mpeg2`).
  `Mpeg2SeqHeader` keeps private fields with `width()`/`height()` accessors,
  and the geometry types with accessors. `DisplayGeometry::from_mpeg2_es`
  stays, and `DisplayGeometry::from_mpeg2_sequence` takes the moved type in
  place of the deleted `SequenceHeaderGeometry::to_display_geometry`.
- AFD and bar data moved to `broadcast-bitstream`: `transmux::user_data` is
  deleted. Import `AfdSignal`, `PictureUserData`, the T.35 / GA94 constants
  and the `afd_from_t35_payload` / `bar_data_from_t35_payload` /
  `bar_data_from_ga94_payload` decoders from `broadcast_bitstream::user_data`
  (`AfdSignal` and `PictureUserData` are also at the crate root).
  `PictureUserData` keeps private fields with `afd()` / `bar_data()`
  accessors and a `new` constructor. `UserDataCarriage`, `ActiveFormat` and
  the display trackers stay.
- The MPEG audio frame-header parsers moved to `broadcast-bitstream`:
  `transmux::mpeg_legacy::{MpegAudioLayer, MpegAudioFrameHeader}` and the
  `MPEG_AUDIO_SYNCWORD` / `MpegAudioLayer` root re-exports are deleted. Import
  `MpegAudioLayer`, `MpegAudioFrameHeader`, `MpegAudioVersion` and
  `MPEG_AUDIO_SYNCWORD` from `broadcast_bitstream` (feature `mpeg-audio`).
  `MpegAudioFrameHeader` keeps private fields with accessors
  (`hdr.frame_length` -> `hdr.frame_length()`), and `version()` names the MPEG
  version the header already carried.
- The H.264 slice-header layer moved to `broadcast-bitstream`: `transmux::slice_header` is deleted, and so is every root re-export of its items (`AvcSliceHeader`, `AvcSlicePps`, `AvcPicture`, `AvcFieldInfo`, `AvcParamSets`, `decode_avc_slice_pps`, `parse_avc_slice_header`). Import them from `broadcast_bitstream::slice_header`. Fields are private with accessors (`field_pic_flag` -> `field_pic_flag()`), and `AvcSlicePps` gains a constructor.
- The coded interlace fact types moved to `broadcast_bitstream::interlace`: the crate root no longer re-exports `VideoScan`, `PicStruct`, `SourceScanType` or `PictureFacts`. `video_scan`, `video_picture_facts` and `CodecConfig::video_scan` stay, built on the moved decoders. `PictureFacts` fields are private with accessors (`field_pic` -> `field_pic()`).
- The HDR10+ model moved to `broadcast_bitstream::hdr10plus`: `transmux::hdr10plus` and every root re-export of its items (`Hdr10PlusMetadata`, `WindowRegion`, `ColorVolumeTransform`, `PeakLuminanceTable`, `BezierToneMapping`, `DistributionPoint`, `AdditionalWindow`, `OverlapProcessOption`) are deleted. Fields are private: `Hdr10PlusMetadata::new` plus `with_*` setters and accessors, `WindowRegion::builder()`, and `new` constructors on the smaller types.
- The HDR10 static metadata moved to `broadcast_bitstream::hdr`: `transmux::hdr` and `HdrStaticMetadata` are deleted, and `transmux::hdr::HEVC_PREFIX_SEI_NUT` is now `broadcast_bitstream::nal::HEVC_PREFIX_SEI_NUT`. `HdrStaticMetadata` keeps private fields with `mastering_display()`/`content_light_level()` accessors and a constructor.
- The ISOBMFF codec-config glue moved to `broadcast-bitstream`: `transmux::{nalu_ext, codec_config_ext}` are deleted with `AvcSpsCodecInfo`, `HevcNalUnitCodecInfo`, `HevcRecordCodecInfo`, `VvcRecordCodecInfo` and `avc_config_from_sps_pps`. Import them from `broadcast_bitstream::{nalu_ext, codec_config_ext}` and `broadcast_bitstream::avc_config_from_sps_pps`. `EsdsBoxCodecInfo` moved on with the audio parsers to `broadcast_bitstream::codec_config_ext`.
- The audio bitstream parsers moved to `broadcast-bitstream`: `transmux::{aac_asc, ac3_syncframe, dts_core, mhas}` are deleted, and so is every root re-export of their items (`AudioSpecificConfig`, `AudioObjectType`, `SamplingFrequencyIndex`, `ChannelConfiguration`, `HeAacProfile`, `HeAacSignaling`, `AdtsHeader`, `parse_adts_header`, `build_adts_header`, `Ac3SyncframeInfo`, `Ec3SyncframeInfo`). Import them from `broadcast_bitstream::{aac_asc, ac3_syncframe, dts_core, mhas}` (features `aac`, `ac3`, `dts`, `mpegh`). Fields are private with accessors throughout (`adts.frame_length` -> `adts.frame_length()`, `info.strmtyp` -> `info.strmtyp()`), `Ec3SplitFrame`/`DtsCoreFrame` gain constructors and accessors, and `Ec3SyncframeInfo::with_bsmod` replaces mutating the field. `Ec3SyncframeInfo::parse_at`/`Ac3SyncframeInfo::parse_at`/`DtsCoreFrameInfo::parse_at` are public, and `ac3_crc16`/`eac3_frame_crc_ok` are the shared CRC helpers. The parsers build without `isobmff`; `into_dac3`/`into_dec3`/`into_ddts` and `ec3_specific_box_from_syncframes` need it.
- The sequence parameter set layer moved to `broadcast-bitstream`: `transmux::sps` is deleted, and so is every root re-export of its items (`AvcSpsInfo`, `HevcSpsInfo`, `VvcSpsInfo`, `AvcVuiTiming`, `HevcVuiTiming`, `HevcVpsTiming`, `AvcSliceSps`, `AvcPicTimingLayout`, `AvcReorderDepth`, `HevcInterlaceSps`, `decode_avc_sps`, `decode_hevc_sps`, `decode_vvc_sps`, `decode_avc_vui_timing`, `decode_hevc_vui_timing`, `decode_hevc_vps_timing`, `decode_avc_reorder_depth`, `decode_avc_slice_sps`, `decode_hevc_interlace_sps`, `decode_hevc_display_facts`, `decode_avc_display_facts`, `rfc6381_avc1`, `rfc6381_hvc1`, `rfc6381_vvc1`, `rfc6381_mp4a`). Import them from `broadcast_bitstream::sps` / `broadcast_bitstream::rfc6381`. The SPS fact types keep private fields with accessor methods and are `#[non_exhaustive]`, so `info.width` is `info.width()` and a struct literal becomes a constructor (`HevcSpsInfo::from_record`, `HevcVuiTiming::new`, `HevcVpsTiming::new`, `HevcInterlaceSps::new`, `AvcPicTimingLayout::new`); `DisplayFacts` is now the public `SpsDisplayFacts` with accessors. `is_high_profile` and `decode_ptl` are public there.
- The coded picture facts moved to `broadcast-bitstream`'s `facts` module: `transmux::ir` and the crate root no longer re-export `AspectRatioIdc`, `SampleAspectRatio`, `PictureRect`, `VideoFormat`, `ColourPrimaries`, `TransferCharacteristics`, `MatrixCoefficients`, `ColourDescription`, `VideoSignalType`, `ActiveFormatDescription`, `BarData` or `EXTENDED_SAR_IDC`. They gain private fields and accessor methods (`width` -> `width()`, `primaries` -> `primaries()`, and so on) and `BarData`/`ColourDescription`/`VideoSignalType` gain constructors. `DisplayGeometry`, `DisplayInfo`, `DisplayChangeSet`, `ActiveFormat`, `AfdPersistence` and the `INFERRED_*` constants stay.
- The codec bitstream layer moved to `broadcast-bitstream`: `transmux::{bitreader, rbsp, nal, annexb, au}` and every root re-export of their items are deleted. Import `NalCodec`, `nal_unit_type`, `is_keyframe_nal`, `access_unit_is_idr`/`_is_keyframe`/`_is_rap`, `caption_cc_data`, `iter_annexb_nals`, `iter_length_prefixed_nals`/`_with`, `annexb_to_length_prefixed`, `length_prefixed_to_annexb`, `normalise_nal_length_size`, `NAL_LENGTH_SIZE*` and `AccessUnitSplitter`/`split_access_units` from `broadcast_bitstream`. `avc_sps_dimensions` and `avc_access_unit_dimensions` stay here (as do the SPS decoders they call). `AccessUnitSplitter::new` no longer imposes a library-chosen 64 MiB bound: `StreamingPsDemux` passes that value explicitly through `with_max_open_nal_bytes`. `Error` gains `Bitstream` for a bitstream error with no direct counterpart; `BufferTooShort`, `InvalidValue`, `FieldOverflow` and `InvalidInput` keep their variants.
- `Parse`, `Serialize` and the rest of the wire-format contract (`len`, `bits`, `error`, `reserved`, `timescale`, `wire`, `impl_spec_display!`) are imported from `broadcast_core`, not `broadcast_common`; name `broadcast_core::{Parse, Serialize}` to use this crate's types through the traits.
- `StreamingTsDemux` no longer caps one PID's in-progress PES at a library-chosen 4 MiB (`MAX_PES_BUFFER_BYTES` is gone). The cap is the caller's: `with_max_pes_unit_bytes(Option<NonZeroUsize>)` sets it, and the default is unlimited, so a legitimate access unit larger than 4 MiB (a high-bitrate intra frame) is delivered whole. A caller that treats its input as hostile (network ingest) sets the old bound explicitly and still gets the `DiscontinuityKind::BudgetExceeded` event for a unit above it.
- `rtmp-runtime`, `rtp-packet`, `mpeg-ps`, `broadcast-matroska`, `broadcast-hls` and `cc-data` are no longer unconditional dependencies: each now backs one feature (`flv`, `rtp`, `ps`, `matroska`, `hls`, `captions`) that gates the modules using it, and all six are on by default, so the default build is unchanged. A `default-features = false` build keeps the IR and the MP4/TS paths only:
  - `flv`: `flv`, `flv_stream`, `rtmp` and their re-exports (`FlvMuxStage`, `StreamingFlvDemux`, `RtmpMuxStage`, the FLV payload helpers).
  - `rtp`: `rtp_align`, `rtp_stream`, `rtp_dts`, the `rtcp` re-export and the RTP wire items inside `rtp` (`RtpPacket`, `RtpPacketiserStage`, the packetise/depacketise functions, `Mp2tPacketiser`). `rtp` also keeps the payload-format types and clock constants the IR, the TS path and the SDP parsing use.
  - `ps`: `ps_demux` and `StreamingPsDemux`/`PsDemuxLimits`.
  - `matroska`: `matroska_demux` and `mkv_mux` (`MatroskaDemux`, `MkvMuxStage`, `IR_TIMESCALE`).
  - `hls`: `ll_hls`, `ts_hls`, `media::HlsPackager` and the HLS `INSTREAM-ID` half of `caption_detect`. `sample-aes` now implies it.
  - `captions`: `caption_detect` (`CaptionDetector`, `DetectedCaption`, `declared_caption_services`).
  `Error` variants that wrap a gated crate's error (`Ps`, `Matroska`, `HlsAttrValue`) are gated with it. `dvb-si` stays an unconditional dependency: the TS mux and demux parse and build PAT/PMT and the MPEG-H 3D audio descriptor through it, and `TrackSpec::audio_metadata` reads its ES-info descriptors.
- The whole-input repackaging helpers are deleted: `Repackage::run_media`, `repackage::{select_tracks, select_tracks_by, trim}`, `Media::anchor_duration` and `PlanPass::for_media`. Callers that held a `Media` use the streaming `Repackage::run` and the mux/segmenter stages; tests collect through `test_harness::collect` (which now owns the track-selection, window and plan helpers).
- The whole-input IR types `Media` and `Track` are deleted, with `mux_stage::drive_media` and their re-exports. A demux emits `DemuxEvent`s (a track spec plus samples) and every mux/segmenter/transform stage consumes them one sample at a time; tests collect through `test_harness::collect::{Collected, CollectedTrack, drive}`.
- `SplicePlan::concat` and `SplicePlan::insert` take a payload-free `SpliceIndex` (built one `DemuxEvent` or sample timing at a time with `SpliceIndexBuilder`) instead of whole-track slices; they read only timing and flags.
- `SmoothOrigin::from_tracks` takes an iterator of `(Timescale, &[Sample])`, and `SmoothPackager::package_track_fragment` takes a `&TrackSpec` and `&[Sample]` instead of a whole `Track`.
- `TsDemux`, `FlvDemux`, `RtmpDemux` and `RtpDepacketiser` (and their
  `Unpackage` impls) are deleted: `StreamingTsDemux`, `StreamingFlvDemux` and
  `RtpStreamDepacketiser` are the only demuxers, and RTMP ingest is
  `rtmp-runtime`'s session engine feeding `StreamingFlvDemux`. `RtpInput`,
  `RtpInputStream`, `RtpTimingWarning` and `MAX_TIMING_WARNINGS` go with them.
  Each deleted demuxer's output is pinned by a per-container baseline
  (`fixtures/{ts,flv,rtmp}/demux-baseline.txt`, plus the private TS corpus)
  that the streaming stages reproduce fed in 1-byte, one-packet/natural and
  64 KiB chunks. `test_harness::collect` gained `media_from_ts`,
  `media_from_flv`, `media_from_rtmp` and `media_from_rtp` for tests that need
  a whole `Media`.
- `WebmDemux` and its `Unpackage` impl are deleted; `MatroskaDemux` is the one
  Matroska/WebM demuxer (a `Stage`, like `Mp4Demux` and `StreamingPsDemux`).
  `--max-whole-input-bytes` and `CliError::WholeInputTooLarge` are deleted.
- `PsDemux` and its `Unpackage` impl are deleted; `StreamingPsDemux` is the one
  Program Stream demuxer. The CLI streams a PS input like every other
  container, and `media-plane` / `multimux` stream PS files with no size cap.
- `StreamingFlvDemux::finish` returns `Result<(), FlvError>`: a live source logs the error and keeps ingesting, a file tool returns it. `StreamingFlvDemux::last_walk_was_truncated` is renamed `ended_inside_a_tag` (a tail cut inside a tag after at least one complete tag is still not an error, only observable), and `DemuxEvent` gained the non-exhaustive `DamagedSpan` variant.
- `cli::Opts` gained `data_identity: DataIdentityMap` (construct with `..Opts::default()`); `cli::Args` gained `--data-identity`. CMAF output of an input longer than `--segment-duration` now has several fragments rather than one.
- `Error::RepackageWindowNeedsWholeInput` is removed: the streaming `Repackage::run` accepts a window, bounded by `Repackage::window_hold` (`Error::RepackageWindowHoldExceeded`).
- `Error::UnmuxableDataTrack` is replaced by `Error::DataIdentityMismatch { track, have, want }`, naming the track and both container families through `DataIdentity::name()`. The TS muxer accepts only a `DataIdentity::Ts` data track, the fMP4/CMAF muxers only `DataIdentity::Mp4`, and `MkvMuxStage` only `DataIdentity::Matroska`; any other identity is that one refusal instead of a per-muxer `UnsupportedCodec` or a silent skip.
- `ProgressiveMux` and its `Package` impl are deleted. The replacement is
  `progressive::ProgressiveMuxStage`, a `Stage` over `MuxInput`/`MuxOutput`
  built from an `isobmff::plan::OwnedPlan`, a `Layout` and the movie header:
  it writes `ftyp`+`moov` (fast start) or `ftyp`+`mdat` up front, then each
  sample's bytes as it arrives, and holds no sample. A sample whose size or
  position disagrees with the plan is `Error::PlanMismatch`, naming the track
  and sample index. The new `plan_pass::PlanPass` is the first of the two
  passes: fed the same `MuxInput` stream, it records the plan without sample
  bytes (`PlanPass::for_media` for a caller that already holds a `Media`).
  Its output is byte-identical to the former whole-`Media` muxer (every golden
  unchanged, both box orders).
- The `transmux` CLI treats `-` as standard input; progressive output from it
  is refused with `Error::ProgressiveNeedsReplayableInput`, naming fragmented
  MP4, because the two passes need a replayable input. Every other output
  reads stdin.
- One MPEG-2 TS muxer: `TsMuxStage` replaces `TsMux` and `StreamingTsMux`
  (both deleted with their `Package` impls). It is a `Stage<In = MuxInput,
  Out = MuxOutput>` fed one sample at a time, emitting whole 188-byte packets
  as `MuxOutput::Bytes`; its PAT/PMT repetition interval is a constructor
  argument (`Some(DEFAULT_PSI_INTERVAL)` repeats, `None` writes the PSI once
  only). Continuity counters, the PCR PID choice, PES framing and the PSI
  schedule are the same, and the same input driven through the stage produces byte-identical output (every committed TS
  fixture and the output golden tests pin it). A `MuxInput::Track` announced
  after samples have started writes a new PMT with `version_number`
  incremented modulo 32, so a live PMT update continues instead of being
  refused (#1024, Phase 4).
- `TsHlsPackager`, `TsHlsOutput` and `TsSegment` are deleted: classic TS-HLS is
  `StreamingTsHlsSegmenter` alone, which now speaks `Stage<In = MuxInput,
  Out = MuxOutput>` and emits a `MuxOutput::Segment` with a filled
  `SegmentSummary`. The segment URI is `{uri_prefix}{sequence}.ts`; feed the stage and render the playlist with
  `StreamingTsHlsSegmenter::playlist`.
- The DASH, LL-DASH, Smooth and CMAF-HLS manifest packagers are renderers over a
  `segment_log::SegmentSummaryLog`, not whole-`Media` packagers: `DashPackager`,
  `LlDashPackager`, `SmoothPackager` and `HlsPackager` take a track-spec list
  plus the log and never see a sample (their `Package` impls are deleted), so a
  manifest costs no sample walk and no input in memory. `MuxOutput::Segment`
  now carries the per-track parts (`TrackPart`: start, duration, bytes, samples)
  a per-representation manifest needs.
- `LlSegmenter` emits `MuxOutput` (delete: its `Chunk` type, `take_ready` and
  `Package` impl); `SmoothSegmenter` replaces `SmoothPackager`'s fragment half.
- `SmoothPackager`, `SmoothFragment` and `SmoothOutput`: the fragment builder is
  the `SmoothSegmenter` stage; `package_track_fragment` returns a `SegmentOut`.
- `repackage`: `Repackage::run` drives the demux stage and `run_media` the
  muxer stage through the same filters, never building a `Media` for the
  streaming path.
- The FLV, RTMP, Matroska and RTP muxers are stages:
  `FlvMux`/`RtmpMux`/`MkvMux`/`RtpPacketiser` (and their `Package` impls) are
  replaced by `FlvMuxStage`, `RtmpMuxStage`, `MkvMuxStage` and
  `RtpPacketiserStage`, each `Stage<In = MuxInput, Out = MuxOutput>`, so an
  output is written as the samples arrive instead of from a whole `Media`.
  `MkvMuxStage::new` takes the `Cluster` duration (caller policy);
  `RtpPacketiserStage` assigns the session's dynamic payload types at track
  announcement and emits one whole RTP datagram per packet, and `RtpOutput`,
  `RtpStream` and `RtpPacketiser::packetise_video` are gone —
  `RtpPacket::from_contiguous`, `packetise_video_sample` and `sdp_media`
  replace them. FLV frame timestamps now come from each sample's own decode
  time rather than a per-track running sum; the file's `onMetaData` duration
  and Matroska's `Info.Duration` are patched at `finish` with
  `MuxOutput::BytesAt`, and a Matroska `Segment` is written with the RFC 8794
  unknown-size encoding (its length is a whole-stream fact the stage never
  holds).
- `flv_frame_payloads(&Media)` and `flv_sequence_header_payloads(&Media)` are
  per-sample/per-spec: `flv_frame_payload(&TrackSpec, &Sample)` and
  `flv_sequence_header_payloads(&[TrackSpec])`; `on_metadata_body` takes
  `&[TrackSpec]` too.
- `MkvMuxStage` muxes a `CodecConfig::Data` track whose identity is
  `DataIdentity::Matroska` (CodecID and CodecPrivate written as given) and
  refuses any other data identity with `Error::UnsupportedMkvCodec`.
  `WebmDemux` now carries an unmapped CodecID as such a data track instead of
  dropping it.
- `Fmp4Demux`, `ProgressiveDemux` (its `Unpackage` and `Stage` impls too),
  `demux_progressive` and `samples_from_stbl` are deleted, together with the
  `transmux_progressive_demux` fuzz target. The replacement is
  [`mp4_demux::Mp4Demux`](../../transmux/src/mp4_demux.rs): `Mp4Demux::seekable` for a source
  that answers byte ranges, `Mp4Demux::sequential` for forward-only input. No
  whole-input MP4 demux entry point remains. Tests use
  `test_harness::collect`; the CLI and the repackager collect through a
  crate-private driver over the same stage.
- CENC/CBCS protection now rides on each sample: `Sample::protection:
  Option<Arc<SampleProtection>>` carries the IV and subsample map, and
  `TrackSpec::protection: Option<TrackProtection>` carries the scheme and
  `tenc` defaults. `Track::encryption`, `TrackEncryption` and its parallel
  per-track `samples` list are deleted; `cenc_segment::protect_init_segment`
  takes a `&TrackProtection`. A muxer now emits `senc`/`saiz`/`saio` from the
  samples themselves when they carry protection, so the separate
  `protect_media_segment` post-pass is no longer needed for the fragment half.
- `CodecConfig::Data` is now a struct variant over a `DataIdentity`: TS fields
  moved verbatim into `DataIdentity::Ts { stream_type, descriptors, carriage }`,
  and `DataIdentity::{Mp4 { handler, sample_entry }, Matroska { codec_id,
  codec_private }}` give a data track a native identity in the other
  containers.
- `mp4_demux::Mp4Demux` no longer abandons a track whose sample entry has no
  typed `CodecConfig` (GoPro `gpmd`, QuickTime `tmcd`/`fdsc`, …). It announces
  it as `CodecConfig::Data` with an `DataIdentity::Mp4` carrying the raw sample
  entry, samples included; only a known four-CC whose parse failed still takes
  the `TrackAbandoned` path. A CENC `encv`/`enca` entry is no longer data at
  all: its `sinf`/`frma` restores the wrapped codec, with the protection left
  on `TrackSpec::protection`.
- Whole-Media CENC is gone. `CencEncryptor` and its `broadcast_common::Encrypt`
  impl, `CencDecryptor` and its `Decrypt` impl (and its `demux_protected` file
  walk) are deleted. The replacements are `CencEncryptStage` and
  `CencDecryptStage`, `Stage<In = MuxInput, Out = MuxInput>` values that
  protect or unprotect one sample at a time; decryption reads the IV and
  subsample map the demuxer already put on the sample. `DataIdentity::protected_mp4_entry`
  is deleted (a consumer asks `TrackSpec::protection.is_some()`). HLS
  SAMPLE-AES gains `SampleAesStage`/`SampleAesOp` over the existing per-NAL and
  per-frame transforms.
- `CmafMux` and its `Package` impl are deleted. The replacement is
  `media::CmafMuxStage`, a `Stage` over `MuxInput`/`MuxOutput` that writes
  through `isobmff::writer::FragmentedWriter`; `FragmentCut` states when a
  fragment closes, with no library default. Its output is byte-identical to the
  former whole-`Media` muxer (every golden unchanged).
- `Segmenter` and `ll_dash::LlSegmenter` speak `mux_stage::MuxInput`; their
  inherent `push`/`take_ready*`/`flush`/`mark_discontinuity` methods are
  deleted. `Segmenter::Out` is now `MuxOutput` (each cut a
  `MuxOutput::Segment` carrying a `SegmentSummary`), and `SegmentMeta` is
  deleted — the discontinuity flag is `SegmentSummary::discontinuous`.
  `MuxInput::Discontinuity` replaces `mark_discontinuity` and
  `MuxInput::Flush` replaces `flush`. `LlSegmenter` keeps its `Chunk` output
  (a chunk is a fragment, not a whole segment) and maps one into
  `MuxOutput::Bytes` through `From`.
- `ll_hls::LlHlsSegmenter`'s `Stage` input is now `MuxInput`; its `Out` stays
  `LlHlsStageOutput` because a part has no `MuxOutput` form.
- `Segmenter::take_ready_with_meta` is deleted; callers drive the stage
  (`feed`/`poll`/`finish`). `LlSegmenter` keeps its inherent chunk API and
  `Package` impl because `Chunk`'s fields (segment number, chunk sequence) have
  no `SegmentSummary` form; only its `Stage` input changed.
- A `DataIdentity::Mp4` data track is now carriable by every fragmented muxer:
  `isobmff::writer::SampleEntry::Raw` re-emits its own sample entry, so a
  camera telemetry/timecode track survives MP4 → CMAF → MP4 byte-for-byte.
  `CodecConfig::is_muxable_in_bmff` accepts it; a TS or Matroska data identity
  is still refused with the existing named errors.
- **BREAKING:** `Mp4Demux::reset_fragments` is removed. A sequential consumer
  that wants to end a unit (a media segment) feeds
  `Mp4Input::SegmentEnd` instead; the reader's new `end_of_unit` drops a
  damaged partial top-level box and resumes the walk at the next unit.
- **BREAKING:** `fragment_build` is gone. `FragmentProtection`,
  `protect_media_segment`, `media_fragment_run` and the per-sample run
  descriptor (`RunSample`, formerly `MediaRunSample`) live in the box crate now:
  `isobmff::writer::fragmented` (re-exported from `isobmff::writer`), beside
  the new `isobmff::writer::FragmentedWriter`. `transmux::pipeline`'s
  `build_init_segment` / `build_media_segment` / `build_chunk` keep their output
  byte-identical but delegate the box assembly to that writer; `smooth.rs`
  assembles its `tfxd` fragment with the moved `media_fragment_run`.
- **BREAKING:** the sample entries and the `moov` tree moved to `isobmff`: the visual/audio/subtitle sample entries (`AVCSampleEntry`, `HEVCSampleEntry`, `VVCSampleEntry`, `Mp4vSampleEntry`, `Mp4aSampleEntry`, `Ac3SampleEntry`, `Ec3SampleEntry`, `OpusSampleEntry`, `FlacSampleEntry`, `Ac4SampleEntry`, `DtsSampleEntry`, `MhaSampleEntry`, `WvttSampleEntry`, `XmlSubtitleSampleEntry`, the `av01`/`vp09`/`avs3`/`avst` entries), `SampleEntryVariant`/`SampleEntryChild`/`StblChild`/`DataEntry`, the `moov`/`trak`/`mdia`/`minf`/`stbl`/`dinf`/`edts`/`mvex` boxes, the AVC parameter set stream types, and `TrackReferenceBox` (`isobmff::init_segment`, `isobmff::sample_entries`, `isobmff::subtitle_entries`, `isobmff::avc_parameter_set`, `isobmff::track_reference`, `isobmff::av1`/`vp9`/`avs3`). The crate-root re-exports are gone; import them from `isobmff`. `protect_init_segment`, `protect_media_segment` and the sample-entry protection policy stay in `transmux`.
- **BREAKING:** the codec configuration boxes moved to `isobmff`: `avcC`/`hvcC`/`vvcC` (`isobmff::avc_config`/`hevc_config`/`vvc_config`), the AVC/HEVC NAL-unit newtypes (`isobmff::nalu_types`), `av1C`/`vpcC` (`isobmff::av1`/`vp9`), `dOps`, `dfLa`, `dac4`, `dac3`/`dec3`, `ddts`, `mhaC`, the Dolby Vision record (`isobmff::dovi`), `mdcv`/`clli` (`isobmff::hdr_boxes`), the `esds` descriptor chain (`isobmff::mp4esds`), and the AVS2/AVS3 configuration records (`isobmff::avs2`/`avs3`/`avs3_audio`). The crate-root re-exports are gone; import them from `isobmff`. The sample entries (`av01`, `vp09`, `avs3`/`avst`, `AVCSampleEntry`, ...) and the bitstream halves (`ac3_syncframe`, `dts_core`, `mhas`, `dovi_descriptor`, `hdr`) stay in `transmux`.
- **BREAKING:** the `emsg` Event Message Box moved to `isobmff::emsg` (`EmsgBox`,
  `PresentationTime`, `EmsgVersion` and the box constants). The
  `transmux::pipeline` re-export and the crate-root re-exports are gone; import
  them from `isobmff::emsg`. `Error::EmsgSerialize` keeps its name and its
  `Display` text but now carries `isobmff::Error`.
- **BREAKING:** `transmux::sample_aes::KEY_LEN` is removed. The AES-128 content-key width is `isobmff::cenc::KEY_LEN`; import it from the box crate that now owns it.
- **BREAKING:** the ISO BMFF box layer moved to the `isobmff` crate. `BoxHeader`/`BoxType`/`BoxIter`/`BoxRef`/`FullBoxHeader`/`box_iter`/`parse_box`/`OpaqueBox`, the `segments`, `timing`, `visual_ext`, `cenc`, `sample_groups` and `movie_fragment` box types, and `frag_offsets` are imported from `isobmff` now, not re-exported from `transmux` (e.g. `isobmff::cenc::SampleEncryptionBox`, `isobmff::movie_fragment::MovieFragmentBox`). `CencScheme` stays at `transmux::cenc_decrypt::CencScheme`, re-exported from `broadcast_common::cenc`.
- **BREAKING:** the ISOBMFF box layer is split out of the modules that mixed it with bitstream parsing, ahead of moving it to a dedicated crate. Public paths move in place: `init_segment::{OpaqueBox, ChildOrder}` -> `box_support`, `ac3::{Ac3SyncframeInfo, Ec3SyncframeInfo, split_*}` -> `ac3_syncframe`, `dts::{DtsCoreFrameInfo, DtsCoreFrame, split_dts_core_frames}` -> `dts_core`, `mpegh::{find_mpegh3da_config, walk_mhas_packets, MhasPacket}` -> `mhas`, `dovi::{DoviVideoStreamDescriptor, find_video_stream_descriptor, has_registration_descriptor, video_stream_descriptor_bytes, DOVI_VIDEO_STREAM_DESCRIPTOR_TAG, ...}` -> `dovi_descriptor`, `hdr::{ChromaticityXy, MasteringDisplayColourVolume, ContentLightLevel}` -> `hdr_boxes`, `movie_fragment::{FragmentProtection, MediaRunSample, media_fragment_run, protect_media_segment}` -> `fragment_build`, `init_segment::protect_init_segment` -> `cenc_segment`, `Ec3SpecificBox::from_syncframes` -> `ac3_syncframe::ec3_specific_box_from_syncframes`. Codec-metadata methods that need the bitstream parsers become extension traits: `nalu_ext::{AvcSpsCodecInfo, HevcNalUnitCodecInfo}` and `codec_config_ext::{HevcRecordCodecInfo, VvcRecordCodecInfo, EsdsBoxCodecInfo}` replace the inherent `decode`/`rfc6381`/`decode_sps`/`dimensions`/`audio_specific_config` methods. Wire bytes, output and behaviour are unchanged.
 builds against `motion-imagery-metadata` 0.2 (was 0.1). `LocalSetItem::value_typed()` returns that crate's `St0601Value`, so a consumer naming its types moves to 0.2 with it; 0.2 types tag 81/115/116/121/122/127/128/130/138/139/141/142 packs through new accessors and drops the `St0903VmtiItem::AlgorithmSeries`/`OntologySeries` variants.
- `smooth_fragment` (`FragmentState`, `fragment_state`, `fragment_track_id`, `fragment_tfxd`) moved to `isobmff::smooth`, which walks every box header through `BoxIter`: a fragment whose `moof` uses the 64-bit `largesize` form is now classified `Encrypted`/`Clear` instead of `Undetermined`, and `fragment_track_id` returns the `isobmff` track id and error (#4418).
- `nal_params::{ParamKind, parameter_set_is_valid}` (crate-private; the role argument is gone, the NAL's own type decides) and the local picture-start, AC-3 syncword and IDR scans of the Program Stream demuxer: `broadcast_bitstream::nal`, `h262::find_picture_start`, `ac3_syncframe::find_syncword` and `nal::is_idr_nal` are the owners (#4420).
- The RTP payload formats moved to `rtp_packet::payload` (#4245): `rtp::{Mp2tPacketiser, mp2t_rows, mp2t_rtpmap, MP2T_PT, MP2T_TS_PACKETS_PER_PACKET, MP2T_CLOCK_RATE, MP2T_MAX_PAYLOAD}` (now `payload::mp2t::{Packetiser, Packetiser::rows, rtpmap, PAYLOAD_TYPE, TS_PACKETS_PER_PACKET, CLOCK_RATE, MAX_PAYLOAD}`), `rtp::{AAC_SIZE_LENGTH, AAC_INDEX_LENGTH, AAC_INDEX_DELTA_LENGTH}` (`payload::aac`), `rtp::KLV_ENCODING_NAME` (`payload::klv::ENCODING_NAME`) and `NAL_TYPE_IDR` (`payload::h264::NAL_TYPE_IDR`, also gone from the root). `RtpPacketiserStage`, `packetise_klv`, `depacketise_klv`, `packetise_video_sample`, `rtp_sdp` and `rtp_align` stay and bridge the IR to those formats; `Mp2tPacketiser` errors are now `rtp_packet::Error`. `RtpClockOrigin` needs both `std` and `rtp`.
- `smooth::{FOURCC_H264, FOURCC_AVC1, FOURCC_AACL, FOURCC_AACH, FOURCC_STPP, FOURCC_WVTT}` (and the root `FOURCC_AACL`, `FOURCC_H264`): the typed `broadcast_smooth::FourCc` replaces them (#4246).
- `smooth_fragment::manifest_declares_protection`, a second quick-xml walk of a Smooth manifest: `broadcast_smooth::SmoothManifest::parse(..)`'s `protection` replaces it (#4246).
- `smooth::TfxdBox`, `smooth::TFXD_UUID` (and their root re-exports) and
  `smooth_fragment::PIFF_SAMPLE_ENCRYPTION_UUID`: the boxes are typed in
  `isobmff` (`isobmff::smooth::{TfxdBox, TFXD_UUID}`,
  `isobmff::piff::PIFF_SAMPLE_ENCRYPTION_UUID`), which `SmoothSegmenter` and
  `smooth_fragment::fragment_tfxd` now use. `fragment_tfxd` returns the
  `isobmff` type, whose times are read through `fragment_absolute_time()` and
  `fragment_duration()` (#4246, #4258).
- Struct-like variants of the public error enums are `#[non_exhaustive]`, so a field can be added to one later without a breaking change: match them with `..`, and build one from another crate through the constructor on the error type.
- `validate_media_segment` and `validate_cmaf_track` take the caller's `&isobmff::Limits` (the zero-width `trun` allowance was a constant inside `isobmff`), and `cenc_segment::protect_init_segment` takes one for the `moov` it reads back.

### Added

- `InputDegradation::StreamNeverIntact { stream_type, units_dropped }`: one report, with the PID as provenance, for a PMT-declared elementary stream that never yielded an intact unit and so announced no track; raised at the end of the input and when the PMT drops or replaces the stream, never for a stream that configures (#4717).
- `UnitLossPolicy` (`Drop`, the default; `DeliverFlagged`): what a streaming demuxer does with a unit that lost packets. `DeliverFlagged` delivers it with `SampleFlags::damaged` set beside a `DamageKind::MediaUnitDamaged` report; a muxer does not write the flag, it stops at the mux boundary. `StreamingTsDemux` takes it through `TsDemuxLimits`, the `transmux` CLI through `--damaged-units <drop|deliver-flagged>` and `cli::Opts::damaged_units` (#4717).
- `fixtures/ts/lossless-synthetic.ts`, a synthetic lossless programme (H.264 with B-frames, AAC, AC-3, E-AC-3), the primary TS fixture for new tests; `m6-single.ts` stays the damage fixture (#4717).
- `SmoothPackager::stream_bitrates` states the `QualityLevel@Bitrate` the manifest gives each track, which with the stream name names a fragment's request path (R4-1, #4697).
- `CencEncryptStage::take_damage` and `unlocated_slice_headers` (above). Tests: `our_avc_subsample_map_is_the_tools_map_byte_for_byte` and the HEVC twin (every sample's `(clear, protected)` list equal to Bento4's and GPAC's), `avc_slice_header_length_is_the_clear_run_both_tools_write_under_cbcs` and the HEVC twin, the slice-header lengths pinned to the evidence note, tool-run-now variants (tool-gated, loud skip), the conformance files' clear run, `a_slice_whose_header_cannot_be_located_is_reported_and_still_encrypted`; fixtures `fixtures/mp4/avc-slice-headers` and `fixtures/mp4/hevc-slice-headers` (#4688). `nal_aware_subsampling_clears_the_two_byte_hevc_header` is now `..._clears_the_hevc_header_and_slice_segment_header` (old: clear run = length field plus the 2-byte NAL header; new: plus the slice segment header). `encrypted_slice_headers_are_not_readable_before_decryption` is now `slice_headers_are_readable_before_decryption_except_under_cbc1`.
- Tests: `our_subsample_map_agrees_with_the_committed_tool_files`, `..._with_bento4_and_gpac_run_now` (tool-gated, loud skip), the conformance and FFmpeg disagreement pins, `a_sample_of_many_slices_is_packaged_with_a_16_bit_saiz_and_decrypts`, `a_16_byte_cenc_iv_carries_into_its_upper_half_as_gpac_writes_it` (GPAC only: SINGLE).
- Fuzz targets `transmux_ll_hls_segmenter` and `transmux_segmenters` drive the LL-HLS, CMAF, TS-HLS, LL-DASH and Smooth segmenter stages with arbitrary track sets and sample scripts (#4660).
- The `cens` and `cbc1` protection schemes, in `CencDecryptStage` and `CencEncryptStage`. `cens` is AES-CTR over a crypt:skip pattern that restarts at each subsample's protected range, the counter consuming only encrypted blocks; `cbc1` is AES-CBC over whole blocks with the chain running on across subsamples and a 16-byte IV. Verified against GPAC and FFmpeg output, MPEG's conformance files (`video_cens_64iv`, `video_cens_128iv`, `video_cbc1`) and Bento4 (`cbc1`); Bento4's `cens` runs the pattern on across subsamples, which GPAC, FFmpeg and the conformance files do not, and is recorded as a divergence. Multi-key `cens`/`cbc1`, `cbc1` with an 8-byte IV and `sve1` stay typed refusals. The encryptor writes whole-block protected ranges for `cens` and `cbc1`; HLS has no method for them (`cenc_ext_x_key` returns `None`) and DASH `mp4protection` carries the four-CC (#4529).
- Tests against files written by Bento4 `mp4encrypt`, GPAC `cecrypt` and FFmpeg for the four schemes over AVC, HEVC, AV1, AAC and AC-3 (committed fixtures, and a tool lane that has the tools decrypt our output); an encrypted slice header is never readable before decryption under any scheme (#4599).
- `segmenter::MediaPreference` and `segmenter::stating_track` are public (`stating_track` takes `Option<usize>` for the anchor, `None` for a reader that does not know it), so a reader applies the same stating-track rule as the segmenters.
- `PartInfo::finding` (`Option<Damage>`) and `ll_hls::PART_TARGET_UNFIT`: the report for a part whose reorder-closed boundary is outside 85 to 100% of the part target; the remedy is a part target that is a multiple of the stream's closed-boundary spacing (#4651).
- `Sample::readable_prefix`, `Sample::readable_nals` (`ReadableNals`) and `Sample::opens_idr`: the one rule for in-sample syntax. A protected sample yields only the bytes its subsample map leaves clear; a key-frame decision falls back to the container's sync flag. `LiveJoin`, the TS-HLS and `ProgramSegmenter` IDR cut, the MP4 demuxer's legacy config refinement, MP3 gapless sniffing, HDR10+ detection and in-band display tagging all follow it (#4599).
- `TrackSpec::unrecognised_protection` (`UnrecognisedProtection`) carries a track protected under a scheme this workspace does not name (`cens`, `cbc1`, `sve1`, an unregistered four-CC): samples pass through a repackage untouched and the source `sinf` is written back byte for byte (`cenc_segment::carry_unrecognised_protection`); decrypt and encrypt refuse it with `Error::UnrecognisedProtectionScheme` (#4599).
- `StreamingTsHlsSegmenter::set_start_decode_time` and `LlHlsSegmenter::set_start_decode_time`: start one track's decode clock at a given tick count, as `Segmenter::set_start_decode_time` does, so a track that starts after the earliest keeps that offset (#4569).
- The `transmux` binary writes four more outputs: Matroska (`-f mkv`, `.mkv`, through `MkvMuxStage`), FLV (`-f flv`, `.flv`, `FlvMuxStage`), Smooth Streaming (`-f smooth`, `.ismc`: the client manifest plus `<stream>-<start time>.m4s` fragments from `SmoothSegmenter` and `SmoothPackager`) and Low-Latency HLS (`-f ll-hls`: a playlist with `EXT-X-PART` lines, `seg<N>.<P>.m4s` parts and `seg<N>.m4s` segments from `LlHlsSegmenter`). Matroska and FLV stream to standard output (the duration patch is skipped on a pipe); the manifest outputs refuse it with the existing typed error. `cli::OutputFormat` has the variants `Mkv`, `Flv`, `Smooth` and `LlHls`, and `Container::ALL` and `OutputFormat::ALL` list every variant. RTMP stays a library stage (a push is a connection, not a file).
- `Error::UnsupportedSmoothCodec { codec }` and `CliError::Flv`: Smooth and FLV refusals are typed, where Smooth's was `Error::InvalidInput` with a message.
- `tests/it/cli_matrix.rs`: every CLI input container against every CLI output on real fixtures, read back through the output's own demuxer and by `ffprobe` (and `mediastreamvalidator` where installed); known defects are marked with their issues (#4569 to #4573).
- `CencDecryptStage` decrypts key rotation and multi-key streams from its `KeyMap` (KID to key, caller-supplied, never in `Debug`): a sample in a single-key `seig` group takes that group's key, IV width, constant IV and pattern; a sample in a multi-key group is decrypted subsample by subsample, each key's protected ranges as one AES-CTR stream (`cenc`) or restarting per subsample (`cbcs`), the other keys' bytes left for their own share. Proved on MPEG's `video_cenc_roll*`, `video_cbcs_const_iv_roll*`, `video_cenc_mkey_*` and `video_cbcs_mkey_const_iv_subs` files against the single-key clip, with GPAC 26.07 `MP4Box -decrypt` as an independent oracle (compared once, locally). A key the set lacks is a typed error naming the KID, raised before anything of the sample is emitted: the stage announced the track as decrypted, so no output can state that a sample is still protected (#4318).
- A protected track whose `sinf` states no `tenc` (the multi-key files) is announced with protection whose `tenc` says nothing is protected by default; every key, IV width and pattern comes from the samples' `seig` groups (#4318).
- VP8 in ISOBMFF: `V_VP8` from WebM/Matroska muxes to progressive MP4, CMAF, DASH, HLS and LL variants as a `vp08` sample entry with `vpcC` (VP Codec ISO Media File Format Binding), `Mp4Demux` reads it back to the same `CodecConfig::Vp8`, and the RFC 6381 string is `vp08.PP.LL.DD`. Proved on the real `vp8-opus.webm`: same sample count, payload bytes, timestamps and key flags after WebM to MP4, WebM to CMAF and MP4 back to Matroska, and `ffprobe` reads the produced MP4 as `vp8` 320x240 with the source's packet sizes and key flags. The codec transcode bridge names VP8 (`CodecId::Vp8`, `vpcC` extradata). TS, FLV, RTMP and Smooth keep refusing it with a typed error. Vorbis stays `Error::UnsupportedCodec`: no published specification defines Vorbis in ISOBMFF.
- TS carriage of VVC and AC-4 in both directions. VVC: `stream_type` 0x33, an access unit delimiter per access unit (ISO/IEC 13818-1 clause 2.23); the demuxer builds a `vvcC` from the in-band VPS/SPS/PPS (no `VvcPTLRecord`). AC-4: `stream_type` 0x06 on `private_stream_1` with AC-4 sync frames, `random_access_indicator` on sync frames and the AC-4 descriptor carrying the `ac4_dsi` (ETSI TS 101 154 V2.10.1 §6.6/§6.7); the demuxer takes the `dac4` and the frame duration (ETSI TS 103 190-1 Table E.1) from that descriptor. AV1, Opus and VP9 stay refused (draft-only or no carriage). Proof: real `vvc.frag.mp4` and the real `ac4-channel.ac4` stream through the muxer and demuxer, `ffprobe` reads the VVC stream, TSDuck decodes the AC-4 descriptor, no TR 101 290 first-priority finding.
- The FLV timestamp unroll's half-range tie is pinned forward (2^31 ms), as `broadcast_common::modular` resolves it; test added (#4489).
- Key rotation passes through a repackage without decryption: `Mp4Demux` delivers samples of a track with `seig` groups (progressive `stbl` or fragment `traf`) carrying their group on `SampleProtection::key_group`, and the CMAF/fMP4 writers (`CmafMuxStage`, `Segmenter`, LL-HLS/LL-DASH) state the same group per sample with fragment-level `sgpd`/`sbgp`, so a read-back gives every sample the same key identifier, IV and bytes (proved on MPEG's `video_cenc_roll*`/`video_cbcs_const_iv_roll*` files, two generations). The `transmux` CLI writes the `sinf`/`tenc` of a protected track into the CMAF, HLS and DASH init segments it emits for input it does not decrypt. The TS, progressive MP4, Matroska, FLV, RTMP, RTP, Smooth, TS-HLS, SAMPLE-AES, transcode and single-key decrypt stages refuse a sample in a group with `Error::KeyRotationNotCarried`; multi-key decryption is not implemented (#4461, #4318).
- `dovi_config::{record_from_descriptor, descriptor_from_record}`: the one conversion each way between dvb-si's `DOVI_video_stream_descriptor` and the ISOBMFF `dvcC`/`dvvC` configuration record; the TS demux reads the descriptor through it.
- `mux_stage::{InterleaveStage, InterleaveLimits, InterleaveOrder}`: merges the samples of several tracks into exact decode order (rational comparison across timescales, ties to announcement order then arrival), releasing a sample once every live track has one queued or has been seen past it, holding at most the caller's `InterleaveLimits` (no default) and reporting a limit as `Damage` (#4423). `TsMuxStage` keeps its packet window, which schedules PCR-only packets rather than interleaving samples.
- `mp4_demux::{drive, drive_slice, drive_read_seek}`: the one driver of a seekable `Mp4Demux` over an in-memory image or a `Read + Seek` source, with one error policy (events already queued are delivered, the outer result is the caller's read or sink error, the inner one the stage's). The CLI, `Repackage`, `media-doctor` (three loops) and the demo call it instead of their own copies (#4450).
- `rtp::RtpClockOrigin`: a per-connection RTP clock (SSRC plus start instant),
  with `timestamp`/`timestamp_after` giving RFC 2250 §2's 90 kHz timestamp
  from an elapsed `Duration` / an `Instant`, wrapping at 32 bits.
- `segment_demux`: `SegmentDemux`, one fMP4 Initialization Section fed once
  to a streaming `Mp4Demux` and every media segment after it fed to the same
  stage (`feed` in the caller's pieces, `end_segment`, or `segment` for one
  piece), never concatenated with the init. Each unit's events fold into
  `SegmentEvents` (ordered `TrackChange`s, per-track samples, the count of
  malformed/truncated units and the reader's damage reports);
  `skipped_from_reason` is the one `AbandonReason` to `SkippedTrack` labelling.
  The stage holds no client policy (sample encryption, restart after damage,
  feed size stay with the caller). The HLS, DASH and Smooth clients each
  carried their own copy of this fold (issue #4244).
- Every mux stage now signals a timeline break or refuses it, as
  `MuxInput::Discontinuity` has always required: `LlHlsSegmenter` closes the
  open segment and its parts and marks the next segment
  (`SegmentInfo::discontinuous`), the DASH packager opens a new `Period`
  (`SegmentSummaryLog::period_boundaries`, `PeriodBoundary`) with its own
  `presentationTimeOffset`, `LlSegmenter` emits the new
  `MuxOutput::Discontinuity`, `SmoothSegmenter` closes the open fragment and
  states the jump in `tfxd` and the Manifest's `c@t`, `MkvMuxStage` cuts a
  `Cluster` (refusing a backwards break), and `FlvMuxStage`/`RtmpMuxStage`
  rebase their one millisecond timeline. `RtpPacketiserStage` marks the next
  audio talkspurt (RFC 3551 §4.1) and adds no H.264 marker.
- `LlSegmenter::segment_log` (`with_log_capacity`): a chunked LL-DASH
  segmenter closes the open segment at a break and records the following
  segment's period opening, so `LlDashPackager::render(tracks,
  segmenter.segment_log())` renders the new `Period` a chunk stream cannot
  state itself. The same break is still emitted in place as
  `MuxOutput::Discontinuity`, and a guard in the integration suite fails a
  non-test `MuxOutput` consumer that does not name it.
- `TrackSpec::padding` (`GaplessTrim`) and `Sample::trim` (`SampleTrim`): the
  audio gapless trim in the IR, in samples per channel at the track's sample
  rate, defaulting to "none stated". `Mp4Demux` states it from the edit list,
  then the codec's own pre-skip (Opus `dOps`), then the iTunes `iTunSMPB`
  item, in one precedence function; a disagreement is reported as
  `DemuxEvent::GaplessSignalConflict` (`GaplessSignal`, `GaplessTrimFinding`)
  rather than resolved silently. `MatroskaDemux` states the track priming from
  `CodecDelay` and each Block's `DiscardPadding` as that sample's
  `Sample::trim` (nanoseconds to samples, rounded to nearest). An MP3 track's
  LAME/Xing tag states its padding (TS and MP4 `mp3 ` tracks), with the tag
  frame passed through unchanged. The transcode conversions carry the trim
  into `CodecParameters` and back out of the encoder's reported padding.
- `TrackSpec::pre_roll` (`DecoderPreRoll`): the samples a decoder must decode
  after a seek before its output is correct. `Mp4Demux` reads it from a
  `prol` or negative `roll` sample group (§10.1) and `MatroskaDemux` from
  `SeekPreRoll` (RFC 9559 §5.1.4.1.26). It is a decoder requirement, not a
  gapless trim, and is not folded into `padding`.
- `TranscodeStage::factory`: when a source re-announcement changes the
  parameters and the decoder cannot adopt them, a caller-supplied factory
  builds a fresh decoder; without one the change stays
  `Error::TranscodeSourceChanged`. The stage drains the decoder first and
  keeps output order and accounting either way.
- The stage derives an encoder's in-band configuration record
  (`ConfigurationRecord::InBand`) from the first access unit: AAC from its ADTS
  header, H.264 from its SPS and PPS. The derivation lives in
  `transcode::bridge` and is the one place the stage reads a bitstream.
- The `codec` feature (off by default, implied by no other feature) and
  `transcode::TranscodeStage`: one track's samples through a caller-supplied
  `broadcast_codec::Decoder` and `Encoder`, and on to a track described by the
  encoder's parameters. It holds no codec knowledge — no codec id is matched,
  no bitstream is parsed — and every other track passes through untouched. The
  stage holds its output until the encoder reports the parameters that name the
  new codec, announces the track once before its first sample, forwards a
  source re-announcement only when it restates what the decoder was built for
  (a change is `Error::TranscodeSourceChanged`), and flushes decoder then
  encoder at end of stream or on `MuxInput::TrackRemoved`. The pre-announcement
  window is the caller's (`TranscodeStage::pending_limit`, unlimited by
  default). Errors are typed and carry the track (`Error::Transcode`).
- `codec_parameters_from_track` and `track_spec_from_codec_parameters`, the two
  conversions between `TrackSpec` and `broadcast_codec::CodecParameters`. Both
  are total: a description the other side cannot carry (an MPEG audio layer, a
  DTS sample entry, VP8/Vorbis, a subtitle or data track, PCM) is
  `Error::TranscodeUnrepresentable` naming the missing fact. Container
  provenance (`source_pid`, `program_number`, `es_info_descriptors`) is not the
  seam's business and does not survive the round trip.
- `MuxInput::TrackRemoved`: the mux vocabulary now names the track removal the
  demux vocabulary already had. The MPEG-2 TS muxer re-signals its PMT without
  the stream; a muxer whose output has a fixed track set (CMAF/LL-HLS/LL-DASH
  segmenters, progressive MP4, Matroska, Smooth, DASH, repackaging) refuses it
  with `Error::UnsupportedFeature` instead of describing a track it will never
  see again, and FLV/RTMP refuse it with `FlvError::TrackRemovedAfterStart`.
- `mux_stage::MuxChain`: the seam that lets a stage replace a track's
  `TrackSpec`, emit a different number of samples, delay its output and flush.
  It drives any `Stage<In = MuxInput, Out = MuxInput, Error = Error>` and
  releases its output only once every track the upstream announced has been
  re-announced or removed, track announcements first, so a muxer builds its
  init segment, PMT or file header from the whole final set. `hold_limit` is
  the caller's pre-settlement byte cap (unlimited by default).
- `Repackage::run_transformed(fmp4, transform)` inserts such a stage between
  the demux events and the resegmenter. The transform is per run, so a
  configured `Repackage` stays `Clone`.
- `cli::run_bytes_with(input, opts, transform)` is the CLI assembly's
  insertion point, the stage-shaped counterpart of its own optional
  `--decrypt` slot; a progressive output replays the input against a recorded
  plan and refuses it (`CliError::TransformNeedsReplayableInput`).
- `MuxInput::from_demux` is the one translation from a `DemuxEvent` to the mux
  vocabulary, used by both insertion points.
- `matroska_demux::MatroskaDemux`, the streaming Matroska/WebM stage over
  `broadcast_matroska::reader::Reader`: it answers the reader's byte-range
  demands (`MatroskaInput::At`) or consumes a forward-only stream
  (`MatroskaInput::Next`), emits the hub's `DemuxEvent` vocabulary (one sample
  per laced frame, the Block's own timestamp spread over the lace at the
  track's cadence), and never holds a whole file. It replaces the deleted
  whole-buffer `WebmDemux` and carries its CodecID mapping and AVC/HEVC NAL
  length normalisation unchanged. `test_harness::collect::media_from_matroska`
  drives it for tests that need a whole `Media`.
- `MkvMuxStage` writes through `broadcast_matroska::writer::Writer`: every EBML
  byte (header, unknown-size `Segment`, `SeekHead`, `Info`, `Tracks`,
  `Cluster`/`SimpleBlock`, `Cues`, the `Info.Duration` patch) comes from that
  crate, and its output is byte-identical to the previous hand-written muxer.
- The `transmux` CLI streams a Matroska/WebM input through `MatroskaDemux`
  (seekable for a file, sequential for stdin). `--max-whole-input-bytes` is
  gone: no input is read whole.
- `StreamingPsDemux`, the streaming MPEG-1/2 Program Stream stage: a
  `Stage<In = &[u8], Out = DemuxEvent>` over `mpeg_ps::PsScanner` that never
  holds the input (one PES in the scanner, one access unit of lookahead per
  elementary stream). Its hostile-input bounds are `PsDemuxLimits`
  (`max_probe_bytes`, `max_held_samples` and the scanner's `PsLimits`).
  `test_harness::collect::media_from_ps` drives it for tests that need a whole
  `Media`. Every committed PS fixture demuxes to the same per-track samples,
  timestamps and coded bytes as the deleted whole-buffer demuxer, fed in 1-byte,
  188-byte and 64 KiB chunks (`fixtures/ps/demux-baseline.txt`).
- The `transmux` CLI now **streams**: it detects the container from a prefix and drives the matching streaming demux stage (`StreamingTsDemux`, `Mp4Demux` seekable or sequential, `StreamingFlvDemux`), merges samples by decode time exactly as `mux_stage::drive_media` does, and writes each `MuxOutput` as it arrives — no `fs::read` of media and no whole output buffer. `cli::run_bytes` drives the same path over an in-memory reader. Every supported container (TS, MP4/CMAF, MPEG-PS, Matroska/WebM, FLV) streams; a whole-file read cap no longer exists. Progressive output makes its two passes over a seekable input; stdin is refused with `Error::ProgressiveNeedsReplayableInput`, and a non-seekable output with `CliError::ProgressiveNeedsSeekableOutput`.
- `--format cmaf` cuts a CMAF fragment at the first anchor-track keyframe at or after `--segment-duration` (the existing caller value), so a file of any size converts in bounded memory instead of failing at `isobmff::Limits`' fragment cap. An input shorter than one segment duration still yields exactly one fragment, byte-identical to before; a longer input keeps every sample and its bytes, with only the fragment (`moof`/`mdat`) boundaries changing.
- The CLI takes `--data-identity <track>=<spec>` (repeatable): `ts:<stream_type>[:<descriptors-hex>]`, `mp4:<handler>:<sample-entry-hex>` or `matroska:<codec_id>[:<codec-private-hex>]`. It builds a `DataIdentityMap` and applies it through a `DataIdentityStage` before the muxer, so an opaque data track (a GoPro `gpmd`, a QuickTime `tmcd`) crosses container families; without a mapping a muxer of another family still refuses it with `Error::DataIdentityMismatch` naming the track.
- `repackage`: the streaming `Repackage::run` now honours `Repackage::trim`, holding samples until every announced track has produced its first sample and the window's lower edge has snapped back to a keyframe, then applying the one `trim` rule. `Repackage::window_hold` bounds that hold in bytes; past it the run fails with the new `Error::RepackageWindowHoldExceeded`.
- `payload`: a caller-owned `PayloadRegistry` holds object-safe `PayloadDecoder`s and renders one opaque data-track sample as named `PayloadValue`s (`PayloadScalar` is text, signed/unsigned integer, float, bytes, a POSIX-epoch-microsecond timestamp or a boolean). A plug-in is a type the caller implements and registers; this crate compiles none in.
- `data_identity`: `DataIdentityMap` is a caller-built table from a source track to the `DataIdentity` it should carry in the output, and `DataIdentityStage` rewrites that data track's `MuxInput::Track` announcement while passing samples and every other input through unchanged. There is no library-chosen default: an unmapped data track reaches the muxer with its own identity.
- `StreamingFlvDemux` resynchronises past FLV tag framing it cannot parse and keeps the tags after the damage, instead of stopping at the first damaged tag and losing the tail. It decides with `rtmp_runtime::flv::resync_decision`, the incremental form of the same consistency rule the whole-buffer `tags_resync` walks with, so the stage never holds more than one tag's declared size plus the bytes needed to validate the next tag header. Damage is reported on the event stream as the new `DemuxEvent::DamagedSpan { offset, dropped_bytes }` (one event per skipped span), which `test_harness::collect` folds into `Media::degraded`.
- `StreamingFlvDemux::finish` diagnoses an input that ends before it can yield anything: a header shorter than 9/13 bytes, a `DataOffset` past the input and an incomplete first tag are `FlvError::Codec(BufferTooShort)`, and a complete input carrying no supported track is `FlvError::NoSupportedTrack`. Everything decodable is queued before the error.
- `PlanPass` (module `plan_pass`) records an `isobmff::plan::OwnedPlan` from
  the mux input: per-sample size, duration, composition offset and sync flag
  only, with the same `stts`/`ctts`/`stss`/`elst` rules the former whole-`Media`
  progressive muxer applied. A track must be uniformly timed or uniformly
  untimed.
- `media::{CmafMuxStage, FragmentCut}` and
  `mux_stage::{MuxInput, MuxOutput, SegmentOut, SegmentSummary}` are the
  streaming shape every converted muxer speaks.
- `mux_stage`: `MuxInput`, `MuxOutput`, `SegmentOut` and `SegmentSummary`, the one
  input and output vocabulary every muxer stage speaks.
- Timeline transforms are now stages, so none holds a whole `Media`:
  `RebaseStage` is fed `MuxInput` (a `Track` announcement carries the
  timescale), built with `with_origin` for exact per-track `RebaseOrigin`s or
  `start_window(window, max_bytes)`, which finds one common origin — the
  earliest first decode time across the announced tracks, compared across
  timescales — and refuses (`RebaseBeforeOrigin`) rather than clamping a
  sample earlier than it. `OffsetStage` and `GapStage` are fed
  `(TrackId, Sample)`. `TrickPlayStage` announces its derived track through
  `MuxInput`. `SpliceStage` applies a `SplicePlan` (`SplicePlan::concat` /
  `SplicePlan::insert`, with `snap_to_preceding_sync` kept as a plan query) or,
  built with `switching(max_gop_bytes)`, holds at most one GOP and snaps a
  `splice()` to the preceding sync sample (`SpliceGopOverflow` past the cap).
  The whole-input `rebase_to_zero`, `apply_offset`,
  `insert_discontinuity_gap`, `derive_iframe_track`/`append_iframe_track`,
  `concat`, `splice_insert` and `SpliceResult` are deleted.
- `Media::select_tracks`, `Media::select_tracks_by` and `Media::trim` are
  deleted; the functions `select_tracks`, `select_tracks_by` and `trim` live in
  `repackage` for the `Repackage` driver, and tests reach them through
  `test_harness::collect`.
- `ir::SampleProtection` (a sample's IV and subsample map) and
  `ir::TrackProtection` (scheme, `tenc` defaults, constant-IV `senc` policy)
  with `From` conversions to and from `isobmff::writer::SampleAux`;
  `ir::DataIdentity` and its `name()`/`Display` labels.
- `Error::LimitExceeded { what, limit }`, reporting a count or size read from
  the input that exceeded an `isobmff::Limits` cap before anything was
  allocated from it; it is the variant `isobmff::Error::LimitExceeded` maps
  onto.
- `nal::NAL_TYPE_MASK` (the 5-bit H.264 `nal_unit_type` mask of ITU-T H.264 §7.3.1) and `cenc::KEY_LEN` (the AES-128 content-key width) are the one definitions of those values, exported from the modules that own them; `sample_aes::NAL_TYPE_MASK` keeps its existing path as a re-export; `sample_aes::KEY_LEN` no longer does (see Breaking).
- `mp4_demux::Mp4Demux`, the one streaming MP4 demux stage: it drives
  `isobmff::reader::Reader` through `Stage`, answering its byte demands itself
  and emitting `DemuxEvent`s. `Mp4Demux::seekable` asks for one byte range per
  structure or sample request (neighbouring samples coalesce up to the
  caller's `Mp4DemuxConfig::read_window`, `None` by default), and
  `Mp4Demux::sequential` takes forward-only input and holds at most one
  bounded unit. `Mp4Input::{At, Next, Eof}` is the input shape; feeding the
  wrong one is `Error::InvalidInput`. A second `moov` is a typed
  `Error::InvalidInput` telling the caller to start a new stage.
- `Mp4Demux::init_tracks`, the mapped tracks' specs as soon as the `moov` is
  parsed (no `finish`), and `Mp4Demux::buffered`, the sequential buffer's
  length and capacity. A sequential stage now releases its buffer at every
  `Mp4Input::SegmentEnd`, so a large init or segment is not carried into the
  next one.
- `Error::InputRangeMismatch { expected_offset, expected_len, got_offset,
  got_len }`: a caller-supplied byte range did not match the one the stage
  asked for.
- `Mp4Input::SegmentEnd` for a sequential stage: a segment consumer declares
  that the bytes fed so far end one media segment. The stage calls
  `isobmff::Reader::end_of_unit`, reports a tolerated fault as
  `DemuxEvent::InputDegraded` with `InputDegradation::MalformedUnit` (the kind
  `Fmp4Demux` uses for the same damage), and drops the buffered partial bytes,
  so a damaged segment cannot affect the next one. Feeding it to a seekable
  stage is `Error::InvalidInput`.
- `AbandonReason::{UnsupportedSampleEntry { fourcc, detail }, UnsupportedCodec,
  MalformedTrack { expected }}` and `InputDegradation::TruncatedUnit
  { position }`, the causes the streaming MP4 demux reports for a track it
  cannot map and for a final unit cut short.
- `publish_tracks`: the `TrackSpec` to `rtmp_runtime::flv::PublishTrack`
  conversion an RTMP publish needs, with a typed `FlvError::Codec` when an
  `avcC` cannot be serialised or an AAC `esds` has no DecoderSpecificInfo
  (a publish never opens with an empty decoder configuration).
- `complete_avc_config`: completes an RTP-delivered AVC track's empty `avcC`
  from the SPS/PPS pair carried in band in an access unit (RFC 6184 §5.1), the
  one rule the WHIP and RTSP paths share.
- The fMP4/CMAF validator reports the CMAF brand constraints (ISO/IEC
  23000-19 draft CD Ed.4) as findings: `init.ftyp.cmaf-segment-brand` (a
  `cmfs`/`cmfl`/`cmff`/`cmfr` brand in a `ftyp`, Table 7.1),
  `init.ftyp.cmaf-minor-version`/`media.styp.cmaf-minor-version` (7.2), and,
  where the `ftyp` or `styp` declares `cmf2`, `init.cmf2.edit-list` (7.7.2) and
  `media.cmf2.trun-version`/`sample-duration`/`sample-size`/`sample-flags`
  (7.7.3). The `styp` segment-brand check reads typed brands, so an unregistered
  `cmf*` code no longer counts as a segment brand.
- `Mp4DemuxConfig::with_mode`/`mode`: how strictly the MP4 demuxer's reader
  treats a known fault. Best effort is the default (a fault that still leaves
  media addressable is delivered and published as `DemuxEvent::Damage` beside
  the existing `DemuxEvent::InputDegraded` view); a validator asks for
  `isobmff::Mode::Strict`.
- `StreamingFlvDemux::strict()`, which keeps the pre-best-effort contract
  (a damaged header, backwards timestamp or too-large span is an error).
- `StreamingFlvDemux::with_max_resync_bytes`: the caller's bound on the search
  for a tag chain behind a damaged header (unlimited by default). A damaged
  header is always reported and abandoned rather than waited for, so an absurd
  declared `DataOffset` can never size a buffer or a scan; the walk resumes at
  the first tag within the bytes actually supplied.
- `OnMetadata` (`rtmp_runtime::flv::OnMetadata`, read with `OnMetadata::parse` / `parse_body`): the typed view of an FLV script tag's `onMetaData` properties (duration, width, height, frame rate, codec ids, audio sample rate and size, stereo, file size, encoder) with every other property kept as the AMF0 value the file carried and the original body retained for a byte-exact rewrite. `StreamingFlvDemux` exposes the file's tag through `on_metadata()`, and `FlvMuxStage::with_metadata_body` writes a caller's body back verbatim.
- `Segmenter::set_start_decode_time` is public: a caller feeding a segmenter directly must anchor each track's first `tfdt` (the streaming `Repackage::run` already did).

### Changed

- `ProgressiveStage` clones its `isobmff::writer::Layout` when starting its writer, which now carries the source `mdat` spans; no caller-visible behaviour changes (#4704).
- Re-pinned for the damaged-unit policy (#4717, owner-approved): the demux baselines (`fixtures/ts/demux-baseline.txt` and its private twin), `fixtures/golden/mp4/track-ids.txt` and the `ts/m6-single.ts` hash of `sweep_output_golden`. Under the default `Drop` the E-AC-3 PIDs of the decimated `m6-*.ts` captures announce no track; no surviving sample changed. The notes are in the PROVENANCE files.
- `choose_anchor` picks the first track of the most preferred media type (video, then audio, then any other that can advance a clock) instead of the first video track, else the first track that can.
- Fuzz targets `transmux_ll_hls_segmenter` and `transmux_segmenters` model a segment's and part's stated duration from the stating track (the anchor when it has time, else the most preferred type that does) and assert that an LL-HLS segment lists a part; the old model counted the anchor's samples only and tolerated a zero-duration segment with no parts.
- Under `cenc`, `cens` and `cbcs`, the AVC and HEVC subsample map leaves every VCL NAL unit's slice header (H.264 `slice_header()`, H.265 `slice_segment_header()`) clear with its length field and NAL header, and protects the rest, as Bento4 and GPAC do: under `cbcs` the clear run is the header and the protected run the remainder of the NAL (both tools write exactly this, entry for entry); under `cenc` and `cens` the protected run is the whole 16-byte blocks counted back from the NAL end and the leading remainder joins the clear run, which is GPAC's map exactly (Bento4 clears a larger run, at least 96 bytes, in the same aligned form: the extents disagree, the held ISO text is not available to decide, the smaller run is applied). `cbc1` (GPAC clears the slice header, Bento4 protects it) and VVC are unchanged. A slice whose header cannot be located (a parameter set the stage has not seen, syntax outside the reader, a malformed header) keeps the NAL-header-only run and is counted in `CencEncryptStage::unlocated_slice_headers` and reported once per call of `CencEncryptStage::take_damage` (`DamageKind::MetadataUninterpreted`); the sample is still encrypted. A reader of a protected file now sees every slice header without decrypting (`video_picture_facts` on a `cenc`, `cens` or `cbcs` file). `private/specs-verified/de-facto/isobmff/cenc.md` sections 3.1 and 3.2 (#4688).
- Under `cenc`, `cens` and `cbcs`, the AVC and HEVC subsample map leaves every non-VCL NAL unit (SEI, parameter sets, delimiters) wholly clear, merging its bytes into the next protected range's clear run (a clear-only entry when none follows); `cbc1` and VVC keep every payload protected. Verified against Bento4 `mp4encrypt` 1.6.0.0 and GPAC `gpac cecrypt` 26.07, which both write it, and MPEG's HEVC conformance files; FFmpeg 8.1.2 protects them (recorded, not followed); for `cbc1` Bento4 and GPAC differ (not followed). `private/specs-verified/de-facto/isobmff/cenc.md` section 3. The slice header is left clear as well (previous entry, #4688).
- `CencDecryptStage` refuses a multi-key sample whose key index width was guessed (`Error::CencKeyIndexWidthUnsettled`); other samples are unaffected.
- `Mp4Demux` reports an empty edit whose shift cannot be added to a track's sample times as damage (`edit shift not representable`) and plays the track unshifted; it refused the whole file.
- The HLS playlist writer names `broadcast_hls::SubRange` (was `ByteRange`) (#4672).
- `SubsamplePolicy::Video` on an AV1 track is refused with `Error::InvalidInput`: the AV1 ISOBMFF binding 1.3.0 requires OBU headers, frame headers and tile-size fields to stay clear, which this crate does not build, so it no longer writes a whole-sample map under that name (`WholeSample` still protects it in full).
- A multi-key protected stream (`SampleProtection::keyed_entry`) passes through a CMAF/fMP4 repackage without keys: the group descriptions, the version 1 `senc` and the matching auxiliary-information sizes are written, and the keyed IVs, subsample maps and sample bytes read back equal on MPEG's multi-key conformance files; decrypting after the repackage equals decrypting before (#4559).
- The sample-description builder spells its box, sample-entry, handler and brand four-CCs through `isobmff::codes` and `isobmff::registered`, not byte literals (#4560); no output byte changes.
- Subtitle and CMAF validator citations name the published ISO/IEC 14496-14/-30 and 23000-19 editions (#4548); no behaviour change.
- A WebM/Matroska or MP4 VP8 track no longer fails `CmafMuxStage`/`ProgressiveMuxStage` with `Error::UnsupportedCodec { codec: "VP8" }`; it is written as a `vp08` entry with `vpcC`.
- The TS demuxer's frame-period span, unstamped-PES continuation and provenance reduction run through `broadcast_common::clock33`; the local `TS_WRAP`/`TS_WRAP_MASK` copies are deleted. A test at each wrap-unrolling site (TS, PS, RTP timestamps, RTP align) pins the half-clock tie forward (#4489).
- The Program Stream demuxer reads the `private_stream_1` substream header through `mpeg_ps::private_stream::PrivateStream1Header`; its own header struct and offset constants are gone. Demuxed output is unchanged (#4421).
- The TS demuxer hands a completed PES on as a shared `bytes::Bytes`: audio frames, MPEG-2 and data/section access units and the probe backlog are views of the reassembled buffer instead of fresh copies, so past reassembly each payload byte is copied at most once (video Annex B to length-prefixed conversion is that one copy). Bytes allocated per input byte on `aac-5-1-640k.ts` fall from 4.60 to 2.51 and on `h264-aac-40s.ts` from 4.52 to 3.54; demuxed output is unchanged (#4351).
- `mp4_demux::drive_read_seek` and the CLI's ranged reader grow their buffer as bytes arrive instead of zero-filling the demanded size first, so a `moov` header that declares 200 MiB over a short file costs the bytes delivered (#4450).
- `flv::on_metadata_body` and `flv::publish_tracks` share one IR-to-FLV mapping (`PublishTrack` per AVC/AAC track), since `rtmp_runtime::flv::OnMetadata` takes `PublishTrack`; the `onMetaData` bytes are unchanged (#4426).
- `ProgressiveMuxStage` no longer copies the `moov` the writer produces (#4360). `SpliceIndex` still holds a record per sample.
- The AAC, MPEG audio and MPEG-2 video `esds` of the TS, FLV, SDP and transcode paths are built by `isobmff::mp4esds::EsdsBox::for_stream` instead of six hand-written descriptor stacks; the bytes are unchanged, including the SDP path's `ES_ID` of 0 that the interpretation goldens record (#4422).
- `SmoothSegmenter` writes the `tfxd` as an opaque `traf` child of the typed `moof` instead of splicing it into serialised bytes and patching the box sizes by hand; the fragment bytes are unchanged (#4419).
- Fixed-width timestamp unwrapping goes through `broadcast_common::modular` at every site: the RTP depacketiser's `unwrap_ts`/`extend_near`, the aligner's `wrapped_gap`, the FLV demuxer's `TimestampUnroll` (32-bit) and the Program Stream demuxer's stamp chain (33-bit, `clock33::PTS_SPACE`) no longer carry their own modular arithmetic. At exactly half the 32-bit range a step now resolves forward, as the owner's half-range rule does (#4417).
- Test support reads an EBML element header through
  `broadcast_core::ParsePrefix`.
- A demux damage report's typed cause is `broadcast_core::error::WireError`
  (formerly `broadcast_core::damage::DamageCause`).
- `rtp_stream`'s sequence gate holds its out-of-order packets in `rtp_packet::ReorderBuffer` instead of its own vector (#4245); behaviour is unchanged.
- `std` now takes `rtp-packet` for the `AAC-hbr` constants the SDP reader checks.
- The PAT/PMT packetiser goes through `mpeg_ts::mux::SectionPacketiser`, the CRC gate is `mpeg_ts::section::crc_ok`, the PCR-PID filter reads `mpeg_ts::ts::TsHeader`, and the adaptation-field discontinuity bit is `mpeg_ts::ts::AF_DISCONTINUITY`; the private copies are gone. Output bytes are unchanged (#4247).
- Progressive MP4 inputs now report their samples in the track-id baseline; the
  old demuxer reported none for them. Fragmented entries are unchanged.
- Internal: `ProgressiveMux::package` builds an `isobmff::plan::OwnedPlan` from
  its `Media` and writes the file through
  `isobmff::writer::Writer::progressive` with a seekable sink; the layout rules
  (chunk boundaries, interleave order, `stco`/`co64`, the `mdat` header form)
  moved into the box crate and the sample bytes go straight to their planned
  offset. Output is byte-identical (every golden unchanged).
- `Error::SampleDataBudgetExceeded { limit }` carries a `u64` allowance, matching
  the `u64` sample offsets and byte counts it bounds (it mirrors
  `isobmff::Error::SampleDataBudgetExceeded`).
- Internal: the fMP4 demuxer, the protected-fragment collector and the fMP4
  validator address a fragment through `isobmff::frag_offsets` with the
  `moof`, its offset and the `mdat` payload ranges instead of a file slice;
  the parsed ranges are `u64` and indexed after a checked conversion.
- Internal: the progressive demuxer and the protected-progressive path read
  their sample tables through `isobmff::sample_table::TrackCursor` instead of
  local expanders, and the progressive muxer uses `isobmff::sample_table`'s
  table builders. Output is unchanged; the per-sample tables are no longer
  expanded into one vector entry per sample.
- Internal: the crate keeps one definition of each shared constant instead of a per-module copy — the box/full-box header widths, four-CC length and flag mask in `box_types`, the NAL header widths, type masks and parameter-set types in `nal`/`nalu_types`, the key width in `cenc`, and a new crate-private `units` module for the kilobit and round-to-nearest divisors. Byte-width constants are now `size_of::<T>()`/`T::BITS` at the use site. No output, behaviour or public signature changes.
- Internal: the shared MP4 conditioning helpers now take the reader's
  `isobmff::reader::TrackInfo` view and one sample at a time
  (`track_spec_from_track_info`, `refine_legacy_config(config, first_sample)`,
  `normalise_nal_lengths`, `normalise_spec_nal_length`,
  `InbandDisplayTagger`), so the streaming stage reuses the same code as the
  whole-input demuxers; their output is unchanged.
- Docs: the VVC sample-entry and config comments no longer cite 14496-15:2022 clause numbers; they cite the evidence note (#4649).

### Fixed

- The TS-HLS tsanalyze oracle parses the dot-padded `Unexpect:` count and fails on a stream with continuity errors; it read the padding instead of the number, so the assertion always saw zero and could never fail (#4731).
- The DASH packager keeps a track whose first segment opens at a recorded timeline break in the first Period, so a lossy capture delivered under `UnitLossPolicy::DeliverFlagged` names every track that has an initialisation segment (the MPD named two Representations while the files carried three, #4732).
- `LlHlsSegmenter` closes the open segment at a break naming one track only when that track has samples in it and no break is already pending, then marks the next segment; the other reanchors of one join do not close another segment. A break starts a new timeline for the tracks it names at their next sample, and no sample, part or `EXTINF` measures a span across a break of its own track, whether or not the break closed the segment; a segment's parts add up to its `EXTINF` (a break after a flush left the anchor clock running across it: a 4 s segment with no part, #4732; a later break of one join stretched an audio sample with no duration across the gap: 49 s stated for 2 s, #4743). A per-track reanchor no longer counts the restarted clock as media time: doubling `ts/lossless-synthetic.ts` wrote 8.224 s of `EXTINF` for 7.96 s of media (#4732).
- `MkvMuxStage` refuses a sample whose time does not fit the Matroska 64-bit timestamp (a timescale of 1 and about 9.2e15 ticks, a thousand times that in milliseconds) with the new `Error::SampleTimeOutOfRange { track }`; it wrote the wrapped value (R13-7, #4729).
- `StreamingPsDemux` states a video sample duration that does not fit 32 bits (a decode-time gap of 2^32 ticks or more, 13.25 hours at 90 kHz) as the largest value the field holds and reports it as `DamageKind::LimitReached`, as the TS demuxer does; it wrapped into a short duration with no report (R13-6, #4729).
- `TsMuxStage` keeps each track on the PID and `stream_id` it was first given for the track's whole life, and never hands a removed track's PID to another stream. It numbered them by position, so removing a track moved every later track onto the removed track's PID and `stream_id`, continuing that PID's continuity counter and leaving receivers to feed its data to the wrong decoder (R13-1, #4729).
- `TsMuxStage` writes the changed PAT/PMT where a track announcement, update or removal falls in the output, ahead of the first packet of an announced track, whatever the repetition interval. It waited for the next repetition, and with `None` never wrote it (R13-2, #4729).
- `TsMuxStage::take_damage` also reports a sample that decodes before the stream origin and is stamped at it (`DamageKind::TimelineRepaired`); it was clamped without a word (R13-12, #4729).
- `StreamingTsDemux` ran its promotion pass after every packet, null packets included, and the pass took the parked bytes of every other unresolved PID once per silent PID: a PAT/PMT set declaring a thousand programmes whose video PID never sends cost a million visits per null packet (368 ms per packet at 1000 programmes, 50 ms at 400, 3.6 ms at 100). The pass now runs only after a packet on a PID that still waits or when a stepped-over head's timeout is reached, and sums the parked bytes once (audit R9-2, #4708).
- A PMT version dropping many PIDs scanned the declaration-order lists once per dropped PID; it scans them once (audit R9-14, #4708).
- A probe-backlog entry cost its payload bytes only, so one-byte access units held about 270 times what the bound said; an entry costs its bytes plus its slot, and a view under one TS payload is copied out of the PES buffer it was cut from. The pre-PMT buffer likewise charges its entries, and its order queue no longer keeps an entry per payload of every PID already replayed or removed (audit R9-6, R9-9, #4708).
- A PES whose header was split across TS packets (an adaptation field of 178 bytes or more leaves the first packet fewer than six payload bytes) lost its declared length, so a short bounded PES was delivered; the length is read once six bytes have arrived (audit R9-13, #4708).
- A section-carried elementary PID reassembled across a continuity gap and over scrambled packets, delivering a welded or ciphertext section as data; both now drop the unit (audit R9-8, #4708).
- A PID first stamped after a signalled discontinuity never took the programme's lift and stayed behind its siblings by the whole offset; every PID of the programme takes it (audit R9-3, #4708).
- An AC-4 frame over 16 KiB straddling two PES packets was dropped without a report; the carry bound is per codec (AC-4's is its 24-bit `frame_size`), and a tail over the bound is reported as damage (audit R9-12, #4708).
- Packets buffered before the PMT arrived were replayed by a second copy of the per-packet logic that ignored scrambling: ciphertext was replayed as clear PES. Live and replayed packets now share one function. A scrambled packet is dropped and reported, live or replayed; a unit that lost packets or is short of its declared length follows the caller's `UnitLossPolicy`, the same for both (audit R9-4, #4708, #4717).
- A programme dropped from the PAT kept its tracks forever (no `TrackRemoved`) and its PMT PID swallowed a later elementary stream on that PID. The PAT is diffed once all its sections of a version have arrived, and a removed programme releases its PMT state, its tracks and its PIDs. The `test-059.ts` baseline's programme-1045 tracks deliver fewer samples while the PAT omits it (audit R9-5, #4708).
- A one-behind sample duration past `u32` (a data track's first stamp is 0 and the next a real clock value) was truncated modulo 2^32; it saturates at `u32::MAX` and is reported as `DamageKind::LimitReached` (audit R9-11, #4708).
- `Mp4Demux` applies `Limits::max_sample_bytes` to fragment samples: a sample over it is reported as `DamageKind::LimitReached` and skipped without being requested (seekable) or buffered (sequential), and the samples after it are delivered; `Mode::Strict` refuses it with `LimitExceeded`. A sequential stream used to end with `LimitExceeded("mp4 sequential buffer")` (R9-7, #4708).
- `MatroskaDemux` hold bounds (`max_held_bytes`, `max_unspaced_hold_bytes`) charge each held frame its record and handle as well as its payload: 200 000 one-byte Blocks with no spacing held 47 MB against a 64 KiB bound and now hold under 1 MB (#4708).
- `StreamingFlvDemux::new` (best effort) repairs a tag timestamp that does not advance, or advances further than a span can state, with a `DamageKind::TimelineRepaired` report and the track's last span, instead of ending the stream with `FlvError::TimestampBackwards`; `StreamingFlvDemux::strict` keeps the error (#4708).
- `CencEncryptStage::take_damage` also reports, as a `DamageKind::LimitReached` of `Severity::Degraded` labelled `saiz 16-bit form (read by few tools)`, each sample whose auxiliary information (IV plus subsample map) exceeds 255 bytes and so is stated in `saiz`'s 16-bit form, which Bento4 1.6 and GPAC 26.07 do not read; the file is still written and still decrypts here. The evidence note records the verdicts: VVC clear bytes DISAGREE (GPAC clear prefix, Bento4 whole sample, FFmpeg refuses), `cbc1` DISAGREE (no third independent writer), the 16-byte `cenc` IV carry SINGLE (no second tool takes an explicit 16-byte IV), so none of those policies changed (#4701, #4682).
- `LlHlsSegmenter` sized a part for a track that joined after the part opened (`set_start_decode_time`) by its own span from the track's first sample, so the late track's audio ran ahead of the part's window (a part's audio ended 2.56 s of audio ticks past the part's end in the regression test); the span a track may take is now measured on the shared timeline, from the part's start less the track's lead (#4701).
- `LlSegmenter` measured each chunk's span for a track from its base decode time rather than from the last sample it had drained, so on input that carries decode times and no durations a track starting later than the anchor took one sample per chunk instead of its share; and `flush` did not close a segment whose samples had all left in chunks, so the last segment was never entered in `segment_log` (found by the extended `transmux_segmenters` target) (#4701, #4660).
- The `transmux_segmenters` fuzz target now reads its TS-HLS segments back through `StreamingTsDemux`, checking that every delivered sample names a fed identity, appears once and stays in decode order, and checks LL-DASH and Smooth durations against an independent per-track clock model (#4701, #4660).
- A segment that states no time on any track (a timeless sample closed by `Flush`) no longer lists a part of duration zero: Apple's `mediastreamvalidator` objects to "#EXT-X-PART partial segment must have positive duration", and the part tag is optional (RFC 8216bis section 4.4.4.9). Its `SegmentInfo::part_count` is 0 and its samples stay in the segment file (#4701).
- `MatroskaDemux` refused a `V_VP8` track whose first key frame header could not be read, where an `A_AC3`/`A_EAC3` track skips to the next Block that parses. The Blocks that cannot configure the track (the unreadable key frame and the frames before the next key frame) are skipped and reported as `DamageKind::MediaUnitDropped` by Block ordinal (the first at once, the latest when the track announces), and the track is configured from the first key frame that parses; a track none of whose key frames parse is still refused with the first error (no other codec configures from a Block) (#4701).
- `DashPackager` multi-period output stated each Representation's own first segment start as its `@presentationTimeOffset` in a Period, so a track that began later than the first (a staggered start) lost its offset inside the Period; every Representation of a Period now states the Period's earliest start as its offset, and `Period@duration` is the span from that start to the latest end. The `transmux` binary's DASH output states, when it addresses by `SegmentTimeline`, each segment's real decode time and span, so `S@t` equals the first fragment's `tfdt` in every Period rather than on the first (#4701).
- Packets buffered before the PMT arrived were replayed by a second copy of the per-packet logic that ignored scrambling: ciphertext was replayed as clear PES. Live and replayed packets now share one function. A replayed packet that is scrambled is dropped and reported; one after a continuity gap, and a PES short of its declared length, are reported as `DamageKind::MediaUnitDamaged` and still delivered, so a capture that opens mid-stream loses no track (audit R9-4, #4708).
- `CencEncryptStage` allocated per VCL NAL unit to read its slice header and the allocation ceiling in `tests/alloc_measurement.rs` had been widened from a quarter of the payload to a third to hide it; the stage reads every header through one scratch buffer it owns, the ceiling is a quarter again, the dated measurements are re-pinned (101 to 71 allocations, 6,576 to 5,152 bytes for `cenc`), and `encrypt_allocations_do_not_grow_with_the_number_of_slices` fails if allocations scale with the slices per picture (R4-5, #4696).
- The `transmux` binary, reading a forward-only input, started its output when the 1 MiB settle budget ran out even though a track had no sample yet, and placed that track at the origin when its first sample arrived, so standard input and a file gave different HLS, TS-HLS, LL-HLS and DASH outputs (the late track played early by the gap). The track is now placed at its real offset from the origin when its first sample arrives; a first sample before the origin starts at the origin with a warning on standard error naming the track (R4-2, #4697). `Segmenter`'s sibling `LlHlsSegmenter::set_start_decode_time` and `StreamingTsHlsSegmenter::set_start_decode_time` were no-ops for every track once any track held samples; they now act for a track that holds none itself.
- The `transmux` binary's DASH output wrote a final segment of zero duration (`S@d="0"`, an MPD that does not parse) for a track that ended before the last anchor boundary; the empty segment is no longer written (R4-2, #4697).
- A segment states its duration from one media type, preferring video, then audio, then the rest (RFC 8216bis, Media Segment formats, general rules; Apple's HLS Authoring Specification item 8.1 holds the sum to within a video frame). The `transmux` binary's fragmented-MP4 HLS playlist stated the longest track's span in each segment, so audio that outlasted the video made `#EXTINF` run long (3.091 s against 3.000 s of video; Apple's `mediastreamvalidator` reported "Playlist vs segment duration mismatch" for audio that led the video); it now states the segmenter's own `SegmentSummary`. `HlsPackager::render` stated the union of every track's span and now states the preferred type's. TS-HLS and LL-HLS already stated the anchor's span, which is this rule; the matrix's expectation of the union span was wrong (#4686).
- A segment in which the video has no samples (a flush or a timeline break between two groups of audio) was stated as zero seconds, and an LL-HLS segment of that kind listed no part, so a client could not read it back. `Segmenter`, `CmafMuxStage`, `StreamingTsHlsSegmenter` and `LlHlsSegmenter` now state such a segment from the audio (or other preferred type) that is in it, and `LlHlsSegmenter` emits its part with that span; a segment with no time at all lists one part of zero duration instead of none. `ts/m6-discontinuity.ts`, three E-AC-3 tracks across signalled timestamp discontinuities (its raw timestamps differ by 22 885 s because they jump, not because the tracks start apart), now reads back through every output (#4687).
- `StreamingTsHlsSegmenter` stated `SegmentSummary::start` as the segment's end; it states the first decode time of the track the summary names.
- A `max_pcr_fill` below the 40 ms maximum PCR interval (or zero) no longer marks every PCR packet with `discontinuity_indicator` and reports damage per sample: the limit acts as at least that interval, because a gap that needs no fill is never over the limit (#4680).
- Smooth output: a track whose samples precede the origin, or a repeated keyframe decode time, no longer gives two fragments one start time (which overwrote one staged file and failed the CLI run with no manifest). A track that begins before the origin is measured from its first sample (its durations survive), a fragment never starts before the previous one ends, and the CLI stages each fragment under its per-stream sequence number.
- Matroska: Blocks dropped for want of a codec configuration (AC-3 / E-AC-3) are reported with the track and the Block's own ordinal instead of a count in `ordinal` with no track: the first at once (so a live stream is not silent until it ends), and at most one more, for the latest, when the track announces or the input ends. The demuxer now mints a track's id at its first report rather than at announcement.
- The `transmux` binary's DASH output gave every track's first segment the anchor's start, so a track that started before the video (audio leading, as a TS capture often has) was stated one lead short: `mediaPresentationDuration` missed it and, with `SegmentTimeline`, the first `S@t` disagreed with the fragment's `tfdt`. A track that leads the anchor, or starts later than a `$Number$` template's default `@tolerance` (50 % of `@duration`, ISO/IEC 23009-1:2026 section 7) allows, now gets a `SegmentTimeline` stating its own first start, still addressed by number; the other inputs keep `$Number$` (R3-1, #4684).
- `DashPackager` stated `S@t` as 0 and `mediaPresentationDuration` as the longest track's summed durations for a single-Period MPD whatever the log's first segments started at; each Representation now states its own first start, `@presentationTimeOffset` carries the earliest start when it is not zero, and the duration runs from the earliest start to the latest end. A multi-Period MPD states its duration to the millisecond (rounded up) instead of rounded to a tenth of a second, which could end a tenth before the media (R3-1, #4684).
- The `transmux` binary read a forward-only input (standard input) and started the output on `TracksResolved`, before the last track's first sample: that track's offset was lost, a Matroska input with B-frames never got the negative-decode-time rebase, and a fragmented MP4 whose audio first appears after its second fragment lost the audio track. The output now starts once every announced track (an MP4's `moov` tracks included) has a timed first sample, bounded by the 1 MiB settle budget FLV and Program Stream inputs already use; a track that first appears later is reported on standard error instead of being dropped silently (R3-2, #4684).
- The `transmux` binary's FLV output wrote a second audio track into the one FLV audio stream, which no reader could play back; it keeps the first audio and the first video track and reports the others as dropped (#4684).
- The `transmux` binary's Smooth output wrote fragments as `<name>-<start>.m4s` beside a manifest whose `Url` said `QualityLevels({bitrate})/Fragments(...)`, so a client following the manifest found no file. Each fragment is now written at the path the standard pattern names for it, `QualityLevels(<bitrate>)/Fragments(<stream name>=<start time>)` under the output directory (moved there once the run has ended and the quality level's bitrate is known), and the manifest states that pattern; the CLI matrix expands every fragment from the manifest's own `Url` with `broadcast_smooth::expand_fragment_url` and opens the file (R3-3, R4-1, #4684, #4697).
- `MatroskaDemux` read an `A_AC3` or `A_EAC3` track (configured from its first Block) and let one damaged first Block abandon the track, or refuse a single-track file, though every later Block was good; the Block is now dropped with a `MediaUnitDropped` damage report and the track is configured from the next one that parses, within the existing hold limits (R3-5, #4684).
- The CMAF validator's `media.sample.non-sync-first` check now ends its sample-flags precedence at the init segment's `trex.default_sample_flags`, as it already did for durations; a fragment that left its flags to a non-sync `trex` default passed unflagged (R3-6, #4684).
- `Segmenter` stated a first segment of duration-less samples as long as its anchor's absolute decode time: the cut measured each span from the track's `tfdt` instead of the previous sample's decode time. The segment's and each track part's `duration` now follow the same clock as the cut decision (#4660).
- `SmoothSegmenter` and `SmoothPackager::package_track_fragment` stated the coded sample bytes as `SegmentSummary::bytes`, which is the size of the segment's bytes (a 22-byte payload in a 190-byte fragment); it is now the fragment's size, and `TrackPart::bytes` keeps the coded bytes (#4660).
- `LlHlsSegmenter` after a segment boundary (a `Flush`, `finish` or a keyframe cut): the part cutter's clock still stood at the sample before the previous segment's last drained part, so a duration-less sample's span after the boundary counted in the segment's stated duration but not in its parts, and a segment could state a span with no part and a sample in none. The part clock now resumes from the segment clock at the boundary (#4660).
- With `IvGen::Constant` and the default `ConstantIvSenc::Emit` the encryptor wrote `tenc` with a `default_constant_IV` beside `default_Per_Sample_IV_Size` 16, which GPAC reports as extra bytes; the constant IV now rides only in the `senc` entries there.
- The validator no longer reports `media.sample.zero-duration` and `track.tfdt.discontinuity` as errors on a segment whose `tfhd` and `trun` leave every sample duration to the init segment's `trex` default (GPAC `cmaf=cmfc` writes every segment this way): the duration is the `trun` value, else the `tfhd` default, else the `trex` default `validate_cmaf_track` reads from the init segment, and a span that cannot be resolved is not judged (#4548).
- `LlHlsSegmenter` cuts a part only where the presentation timeline is closed (no sample before the boundary presents after one from it on), so `EXT-X-PART:DURATION` is the part's presentation span and the parts add up to the segment's `EXTINF`. Video with B-frames was cut mid-reorder, which Apple's `mediastreamvalidator` refused as "Playlist vs partial segment duration mismatch"; a part boundary now waits until no later sample can present ahead of it, so a reordered stream's parts appear up to its reorder depth later, and a stream without reordering is cut as before. The segment's last parts are cut at the same closed boundaries. A playlist never states a duration the media does not have, so the 85% part floor and the part target yield to the tiling: a part is cut at the largest closed boundary at or below the target (the first above it when none lies below), states its true duration, and `PartInfo::finding` carries a `Damage` (`ll_hls::PART_TARGET_UNFIT`, kind `LimitReached`, the anchor track, the part's decode span and index) when that leaves it over the target or under 85% of it; the caller's part target is not altered (#4651).
- `MatroskaDemux` skips a zero-length laced frame (no sample can be made of no bytes) and reports `DamageKind::MediaUnitDropped`; the other frames of the Block keep their times (#4622).
- `Error::UnmuxableSubtitleTrack` no longer says the sample entry cannot be rebuilt (`TODO(#753)`): it is reachable only for a subtitle track with no ISOBMFF sample entry, and its documentation and message now say so (#4575).
- A sample of a track under an unrecognised protection scheme carries its protection itself, even when the file states no per-sample auxiliary data, so `Sample::opens_idr` and `LiveJoin` called on the sample alone read it as protected, not clear (#4608).
- `TrickPlayStage` carried protected samples as clear: the derived track now keeps `Sample::protection` (the sample is decryptable alone), and a protected sample on a derived track whose `TrackSpec` is clear is refused with `Error::CencUnexpectedSampleProtection` (#4608).
- `MatroskaDemux` takes the H.265 reorder depth for its decode timeline from the SPS (`sps_max_num_reorder_pics` of `HighestTid`) instead of observing the first access units, as it does for H.264; the first samples leave after `N` frames, not after the eight-unit probe (#4584).
- A track protected under an unnamed scheme was announced as cleartext with protected samples; it is now carried as above.
- The MP4 demuxer no longer rewrites NAL length prefixes of a protected sample (which desynchronised its subsample map); `CencDecryptStage` normalises them after decrypting.
- A Matroska track with `ContentEncryption` is abandoned (`AbandonReason::ContentEncrypted`) instead of passing ciphertext on as clear coded data (#4599).
- Table and clause citations in the DASH packagers follow ISO/IEC 23009-1:2026 (a Table 5 citation named the AdaptationSet table of the fifth edition; it is Table 6 in the sixth).
- A static `DashPackager` / `LlDashPackager` MPD with `$Number$` addressing states `@endNumber` on the `SegmentTemplate` of every Representation that is shorter than the Period, so a reader deriving the segment count from the Period duration (ISO/IEC 23009-1:2022 5.3.9.5.3) no longer derives a segment number that was never written (a 3.000 s video against a 3.042 s presentation derived four segments where three were written). The CLI matrix now checks, without an outside tool, that every segment address derivable from each DASH MPD was written and every written media segment is derivable (#4586).
- `Mp4Demux` applies each track's edit list to the `dts` and `pts` it emits, so the inter-track start an MP4 states (a leading empty edit, the media time the first media edit skips) is on the hub and survives every output: `fixtures/mp4/progressive/av-prog.mp4` demuxes with its video 23 ms after the audio, and the CLI reads back the same offset for all 11 outputs. A fragmented movie's `moov` list applies to the whole track. An edit list the shift cannot express (a non-continuous media edit, a rate other than one, a dwell) is reported as `DemuxEvent::Damage` and the rest still applies; a file with no edit list is unchanged (#4577).
- `StreamingPsDemux` carries the MPEG-1/2 audio streams of a Program Stream (`stream_id` 0xC0 to 0xDF) as `CodecConfig::MpegAudio` tracks, with the frames cut by their own length and stamped from the PES timestamps; they were dropped without a report, so every output of a Program Stream with MP2 audio had no audio (#4572). The `ts_demux` MPEG audio configuration is now `ts_demux::mpeg_audio_config`, one function for both demuxers.
- The `transmux` binary's progressive MP4 output keeps every track of the input: the plan pass fixed the track set at the demuxer's `TracksResolved`, which a fragmented MP4 raises before the audio track's first fragment, so the audio track was dropped without a report. A seekable input now takes one pass for its track set first (as every other output does), then the plan pass and the write pass (#4573).
- `MatroskaDemux` reads `A_AC3` and `A_EAC3` tracks as `CodecConfig::Ac3` / `Eac3` (they were opaque `Data`, so an AC-3 Matroska file could not be repackaged): the `dac3` / `dec3` come from the first Block, as the TS and PS demuxers build them from the first syncframe, through `ts_demux::{ac3_config, eac3_config}`, now the one home of that construction (#4571).
- The `transmux` binary's file sink appends each write at the end of the file: after a progressive MP4's first patch of an earlier box it wrote the following sample data at the patched offset, so the file's sample tables pointed at the wrong bytes and ffmpeg could not decode it (#4576).
- `MatroskaDemux` gives H.264 and H.265 video a decode timeline: `dts` was `pts`, so a stream with B-frames went backwards in decode order and broke every output that needs a monotonic one (FLV, Smooth, the HLS playlists against their segments, ffprobe durations). It is derived from the reorder depth (the SPS `max_num_reorder_frames`, else observed) as the RTP depacketiser already derived it, and a B-frame sample's duration is the step to the next decode time, not the gap to the next Block in storage order. The derivation moved out of the `rtp` feature to `dts_derive` (`rtp_dts` is gone; it had no public item), with the SPS frame period and reorder depth helpers; Matroska fixtures with B-frames change their demuxed `dts` and durations, and `MkvMuxStage` output for them (#4570).
- The `transmux` binary keeps the offset between the first samples of a programme's tracks in its CMAF-HLS, TS-HLS, LL-HLS, DASH, LL-DASH and Smooth outputs: each track started at its own zero, so audio that began 57 ms after the video began with it (`fixtures/ts/h264-aac.ts`). The tracks now share one timeline whose origin is the earliest first decode time (found by the pass over a seekable input that already reads the track set, or in the buffered start of a forward-only input), each track's first segment starts that long after it, and a DASH chunk's `tfdt` is the decode time of its first sample, not the segment boundary the Representations share (audio sample 41 of `fixtures/mp4/cmaf/av-frag.mp4` was at 1.009 s in the input and 1.000 s in the output); the MPD still states the shared grid. An input whose earliest decode time is negative (B-frame lead-in) is shifted so the earliest is zero in every output that cannot state a negative time (single-file CMAF and FLV clamped it, which moved the video 57 ms against the audio). The progressive output states the offset in its edit lists as before. The transform entry point `run_seekable_with` starts every track at zero as before: a transform owns its own timeline (#4569).
- The DASH `mediaPresentationDuration` the packager states is the longest track's total rounded up to the millisecond (it was rounded to the nearest tenth of a second, so `PT2S` for a 2.021 s Opus track, which a DASH-capable reader cut at 2 s, losing its last two packets), and the `transmux` binary's last chunk of each Representation states the track's real end, so the total is the presentation's true end (#4585).
- `MkvMuxStage` writes `CodecDelay` and `SeekPreRoll` for a track that has a pre-skip or a pre-roll (Opus, Vorbis): it wrote neither, so an Opus track repackaged to Matroska lost its 312-sample pre-skip and a reader played decoder fill (ffprobe `initial_padding` 0 against the input's 312). The `cli_matrix` oracle reads FFmpeg's `dash` demuxer by the rule it follows (it ends at the first representation that runs out of segments; FFmpeg's own `dash` muxer output reads back 130 of 131 audio packets through it), proves the Representations exact one by one, requires the stated `mediaPresentationDuration` to cover every sample's presentation end (a reordered video track ends later than its last decode time), and clamps negative stream starts (a codec delay) at zero; the `transmux` binary's last DASH chunk of a Representation states its presentation end, so `mediaPresentationDuration` covers a B-frame track's last picture (`PT3.042S` -> `PT3.08S` for `fixtures/mp4/progressive/av-prog.mp4`).
- WebM/Matroska Opus was written to MP4 with a `dOps` of `Version` 1, copied from the `OpusHead` version (which is 1); the Opus-in-ISOBMFF box is `Version` 0 and an independent reader refused the file. The Matroska demuxer builds the box with `isobmff::opus::OpusSpecificBox::from_opus_head` and the sample-entry writer always writes `Version` 0; `MkvMuxStage` rebuilds the `OpusHead` with `to_opus_head`, so MP4 to Matroska returns a byte-identical header. A `dOps` read with another version is kept, reported as a `Damage` (`opus-dops-version`) and written back as 0. The `vp9-opus.webm`, `vp9-opus.mkv` and `vp8-opus.webm` hashes in `sweep_output_golden` are re-pinned (`0xfec110a63d715331` and `0xc16795161aa8e4d4` before); only the `dOps` version moved. `ffprobe` oracle tests read the produced audio and video tracks.
- `codec_parameters_from_track` dropped the coded width and height of an AV1 and a VP9 track, so they were lost on a round trip through the codec bridge (`track_spec_from_codec_parameters` refused them). Every video codec the bridge names now keeps its dimensions.
- The AAC `esds` an SDP `fmtp` builds carries `ES_ID` 1 (`isobmff::mp4esds::AUDIO_ES_ID`), the one audio `ES_ID` every other path uses, not 0; the `h264-aac.mkv` and `hevc-aac.mkv` demux hashes and the sdp-tracks goldens are re-pinned for it (#4422).
- The Program Stream demuxer built its `avcC` without the chroma format and bit depths, so a High 4:2:2 or 10-bit stream got a different record and RFC 6381 string than the same SPS from a Transport Stream. Both demuxers (and the TS path's `hvcC`) now build the record through `broadcast_bitstream::codec_config_ext`, whose trailer gate is the one the serializer emits (#4416).
- The H.264 Program Stream path held the elementary-stream bytes before the first start code twice (its own scan buffer and the splitter's); it reads the offset from `AccessUnitSplitter::first_start_offset` and holds them once (#4349).
- A forward-only `MatroskaDemux` discards the bytes of an element the reader skips (`Attachments`, `Tags`, `Void`) as they arrive instead of buffering all of it until the next read position (#4341).
- `RtpClockOrigin::timestamp_after` reduced the 90 kHz tick count modulo 2^32 only by saturating at `0xFFFF_FFFF`, so an RTP stream open past about 13.3 hours froze its timestamp; it now wraps (#4478).
- The progressive muxer takes an owned buffer from the writer (`moov`, trailer) as `Bytes` instead of copying it again (#4363).
- `CencEncryptStage` kept one AES-CTR counter range per sample for the life of the stage (about 48 bytes a sample, about 3 GB a week on a live stream). Under `IvGen::Counter` the counters are issued monotonically, so it now keeps only the high-water range and refuses any start below it; the state is O(1). Explicit IV lists stay fully checked and are bounded by the caller's list (#4355).
- `StreamingTsDemux` bounds the probe/parked backlog of all PIDs together by the caller's `max_probe_backlog_total_bytes`: a PMT naming thousands of PIDs no longer multiplies the per-PID bound; the PID whose backlog takes the total past it is abandoned (`TrackAbandoned { BudgetExceeded }` and a `TrackDropped` damage) (#4338).
- A forward-only `Mp4Demux` over a progressive (fast-start) MP4 emits as it goes (#4333): a batch is sealed once it spans the caller's `read_window` (or the reader's `max_need_bytes` without one) and as soon as its bytes are buffered and the next sample's are not; its demand asks only for the bytes the next unit needs; the batch span is kept as samples join it instead of being recomputed over the whole batch for every sample. The `transmux` CLI reads standard input with a 1 MiB window.
- `MatroskaDemux` no longer holds every Block of the later tracks while an earlier-declared track sends nothing (#4339): past the caller's `max_held_bytes` a silent track is announced from its declared config (or dropped with a `TrackDropped` damage when its config needs a frame it has not sent), and the held Blocks flow.
- SEI parse findings no longer build up for the life of a stream (#4346): `Mp4Demux` reports an in-band track's per-sample SEI findings as damage with that sample, and `StreamingPsDemux` drains its display tracker's findings with the stream's other damage.
- `RtpStreamDepacketiser` remembers the presentation times of the newest reorder window plus reorder depth of access units only: a wire timestamp that keeps falling no longer grows that table for the life of the session (#4344).
- `Mp4Demux` no longer fails the whole demux on a sample in a fragment-level `seig` group, and no longer drops the track: the group is carried on the sample (see Added) (#4461).
- A PMT ES_info loop ending in one stray `0x6A`/`0x7A`/`0x7B` byte no longer reclassifies a PES-private stream as AC-3/E-AC-3/DTS: a tag without its length byte is not a descriptor, while a header whose body overruns the loop still counts, as before #4291 (#4458).
- `StreamingPsDemux` holds nothing that grows with the input (#4334, #4335, #4336, #4337): an H.264 stream with no valid SPS/PPS, and a stream that waits for an earlier stream that never configures, hold at most `max_held_samples`/`max_held_bytes` before the stream that cannot announce is dropped with a `TrackDropped` damage (the others play); an announced stream with no decode timing resolves its held units at the same bounds; an MPEG-2 picture or H.264 unit past `max_unit_bytes` is dropped with a `LimitReached` damage and the stream resynchronises on the next unit, instead of growing (MPEG-2) or failing the demux (H.264); the `picture_start_code` search resumes where it stopped; an AC-3 substream with no syncframe within `max_probe_bytes` is dropped and reported, bytes that cannot begin a syncword are discarded in one pass, and its queued PES timestamps no longer grow. A failed AC-3 substream no longer queues timestamps for every later PES.
- `Mp4Demux` reads no byte of the input for a sample whose data `isobmff`
  reports in another file (`SampleLocation::External`, a `url `/`urn ` data
  reference without the self-contained flag); the reader's
  `external-data-reference` damage says so, where those samples used to be
  dropped or read from the wrong offsets (#4301).
- `TsMuxStage` frames a PES header through `mpeg-pes` (`PesPacket` with a
  `PesHeader`) instead of hand-building it, so the muxer and the demuxer share
  one implementation of the header and of the `PES_packet_length` form
  (ISO/IEC 13818-1 §2.4.3.7). Video still writes the unbounded `0` form and
  audio/data the exact length, so every output byte is unchanged.
- `StreamingPsDemux` and `StreamingTsDemux` keep a stream's PTS and DTS on
  one unrolled 33-bit timeline. Each was unrolled on its own chain, so an
  access unit whose DTS sat just below 2^33 and whose PTS sat past it (a
  B-framed stream crossing the wrap, about 26.5 h into a recording at
  90 kHz) came out with a PTS a whole modulus behind its DTS, and the TS
  muxer refused it with `CompositionOffsetRange`. The PTS is now the DTS
  plus the wrap-correct signed distance (`clock33::signed_distance`), and a
  PTS-only stamp unrolls on the same chain.
- `Mp4Demux` pairs every degradation it signals. A malformed or truncated
  fragment it skips used to publish only the `InputDegraded` signal; it now
  publishes the reader's `Damage` report for the same fault too, so one
  fault is one report with no emitter left unpaired.
- `StreamingTsDemux` reports a timeline break for **every** track whose
  decode timestamps stepped, not only the audio one (issue #4196). The
  `DiscontinuityKind::TimelineReanchored` event is per track by its own
  contract (`DemuxEvent::Discontinuity::track`), so a video or data track's
  backward `dts` now raises it too, immediately after that track's last
  old-base sample, carrying the pid and packet index that began the new time
  base. Only a step between two **wire** decode stamps is a break: a value
  interpolated forward for an unstamped PES (§2.4.2.6) that overshoots the
  next real stamp is a guess being corrected, and a wire stamp still behind
  the program's running PCR is a track-local shift, not a program timeline
  break. Each break also publishes the `DamageKind::TimelineRepaired` report
  the best-effort rule requires for a repaired timeline, with the track, the
  new media time and the packet's byte offset — and a signalled discontinuity
  whose rebase lifts a track's timeline now publishes that report as well.
- The streaming demuxers forward every parse failure `broadcast-bitstream`
  tolerates as `DemuxEvent::Damage` (issue #4196): a rejected parameter set
  (already reported), a malformed SEI in the display walk, HDR metadata that
  does not parse, an audio frame whose header fails, and an access unit the
  Program Stream splitter cannot delimit. Each report names the structure, the
  track (when resolved), the media time and the byte offset. A caller that
  fails on the report stops there with the same `Damage` inside the error.
- No output refuses a timeline break that moves time backwards (issue #4154).
  `SmoothSegmenter` rebases the affected track onto the fragment timeline it has
  already written — the first fragment after the break continues from that
  track's last start plus its last duration, and later fragments keep their
  spacing — so its `tfxd` and the Manifest's chunk times stay on the one
  forward timeline a client accumulates (MS-SSTR §2.2.2.6). `MkvMuxStage` does
  the same for its Block timestamps, so the `Cues` written after the break and
  the patched `Info.Duration` describe one non-decreasing timeline (RFC 9559
  §11, §12). A forward jump keeps being stated as given. `PlanPass` maps a break
  the same way for a progressive MP4, whose `stts` can state a decode time only
  as the sum of the preceding durations (ISO/IEC 14496-12:2026 §8.6.1.1), and
  `ProgressiveMuxStage` accepts the mark, so the CLI's `-f progressive` and
  `-f cmaf` byte outputs write a file over a capture whose timeline breaks
  where the CLI used to fail; its plan also continues a backward step inside
  one track that no signalled break named, rather than stating a track
  presentation duration shorter than the samples it holds. The arithmetic is one shared `BreakRebase`, the
  mapping FLV/RTMP already applied; a break that names every track now marks
  each track's next fragment, not only the first one's.
- The `transmux` CLI forwards a demux discontinuity to the output stage
  (issue #4147). `DemuxEvent::Discontinuity` becomes `MuxInput::Discontinuity`
  once the decode-order interleave has released every sample the break follows,
  so a segmenter marks the cut that starts after the break. A CMAF-HLS playlist
  now writes `#EXT-X-DISCONTINUITY` for a segment the segmenter marked (it
  rendered every segment as continuous) and `#EXT-X-DISCONTINUITY-SEQUENCE`
  stays `0` for the complete playlist; the TS-HLS playlist already carried the
  tag once the mark reached it. `tests/it/cli_discontinuity.rs` pins both
  against two plays of `fixtures/ts/h264-aac.ts` back to back, whose seam is a
  real backward jump of the 90 kHz timeline.
- `TsMuxStage` signals `MuxInput::Discontinuity` instead of refusing it
  (issue #4147): the next packet of each affected elementary PID — on the PCR
  PID, the packet carrying the new time base's first PCR — carries the
  adaptation-field `discontinuity_indicator` (ISO/IEC 13818-1 §2.4.3.5),
  gaining an adaptation field where it had none. `track: None` marks every
  announced PID, `track: Some(id)` only that track's; PSI packets stay
  unmarked and the continuity counters keep counting (§2.4.3.3). The CLI's
  `-f ts` output therefore remuxes a capture whose timeline breaks, where it
  used to fail; `-f dash` opens a new Period at the break.
- `DisplayGeometry::from_mpeg2_es` and the MPEG-2 geometry probes reject a
  `sequence_header()` with a zero size value (`broadcast-bitstream` now enforces
  H.262 §6.3.3), so an invalid stream recovers no geometry instead of a 0-pixel
  one; the TS/PS path then leaves the codec undecided as it does for a stream
  with no sequence header, and an MP4 sample refines nothing.
- `RtpStreamDepacketiser` keeps every access unit and gives each one its decode-step duration. A sequence gap now drops the unit under construction and, when the lost packet's marker bit says its unit continued, the remainder of that unit too, so a partial access unit is never handed downstream as a sample; the final unit's duration falls back to the smallest positive decode step rather than the last one. The marker bit ends an access unit for AAC as well as H.264 (it previously waited for the next packet's timestamp change), and a declared reorder depth of zero is honoured.
- The CLI's `--decrypt` streams: the demux events pass through `CencDecryptStage`
  on their way to the muxer (`CliStream` owns the stage and feeds every
  `Track`/`Sample` into it), so each protected sample is deciphered and written
  one at a time. The former path read the whole file into memory, decrypted it
  into a whole `Media` and re-muxed that into an in-memory fMP4 buffer before
  demuxing it again; `mp4_collect`'s whole-image bridge is deleted with it.
  Issue #953's conversion — a CENC fragmented MP4 to MPEG-2 TS — is pinned by
  `tests/bench_953.rs`, which generates a protected file one sample at a time
  (soak-gated at 2 GiB, a small size on every run), runs the same `cli::run` the
  binary runs under a per-thread 128 MiB cap, and checks the output TS carries
  every sample and that the first and last samples of each track decrypt to the
  generator's cleartext bytes. Measured on a debug build: 2 148 690 736 input
  bytes to TS in 258.5 s, peak **26 324 407 bytes (25.1 MiB)**; the pre-fix path
  peaked at 257 973 788 bytes on a 34 606 288-byte input, the same ~7.5× ratio
  behind the issue's 6.66 GB.

---

Published from tag `transmux-v0.34.0`.
