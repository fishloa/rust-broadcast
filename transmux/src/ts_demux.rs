//! MPEG-2 Transport Stream demuxer → hub [`DemuxEvent`] stream.
//!
//! [`StreamingTsDemux`] (issue #555) is the **one** demux core: an
//! event-driven, incremental engine that consumes TS bytes of any size or
//! alignment and emits [`DemuxEvent`]s (`ProgramDeclared`/`TrackAdded`/`Sample`/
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
//! Video/MPEG-H sample durations are resolved **one access unit behind**: the
//! timestamp delta to the *next* access unit (unwrapped DTS for video, PTS for
//! MPEG-H — ISO/IEC 13818-1 §2.4.3.7) finalizes the *previous* sample's
//! duration, with the final sample of a finished stream reusing the previous
//! duration ([`finish`](StreamingTsDemux::finish)). A PES-carried data sample
//! is emitted as soon as its PES completes, with no stated duration: an opaque
//! data stream has no frame period to derive one from.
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
//! would have to filter it) and which would shift `track_id`s.
//!
//! A data PID whose ES_info loop carries a `subtitling_descriptor` (ETSI
//! EN 300 468 §6.2.41), `teletext_descriptor` (§6.2.43) or VBI data descriptor
//! (`VBI_data_descriptor`, §6.2.47) is routinely idle, so it never holds
//! [`DemuxEvent::TracksResolved`] back: it is stepped over from the moment the
//! PMT declares it, and joins through a later [`DemuxEvent::TrackAdded`] (a
//! later track id) re-arming that signal when its first access unit arrives
//! (#5078). Every other declared PID still holds the signal until it resolves
//! or one of the step-over bounds releases it. The PMT's declared components,
//! idle ones included, are published as [`DemuxEvent::ProgramDeclared`] before
//! any track event of that PMT.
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
use mpeg_ts::unit::{Continuity, OnGap};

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
    frame_crc_ok,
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

use audio::*;
use captions::*;
use codec::*;
use delivery::*;
use live::*;
use pes_psi::*;
use probe::*;
use salvage::*;
use state::*;
use timing::*;
use video::*;

pub use crate::ir::{
    AbandonReason, DeclaredComponent, DegradationRecord, DemuxEvent, DiscontinuityKind,
    EventProvenance, InputDegradation, TimelineStep,
};
pub(crate) use codec::mpeg2_video_esds;
#[cfg(test)]
pub(crate) use codec::test_limits;
#[cfg(test)]
pub(crate) use codec::{
    OTI_MPEG2_VIDEO_MAIN, STREAM_TYPE_MPEG2_VIDEO, STREAM_TYPE_VISUAL, TABLE_ID_PAT, TABLE_ID_PMT,
};
pub use demux::StreamingTsDemux;
pub(crate) use state::{audio_discontinuity_threshold_90k, mpeg_audio_config};
#[cfg(test)]
pub(crate) use timing::probe_counter;

// ── PSI constants (ISO/IEC 13818-1 §2.4.4) ──────────────────────────────────

/// The caller's memory bounds for [`StreamingTsDemux`]. There is no default:
/// the caller states each one.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct TsDemuxLimits {
    /// Ceiling on one PID's in-progress PES buffer, or `None` for none. A PES
    /// runs from one `payload_unit_start_indicator` to the next
    /// ([`mpeg_pes::PesAssembler`]'s doc), and the unbounded-video case
    /// (`PES_packet_length = 0`) has no in-band length, so a PID that never
    /// sends another PUSI grows that buffer for the life of the stream: a
    /// caller that treats its input as hostile sets a ceiling. A unit that
    /// would grow past it is dropped (never emitted), a
    /// [`DemuxEvent::Discontinuity`] with
    /// [`DiscontinuityKind::BudgetExceeded`] is raised for the PID, and
    /// reassembly resyncs at the next PUSI. Section buffering needs no
    /// equivalent: [`mpeg_ts::ts::SectionReassembler`] is bounded by
    /// `section_length`.
    pub max_pes_unit_bytes: NonZeroUsize,
    /// Bytes of access units one PID may hold while its codec config is
    /// still unknown or its track waits its declaration-order turn. A PID
    /// past it is abandoned ([`DemuxEvent::TrackAbandoned`] with
    /// [`AbandonReason::BudgetExceeded`]); half of it is also where a silent
    /// or unframeable video head stops holding the PIDs behind it. A silent
    /// or sparse non-video head is bounded by
    /// [`Self::max_step_over_bytes`] instead.
    pub max_probe_backlog_bytes: usize,
    /// Most input a silent or sparse non-video PID may hold the PIDs behind
    /// it for, in bytes; a silent head is stepped over at half of it. Kept
    /// apart from [`Self::max_probe_backlog_bytes`] because that bound is
    /// sized for one 4K access unit, which says nothing about how long a
    /// stalled head should keep later tracks waiting. The presets carry the
    /// pre-#4809 per-PID backlog: 1 MiB on Embedded, 4 MiB elsewhere.
    pub max_step_over_bytes: usize,
    /// Bytes of access units all PIDs together may hold that way. A PMT
    /// names the PIDs, so without this a hostile one multiplies
    /// [`Self::max_probe_backlog_bytes`]; the PID whose backlog takes the
    /// total past it is abandoned the same way.
    pub max_probe_backlog_total_bytes: usize,
    /// Bytes of payload held for PIDs no PMT has claimed yet (a capture that
    /// starts before its PAT/PMT); past it the oldest payloads are evicted.
    pub max_unattributed_bytes: usize,
    /// [`DemuxEvent::InputDegraded`] events that may sit undrained in the
    /// queue. Once this many are queued, further `InputDegraded` events are
    /// dropped and counted in
    /// [`StreamingTsDemux::degraded_events_dropped`] instead of growing the
    /// queue; every other event kind is unaffected (their volume is bounded
    /// by the input itself, and dropping a sample or track event would corrupt
    /// the stream). The cap is enforced at the end of each `feed`/`finish`, so
    /// one call may transiently queue more than this.
    pub max_degraded_events: usize,
    /// Programmes (PMT PIDs named by the PAT) tracked at once. A programme
    /// past it is reported as [`DamageKind::LimitReached`] and not followed,
    /// so a PAT naming thousands of them cannot grow the per-programme state.
    pub max_programs: usize,
    /// Elementary PIDs declared by the PMTs and tracked at once. A PID past
    /// it is reported as [`DamageKind::LimitReached`] and not followed.
    pub max_es_pids: usize,
    /// Bytes the in-progress PES buffers of every PID may hold together,
    /// counted by capacity (what is allocated, not what has arrived). The
    /// PID whose buffer takes the total past it loses its unit, with a
    /// [`DiscontinuityKind::BudgetExceeded`] and a
    /// [`DamageKind::LimitReached`], and resynchronises at its next PUSI.
    pub max_pes_total_bytes: usize,
    /// What becomes of an elementary-stream unit that lost packets (a
    /// continuity gap inside it) or ended short of its declared length, for
    /// live packets and for packets held from before their PMT alike. Not a
    /// bound: it rides in this struct because every consumer already passes
    /// the struct down. [`UnitLossPolicy::Drop`] drops the unit and reports
    /// the loss;
    /// [`UnitLossPolicy::DeliverFlagged`] delivers it with
    /// [`SampleFlags::damaged`] set and a [`DamageKind::MediaUnitDamaged`]
    /// report. A scrambled packet is dropped and reported under both.
    pub damaged_units: UnitLossPolicy,
}

mod audio;
mod captions;
mod codec;
mod delivery;
mod demux;
mod limits;
mod live;
mod pes_psi;
mod probe;
mod salvage;
mod state;
#[cfg(test)]
pub(crate) mod tests;
mod timing;
mod video;
