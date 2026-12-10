//! MPEG-2 Transport Stream demuxer → hub [`DemuxEvent`] stream.
//!
//! [`StreamingTsDemux`] (issue #555) is the **one** demux core: an
//! event-driven, incremental engine that consumes TS bytes of any size or
//! alignment and emits [`DemuxEvent`]s (`TrackAdded`/`Sample`/
//! `ClockReference`/`Discontinuity`/`TracksResolved`) as soon as they are
//! known.
//! `TracksResolved` (issue #624) additionally tells a consumer when every
//! currently-known PMT-declared PID has resolved — the "safe to build a
//! multi-track segmenter now" signal. It is also the **input** side of the
//! any-to-any container hub: a caller that holds a whole buffer feeds it, calls
//! `finish()`, and folds the event stream into one collected track set (the
//! workspace test harness does exactly that in `collect::media_from_ts`), then muxes it with
//! the existing [`CmafMuxStage`](crate::media::CmafMuxStage) /
//! [`HlsPackager`](crate::media::HlsPackager) packagers. There is no separate
//! whole-buffer implementation; every behaviour below is produced by the
//! streaming core.
//!
//! Pipeline: TS packet layer ([`mpeg_ts`], resynchronised via
//! [`mpeg_ts::resync::TsResync`]) → follow PAT → PMT → per-PID PES
//! reassembly ([`mpeg_pes`]) → codec-config recovery (H.264 SPS/PPS → `avcC`,
//! H.265 VPS/SPS/PPS → `hvcC`, MPEG-2 video `sequence_header()` → `esds`,
//! ADTS → AudioSpecificConfig →
//! `esds`, MPEG-1/2 audio frame header → `esds`, AC-3/E-AC-3 syncframe BSI →
//! `dac3`/`dec3`, DTS core-frame header → `ddts`) → length-prefixed video /
//! raw audio samples.
//!
//! # Damaged input
//!
//! Best-effort by default: a damaged input plays as far as it can. A lost
//! sync byte, an unparsable packet header, a bad continuity counter, a
//! scrambled payload, a PES that ends short of its declared length and a
//! rejected parameter set are all reported as [`DemuxEvent::InputDegraded`]
//! and the demuxer carries on at the next lock. The one error is a sample
//! whose timing cannot be represented in the IR (a negative time); it is
//! unreachable from MPEG-2 TS today because a PES with a PTS and no DTS
//! defaults DTS to PTS. A caller-set resource limit is not an error either:
//! the PES-unit byte cap is a [`DemuxEvent::Discontinuity`] and the probe
//! backlog cap a [`DemuxEvent::TrackAbandoned`].
//!
//! Config recovery happens incrementally, access unit by access unit: a
//! track's `DemuxEvent::TrackAdded` fires as soon as its config is known —
//! with an opaque [`CodecConfig::Data`] track (issue #557) firing on its very
//! first access unit, since its config needs no in-band header at all.
//!
//! The config is **not** frozen at that point. A stream may change its
//! parameter sets mid-flight (an SD↔HD ad break, a re-encode, a multiplex
//! reconfiguration), and a track whose in-band AVC/HEVC parameter sets or AAC
//! `ADTS` header actually change re-probes on that access unit and emits
//! `DemuxEvent::TrackUpdated` with the new config on the *same* `track_id`
//! (r04-W51) — mirroring `flv_stream`'s handling of a re-sent sequence
//! header. An unchanging repeat, which encoders send routinely, emits
//! nothing.
//!
//! HEVC (H.265) elementary streams are carried into the IR: the in-band
//! VPS/SPS/PPS NAL units are gathered from the Annex-B access units, decoded
//! into an `hvcC` (`broadcast_bitstream::codec_config_ext::hevc_config_from_sps_pps_vps`), and emitted as a `hvc1`
//! [`CodecConfig::Hevc`] track — identical to the config `Mp4Demux` recovers
//! from an fMP4 `hvcC` (issue #467). DTS elementary streams (stream_type
//! `0x82`/`0x85`/`0x8A`) are carried: the core-substream frame header
//! (`0x7FFE8001` sync) is parsed into a core-only `ddts` [`CodecConfig::Dts`]
//! track, mirroring the AC-3/E-AC-3 recovery path (issue #560, see
//! [`isobmff::dts`]).
//!
//! Every video and audio sample additionally carries **absolute** `dts`/`pts`
//! (media plane step 2c) recovered from the PES clock (issue #556): the
//! 33-bit wire PTS/DTS is unwrapped incrementally, once, right here at the
//! demux edge (by this module's internal `WrapState`, matching
//! `timed_metadata::Timeline`'s
//! semantics) — nothing downstream re-derives it. Video/AAC/MPEG-audio
//! samples get the unwrapped PTS/DTS of the access unit they were decoded
//! from (with per-frame interpolation when a PES payload splits into several
//! frames); AC-3/E-AC-3/DTS elementary streams are additionally split into
//! individual syncframes/core frames (rather than one zero-duration `Sample`
//! per PES access unit — see [`isobmff::ac3`] / [`isobmff::dts`]) so real
//! durations and exact PES-boundary timestamps survive into the IR.
//! **Field-coded (PAFF) H.264 (issue #1161).** Broadcast PAFF carries one coded
//! field per PES, but an ISO/IEC 14496-15:2017 sample is a whole access unit; the
//! video path parses each access unit's slice header ([`broadcast_bitstream::slice_header`])
//! and merges the second field of a complementary field pair (ITU-T H.264
//! §3.35-3.37) into the first field's sample, which keeps the first field's
//! PTS/DTS. Unpaired fields and fields across a timestamp jump are emitted
//! alone; MBAFF and progressive pictures are never merged.
//! **Cross-PES audio frames (issue #1160).** MPEG-1/2 audio (ISO/IEC 11172-3
//! §2.4.1.3), ADTS AAC (ISO/IEC 13818-7 §6.2), AC-3 / E-AC-3 (ETSI TS 102 366
//! §4.3 / Annex E) and DTS core (ETSI TS 102 114 §5.3) PES payloads need not start
//! or end on a frame boundary — ISO/IEC 13818-1 §2.4.3.7 only stamps the first
//! access unit that *commences* in a PES. The unfinished tail of each payload
//! (a valid header whose frame overruns it, or a 1..header-length byte prefix
//! of one) is therefore held in a per-PID carry, strictly bounded by one frame
//! (`AUDIO_CARRY_MAX_BYTES`), and prepended to the next payload of the same
//! PID. The carried frame takes the frame-exact cursor position, i.e. the PTS
//! of the PES in which it *started* plus the durations of the frames before it;
//! the wire stamp of the completing PES is compared against `cursor + the
//! carried frame's duration`. The carry is accepted only when a valid header
//! follows the completed frame (a false sync cannot swallow real frames), and
//! is dropped on a continuity gap, a dropped/over-budget PES or a re-anchor of
//! an unrelated stream; a dangling partial frame at end of stream emits
//! nothing. Resync-on-garbage (issue #638) is unchanged and now applies to
//! every one of those codecs. Config recovery likewise works across PES
//! boundaries: a PES shorter than a header, or a stream whose first PES starts
//! mid-frame, still resolves the track (a bounded probe window joins the held
//! tail of earlier access units to the newest one).
//! Video/data-track sample durations are resolved **one access unit
//! behind**: the timestamp delta to the *next* access unit (unwrapped DTS
//! for video, PTS for data — ISO/IEC 13818-1 §2.4.3.7) finalizes the
//! *previous* sample's duration, with the final sample of a finished stream
//! reusing the previous duration ([`finish`](StreamingTsDemux::finish)).
//!
//! Any PMT `stream_type` that is not a decoded codec is carried losslessly as
//! an opaque [`CodecConfig::Data`] track (issues #557/#576) rather than
//! silently dropped — `stream_type` 0x06 (PES private data — DVB
//! subtitles/teletext/SMPTE 2038/AC-3/E-AC-3/DTS/etc.) and 0x15 (metadata in
//! PES) were the first examples; every other unrecognised `stream_type`
//! follows the same path. A `0x06`/`0x15` stream carrying an AC-3 (`0x6A`),
//! enhanced AC-3 (`0x7A`), or DTS (`0x7B`) ES_info descriptor is instead
//! reclassified to that audio codec (issue #641: DVB's standard descriptor-
//! disambiguated Dolby/DTS carriage), reaching the same syncframe-recovery
//! path as the native `0x81`/`0x87`/`0x8*` stream_types. `descriptors`
//! preserves the raw PMT ES_info descriptor loop for the caller to classify.
//! ISO/IEC 13818-1 §2.4.4.9 / Table 2-34 splits
//! `stream_type` into two carriage families, and the two are reassembled
//! completely differently (PES-reassembling a section stream, or vice versa,
//! silently yields nothing): most `stream_type`s (including every
//! unrecognised one) are PES-packetised and each `Sample` is one verbatim PES
//! payload; a fixed set (`0x05` private_sections, `0x0A`-`0x0D` DSM-CC, `0x14`
//! DSM-CC synchronized download, `0x86` SCTE-35/ANSI-scoped) carry PSI/private
//! *sections* directly on the PID (§2.4.4) — each reassembled via
//! [`mpeg_ts::ts::SectionReassembler`] instead of a PES assembler, and each
//! complete section becomes one `Sample` with no timestamp at all
//! (`dts: None, pts: None` — never fabricated).
//! [`CodecConfig::Data`]'s `carriage` field ([`DataCarriage`]) records which
//! family a track uses. The demuxer also collects every PCR observation on a
//! program's PMT-announced `PCR_PID` (issue #1354: other PIDs' PCRs are
//! dropped once the PMTs are known, and each event carries its
//! `provenance.program_number`), both into a collected track set's `pcr` field and
//! as [`DemuxEvent::ClockReference`] (streaming).
//!
//! # Draining the streaming queue
//! [`StreamingTsDemux`] appends every event to an internal queue that only
//! [`poll_event`](StreamingTsDemux::poll_event) empties: drain it after each
//! [`feed`](StreamingTsDemux::feed), or memory grows linearly with the input
//! (on lossy input about two `InputDegraded` per loss, issue #1352). The
//! diagnostic volume alone can be bounded, with a counted overflow, via
//! [`TsDemuxLimits::max_degraded_events`].
//!
//! # E-AC-3: which frame describes the stream
//!
//! The `dec3` is built from the first access unit the probe can trust. Every
//! E-AC-3 syncframe carries one `crc2` over the whole frame, which a decoder
//! "shall verify" (ETSI TS 102 366 §E.2.2), so the probe prefers an access
//! unit whose frames all verify (`Ec3SyncframeInfo::from_es_first_au_crc_verified`),
//! skipping header-shaped `0B 77` pairs inside coded data and frames damaged by
//! lost packets. Waiting for one would stall a lossy capture (and, in PMT order,
//! every track behind it: the zenith report), so when none is held yet the
//! track is announced from the first header-valid frame, as before.
//!
//! `bsmod` is a property of the *stream*, but a frame carries it only when its
//! `infomdate` bit is set, and the encoder of the French TNT audio-description
//! track sets it in some frames only; `dec3.bsmod` of a frame without it is 0
//! (§F.6.2.8). The probe therefore takes `bsmod` from the first intact frame in
//! its window that carries one (`Ec3SpecificBox` `bsmod`, via
//! `Ec3SyncframeInfo::first_crc_verified_bsmod`), not from whichever frame the
//! config happens to be read from. Pinned on `m6-single.ts` and the private
//! zenith capture against an independent parse of every intact frame and the PMT
//! `component_type` (`tests/it/streaming_ts_demux_eac3_bsmod.rs`: 0x82 / 0x84 main,
//! `bsmod` 0; 0x83 visually impaired, `bsmod` 2). **Limit:** an unverified first
//! frame is not corrected later: if the window holds no intact frame carrying
//! `bsmod` at the time the track is announced (only possible on a capture that
//! loses almost every frame), a damaged frame's `bsmod` stands.
//!
//! # Why an E-AC-3 track cannot be announced from the PMT alone
//!
//! ffmpeg lists an E-AC-3 stream from the PMT `enhanced_AC-3_descriptor` (0x7A,
//! ETSI EN 300 468 Table D.7) before any frame arrives. A [`CodecConfig::Eac3`]
//! needs a complete `dec3` (ETSI TS 102 366 §F.6.1, page 198), and the
//! descriptor cannot supply it:
//!
//! | `dec3` field | from the 0x7A descriptor? |
//! |---|---|
//! | `data_rate` (13) | no: a bitrate is not signalled |
//! | `num_ind_sub` (3) | partly: `substream1..3_flag` count extra independent substreams |
//! | `fscod` (2) | no: the sample rate is not signalled |
//! | `bsid` (5) | yes: the descriptor's `bsid` field (only when `bsid_flag`) |
//! | `asvc` (1) | no: the descriptor's `asvc` is a bitmap of main services it attaches to, a different field; the service-type flags of `component_type` only imply it |
//! | `bsmod` (3) | no: not signalled; `component_type` service-type flags merely agree with it by numbering (EN 300 468 Table D.4 / TS 102 366 Table 4.2) |
//! | `acmod` (3) | no: `component_type`'s channel flags give mono / 1+1 / stereo / "> 2 channels" only |
//! | `lfeon` (1) | no |
//! | `num_dep_sub` (4), `chan_loc` (9) | no: dependent substreams are not signalled at all |
//!
//! `fscod`, `data_rate`, `acmod`, `lfeon` and the dependent-substream fields can
//! only come from a syncframe, so the demuxer does not fabricate a `dec3`: an
//! E-AC-3 PID is announced (`TrackAdded`) when a frame has been parsed, never
//! from the PMT alone.
//!
//! # Programs and declared-but-silent PIDs
//!
//! The demuxer follows the **PAT**: every `(program_number, PMT PID)` it lists is
//! followed, and each announced track carries its `TrackSpec::program_number`.
//! A PMT section whose `program_number` is not the PAT's entry for the PID it
//! arrived on is dropped (the #774 cross-check). The real TNT capture shows the
//! consequence: its PAT lists only program 0x0401, while the same PMT PID also
//! carries a PMT for 0x0601 whose components overlap 0x0401's (and contradict
//! it: 0x83/0x84 swap their `component_type`), so 0x0601 yields no tracks. No
//! data is lost: 0x0601's only PIDs of its own (0x96, 0x97, subtitles) have no
//! packets in the capture.
//!
//! A PMT-declared PID that never carries a packet is likewise never announced:
//! a track is announced when its first access unit arrives (an opaque
//! [`CodecConfig::Data`] track, needing no header, on that very first access
//! unit). This is deliberate: announcing it from the PMT would add an empty
//! `Data` track to every service whose subtitle PID is idle, which every ISOBMFF
//! muxer rejects (`Error::DataIdentityMismatch`, so each consumer
//! would have to filter it) and which would shift `track_id`s. The cost is that
//! [`DemuxEvent::TracksResolved`] is withheld until each such PID has produced
//! data (or [`finish`](StreamingTsDemux::finish) abandons it): PID 0x8D (HD DVB
//! subtitles, no PES in the capture) is one.
//!
//! [`CodecConfig`]: crate::pipeline::CodecConfig
//! [`DataCarriage`]: crate::pipeline::DataCarriage
//!
//! # Spec
//!
//! - **PAT / PMT section syntax**: ITU-T H.222.0 (= ISO/IEC 13818-1) §2.4.4.4 /
//!   §2.4.4.9 — see `private/specs-verified/mpeg/transmux/codec/ts-demux-13818-1.md`.
//! - **stream_type → codec / carriage**: ISO/IEC 13818-1 §2.4.4.9, Table 2-34
//!   (PES- vs section-carried `stream_type`s) + ETSI TS 101 154 §G (DVB
//!   user-private AC-3/E-AC-3/DTS assignments).
//! - **PES-over-TS reassembly + PTS/DTS**: ISO/IEC 13818-1 §2.4.3.6 / §2.4.3.7
//!   (via [`mpeg_pes`], 33-bit @ 90 kHz).
//! - **PSI/private section reassembly**: ISO/IEC 13818-1 §2.4.4, via
//!   [`mpeg_ts::ts::SectionReassembler`].
//! - **PCR**: ISO/IEC 13818-1 §2.4.3.4 (adaptation field) / §2.4.3.5 (PCR encoding).
//! - **Byte-stream resynchronisation**: ISO/IEC 13818-1 §2.4.3.2, via
//!   [`mpeg_ts::resync::TsResync`] (also strips 204-byte Reed-Solomon FEC).

use crate::ProgramNumber;
use crate::display_track::{ActivationOutcome, SpsTracker, TrackCodec};
use crate::ir::{
    AUDIO_SAMPLE_SIZE_BITS, AfdPersistence, DisplayChangeSet, DisplayInfo, GaplessTrim,
};
use crate::mpeg2_display::{Mpeg2DisplayTracker, Mpeg2Outcome};
use alloc::boxed::Box;
use alloc::collections::btree_map::Entry;
use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::sync::Arc;
use alloc::vec::Vec;
use broadcast_core::damage::{Damage, DamageKind, DamagePolicy, MediaTimeRange, Severity};
use broadcast_core::ids::TrackId;
use broadcast_core::range::ByteRange;
use broadcast_core::timescale::Timescale;
use core::num::NonZeroUsize;
use mpeg_ts::descriptor_loop::RawDescriptorLoop;
use mpeg_ts::pid::Pid;

use broadcast_core::stage::{Demand, Instant, Stage};
use broadcast_core::timescale::{Rounding, rescale};
use broadcast_core::{Parse, Serialize};
use mpeg_pes::{PesAssembler, PesPacket};
use mpeg_ts::resync::TsResync;
use mpeg_ts::ts::{
    ContinuityCounter, ScramblingControl, SectionReassembler, TS_PACKET_SIZE, TsPacket,
};

use crate::UnitLossPolicy;
use crate::demux_damage;
use crate::error::Result;
use crate::media::lame_padding;
use crate::pipeline::{CodecConfig, DataCarriage, Provenance, Sample, SampleFlags, TrackSpec};
use broadcast_bitstream::HdrStaticMetadata;
use broadcast_bitstream::Mpeg2SeqHeader;
use broadcast_bitstream::MpegAudioFrameHeader;
use broadcast_bitstream::aac_asc::{
    ADTS_HEADER_SIZE, AudioSpecificConfig, SamplingFrequencyIndex, adts_header_len,
};
use broadcast_bitstream::ac3_syncframe::{
    AC3_SAMPLES_PER_SYNCFRAME, Ac3SyncframeInfo, EAC3_STRMTYP_DEPENDENT, Ec3SyncframeInfo,
    ec3_specific_box_from_syncframes,
};
use broadcast_bitstream::ac4_syncframe::Ac4FrameTiming;
use broadcast_bitstream::annexb::{
    annexb_to_length_prefixed, annexb_to_length_prefixed_with, iter_annexb_nals,
};
use broadcast_bitstream::dts_core::DtsCoreFrameInfo;
use broadcast_bitstream::frame::split_frames_with_tail;
use broadcast_bitstream::frame::{
    Ac3Sync, Ac4Sync, AdtsSync, DtsSync, Eac3Sync, FrameScan, FrameSync, MpegAudioSync, SyncParse,
    find_sync,
};
use broadcast_bitstream::mhas::find_mpegh3da_config;
use broadcast_bitstream::nal::HEVC_PREFIX_SEI_NUT;
use broadcast_bitstream::nal::{NalCodec, access_unit_is_rap, is_keyframe_nal, nal_unit_type};
use broadcast_core::wire::Reader;
use dvb_si::descriptors::dovi_video_stream::DoviVideoStreamDescriptor;
use isobmff::mp4esds::{
    AUDIO_ES_ID, EsdsBox, OTI_MPEG1_AUDIO, OTI_MPEG2_AUDIO, OTI_MPEG4_AUDIO, STREAM_TYPE_AUDIO,
};
use isobmff::mpegh::MHADecoderConfigurationRecord;
use isobmff::nalu_types::{AvcPps, AvcSps};

// ── PSI constants (ISO/IEC 13818-1 §2.4.4) ──────────────────────────────────

include!("ts_demux/parts/part1.rs");
include!("ts_demux/parts/part2.rs");
include!("ts_demux/parts/part3.rs");
include!("ts_demux/parts/part4.rs");
#[cfg(test)]
pub(crate) mod tests;

/// Every profile: 64 MiB, a ceiling not an allocation, so one 4K or contribution-rate intra access unit is never dropped.
const TS_DEMUX_MAX_PES_UNIT_BYTES: core::num::NonZeroUsize =
    crate::units::non_zero(broadcast_core::units::UNIT_BYTES_4K);
/// Every profile: 64 MiB, so one largest access unit is held while its codec config resolves.
const TS_DEMUX_MAX_PROBE_BACKLOG_BYTES: usize = broadcast_core::units::UNIT_BYTES_4K;
/// Embedded: 1 MiB, the pre-#4809 Embedded per-PID backlog.
const TS_DEMUX_MAX_STEP_OVER_BYTES_EMBEDDED: usize = crate::units::BYTES_PER_MIB;
/// Device: 4 MiB, the pre-#4809 per-PID backlog.
const TS_DEMUX_MAX_STEP_OVER_BYTES_DEVICE: usize = STEP_OVER_HORIZON_BYTES;
/// Server: 4 MiB, the pre-#4809 per-PID backlog.
const TS_DEMUX_MAX_STEP_OVER_BYTES_SERVER: usize = STEP_OVER_HORIZON_BYTES;
/// Headend: 4 MiB, the pre-#4809 per-PID backlog.
const TS_DEMUX_MAX_STEP_OVER_BYTES_HEADEND: usize = STEP_OVER_HORIZON_BYTES;
/// Every profile: 64 MiB across all PIDs, room for one largest access unit while a PMT naming many PIDs cannot multiply the per-PID bound.
const TS_DEMUX_MAX_PROBE_BACKLOG_TOTAL_BYTES: usize = broadcast_core::units::UNIT_BYTES_4K;
/// Every profile: the shared 4K-safe per-unit unattributed PES unit ceiling (#4809).
const TS_DEMUX_MAX_UNATTRIBUTED_BYTES: usize = broadcast_core::units::UNIT_BYTES_4K;
/// Embedded: 1024 queued degradation events between drains. Measured (#4834): exercised on a real fixture by the Embedded harness.
const TS_DEMUX_MAX_DEGRADED_EVENTS_EMBEDDED: usize = 1024;
/// Device: 65 536 queued degradation events between drains.
const TS_DEMUX_MAX_DEGRADED_EVENTS_DEVICE: usize = 65_536;
/// Server: 1 048 576, the origin's queued degradation events.
const TS_DEMUX_MAX_DEGRADED_EVENTS_SERVER: usize = 1 << 20;
/// Headend: 1 048 576 queued degradation events across a multiplex.
const TS_DEMUX_MAX_DEGRADED_EVENTS_HEADEND: usize = 1 << 20;
/// Embedded: 8 programmes, room for a small MPTS around the one played. Measured (#4834): exercised on a real fixture by the Embedded harness.
const TS_DEMUX_MAX_PROGRAMS_EMBEDDED: usize = 8;
/// Device: 64 programmes, above any terrestrial or satellite multiplex a player tunes.
const TS_DEMUX_MAX_PROGRAMS_DEVICE: usize = 64;
/// Server: 512 programmes, far above a real multiplex.
const TS_DEMUX_MAX_PROGRAMS_SERVER: usize = 512;
/// Headend: 512 programmes, far above a real multiplex.
const TS_DEMUX_MAX_PROGRAMS_HEADEND: usize = 512;
/// Embedded: 32 elementary PIDs, a few per programme. Measured (#4834): exercised on a real fixture by the Embedded harness.
const TS_DEMUX_MAX_ES_PIDS_EMBEDDED: usize = 32;
/// Device: 256 elementary PIDs across the programmes it follows.
const TS_DEMUX_MAX_ES_PIDS_DEVICE: usize = 256;
/// Server: 2048 elementary PIDs.
const TS_DEMUX_MAX_ES_PIDS_SERVER: usize = 2048;
/// Headend: 2048 elementary PIDs, a whole multiplex.
const TS_DEMUX_MAX_ES_PIDS_HEADEND: usize = 2048;
/// Embedded: 64 MiB of in-progress PES across its few PIDs, room for one largest access unit. Measured (#4834): exercised on a real fixture by the Embedded harness.
const TS_DEMUX_MAX_PES_TOTAL_BYTES_EMBEDDED: usize = 64 * crate::units::BYTES_PER_MIB;
/// Device: 64 MiB of in-progress PES across one service's PIDs, room for one largest access unit.
const TS_DEMUX_MAX_PES_TOTAL_BYTES_DEVICE: usize = 64 * crate::units::BYTES_PER_MIB;
/// Server: 64 MiB of in-progress PES across every PID.
const TS_DEMUX_MAX_PES_TOTAL_BYTES_SERVER: usize = 64 * crate::units::BYTES_PER_MIB;
/// Headend: 64 MiB of in-progress PES across a whole multiplex.
const TS_DEMUX_MAX_PES_TOTAL_BYTES_HEADEND: usize = 64 * crate::units::BYTES_PER_MIB;
/// Every profile delivers a damaged unit flagged; dropping it is the caller's opt-in.
const TS_DEMUX_DAMAGED_UNITS: UnitLossPolicy = UnitLossPolicy::DeliverFlagged;

impl TsDemuxLimits {
    /// The [`broadcast_core::Profile`] preset: every field is a documented constant of
    /// this module, replaceable through its `with_*` setter.
    #[must_use]
    pub const fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self {
            max_pes_unit_bytes: TS_DEMUX_MAX_PES_UNIT_BYTES,
            max_probe_backlog_bytes: TS_DEMUX_MAX_PROBE_BACKLOG_BYTES,
            max_step_over_bytes: profile.select(
                TS_DEMUX_MAX_STEP_OVER_BYTES_EMBEDDED,
                TS_DEMUX_MAX_STEP_OVER_BYTES_DEVICE,
                TS_DEMUX_MAX_STEP_OVER_BYTES_SERVER,
                TS_DEMUX_MAX_STEP_OVER_BYTES_HEADEND,
            ),
            max_probe_backlog_total_bytes: TS_DEMUX_MAX_PROBE_BACKLOG_TOTAL_BYTES,
            max_unattributed_bytes: TS_DEMUX_MAX_UNATTRIBUTED_BYTES,
            max_degraded_events: profile.select(
                TS_DEMUX_MAX_DEGRADED_EVENTS_EMBEDDED,
                TS_DEMUX_MAX_DEGRADED_EVENTS_DEVICE,
                TS_DEMUX_MAX_DEGRADED_EVENTS_SERVER,
                TS_DEMUX_MAX_DEGRADED_EVENTS_HEADEND,
            ),
            max_programs: profile.select(
                TS_DEMUX_MAX_PROGRAMS_EMBEDDED,
                TS_DEMUX_MAX_PROGRAMS_DEVICE,
                TS_DEMUX_MAX_PROGRAMS_SERVER,
                TS_DEMUX_MAX_PROGRAMS_HEADEND,
            ),
            max_es_pids: profile.select(
                TS_DEMUX_MAX_ES_PIDS_EMBEDDED,
                TS_DEMUX_MAX_ES_PIDS_DEVICE,
                TS_DEMUX_MAX_ES_PIDS_SERVER,
                TS_DEMUX_MAX_ES_PIDS_HEADEND,
            ),
            max_pes_total_bytes: profile.select(
                TS_DEMUX_MAX_PES_TOTAL_BYTES_EMBEDDED,
                TS_DEMUX_MAX_PES_TOTAL_BYTES_DEVICE,
                TS_DEMUX_MAX_PES_TOTAL_BYTES_SERVER,
                TS_DEMUX_MAX_PES_TOTAL_BYTES_HEADEND,
            ),
            damaged_units: TS_DEMUX_DAMAGED_UNITS,
        }
    }

    /// Replace [`Self::max_pes_unit_bytes`].
    #[must_use]
    pub const fn with_max_pes_unit_bytes(
        mut self,
        max_pes_unit_bytes: core::num::NonZeroUsize,
    ) -> Self {
        self.max_pes_unit_bytes = max_pes_unit_bytes;
        self
    }

    /// Replace [`Self::max_probe_backlog_bytes`].
    #[must_use]
    pub const fn with_max_probe_backlog_bytes(mut self, max_probe_backlog_bytes: usize) -> Self {
        self.max_probe_backlog_bytes = max_probe_backlog_bytes;
        self
    }

    /// Replace [`Self::max_step_over_bytes`].
    #[must_use]
    pub const fn with_max_step_over_bytes(mut self, max_step_over_bytes: usize) -> Self {
        self.max_step_over_bytes = max_step_over_bytes;
        self
    }

    /// Replace [`Self::max_probe_backlog_total_bytes`].
    #[must_use]
    pub const fn with_max_probe_backlog_total_bytes(
        mut self,
        max_probe_backlog_total_bytes: usize,
    ) -> Self {
        self.max_probe_backlog_total_bytes = max_probe_backlog_total_bytes;
        self
    }

    /// Replace [`Self::max_unattributed_bytes`].
    #[must_use]
    pub const fn with_max_unattributed_bytes(mut self, max_unattributed_bytes: usize) -> Self {
        self.max_unattributed_bytes = max_unattributed_bytes;
        self
    }

    /// Replace [`Self::max_degraded_events`].
    #[must_use]
    pub const fn with_max_degraded_events(mut self, max_degraded_events: usize) -> Self {
        self.max_degraded_events = max_degraded_events;
        self
    }

    /// Replace [`Self::max_programs`].
    #[must_use]
    pub const fn with_max_programs(mut self, max_programs: usize) -> Self {
        self.max_programs = max_programs;
        self
    }

    /// Replace [`Self::max_es_pids`].
    #[must_use]
    pub const fn with_max_es_pids(mut self, max_es_pids: usize) -> Self {
        self.max_es_pids = max_es_pids;
        self
    }

    /// Replace [`Self::max_pes_total_bytes`].
    #[must_use]
    pub const fn with_max_pes_total_bytes(mut self, max_pes_total_bytes: usize) -> Self {
        self.max_pes_total_bytes = max_pes_total_bytes;
        self
    }
}

#[cfg(test)]
mod ts_demux_limits_presets {
    use super::*;
    use broadcast_core::Profile;

    #[test]
    fn step_over_bound_is_a_preset_field_the_caller_can_set() {
        assert_eq!(
            TsDemuxLimits::for_profile(Profile::Embedded).max_step_over_bytes,
            TS_DEMUX_MAX_STEP_OVER_BYTES_EMBEDDED
        );
        for profile in [Profile::Device, Profile::Server, Profile::Headend] {
            assert_eq!(
                TsDemuxLimits::for_profile(profile).max_step_over_bytes,
                STEP_OVER_HORIZON_BYTES
            );
        }
        let limits = TsDemuxLimits::for_profile(Profile::Device).with_max_step_over_bytes(7);
        assert_eq!(limits.max_step_over_bytes, 7);
    }

    #[test]
    fn every_field_is_its_named_constant() {
        {
            let limits = TsDemuxLimits::for_profile(Profile::Embedded);
            assert_eq!(
                limits.max_pes_unit_bytes, TS_DEMUX_MAX_PES_UNIT_BYTES,
                "max_pes_unit_bytes"
            );
            assert_eq!(
                limits.max_probe_backlog_bytes, TS_DEMUX_MAX_PROBE_BACKLOG_BYTES,
                "max_probe_backlog_bytes"
            );
            assert_eq!(
                limits.max_probe_backlog_total_bytes, TS_DEMUX_MAX_PROBE_BACKLOG_TOTAL_BYTES,
                "max_probe_backlog_total_bytes"
            );
            assert_eq!(
                limits.max_unattributed_bytes, TS_DEMUX_MAX_UNATTRIBUTED_BYTES,
                "max_unattributed_bytes"
            );
            assert_eq!(
                limits.max_degraded_events, TS_DEMUX_MAX_DEGRADED_EVENTS_EMBEDDED,
                "max_degraded_events"
            );
            assert_eq!(
                limits.max_programs, TS_DEMUX_MAX_PROGRAMS_EMBEDDED,
                "max_programs"
            );
            assert_eq!(
                limits.max_es_pids, TS_DEMUX_MAX_ES_PIDS_EMBEDDED,
                "max_es_pids"
            );
            assert_eq!(
                limits.max_pes_total_bytes, TS_DEMUX_MAX_PES_TOTAL_BYTES_EMBEDDED,
                "max_pes_total_bytes"
            );
            assert_eq!(
                limits.damaged_units, TS_DEMUX_DAMAGED_UNITS,
                "damaged_units"
            );
        }
        {
            let limits = TsDemuxLimits::for_profile(Profile::Device);
            assert_eq!(
                limits.max_pes_unit_bytes, TS_DEMUX_MAX_PES_UNIT_BYTES,
                "max_pes_unit_bytes"
            );
            assert_eq!(
                limits.max_probe_backlog_bytes, TS_DEMUX_MAX_PROBE_BACKLOG_BYTES,
                "max_probe_backlog_bytes"
            );
            assert_eq!(
                limits.max_probe_backlog_total_bytes, TS_DEMUX_MAX_PROBE_BACKLOG_TOTAL_BYTES,
                "max_probe_backlog_total_bytes"
            );
            assert_eq!(
                limits.max_unattributed_bytes, TS_DEMUX_MAX_UNATTRIBUTED_BYTES,
                "max_unattributed_bytes"
            );
            assert_eq!(
                limits.max_degraded_events, TS_DEMUX_MAX_DEGRADED_EVENTS_DEVICE,
                "max_degraded_events"
            );
            assert_eq!(
                limits.max_programs, TS_DEMUX_MAX_PROGRAMS_DEVICE,
                "max_programs"
            );
            assert_eq!(
                limits.max_es_pids, TS_DEMUX_MAX_ES_PIDS_DEVICE,
                "max_es_pids"
            );
            assert_eq!(
                limits.max_pes_total_bytes, TS_DEMUX_MAX_PES_TOTAL_BYTES_DEVICE,
                "max_pes_total_bytes"
            );
            assert_eq!(
                limits.damaged_units, TS_DEMUX_DAMAGED_UNITS,
                "damaged_units"
            );
        }
        {
            let limits = TsDemuxLimits::for_profile(Profile::Server);
            assert_eq!(
                limits.max_pes_unit_bytes, TS_DEMUX_MAX_PES_UNIT_BYTES,
                "max_pes_unit_bytes"
            );
            assert_eq!(
                limits.max_probe_backlog_bytes, TS_DEMUX_MAX_PROBE_BACKLOG_BYTES,
                "max_probe_backlog_bytes"
            );
            assert_eq!(
                limits.max_probe_backlog_total_bytes, TS_DEMUX_MAX_PROBE_BACKLOG_TOTAL_BYTES,
                "max_probe_backlog_total_bytes"
            );
            assert_eq!(
                limits.max_unattributed_bytes, TS_DEMUX_MAX_UNATTRIBUTED_BYTES,
                "max_unattributed_bytes"
            );
            assert_eq!(
                limits.max_degraded_events, TS_DEMUX_MAX_DEGRADED_EVENTS_SERVER,
                "max_degraded_events"
            );
            assert_eq!(
                limits.max_programs, TS_DEMUX_MAX_PROGRAMS_SERVER,
                "max_programs"
            );
            assert_eq!(
                limits.max_es_pids, TS_DEMUX_MAX_ES_PIDS_SERVER,
                "max_es_pids"
            );
            assert_eq!(
                limits.max_pes_total_bytes, TS_DEMUX_MAX_PES_TOTAL_BYTES_SERVER,
                "max_pes_total_bytes"
            );
            assert_eq!(
                limits.damaged_units, TS_DEMUX_DAMAGED_UNITS,
                "damaged_units"
            );
        }
        {
            let limits = TsDemuxLimits::for_profile(Profile::Headend);
            assert_eq!(
                limits.max_pes_unit_bytes, TS_DEMUX_MAX_PES_UNIT_BYTES,
                "max_pes_unit_bytes"
            );
            assert_eq!(
                limits.max_probe_backlog_bytes, TS_DEMUX_MAX_PROBE_BACKLOG_BYTES,
                "max_probe_backlog_bytes"
            );
            assert_eq!(
                limits.max_probe_backlog_total_bytes, TS_DEMUX_MAX_PROBE_BACKLOG_TOTAL_BYTES,
                "max_probe_backlog_total_bytes"
            );
            assert_eq!(
                limits.max_unattributed_bytes, TS_DEMUX_MAX_UNATTRIBUTED_BYTES,
                "max_unattributed_bytes"
            );
            assert_eq!(
                limits.max_degraded_events, TS_DEMUX_MAX_DEGRADED_EVENTS_HEADEND,
                "max_degraded_events"
            );
            assert_eq!(
                limits.max_programs, TS_DEMUX_MAX_PROGRAMS_HEADEND,
                "max_programs"
            );
            assert_eq!(
                limits.max_es_pids, TS_DEMUX_MAX_ES_PIDS_HEADEND,
                "max_es_pids"
            );
            assert_eq!(
                limits.max_pes_total_bytes, TS_DEMUX_MAX_PES_TOTAL_BYTES_HEADEND,
                "max_pes_total_bytes"
            );
            assert_eq!(
                limits.damaged_units, TS_DEMUX_DAMAGED_UNITS,
                "damaged_units"
            );
        }
    }

    #[test]
    fn per_unit_caps_are_equal_on_every_profile() {
        for profile in Profile::ALL {
            let limits = TsDemuxLimits::for_profile(profile);
            assert_eq!(limits.max_pes_unit_bytes.get(), 64 << 20, "{profile:?}");
            assert_eq!(limits.max_probe_backlog_bytes, 64 << 20, "{profile:?}");
            assert!(limits.max_probe_backlog_total_bytes >= limits.max_probe_backlog_bytes);
            assert!(limits.max_pes_total_bytes >= limits.max_pes_unit_bytes.get());
        }
    }

    #[test]
    fn capacities_grow_with_the_profile() {
        let v = Profile::ALL.map(|p| TsDemuxLimits::for_profile(p).max_probe_backlog_total_bytes);
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "max_probe_backlog_total_bytes: {v:?}"
        );
        let v = Profile::ALL.map(|p| TsDemuxLimits::for_profile(p).max_unattributed_bytes);
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "max_unattributed_bytes: {v:?}"
        );
        let v = Profile::ALL.map(|p| TsDemuxLimits::for_profile(p).max_degraded_events);
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "max_degraded_events: {v:?}"
        );
        let v = Profile::ALL.map(|p| TsDemuxLimits::for_profile(p).max_programs);
        assert!(v.windows(2).all(|w| w[0] <= w[1]), "max_programs: {v:?}");
        let v = Profile::ALL.map(|p| TsDemuxLimits::for_profile(p).max_es_pids);
        assert!(v.windows(2).all(|w| w[0] <= w[1]), "max_es_pids: {v:?}");
        let v = Profile::ALL.map(|p| TsDemuxLimits::for_profile(p).max_pes_total_bytes);
        assert!(
            v.windows(2).all(|w| w[0] <= w[1]),
            "max_pes_total_bytes: {v:?}"
        );
    }

    #[test]
    fn each_setter_changes_only_its_field() {
        {
            let base = TsDemuxLimits::for_profile(Profile::Server);
            let value = crate::units::non_zero(1);
            let changed = base.with_max_pes_unit_bytes(value);
            assert_eq!(changed.max_pes_unit_bytes, value);
            assert_eq!(
                changed.max_probe_backlog_bytes, base.max_probe_backlog_bytes,
                "max_probe_backlog_bytes"
            );
            assert_eq!(
                changed.max_probe_backlog_total_bytes, base.max_probe_backlog_total_bytes,
                "max_probe_backlog_total_bytes"
            );
            assert_eq!(
                changed.max_unattributed_bytes, base.max_unattributed_bytes,
                "max_unattributed_bytes"
            );
            assert_eq!(
                changed.max_degraded_events, base.max_degraded_events,
                "max_degraded_events"
            );
            assert_eq!(changed.max_programs, base.max_programs, "max_programs");
            assert_eq!(changed.max_es_pids, base.max_es_pids, "max_es_pids");
            assert_eq!(
                changed.max_pes_total_bytes, base.max_pes_total_bytes,
                "max_pes_total_bytes"
            );
            assert_eq!(changed.damaged_units, base.damaged_units, "damaged_units");
        }
        {
            let base = TsDemuxLimits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_probe_backlog_bytes(value);
            assert_eq!(changed.max_probe_backlog_bytes, value);
            assert_eq!(
                changed.max_pes_unit_bytes, base.max_pes_unit_bytes,
                "max_pes_unit_bytes"
            );
            assert_eq!(
                changed.max_probe_backlog_total_bytes, base.max_probe_backlog_total_bytes,
                "max_probe_backlog_total_bytes"
            );
            assert_eq!(
                changed.max_unattributed_bytes, base.max_unattributed_bytes,
                "max_unattributed_bytes"
            );
            assert_eq!(
                changed.max_degraded_events, base.max_degraded_events,
                "max_degraded_events"
            );
            assert_eq!(changed.max_programs, base.max_programs, "max_programs");
            assert_eq!(changed.max_es_pids, base.max_es_pids, "max_es_pids");
            assert_eq!(
                changed.max_pes_total_bytes, base.max_pes_total_bytes,
                "max_pes_total_bytes"
            );
            assert_eq!(changed.damaged_units, base.damaged_units, "damaged_units");
        }
        {
            let base = TsDemuxLimits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_probe_backlog_total_bytes(value);
            assert_eq!(changed.max_probe_backlog_total_bytes, value);
            assert_eq!(
                changed.max_pes_unit_bytes, base.max_pes_unit_bytes,
                "max_pes_unit_bytes"
            );
            assert_eq!(
                changed.max_probe_backlog_bytes, base.max_probe_backlog_bytes,
                "max_probe_backlog_bytes"
            );
            assert_eq!(
                changed.max_unattributed_bytes, base.max_unattributed_bytes,
                "max_unattributed_bytes"
            );
            assert_eq!(
                changed.max_degraded_events, base.max_degraded_events,
                "max_degraded_events"
            );
            assert_eq!(changed.max_programs, base.max_programs, "max_programs");
            assert_eq!(changed.max_es_pids, base.max_es_pids, "max_es_pids");
            assert_eq!(
                changed.max_pes_total_bytes, base.max_pes_total_bytes,
                "max_pes_total_bytes"
            );
            assert_eq!(changed.damaged_units, base.damaged_units, "damaged_units");
        }
        {
            let base = TsDemuxLimits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_unattributed_bytes(value);
            assert_eq!(changed.max_unattributed_bytes, value);
            assert_eq!(
                changed.max_pes_unit_bytes, base.max_pes_unit_bytes,
                "max_pes_unit_bytes"
            );
            assert_eq!(
                changed.max_probe_backlog_bytes, base.max_probe_backlog_bytes,
                "max_probe_backlog_bytes"
            );
            assert_eq!(
                changed.max_probe_backlog_total_bytes, base.max_probe_backlog_total_bytes,
                "max_probe_backlog_total_bytes"
            );
            assert_eq!(
                changed.max_degraded_events, base.max_degraded_events,
                "max_degraded_events"
            );
            assert_eq!(changed.max_programs, base.max_programs, "max_programs");
            assert_eq!(changed.max_es_pids, base.max_es_pids, "max_es_pids");
            assert_eq!(
                changed.max_pes_total_bytes, base.max_pes_total_bytes,
                "max_pes_total_bytes"
            );
            assert_eq!(changed.damaged_units, base.damaged_units, "damaged_units");
        }
        {
            let base = TsDemuxLimits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_degraded_events(value);
            assert_eq!(changed.max_degraded_events, value);
            assert_eq!(
                changed.max_pes_unit_bytes, base.max_pes_unit_bytes,
                "max_pes_unit_bytes"
            );
            assert_eq!(
                changed.max_probe_backlog_bytes, base.max_probe_backlog_bytes,
                "max_probe_backlog_bytes"
            );
            assert_eq!(
                changed.max_probe_backlog_total_bytes, base.max_probe_backlog_total_bytes,
                "max_probe_backlog_total_bytes"
            );
            assert_eq!(
                changed.max_unattributed_bytes, base.max_unattributed_bytes,
                "max_unattributed_bytes"
            );
            assert_eq!(changed.max_programs, base.max_programs, "max_programs");
            assert_eq!(changed.max_es_pids, base.max_es_pids, "max_es_pids");
            assert_eq!(
                changed.max_pes_total_bytes, base.max_pes_total_bytes,
                "max_pes_total_bytes"
            );
            assert_eq!(changed.damaged_units, base.damaged_units, "damaged_units");
        }
        {
            let base = TsDemuxLimits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_programs(value);
            assert_eq!(changed.max_programs, value);
            assert_eq!(
                changed.max_pes_unit_bytes, base.max_pes_unit_bytes,
                "max_pes_unit_bytes"
            );
            assert_eq!(
                changed.max_probe_backlog_bytes, base.max_probe_backlog_bytes,
                "max_probe_backlog_bytes"
            );
            assert_eq!(
                changed.max_probe_backlog_total_bytes, base.max_probe_backlog_total_bytes,
                "max_probe_backlog_total_bytes"
            );
            assert_eq!(
                changed.max_unattributed_bytes, base.max_unattributed_bytes,
                "max_unattributed_bytes"
            );
            assert_eq!(
                changed.max_degraded_events, base.max_degraded_events,
                "max_degraded_events"
            );
            assert_eq!(changed.max_es_pids, base.max_es_pids, "max_es_pids");
            assert_eq!(
                changed.max_pes_total_bytes, base.max_pes_total_bytes,
                "max_pes_total_bytes"
            );
            assert_eq!(changed.damaged_units, base.damaged_units, "damaged_units");
        }
        {
            let base = TsDemuxLimits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_es_pids(value);
            assert_eq!(changed.max_es_pids, value);
            assert_eq!(
                changed.max_pes_unit_bytes, base.max_pes_unit_bytes,
                "max_pes_unit_bytes"
            );
            assert_eq!(
                changed.max_probe_backlog_bytes, base.max_probe_backlog_bytes,
                "max_probe_backlog_bytes"
            );
            assert_eq!(
                changed.max_probe_backlog_total_bytes, base.max_probe_backlog_total_bytes,
                "max_probe_backlog_total_bytes"
            );
            assert_eq!(
                changed.max_unattributed_bytes, base.max_unattributed_bytes,
                "max_unattributed_bytes"
            );
            assert_eq!(
                changed.max_degraded_events, base.max_degraded_events,
                "max_degraded_events"
            );
            assert_eq!(changed.max_programs, base.max_programs, "max_programs");
            assert_eq!(
                changed.max_pes_total_bytes, base.max_pes_total_bytes,
                "max_pes_total_bytes"
            );
            assert_eq!(changed.damaged_units, base.damaged_units, "damaged_units");
        }
        {
            let base = TsDemuxLimits::for_profile(Profile::Server);
            let value = 1;
            let changed = base.with_max_pes_total_bytes(value);
            assert_eq!(changed.max_pes_total_bytes, value);
            assert_eq!(
                changed.max_pes_unit_bytes, base.max_pes_unit_bytes,
                "max_pes_unit_bytes"
            );
            assert_eq!(
                changed.max_probe_backlog_bytes, base.max_probe_backlog_bytes,
                "max_probe_backlog_bytes"
            );
            assert_eq!(
                changed.max_probe_backlog_total_bytes, base.max_probe_backlog_total_bytes,
                "max_probe_backlog_total_bytes"
            );
            assert_eq!(
                changed.max_unattributed_bytes, base.max_unattributed_bytes,
                "max_unattributed_bytes"
            );
            assert_eq!(
                changed.max_degraded_events, base.max_degraded_events,
                "max_degraded_events"
            );
            assert_eq!(changed.max_programs, base.max_programs, "max_programs");
            assert_eq!(changed.max_es_pids, base.max_es_pids, "max_es_pids");
            assert_eq!(changed.damaged_units, base.damaged_units, "damaged_units");
        }
    }

    /// The Vec-based frame-period median the fixed window replaced, used as
    /// an executable oracle over randomized and real capture steps.
    #[test]
    fn frame_period_window_matches_vec_oracle() {
        let mut state = 0x243F_6A88_85A3_08D3u64;
        let mut next = || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            state
        };
        let mut steps: Vec<u64> = (0..256).map(|_| next() % 3_000_000).collect();
        let media = test_harness::collect::media_from_ts(&test_fixtures::read("ts/h264-aac.ts"))
            .expect("fixture demuxes");
        for track in &media.tracks {
            let mut previous = None;
            for sample in &track.samples {
                let dts = sample
                    .timing
                    .and_then(|timing| timing.dts())
                    .unwrap_or_default()
                    .unsigned_abs();
                if let Some(prev) = previous {
                    steps.push(dts.wrapping_sub(prev));
                }
                previous = Some(dts);
            }
        }
        let mut old: Vec<u64> = Vec::new();
        let mut new = FramePeriodWindow::new();
        for period in steps {
            if old.len() == FRAME_PERIOD_WINDOW {
                old.remove(0);
            }
            old.push(period);
            new.push(period);
            let mut sorted = old.clone();
            sorted.sort_unstable();
            assert_eq!(
                new.median(),
                sorted[sorted.len() / MEDIAN_INDEX_DIVISOR],
                "median drifted from the Vec oracle"
            );
        }
    }

    /// Old `check_cc` copied verbatim from origin/main, with only the
    /// receiver turned into an explicit demux argument.
    fn oracle_check_cc(
        demux: &mut StreamingTsDemux,
        pid: Pid,
        cc: ContinuityCounter,
        raw: &[u8; TS_PACKET_SIZE],
        discontinuity_signalled: bool,
        packet_index: u64,
    ) -> CcVerdict {
        let track = demux.live_track_id(pid);
        let media = demux.streams.get(&pid).and_then(StreamState::media_time);
        match demux.cc_states.entry(pid) {
            Entry::Occupied(mut e) => {
                let state = e.get_mut();
                if !state.initialized {
                    state.initialized = true;
                    state.last_cc = cc;
                    state.last_packet = Some(*raw);
                    return CcVerdict::Deliver;
                }
                // §2.4.3.3: a legal duplicate repeats the previous packet
                // byte-for-byte (PCR field excepted), same continuity_counter.
                // The decoder shall discard it — it carries no new data, and
                // feeding it to the reassembler duplicated 184 payload bytes
                // into the access unit under construction (r04-W49).
                //
                // `pkt.payload` alone cannot decide this: a duplicate's PCR is
                // legally re-encoded, so the comparison must cover the whole
                // packet. `check_duplicate` also folds in the "two, and only
                // two consecutive" rule — a third identical repeat is an error,
                // not a duplicate.
                if cc == state.last_cc
                    && let Some(prev) = state.last_packet
                {
                    match mpeg_ts::ts_dup::check_duplicate(&prev, raw, state.dup_used_for_last) {
                        // §2.4.3.3's one legal repeat. `dup_used_for_last`
                        // records that this PID has now spent it.
                        mpeg_ts::ts_dup::DuplicateVerdict::Legal => {
                            state.dup_used_for_last = true;
                            state.last_packet = Some(*raw);
                            return CcVerdict::Duplicate;
                        }
                        // A third (or later) identical repeat: "two, and only
                        // two" consecutive packets (§2.4.3.3; TR 101 290 1.4
                        // "duplicate more than twice") makes it a continuity
                        // fault, reported once PER excess packet. No packet
                        // was lost - it is a redundant copy - so its payload
                        // is discarded like a duplicate rather than dropping
                        // the access unit under construction, and the run
                        // stays "spent" (`dup_used_for_last` is NOT reset),
                        // so a 5-packet run reports 3 faults, not an
                        // alternating legal/illegal pattern.
                        mpeg_ts::ts_dup::DuplicateVerdict::IllegalThirdRepeat => {
                            if !discontinuity_signalled {
                                report_degradation(
                                    &mut demux.events,
                                    track,
                                    media,
                                    InputDegradation::ContinuityGap {
                                        expected: state.last_cc.next().value(),
                                        got: cc.value(),
                                    },
                                    EventProvenance {
                                        pid: Some(pid),
                                        packet_index: Some(packet_index),
                                        program_number: None,
                                    },
                                );
                            }
                            state.last_packet = Some(*raw);
                            return CcVerdict::Duplicate;
                        }
                        _ => {}
                    }
                }
                let expected = state.last_cc.next();
                let mut verdict = CcVerdict::Deliver;
                if !discontinuity_signalled && cc != expected {
                    report_degradation(
                        &mut demux.events,
                        track,
                        media,
                        InputDegradation::ContinuityGap {
                            expected: expected.value(),
                            got: cc.value(),
                        },
                        EventProvenance {
                            pid: Some(pid),
                            packet_index: Some(packet_index),
                            program_number: None,
                        },
                    );
                    // The gap lost at least one packet, so the access unit the
                    // reassembler is part-way through is missing bytes. Let it
                    // be delivered as if complete and it is corrupt — the
                    // coarse timeline repair (`rebase`) cannot tell a complete
                    // PES from a truncated one. Request the drop, matching
                    // `rtp_stream`'s own response to loss.
                    verdict = CcVerdict::Gap;
                }
                state.last_cc = cc;
                state.last_packet = Some(*raw);
                state.dup_used_for_last = false;
                verdict
            }
            Entry::Vacant(e) => {
                e.insert(CcState {
                    initialized: true,
                    last_cc: cc,
                    last_packet: Some(*raw),
                    dup_used_for_last: false,
                });
                CcVerdict::Deliver
            }
        }
    }

    #[test]
    fn pid_indexed_cc_matches_verbatim_oracle_including_reports_and_removals() {
        let mut state = 0xA076_1D64_78BD_642Fu64;
        let mut next = || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            state
        };
        let mut packets: Vec<(Pid, ContinuityCounter, [u8; TS_PACKET_SIZE], bool)> = Vec::new();
        let mut template = [0u8; TS_PACKET_SIZE];
        for byte in &mut template {
            *byte = (next() & 0xFF) as u8;
        }
        let repeated = Pid::from_wire_masked(0x0100);
        let counter = ContinuityCounter::from_wire_masked(3);
        for _ in 0..6 {
            packets.push((repeated, counter, template, false));
        }
        let mut templates: Vec<[u8; TS_PACKET_SIZE]> = vec![template];
        for _ in 0..512 {
            let word = next();
            let pid = Pid::from_wire_masked((word & 0x1FFF) as u16);
            let cc = ContinuityCounter::from_wire_masked((word >> 16) as u8);
            if templates.is_empty() || word % 3 == 0 {
                let mut raw = [0u8; TS_PACKET_SIZE];
                for byte in &mut raw {
                    *byte = (next() & 0xFF) as u8;
                }
                templates.push(raw);
            }
            let raw = templates[(word as usize) % templates.len()];
            packets.push((pid, cc, raw, word % 11 == 0));
        }
        let ts = test_fixtures::read("ts/h264-aac.ts");
        for raw in ts.chunks_exact(TS_PACKET_SIZE) {
            let raw: &[u8; TS_PACKET_SIZE] = raw.try_into().expect("188-byte packet");
            if let Ok(pkt) = TsPacket::parse(raw) {
                packets.push((pkt.header.pid, pkt.header.continuity_counter, *raw, false));
            }
        }

        let mut actual_demux = StreamingTsDemux::new(test_limits());
        let mut oracle_demux = StreamingTsDemux::new(test_limits());
        for (index, (pid, cc, raw, signalled)) in packets.into_iter().enumerate() {
            let actual = actual_demux.check_cc(pid, cc, &raw, signalled, index as u64);
            let expected =
                oracle_check_cc(&mut oracle_demux, pid, cc, &raw, signalled, index as u64);
            assert_eq!(actual, expected, "CC verdict drifted at packet {index}");
            let actual_events: Vec<String> = actual_demux
                .events
                .iter()
                .map(|event| format!("{event:?}"))
                .collect();
            let expected_events: Vec<String> = oracle_demux
                .events
                .iter()
                .map(|event| format!("{event:?}"))
                .collect();
            assert_eq!(actual_events, expected_events, "reports drifted at {index}");
            assert_eq!(
                actual_demux.cc_states.len(),
                oracle_demux.cc_states.len(),
                "state count drifted at {index}"
            );
            for (pid, state) in &actual_demux.cc_states {
                let theirs = oracle_demux.cc_states.get(pid).expect("same state set");
                assert_eq!(state.last_cc, theirs.last_cc, "last_cc drifted at {index}");
                assert_eq!(
                    state.last_packet, theirs.last_packet,
                    "duplicate baseline drifted at {index}"
                );
                assert_eq!(
                    state.dup_used_for_last, theirs.dup_used_for_last,
                    "duplicate budget drifted at {index}"
                );
            }
            // A PMT withdrawing the PID, then a timeline restart: both
            // implementations must drop the same state.
            if index % 97 == 96 {
                actual_demux.cc_states.remove(&pid);
                oracle_demux.cc_states.remove(&pid);
            }
            if index % 193 == 192 {
                actual_demux.cc_states.clear();
                oracle_demux.cc_states.clear();
            }
        }
    }

    #[test]
    fn cc_state_does_not_leak_when_a_pid_is_toggled() {
        let cc = ContinuityCounter::from_wire_masked(3);
        let mut raw = [0u8; TS_PACKET_SIZE];
        raw[0] = 0x47;
        let mut demux = StreamingTsDemux::new(test_limits());
        for index in 0..10_000u64 {
            let pid = Pid::from_wire_masked(0x0100 + (index % 64) as u16);
            demux.check_cc(pid, cc, &raw, false, index);
            demux.remove_track_state(pid).expect("PMT removal succeeds");
            assert!(
                demux.cc_states.len() <= 1,
                "CC state leaked after {} PID flips: {}",
                index + 1,
                demux.cc_states.len()
            );
        }
        let live = Pid::from_wire_masked(0x0100);
        demux.check_cc(live, cc, &raw, false, 10_000);
        assert_eq!(demux.cc_states.len(), 1, "only the live PID remains");
    }
}
