//! `transmux` is the any-to-any media **container** hub: it demuxes MPEG-2 TS,
//! fMP4/CMAF, progressive MP4, MPEG-PS, Matroska/WebM, FLV and RTMP into one
//! streaming [`DemuxEvent`] vocabulary (a [`TrackSpec`] plus opaque coded
//! [`Sample`]s), then muxes those events into CMAF/fMP4, progressive MP4, TS,
//! Matroska, FLV, RTMP, HLS, DASH or Smooth Streaming. It sits above
//! `isobmff`, `broadcast-matroska`, `mpeg-ts`, `mpeg-ps`, `broadcast-hls`,
//! `broadcast-dash` and `broadcast-bitstream`, and below `hls-runtime`,
//! `dash-runtime`, `media-plane` and `multimux`. It parses codec config
//! headers to build boxes, never encodes or decodes samples.
//!
//! # Quickstart
//!
//! Repackage a TS file to CMAF in bounded memory: each demux event goes
//! straight into the mux stage, and no input is held whole. The host owns the
//! file, the clock and the output bytes.
//!
//! ```no_run
//! use std::io::Read;
//! use broadcast_core::stage::{Instant, Stage};
//! use transmux::mux_stage::{MuxInput, MuxOutput};
//! use transmux::{
//!     CmafMuxStage, DemuxEvent, FragmentCut, StreamingTsDemux, TsDemuxLimits,
//!     VIDEO_CLOCK_TIMESCALE,
//! };
//!
//! let limits = TsDemuxLimits::for_profile(broadcast_core::Profile::Headend)
//! .with_max_pes_unit_bytes(std::num::NonZeroUsize::new(1 << 20).unwrap())
//! .with_max_probe_backlog_bytes(4 << 20)
//! .with_max_probe_backlog_total_bytes(64 << 20)
//! .with_max_unattributed_bytes(4 << 20)
//! .with_max_degraded_events(1 << 20)
//! .with_max_programs(512)
//! .with_max_es_pids(2048)
//! .with_max_pes_total_bytes(64 << 20)
//! .with_damaged_units(transmux::UnitLossPolicy::Drop);
//! let isobmff_limits = isobmff::Limits::for_profile(broadcast_core::Profile::Server)
//!     .with_max_depth(16)
//!     .with_max_moov_bytes(1 << 20)
//!     .with_max_samples_per_track(1 << 20)
//!     .with_max_sample_bytes(1 << 20)
//!     .with_max_fragment_bytes(1 << 20)
//!     .with_max_metadata_item_bytes(1 << 20)
//!     .with_max_items(1 << 12)
//!     .with_max_properties(1 << 12)
//!     .with_max_references(1 << 12)
//!     .with_max_fragment_samples(1 << 20)
//!     .with_max_item_ranges(1 << 16)
//!     .with_max_zero_width_trun_samples(1 << 20)
//!     .with_max_remembered_indexes(64)
//!     .with_max_carried_box_bytes(1 << 20)
//!     .with_max_resync_scan_bytes(1 << 20)
//!     .with_max_mdat_ranges_per_fragment(64)
//!     .with_max_top_level_boxes(1 << 12);
//! let mut demux = StreamingTsDemux::new(limits);
//! let mut mux = CmafMuxStage::new(
//!     VIDEO_CLOCK_TIMESCALE, FragmentCut::OnFlush, 1, isobmff_limits,
//! );
//! let mut file = std::fs::File::open("input.ts").expect("input file");
//! let mut buf = [0u8; 64 * 1024];
//! loop {
//!     let read = file.read(&mut buf).expect("file read");
//!     if read == 0 {
//!         break;
//!     }
//!     demux.feed(&buf[..read]).expect("TS demux");
//!     while let Some(event) = demux.poll_event() {
//!         match event {
//!             DemuxEvent::TrackAdded(spec) | DemuxEvent::TrackUpdated(spec) => {
//!                 mux.feed(MuxInput::Track(Box::new(spec)), Instant::ZERO)
//!                     .expect("track announcement");
//!             }
//!             DemuxEvent::Sample { track_id, sample, .. } => {
//!                 mux.feed(MuxInput::Sample { track: track_id, sample }, Instant::ZERO)
//!                     .expect("sample");
//!             }
//!             DemuxEvent::Discontinuity { .. } => {
//!                 mux.feed(MuxInput::Discontinuity { track: None }, Instant::ZERO)
//!                     .expect("discontinuity");
//!             }
//!             _ => {}
//!         }
//!         while let Some(output) = mux.poll() {
//!             if let MuxOutput::Init(bytes) = output {
//!                 std::fs::write("init.mp4", bytes).expect("init segment");
//!             }
//!         }
//!     }
//! }
//! demux.finish().expect("demux finish");
//! mux.finish().expect("mux finish");
//! ```
//!
//! # How do I...
//!
//! - Repackage any input to any output through stages: [`mux_stage`],
//!   [`StreamingTsDemux`], [`CmafMuxStage`], `examples/transmux_hub.rs`.
//! - Use the batch CMAF builders instead of stages: [`build_init_segment`] and
//!   [`build_media_segment`], `examples/segment_and_validate.rs`.
//! - Interleave samples from several tracks before a muxer: [`mux_stage`],
//!   `examples/transmux_hub.rs`.
//! - Cut CMAF fragments or HLS segments: [`Segmenter`], [`FragmentCut`],
//!   `examples/segment_and_validate.rs`, `examples/cenc_encrypt.rs`.
//! - Produce TS-HLS or low-latency HLS output: [`StreamingTsHlsSegmenter`],
//!   [`LlHlsSegmenter`], `examples/segment_and_validate.rs`.
//! - Render a manifest from emitted segment summaries: [`HlsPackager`],
//!   [`DashPackager`], [`LlDashPackager`], [`SmoothPackager`],
//!   `examples/segment_and_validate.rs`, `examples/packaging_protection_rtp.rs`.
//! - Rebase or offset timestamps, insert gaps: [`RebaseStage`],
//!   [`OffsetStage`], [`GapStage`], `examples/packaging_protection_rtp.rs`.
//! - Splice or concatenate timelines for SSAI: [`SpliceStage`],
//!   [`SplicePlan`], `examples/ssai_ad_stitch/main.rs`,
//!   `examples/ssai_ad_stitch/demo.rs`.
//! - Derive an I-frame-only trick-play track: [`TrickPlayStage`],
//!   `examples/packaging_protection_rtp.rs`.
//! - Encrypt or decrypt CENC/CBCS: [`CencEncryptStage`],
//!   [`CencDecryptStage`], `examples/cenc_encrypt.rs`,
//!   `examples/packaging_protection_rtp.rs`.
//! - Apply HLS Sample-AES or AES-128: [`sample_aes`],
//!   `examples/packaging_protection_rtp.rs`.
//! - Packetise or depacketise RTP, or read SDP fmtp: [`RtpPacketiserStage`],
//!   [`RtpStreamDepacketiser`], [`rtp_sdp`], `examples/packaging_protection_rtp.rs`.
//! - Insert a caller's codec adapter: [`TranscodeStage`],
//!   `examples/transcode_pass_through.rs`.
//! - Validate a fMP4/CMAF structure: [`validate_init_segment`],
//!   [`validate_media_segment`], `examples/segment_and_validate.rs`.
//! - Run the packager binary: [`cli`], `examples/packaging_protection_rtp.rs`.
//!
//! # Modules
//!
//! Container input and output: [`mp4_demux`] (streaming ISOBMFF reader),
//! [`ts_demux`] (streaming TS), [`ps_demux`] (MPEG-2 Program Stream),
//! [`matroska_demux`], [`mkv_mux`], [`flv_stream`], [`flv`], [`rtmp`],
//! [`ts_mux`], [`media`] (CMAF mux stage), [`pipeline`] (batch builders and
//! IR types), [`progressive`], [`mux_stage`] (the one stage vocabulary),
//! [`container`] (container identity), [`segment_demux`] (segmented input).
//!
//! Segments and manifests: [`segmenter`], [`segment_cut`], [`ts_hls`],
//! [`ll_hls`], [`ll_dash`], [`dash`], [`smooth`], [`smooth_codec`],
//! [`segment_log`], [`stitch`].
//!
//! Timeline and IR transforms: [`ir`] (neutral event, sample, track and
//! display types), [`rebase`], [`live_join`], [`timeline`], [`splice`],
//! [`trickplay`], [`data_identity`], [`plan_pass`], [`mpeg2_display`],
//! [`interlace`], [`dts_derive`], [`nal_params`], [`audio_profile`].
//!
//! Protection: [`cenc_decrypt`], [`cenc_encrypt`], [`cenc_segment`],
//! [`drm`], [`sample_aes`], [`dovi_config`], `cpix`.
//!
//! RTP and SDP: [`rtp`], [`rtp_align`], [`rtp_sdp`], [`rtp_stream`],
//! [`payload`].
//!
//! Codec and caption glue: [`transcode`], [`caption_detect`].
//!
//! Diagnostics and CLI: [`error`], [`validate`],
//! [`DemuxEvent::InputDegraded`], [`cli`], `collect` (test-only driver).
//!
//! # Choosing limits
//!
//! No limit struct here has a `Default`. Each one offers
//! `for_profile(broadcast_core::Profile)`, a complete preset whose every
//! number is a documented constant, and a typed `with_*` setter per field:
//!
//! | Profile | Sized for |
//! |---|---|
//! | `Embedded` | one program, a few hundred MB of memory, 32-bit or wasm32, few elementary streams (values checked against the 256 MiB budget where exercised, #4834) |
//! | `Device` | single-service playback on a phone, tablet, TV or desktop, about 30 s of read-ahead |
//! | `Server` | a live origin or HLS server carrying several programs |
//! | `Headend` | a whole multiplex with full SI/EPG, up to 2048 PIDs |
//!
//! The presets: [`TsDemuxLimits`], [`segmenter::PendingLimits`],
//! `TsHlsTimings`, `FlvDemuxLimits`, [`mux_stage::InterleaveLimits`], `PsDemuxLimits` and
//! `RtpStreamLimits` (the last four behind their container features). A preset
//! delivers a damaged unit flagged; dropping it is the caller's opt-in. The
//! `transmux` binary sizes every limit with `Headend`.
//!
//! # Feature flags
//!
//! | Feature | Default | Description |
//! |---------|---------|-------------|
//! | `std` | yes | `std::error::Error` impls, plus the DASH/LL-DASH MPD, Smooth and PlayReady XML paths |
//! | `serde` | no | `serde::Serialize` for box and IR types |
//! | `cenc` | yes | CENC/CBCS decrypt and encrypt over RustCrypto `aes`/`ctr`/`cbc`; DRM signalling needs no feature |
//! | `flv` | yes | the FLV and RTMP spokes, over `rtmp-runtime` |
//! | `rtp` | yes | the RTP/RTCP spoke, over `rtp-packet` |
//! | `ps` | yes | the MPEG-2 Program Stream demux stage, over `mpeg-ps` |
//! | `matroska` | yes | the EBML/Matroska/WebM spoke, over `broadcast-matroska` |
//! | `hls` | yes | HLS segmenters, [`HlsPackager`], caption `INSTREAM-ID`, over `broadcast-hls` |
//! | `captions` | yes | caption presence detection over `cc-data` |
//! | `cpix` | no | CPIX 2.3 → CENC stage facts over `broadcast-cpix` |
//! | `sample-aes` | no | HLS Sample-AES and AES-128 content protection; implies `cenc` and `hls` |
//! | `codec` | no | the `broadcast-codec` seam in the pipeline, with no codec dependency |
//! | `cli` | no | the `transmux` packager binary; implies `std` and every container spoke |
//!
//! # Reference pages
//!
//! - [`pages::codec`]: transcoding through a caller's codec adapter (feature `codec`)
//! - [`pages::cli`]: the command-line packager (feature `cli`)
//! - [`pages::coverage`]: standards, input x output and codec matrices
//!
//! # Spec citations
//!
//! ISO/IEC 14496-12:2026 §4.2 (boxes), §8.8.7/§8.8.8 (fragment sample
//! offsets), ISO/IEC 13818-1 (TS, PES, PCR), ISO/IEC 23009-1 (DASH), RFC
//! 8216/8216bis (HLS), RFC 3550 (RTP/RTCP), [MS-SSTR] (Smooth). Private
//! transcriptions: `private/specs-verified/mpeg/transmux/`.
//!
//! See [`README.md`](crate)
//! for the standards, input x output and codec matrices; `examples/` holds
//! runnable end-to-end walkthroughs.
#![deny(missing_docs)]
#![cfg_attr(not(any(feature = "std", test)), no_std)]
#![forbid(unsafe_code)]
#![cfg_attr(docsrs, feature(doc_cfg))]
extern crate alloc;

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

#[cfg(doc)]
/// Reference pages of this crate, the same files as `docs/` in the repository.
pub mod pages {
    #[doc = include_str!("../docs/rustdoc-links.md")]
    #[doc = include_str!("../docs/CODEC.md")]
    pub mod codec {}
    #[doc = include_str!("../docs/rustdoc-links.md")]
    #[doc = include_str!("../docs/CLI.md")]
    pub mod cli {}
    #[doc = include_str!("../docs/rustdoc-links.md")]
    #[doc = include_str!("../docs/COVERAGE.md")]
    pub mod coverage {}
}

pub mod audio_profile;
#[cfg(feature = "captions")]
pub mod caption_detect;
#[cfg(feature = "cenc")]
pub(crate) mod cenc_crypto;
#[cfg(feature = "cenc")]
pub mod cenc_decrypt;
#[cfg(feature = "cenc")]
pub mod cenc_encrypt;
pub mod cenc_segment;
#[cfg(feature = "cli")]
pub mod cli;
pub mod container;
#[cfg(feature = "cpix")]
pub mod cpix;
#[cfg(feature = "std")]
pub mod dash;
pub mod data_identity;
pub(crate) mod demux_damage;
pub(crate) mod display_track;
pub mod dovi_config;
pub mod drm;
#[cfg(any(feature = "rtp", feature = "matroska"))]
pub mod dts_derive;
pub mod error;
#[cfg(feature = "flv")]
pub mod flv;
#[cfg(feature = "flv")]
mod flv_codec;
#[cfg(feature = "flv")]
mod flv_color;
#[cfg(feature = "flv")]
pub mod flv_stream;
pub mod interlace;
mod interleave;
pub mod ir;
pub mod live_join;
pub mod ll_dash;
#[cfg(feature = "hls")]
pub mod ll_hls;
pub mod media;
#[cfg(feature = "matroska")]
pub mod mkv_mux;
pub mod mp4_demux;
pub mod mpeg2_display;
pub mod mux_stage;
mod one_behind;
#[cfg(test)]
extern crate self as transmux;
#[cfg(test)]
#[path = "../../test-harness/src/collect.rs"]
pub mod collect;
#[cfg(feature = "matroska")]
pub mod matroska_demux;
pub mod nal_params;
pub mod payload;
pub mod pipeline;
pub mod plan_pass;
pub mod progressive;
#[cfg(feature = "ps")]
pub mod ps_demux;
pub mod rebase;
#[cfg(feature = "flv")]
pub mod rtmp;
pub mod rtp;
#[cfg(feature = "rtp")]
pub mod rtp_align;
#[cfg(feature = "rtp")]
mod rtp_fields;
pub mod rtp_sdp;
#[cfg(feature = "rtp")]
pub mod rtp_stream;
#[cfg(feature = "sample-aes")]
pub mod sample_aes;
pub mod segment_cut;
pub mod segment_demux;
pub mod segment_log;
pub mod segmenter;
#[cfg(feature = "std")]
pub mod smooth;
#[cfg(feature = "std")]
#[cfg(feature = "std")]
pub mod smooth_codec;
pub mod splice;
mod splice_timeline;
pub mod stitch;
pub mod timeline;
#[cfg(feature = "codec")]
pub mod transcode;
pub mod trickplay;
pub mod ts_demux;
#[cfg(feature = "hls")]
pub mod ts_hls;
pub mod ts_mux;
pub(crate) mod units;
pub mod validate;

#[cfg(feature = "captions")]
pub use caption_detect::{CaptionDetector, DetectedCaption, declared_caption_services};
#[cfg(feature = "cenc")]
pub use cenc_decrypt::{CencDecryptStage, KeyMap};
#[cfg(feature = "cenc")]
pub use cenc_encrypt::{CencEncryptStage, ConstantIvSenc, EncryptConfig, IvGen, SubsamplePolicy};
pub use container::Container;
#[cfg(feature = "std")]
pub use dash::{
    Addressing, ContentProtectionSystem, DashPackager, InbandEventStream,
    MP4_PROTECTION_SCHEME_URI, MPD_NAMESPACE, MediaKind, PROFILE_ISOFF_LIVE, TRICKMODE_SCHEME,
    TrackSegments, TrickModeAdaptationSet, TrickModeRepr, rfc6381_codec_string,
    rfc6381_track_codec_string,
};
pub use data_identity::{DataIdentityMap, DataIdentityStage};
pub use demux_damage::UnitLossPolicy;
pub use drm::{
    COMMON_SYSTEM_ID, FAIRPLAY_SYSTEM_ID, PLAYREADY_SYSTEM_ID, WIDEVINE_SYSTEM_ID,
    cenc_kid_to_playready, fairplay_pssh, fairplay_pssh_data, playready_kid_to_cenc,
    playready_kid_value_decode, widevine_pssh, widevine_pssh_data,
};
#[cfg(feature = "std")]
pub use drm::{playready_pro, playready_pssh, playready_wrmheader};
pub use error::{Error, Result};
#[cfg(feature = "flv")]
pub use flv::{
    FlvError, FlvMuxStage, FlvPayload, FlvPayloadKind, flv_frame_payload, flv_ingest_caps,
    flv_publisher_caps, flv_reader_caps, flv_sequence_header_payloads, flv_track_kind,
    on_metadata_body, publish_tracks,
};
#[cfg(feature = "flv")]
pub use flv_color::flv_color_info;
#[cfg(feature = "flv")]
pub use flv_stream::{FlvDemuxLimits, StreamingFlvDemux};
pub use interlace::{video_picture_facts, video_scan};
pub use ir::{
    ActiveFormat, AfdPersistence, AudioLanguage, AudioMetadata, AudioRole, AudioType,
    ComponentMetadata, DeclaredComponent, DecoderPreRoll, DisplayChangeSet, DisplayGeometry,
    DisplayInfo, EditorialClassification, GaplessSignal, GaplessTrim, GaplessTrimFinding,
    INFERRED_COLOUR_CODE, INFERRED_FULL_RANGE, INFERRED_VIDEO_FORMAT, MPEG2_INFERRED_COLOUR_CODE,
    MixType, ProgramNumber, ReadableNals, SampleTrim, SupplementaryAudio, UnrecognisedProtection,
    UserDataCarriage,
};
pub use live_join::{DropReason, JoinDecision, JoinPolicy, JoinState, LiveJoin};
#[cfg(feature = "std")]
pub use ll_dash::LlDashPackager;
pub use ll_dash::LlSegmenter;
#[cfg(feature = "hls")]
pub use ll_hls::{LlHlsSegmenter, LlHlsStageOutput, PartInfo, SegmentInfo};
#[cfg(feature = "hls")]
pub use media::HlsPackager;
pub use media::{CmafMuxStage, FragmentCut, PcrSample, SkippedTrack, TrackProtection};
#[cfg(feature = "matroska")]
pub use mkv_mux::MkvMuxStage;
pub use mpeg2_display::{Mpeg2DisplayTracker, Mpeg2Outcome};
pub use nal_params::{
    avc_access_unit_dimensions, avc_sps_dimensions, complete_avc_config, complete_hevc_config,
    hevc_sps_dimensions, video_config_is_complete,
};
pub use pipeline::{
    CodecConfig, FragmentTrackData, FrameRateBasis, Provenance, Sample, SampleFlags, TrackSpec,
    build_init_segment, build_media_segment, build_media_segment_with_events, nominal_frame_rate,
    nominal_frame_rate_millihertz, presentation_size, samples_weight,
};
pub use plan_pass::PlanPass;
pub use progressive::ProgressiveMuxStage;
#[cfg(feature = "ps")]
pub use ps_demux::{PsDemuxLimits, StreamingPsDemux};
pub use rebase::{GapStage, OffsetStage, RebaseOrigin, RebaseStage};
#[cfg(feature = "flv")]
pub use rtmp::{RtmpFlvError, RtmpMuxStage};
#[cfg(feature = "std")]
pub use rtp::sdp_media;
pub use rtp::{
    DEFAULT_AAC_CLOCK_RATE, DEFAULT_AUDIO_PT, DEFAULT_KLV_PT, DEFAULT_VIDEO_PT, RtpMediaKind,
    VIDEO_CLOCK_RATE, VIDEO_CLOCK_TIMESCALE,
};
#[cfg(all(feature = "std", feature = "rtp"))]
pub use rtp::{Mp2tRtpRow, Mp2tTransmissionClock};
#[cfg(all(feature = "std", feature = "rtp"))]
pub use rtp::{
    NotTsAligned, RTCP_SENDER_REPORT_INTERVAL, TsRtpPacket, TsRtpSender, TsRtpSenderConfig,
};
#[cfg(feature = "rtp")]
pub use rtp::{
    RtpPacket, RtpPacketiserStage, depacketise_klv, packetise_klv, packetise_video_sample,
};
#[cfg(feature = "rtp")]
pub use rtp_align::{AlignOut, AvSync, SR_SWITCH_TOLERANCE_US, TrackAligner};
#[cfg(feature = "std")]
pub use rtp_sdp::{
    MediaSections, NotServed, SdpTrack, ServedSection, SkippedSection, UnsupportedRtpMode,
    attribute_of_payload, first_encoding_name, is_played_encoding, media_sections,
    pending_avc_config, rtpmap_encoding_name, sdp_track, unsupported_rtp_mode,
};
pub use rtp_sdp::{
    aac_config_from_asc_bytes, aac_config_from_asc_hex, aac_config_from_fmtp, avc_config_from_fmtp,
    avc_config_from_sprop, fmtp_param, rtpmap_clock_rate,
};
#[cfg(feature = "rtp")]
pub use rtp_stream::{
    RtpLossEvent, RtpStreamDepacketiser, RtpStreamLimits, RtpStreamTrack, WallSkewExceeded,
};
#[cfg(feature = "sample-aes")]
pub use sample_aes::{
    SampleAesOp, SampleAesStage, aac_decrypt_frame, aac_encrypt_frame, ac3_decrypt_frame,
    ac3_encrypt_frame, aes128_decrypt_segment, aes128_encrypt_segment, eac3_decrypt_frame,
    eac3_encrypt_frame, h264_decrypt_nal, h264_encrypt_nal, iv_from_sequence_number,
};
pub use segment_cut::{IdrWait, SegmentCutPolicy};
pub use segmenter::Segmenter;
#[cfg(feature = "std")]
pub use smooth::{
    SmoothCodec, SmoothOrigin, SmoothPackager, SmoothSegmenter, SmoothStreamType, resolve_codec,
    to_smooth_ticks,
};
pub use timeline::{JumpDetector, TimelineJumpConfig};
// Note: `broadcast_smooth::StreamType` (the Smooth `StreamIndex@Type`) is not
// re-exported at the crate root — it would collide with `mp4esds::StreamType`
// (an unrelated ES descriptor field); reach it via `broadcast_smooth`.
#[cfg(feature = "matroska")]
pub use matroska_demux::{IR_TIMESCALE, MatroskaDemux, MatroskaDemuxConfig, MatroskaInput};
#[cfg(feature = "std")]
pub use smooth_codec::track_spec_from_quality_level;
pub use splice::{
    SpliceIndex, SpliceIndexBuilder, SplicePlan, SplicePoint, SpliceSample, SpliceStage,
    SpliceTrack, TrackSplice, snap_to_preceding_sync,
};
#[cfg(feature = "codec")]
pub use transcode::{
    DecoderFactory, TranscodeStage, codec_parameters_from_track, track_spec_from_codec_parameters,
};
pub use trickplay::TrickPlayStage;
pub use ts_demux::{
    AbandonReason, DegradationRecord, DemuxEvent, DiscontinuityKind, EventProvenance,
    InputDegradation, StreamingTsDemux, TimelineStep, TsDemuxLimits,
};
#[cfg(feature = "hls")]
pub use ts_hls::{StreamingTsHlsSegmenter, TsHlsTimings, UpdateTrackOutcome};
pub use ts_mux::{DEFAULT_PSI_INTERVAL, PidPolicy, TsContinuity, TsMuxStage};
pub use validate::{
    ConformanceIssue, Severity, validate_cmaf_track, validate_init_segment, validate_media_segment,
};
