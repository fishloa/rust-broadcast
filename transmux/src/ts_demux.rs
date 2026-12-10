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

/// The bounds the in-crate tests run with: a PES ceiling no test reaches, the per-PID backlog
/// and unattributed values the demuxer used before they became the caller's,
/// and no total.
#[cfg(test)]
pub(crate) fn test_limits() -> TsDemuxLimits {
    TsDemuxLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_pes_unit_bytes(NonZeroUsize::MAX)
        .with_max_probe_backlog_bytes(MAX_PROBE_BACKLOG_BYTES)
        .with_max_probe_backlog_total_bytes(usize::MAX)
        .with_max_unattributed_bytes(MAX_UNATTRIBUTED_BYTES)
        .with_max_degraded_events(usize::MAX)
        .with_max_programs(usize::MAX)
        .with_max_es_pids(usize::MAX)
        .with_max_pes_total_bytes(usize::MAX)
        .with_damaged_units(crate::UnitLossPolicy::Drop)
}

/// PID carrying the Program Association Table (§2.4.4.4).
const PAT_PID: Pid = Pid::from_const(0x0000);
/// `table_id` of a PAT section (§2.4.4.4, Table 2-31).
#[cfg(test)]
pub(crate) const TABLE_ID_PAT: u8 = 0x00;
/// `table_id` of a PMT section (§2.4.4.9, Table 2-31).
#[cfg(test)]
pub(crate) const TABLE_ID_PMT: u8 = 0x02;
/// Mask for the 5-bit `version_number` within a long-form section's byte 5
/// (§2.4.4.1: `reserved`(2) + `version_number`(5) + `current_next_indicator`(1)),
/// Bit for `current_next_indicator` within a long-form section's byte 5
/// (§2.4.4.1) — `1` means the table is applicable now, `0` means it is a
/// not-yet-applicable "next" table (parsed, never acted on).
const CURRENT_NEXT_INDICATOR_BIT: u8 = 0x01;
/// Trailing `CRC_32` on every long-form PSI section (§2.4.4.1).
#[cfg(test)]
const CRC32_LEN: usize = 4;
/// `section_syntax_indicator` bit within a section's byte 1 (§2.4.4.1). `1`
/// marks the long form — a `table_id_extension`/`version_number` header **and**
/// a trailing [`CRC32_LEN`]-byte `CRC_32`. A PAT (§2.4.4.4 Table 2-30) and a
/// PMT (§2.4.4.9 Table 2-33) both fix it at `1`, so a PAT/PMT section that
/// clears it is malformed and carries no CRC to check.
#[cfg(test)]
const SECTION_SYNTAX_INDICATOR_BIT: u8 = 0x80;
/// Mask for the 12-bit `section_length` high nibble (byte 1 of a section).
#[cfg(test)]
const SECTION_LENGTH_HI_MASK: u8 = 0x0F;
/// Offset of the `version_number`/`current_next_indicator` byte in a long-form
/// PSI section (§2.4.4.1).
const CURRENT_NEXT_INDICATOR_OFFSET: usize = 5;
/// Mask for the 13-bit PID low byte's high 5 bits.
#[cfg(test)]
const PID_HI_MASK: u8 = 0x1F;
/// The null packet PID — always stuffing, never meaningful payload
/// (ISO/IEC 13818-1 §2.4.3.2 Table 2-3) — excluded from the
/// `unattributed`-payload replay buffer.
const NULL_PACKET_PID: Pid = Pid::from_const(0x1FFF);
/// Hard cap on the total bytes retained across all pre-PMT `unattributed` PID
/// buffers before the oldest payloads are evicted (FIFO). Bounds memory on a
/// full-multiplex feed whose unrelated-service PIDs never appear in the
/// followed PMT (live ingest); comfortably above any real capture's pre-PMT
/// lead-in (a PID's PMT entry resolves within the first PES cycle), so a
/// legitimately-claimed PID's buffered payloads are never evicted in practice.
/// The value the in-crate tests run [`TsDemuxLimits::max_unattributed_bytes`]
/// with.
#[cfg(test)]
const MAX_UNATTRIBUTED_BYTES: usize = 4 * 1024 * 1024;
/// Largest possible TS payload (no adaptation field at all, ISO/IEC
/// 13818-1 §2.4.3.2): [`TS_PACKET_SIZE`] minus the 4-byte fixed header.
/// [`Stage::demand`](broadcast_core::stage::Stage::demand)'s saturation check uses
/// this as the "one more worst-case packet" margin against
/// [`TsDemuxLimits::max_unattributed_bytes`] (see that impl's doc comment).
const TS_MAX_PAYLOAD_BYTES: usize = TS_PACKET_SIZE - 4;

/// A TS packet's size in bytes, widened for byte-offset arithmetic.
const TS_PACKET_BYTES: u64 = TS_PACKET_SIZE as u64;
/// Bytes of the fixed TS packet header before the adaptation field or payload
/// (ISO/IEC 13818-1 §2.4.3.2 Table 2-4).
const TS_HEADER_LEN: usize = 4;
/// Offset of `adaptation_field_length` — the first adaptation-field byte.
const AF_LENGTH_OFFSET: usize = TS_HEADER_LEN;
/// Offset of the adaptation-field flags byte.
const AF_FLAGS_OFFSET: usize = TS_HEADER_LEN + 1;
/// Offset just past `PES_packet_length` within a PES packet — the first 6
/// bytes are `packet_start_code_prefix`(3) + `stream_id`(1) +
/// `PES_packet_length`(2) (ISO/IEC 13818-1 §2.4.3.7, Table 2-21).
const PES_LENGTH_FIELD_END: usize = 6;
/// Hard cap on one PID's accumulated [`TrackState::Probing`]/
/// [`TrackState::Parked`] backlog (issue B8, media plane step 2 fix wave 3).
/// A PMT-listed codec PID whose parameter sets never arrive (a broken
/// encoder, not malice — e.g. an H.264 ES that never carries SPS/PPS) leaves
/// that PID `Probing` forever, growing `backlog` without bound; worse,
/// [`StreamingTsDemux::try_promote_ready`] `break`s at the first `Probing`
/// PID it finds, so a later-ranked PID that *has* resolved (`Parked`)
/// accumulates its own backlog as collateral for as long as the earlier PID
/// never resolves. Tracked incrementally in
/// [`StreamState::backlog_bytes`] (never re-walked per push, matching
/// [`TsDemuxLimits::max_unattributed_bytes`]'s own running-total convention). On overflow —
/// whether `Probing` or `Parked` — [`advance_track`] abandons the PID
/// ([`TrackState::Abandoned`]: permanently resolved without ever promoting to
/// `Live`, backlog dropped to free the memory), the same conclusion
/// [`StreamingTsDemux::finish`] already reaches for a probe that never
/// resolves, just reached early via the byte cap instead of end-of-input; a
/// [`DemuxEvent::Discontinuity`] is raised so the loss is visible, and
/// `try_promote_ready` continues past it, unblocking any later-ranked PID.
/// The value the in-crate tests run [`TsDemuxLimits::max_probe_backlog_bytes`]
/// with.
#[cfg(test)]
const MAX_PROBE_BACKLOG_BYTES: usize = 4 * 1024 * 1024;

/// A head is stepped over once the bytes this criterion counts reach the
/// per-PID backlog bound divided by this: half, so the step-over always
/// happens while the parked tracks are still intact.
const HEAD_STEP_OVER_DIVISOR: usize = 2;

/// The pre-#4809 per-PID backlog: the Device, Server and Headend
/// [`TsDemuxLimits::max_step_over_bytes`] presets.
const STEP_OVER_HORIZON_BYTES: usize = 4 * crate::units::BYTES_PER_MIB;

// ── stream_type → codec (ISO/IEC 13818-1 Table 2-34 + ETSI TS 101 154) ──────

/// MPEG-2 video (ITU-T H.262 / ISO/IEC 13818-2) — ISO/IEC 13818-1 Table 2-34.
pub(crate) const STREAM_TYPE_MPEG2_VIDEO: u8 = 0x02;
/// MPEG-1 audio (ISO/IEC 11172-3) — ISO/IEC 13818-1 Table 2-34.
const STREAM_TYPE_MPEG1_AUDIO: u8 = 0x03;
/// MPEG-2 audio (ISO/IEC 13818-3, LSF) — ISO/IEC 13818-1 Table 2-34.
const STREAM_TYPE_MPEG2_AUDIO: u8 = 0x04;
/// PES private data (ISO/IEC 13818-1 Table 2-34) — DVB's standard carriage
/// for AC-3/E-AC-3/DTS audio, subtitles, teletext, SMPTE 2038, etc., all
/// disambiguated by the ES_info descriptor loop, not the `stream_type` byte
/// itself (issue #641).
const STREAM_TYPE_PES_PRIVATE: u8 = 0x06;
/// ISO/IEC 13818-7 AAC in ADTS — ISO/IEC 13818-1 Table 2-34.
const STREAM_TYPE_AAC_ADTS: u8 = 0x0F;
/// Metadata in PES packets (ISO/IEC 13818-1 Table 2-34) — the other
/// descriptor-disambiguated `stream_type`, per [`STREAM_TYPE_PES_PRIVATE`].
const STREAM_TYPE_METADATA_PES: u8 = 0x15;
/// AVC (H.264) video — ISO/IEC 13818-1 Table 2-34.
const STREAM_TYPE_AVC: u8 = 0x1B;
/// HEVC (H.265) video — ISO/IEC 13818-1 Table 2-34.
const STREAM_TYPE_HEVC: u8 = 0x24;
/// MPEG-H 3D Audio main stream (MHAS, ISO/IEC 23008-3) — ISO/IEC 13818-1
/// Table 2-34 / ETSI TS 101 154 §6.8 (issue #579). §6.8 additionally allows
/// `0x2E` for an auxiliary (non-main) multi-stream MPEG-H component
/// (§6.8.7) — out of scope here; only the single/main-stream `0x2D` is
/// recognised.
const STREAM_TYPE_MPEGH: u8 = 0x2D;
/// VVC video stream or VVC temporal video sub-bitstream — ISO/IEC 13818-1
/// Table 2-34, clause 2.23.1.
const STREAM_TYPE_VVC: u8 = 0x33;
/// AC-3 (ATSC/DVB user-private) — ETSI TS 101 154 §G.
const STREAM_TYPE_AC3: u8 = 0x81;
/// DTS (user-private) — ETSI TS 101 154 §G.
const STREAM_TYPE_DTS_82: u8 = 0x82;
/// DTS-HD (user-private) — ETSI TS 101 154 §G.
const STREAM_TYPE_DTS_85: u8 = 0x85;
/// E-AC-3 (user-private) — ETSI TS 101 154 §G.
const STREAM_TYPE_EAC3: u8 = 0x87;
/// DTS (user-private) — ETSI TS 101 154 §G.
const STREAM_TYPE_DTS_8A: u8 = 0x8A;
/// AC-3 descriptor tag (ETSI EN 300 468 Annex D, issue #641).
const DESC_TAG_AC3: u8 = 0x6A;
/// Enhanced AC-3 (E-AC-3) descriptor tag (ETSI EN 300 468 Annex D).
const DESC_TAG_ENHANCED_AC3: u8 = 0x7A;
/// `extension_descriptor` tag (ETSI EN 300 468 §6.2.16) — the AC-4 descriptor is
/// one of its `descriptor_tag_extension` values.
const DESC_TAG_DVB_EXTENSION: u8 = 0x7F;
/// `descriptor_tag_extension` of the AC-4 descriptor (ETSI EN 300 468 Table 109).
const DESC_EXT_TAG_AC4: u8 = 0x15;
/// `ChannelCount` written for an AC-4 track: the sample entry's value "shall be
/// ignored on decoding" (ETSI TS 103 190-1 Table E.2 note 2) and the in-band
/// configuration does not state it.
const AC4_CHANNEL_COUNT_UNSPECIFIED: u16 = 2;
/// DTS descriptor tag (ETSI EN 300 468 Annex G, Table G.1).
const DESC_TAG_DTS: u8 = 0x7B;
// ── Section-carried stream_types (ISO/IEC 13818-1 Table 2-34) — issue #576 ──
//
// These stream_types carry PSI/private *sections* directly on their PID, not
// PES packets: PES-reassembling them silently yields nothing (no PES start
// code is ever present), so `data_carriage` routes them to a
// [`mpeg_ts::ts::SectionReassembler`] instead.

/// ISO/IEC 13818-1 `private_sections` carried directly (not in PES packets).
const STREAM_TYPE_PRIVATE_SECTIONS: u8 = 0x05;
/// ISO/IEC 13818-6 DSM-CC Type A (Multiprotocol Encapsulation), sectioned.
const STREAM_TYPE_DSMCC_TYPE_A: u8 = 0x0A;
/// ISO/IEC 13818-6 DSM-CC Type B (Type B), sectioned.
const STREAM_TYPE_DSMCC_TYPE_B: u8 = 0x0B;
/// ISO/IEC 13818-6 DSM-CC Type C (data or object carousel), sectioned.
const STREAM_TYPE_DSMCC_TYPE_C: u8 = 0x0C;
/// ISO/IEC 13818-6 DSM-CC Type D, sectioned.
const STREAM_TYPE_DSMCC_TYPE_D: u8 = 0x0D;
/// ISO/IEC 13818-6 DSM-CC synchronized download protocol, sectioned.
const STREAM_TYPE_DSMCC_SYNC_DOWNLOAD: u8 = 0x14;
/// SCTE-35 / ANSI-scoped applications (splice information table), sectioned.
const STREAM_TYPE_SCTE35: u8 = 0x86;

// ── Codec-config recovery constants ─────────────────────────────────────────

/// `esds` `objectTypeIndication` for MPEG-2 Main Visual (ISO/IEC 14496-1 Table 5).
/// `pub(crate)`: also used by `ps_demux` (C6, #1009) to build the same `esds`.
pub(crate) const OTI_MPEG2_VIDEO_MAIN: u8 = 0x61;
/// `esds` `streamType` for a VisualStream (ISO/IEC 14496-1 Table 6).
/// `pub(crate)`: also used by `ps_demux` (C6, #1009).
pub(crate) const STREAM_TYPE_VISUAL: u8 = 0x04;

/// The `esds` an MPEG-2 video track carries: the MPEG-2 Main Visual object
/// type (ISO/IEC 14496-1 Table 5) and a VisualStream (Table 6), with the
/// predefined SL config. One definition shared by the TS and PS demuxers.
pub(crate) fn mpeg2_video_esds() -> EsdsBox {
    EsdsBox::for_stream(
        ESDS_VIDEO_ES_ID,
        OTI_MPEG2_VIDEO_MAIN,
        STREAM_TYPE_VISUAL,
        0,
        0,
        None,
    )
}
/// `esds` `ES_ID` assigned to the single video elementary stream.
/// `pub(crate)`: also used by `ps_demux` (C6, #1009).
pub(crate) const ESDS_VIDEO_ES_ID: u16 = 2;

/// `MHADecoderConfigurationRecord.reference_channel_layout` placeholder for
/// TS carriage: the real CICP `ChannelConfiguration` is a field *inside* the
/// opaque `mpegh3daConfig()` bitstream (ISO/IEC 23008-3 §5, paid) that this
/// crate does not decode (config passthrough only — issue #579 scope), and
/// MPEG-2 TS carries no equivalent systems-layer field for it (unlike the
/// ISOBMFF `mhaC` box, whose `referenceChannelLayout` byte is authored
/// out-of-band by the muxer). `0` marks "not derived", mirroring this file's
/// existing `HVCC_*_UNSPEC` placeholders for fields it likewise cannot
/// recover from the elementary stream alone.
const MPEGH_REFERENCE_CHANNEL_LAYOUT_UNSPECIFIED: u8 = 0;
/// `CodecConfig::MpegH.channel_count` placeholder — same rationale as
/// [`MPEGH_REFERENCE_CHANNEL_LAYOUT_UNSPECIFIED`]: MPEG-2 TS carriage (PMT
/// `stream_type`/`MPEG-H_3dAudio_descriptor`) signals no channel count.
const MPEGH_CHANNEL_COUNT_UNSPECIFIED: u16 = 0;
/// `CodecConfig::MpegH.sample_rate` placeholder — same rationale. Samples
/// are still timed correctly: [`LiveKind::MpegH`] anchors durations on the
/// 90 kHz TS clock ([`VIDEO_TIMESCALE`]) rather than an audio sample count,
/// so an unknown `sample_rate` here never affects timing.
const MPEGH_SAMPLE_RATE_UNSPECIFIED: u32 = 0;
/// Largest `mpegh3daConfig()` the `mhaC` record can carry: its
/// `mpegh3daConfigLength` field is `unsigned int(16)` (ISO/IEC 23008-3 §20, `MHADecoderConfigurationRecord`).
/// A damaged MHAS packet may claim a longer payload; it is not a config
/// (issue #1171).
const MPEGH_CONFIG_LEN_MAX: usize = u16::MAX as usize;
/// Video media timescale (90 kHz — the TS/PES timestamp clock).
const VIDEO_TIMESCALE: Timescale = broadcast_core::timescale!(crate::rtp::VIDEO_CLOCK_RATE);
/// Samples per AAC access unit (ISO/IEC 14496-3 — one frame = 1024 samples).
const AAC_SAMPLES_PER_FRAME: u32 = 1024;

/// Largest observed inter-access-unit step (90 kHz ticks) still believed to be
/// a frame period when interpolating an unstamped PES (§2.4.2.6, r04-W48) and
/// when lifting a decode timeline at a signalled discontinuity.
///
/// One second on the 90 kHz clock. The earlier value was ten seconds, which is
/// far too loose: an 8-second forward splice is not this stream's cadence, yet
/// it sat inside the window and became *the* frame period for every unstamped
/// access unit that followed (r04-W48/W50 review). No real frame rate is below
/// 1 fps, so a second is a generous ceiling that still excludes every gap,
/// splice and clock jump this is meant to reject.
const MAX_FRAME_PERIOD_TICKS: u64 = VIDEO_TIMESCALE.get() as u64;

/// How many recent inter-access-unit steps
/// [`StreamState::recent_steps`] keeps for the median estimate. Five is the
/// smallest window in which a single outlier (one late access unit) cannot
/// dominate the middle value.
const FRAME_PERIOD_WINDOW: usize = 5;

/// Divisor that indexes the middle element of a sorted window.
const MEDIAN_INDEX_DIVISOR: usize = 2;

/// Fixed-size window of plausible inter-access-unit steps: insertion drops
/// the oldest in place, and the median sorts a stack copy rather than cloning
/// and sorting a heap Vec on every stamped access unit.
#[derive(Debug, Clone)]
struct FramePeriodWindow {
    slots: [u64; FRAME_PERIOD_WINDOW],
    len: usize,
}

impl FramePeriodWindow {
    fn new() -> Self {
        Self {
            slots: [0; FRAME_PERIOD_WINDOW],
            len: 0,
        }
    }

    fn clear(&mut self) {
        self.len = 0;
    }

    fn push(&mut self, period: u64) {
        if self.len == FRAME_PERIOD_WINDOW {
            self.slots.copy_within(1.., 0);
            self.len -= 1;
        }
        self.slots[self.len] = period;
        self.len += 1;
    }

    fn median(&self) -> u64 {
        let mut sorted = [0u64; FRAME_PERIOD_WINDOW];
        sorted[..self.len].copy_from_slice(&self.slots[..self.len]);
        sorted[..self.len].sort_unstable();
        sorted[self.len / MEDIAN_INDEX_DIVISOR]
    }

    #[cfg(test)]
    fn contains(&self, value: u64) -> bool {
        self.slots[..self.len].contains(&value)
    }
}

/// Codec class recovered from a PMT `stream_type` (used to pick the sample /
/// config-recovery path). Data-carrying dispatch discriminant, not a spec label
/// enum — hence no `name()`/`Display` (see `workspace-guards/tests/guards/label.rs` policy).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Codec {
    H264,
    Hevc,
    /// H.266/VVC (stream_type 0x33, ISO/IEC 13818-1 clause 2.23).
    Vvc,
    Mpeg2Video,
    /// MPEG-1/2 audio; the bool is `true` for MPEG-2 audio (stream_type 0x04,
    /// OTI 0x69), `false` for MPEG-1 audio (stream_type 0x03, OTI 0x6B).
    MpegAudio(bool),
    Aac,
    Ac3,
    Eac3,
    Dts,
    /// MPEG-H 3D Audio main stream, MHAS-formatted (issue #579) — see
    /// [`isobmff::mpegh`].
    MpegH,
    /// AC-4 in AC-4 sync frames, `stream_type` 0x06 with an AC-4 descriptor
    /// that carries the `ac4_dsi` (ETSI TS 101 154 §6.6/§6.7, EN 300 468 §D.7).
    Ac4,
    /// Opaque data stream (issue #557/#576): any `stream_type` this demuxer
    /// does not decode to a typed codec — carried losslessly instead of
    /// dropped. The field is the PMT `stream_type` itself, carried through
    /// into [`CodecConfig::Data`]; [`data_carriage`] classifies it as PES- or
    /// section-carried.
    Data(u8),
}

impl Codec {
    /// Map a PMT `stream_type` to a [`Codec`] — a decoded codec when this
    /// demuxer understands it, else an opaque [`Codec::Data`] carrying the
    /// `stream_type` verbatim (issue #576: every PMT-listed elementary stream
    /// gets a track, never silently dropped). ISO/IEC 13818-1 Table 2-34.
    fn from_stream_type(stream_type: u8) -> Self {
        match stream_type {
            STREAM_TYPE_MPEG2_VIDEO => Codec::Mpeg2Video,
            STREAM_TYPE_MPEG1_AUDIO => Codec::MpegAudio(false),
            STREAM_TYPE_MPEG2_AUDIO => Codec::MpegAudio(true),
            STREAM_TYPE_AVC => Codec::H264,
            STREAM_TYPE_HEVC => Codec::Hevc,
            STREAM_TYPE_VVC => Codec::Vvc,
            STREAM_TYPE_AAC_ADTS => Codec::Aac,
            STREAM_TYPE_AC3 => Codec::Ac3,
            STREAM_TYPE_EAC3 => Codec::Eac3,
            STREAM_TYPE_DTS_82 | STREAM_TYPE_DTS_85 | STREAM_TYPE_DTS_8A => Codec::Dts,
            STREAM_TYPE_MPEGH => Codec::MpegH,
            _ => Codec::Data(stream_type),
        }
    }

    /// Refine a [`Codec::Data`] classification for `stream_type` `0x06`/`0x15`
    /// (DVB's descriptor-disambiguated PES private data / metadata carriage)
    /// by consulting the ES_info descriptor loop, per ETSI EN 300 468: an
    /// AC-3 (`0x6A`), enhanced AC-3 (`0x7A`), or DTS (`0x7B`) descriptor
    /// reclassifies the stream to the matching audio codec instead of opaque
    /// data (issue #641). Any other `stream_type`, or a `0x06`/`0x15` stream
    /// with none of those descriptors (e.g. DVB subtitles/teletext), is
    /// returned unchanged.
    fn refine_with_descriptors(self, stream_type: u8, descriptors: &[u8]) -> Self {
        if !matches!(
            stream_type,
            STREAM_TYPE_PES_PRIVATE | STREAM_TYPE_METADATA_PES
        ) {
            return self;
        }
        if stream_type == STREAM_TYPE_PES_PRIVATE
            && DoviVideoStreamDescriptor::is_registered(descriptors)
            && let Some(d) = DoviVideoStreamDescriptor::find(descriptors)
            && d.bl_present
            && crate::dovi_config::record_from_descriptor(&d).is_hevc_profile()
        {
            return Codec::Hevc;
        }
        let tags = RawDescriptorLoop::new(descriptors)
            .entries()
            .map_while(|entry| match entry {
                Ok(entry) => Some(entry.tag),
                Err(mpeg_ts::Error::DescriptorBodyTruncated { tag, .. }) => Some(tag),
                Err(_) => None,
            });
        if stream_type == STREAM_TYPE_PES_PRIVATE && ac4_dsi_from_descriptors(descriptors).is_some()
        {
            return Codec::Ac4;
        }
        for tag in tags {
            match tag {
                DESC_TAG_AC3 => return Codec::Ac3,
                DESC_TAG_ENHANCED_AC3 => return Codec::Eac3,
                DESC_TAG_DTS => return Codec::Dts,
                _ => {}
            }
        }
        self
    }
}

/// The `ac4_dsi()` an AC-4 descriptor carries as its `ac4_toc` run (ETSI EN 300
/// 468 §D.7), when the loop holds one whose leading fields give a usable frame
/// rate (ETSI TS 103 190-1 Table E.1).
fn ac4_dsi_from_descriptors(descriptors: &[u8]) -> Option<Vec<u8>> {
    RawDescriptorLoop::new(descriptors)
        .entries()
        .filter_map(core::result::Result::ok)
        .filter(|entry| entry.tag == DESC_TAG_DVB_EXTENSION)
        .find_map(|entry| {
            let (&ext, selector) = entry.body.split_first()?;
            if ext != DESC_EXT_TAG_AC4 {
                return None;
            }
            let body =
                <dvb_si::descriptors::extension::Ac4 as broadcast_core::Parse>::parse(selector)
                    .ok()?;
            let dsi = body.toc?;
            Ac4FrameTiming::from_dsi(dsi).ok()?;
            Some(dsi.to_vec())
        })
}

/// Classify a [`Codec::Data`] `stream_type` as PES- or section-carried
/// (ISO/IEC 13818-1 §2.4.4.9 / Table 2-34) — see [`DataCarriage`]. A fixed set
/// of `stream_type`s carry PSI/private sections directly; every other
/// `stream_type` (the historical 0x06/0x15 carriage, plus any unrecognised
/// value) is PES-packetised.
fn data_carriage(stream_type: u8) -> DataCarriage {
    match stream_type {
        STREAM_TYPE_PRIVATE_SECTIONS
        | STREAM_TYPE_DSMCC_TYPE_A
        | STREAM_TYPE_DSMCC_TYPE_B
        | STREAM_TYPE_DSMCC_TYPE_C
        | STREAM_TYPE_DSMCC_TYPE_D
        | STREAM_TYPE_DSMCC_SYNC_DOWNLOAD
        | STREAM_TYPE_SCTE35 => DataCarriage::Sections,
        _ => DataCarriage::Pes,
    }
}

/// Extend a running unwrapped timestamp by the delta to the next raw 33-bit
/// value, correcting for a single 90 kHz wrap in either direction (§2.4.3.7).
///
/// Thin alias for [`broadcast_common::clock33::unwrap_delta`] — see that
/// function's doc comment for why the wrap correction must be bidirectional
/// (a forward-only epoch counter gets a backward-reorder-across-origin case
/// wrong). Kept as a local `fn` (rather than calling the shared function
/// directly at each call site) only so [`WrapState::push`] below reads the
/// same as it always has.
fn unwrap_ts(prev_unwrapped: i128, prev_raw: u64, raw: u64) -> i128 {
    broadcast_common::clock33::unwrap_delta(prev_unwrapped, prev_raw, raw)
}

/// The unrolled PTS of a pair whose DTS unrolled to `dts_uw`: the wrap-correct
/// signed distance from the raw DTS (ISO/IEC 13818-1 §2.4.3.7), so a pair
/// straddling 2^33 stays on the DTS's timeline instead of a modulus away.
fn pts_on_dts(dts_uw: i128, raw_dts: u64, raw_pts: u64) -> i128 {
    dts_uw + i128::from(broadcast_common::clock33::signed_distance(raw_dts, raw_pts))
}

/// Rescale an unwrapped 90 kHz PES-clock timestamp (ISO/IEC 13818-1 §2.4.3.7)
/// into a track's own media timescale, floored (i128 math so a full 33-bit
/// anchor cannot overflow).
///
/// A **negative** unwrapped anchor is preserved, not clamped to zero. It is a
/// legitimate value: reordering (or a capture that starts mid-GOP) across the
/// 2^33 wrap boundary unwraps to a small negative absolute time, and every
/// other track kind already carries that through to `Sample::dts` verbatim —
/// clamping it only for audio (as this used to, via `.max(0) as u128`)
/// fabricated `dts = 0` for the audio track alone and desynced it from the
/// video it was muxed against.
///
/// The PES clock is always 90 kHz, but an audio track's IR timescale is its
/// **sample rate** (`TrackSpec::timescale`), and since media plane step 2c
/// `Sample::dts`/`Sample::pts` are defined to be in that track timescale — the
/// same unit as `Sample::duration`. Storing the raw 90 kHz value for an audio
/// track would make `dts` deltas (e.g. 2089) disagree with `duration` (1024
/// AAC samples), which is exactly the quantity every downstream consumer
/// (RTP packetisation, segmentation, `tfdt`) reads. For a 90 kHz track (video,
/// opaque `Data`) this is the identity.
fn rescale_to_track(anchor_90k: i128, timescale: broadcast_core::timescale::Timescale) -> i64 {
    to_ticks(rescale(
        anchor_90k,
        VIDEO_TIMESCALE,
        timescale,
        Rounding::Floor,
    ))
}

/// Counts one byte-offset probe of a codec-config sync scanner
/// ([`find_sync`]).
///
/// Test-only instrumentation for the r04-W47 complexity bound: the codec probes
/// must scan the *newest* access unit only, so the total probes a demux spends
/// on a never-resolving PID must stay proportional to the input length, not to
/// its square. The counter is read by
/// `probe_sync_scan_work_is_linear_in_the_input_not_quadratic`, which asserts
/// the bound, and is incremented where the scan really looks at a byte (the
/// frame walk reports every offset it examines) rather than re-derived by the
/// test, so the number it measures is the work the demux really did.
/// Per-thread because the crate's own test suite runs in parallel: a
/// process-wide counter would be summed across unrelated tests, so the bound
/// would measure other tests' demux work instead of this one's.
///
/// Compiled only for the test build — the crate is `no_std`, where
/// `thread_local!` is not available, and nothing outside a test reads it.
#[cfg(test)]
mod probe_counter {
    thread_local! {
        static SYNC_PROBES: core::cell::Cell<u64> = const { core::cell::Cell::new(0) };
        static PROMOTE_VISITS: core::cell::Cell<u64> = const { core::cell::Cell::new(0) };
    }

    pub(super) fn record_promote_visit() {
        PROMOTE_VISITS.with(|c| c.set(c.get().wrapping_add(1)));
    }

    pub(super) fn promote_visits() -> u64 {
        PROMOTE_VISITS.with(|c| c.get())
    }

    pub(super) fn record() {
        SYNC_PROBES.with(|c| c.set(c.get().wrapping_add(1)));
    }

    pub(super) fn read() -> u64 {
        SYNC_PROBES.with(|c| c.get())
    }
}

/// Record one PID visited by [`StreamingTsDemux::try_promote_ready`] or by the
/// parked-bytes sum it takes, so a per-packet cost that grows with the number
/// of unresolved PIDs is measurable.
#[cfg(test)]
fn record_promote_visit() {
    probe_counter::record_promote_visit();
}

/// Non-test build: nothing to record.
#[cfg(not(test))]
#[inline(always)]
fn record_promote_visit() {}

/// Record one pass of a codec-config probe over an access unit.
///
/// The H.264/HEVC probes have no byte-by-byte *sync* scan — they walk the
/// access unit's NAL units with [`iter_annexb_nals`], which itself scans for
/// start codes — so a counted frame walk does not see them. This counter does,
/// making the "scan only the newest access unit" bound measurable for every
/// probe kind (r04-W47 review).
#[cfg(test)]
fn record_probe_pass() {
    probe_counter::record();
}

/// Non-test build: nothing to record.
#[cfg(not(test))]
#[inline(always)]
fn record_probe_pass() {}

/// Read this thread's probe total (see [`probe_counter`]).
#[cfg(test)]
fn sync_probes() -> u64 {
    probe_counter::read()
}

/// The header walk one codec-config probe runs over `data`, every byte the
/// walk examines counted by [`probe_counter`] (the bytes it skips and the
/// header it reads), so a rescan of an accumulated backlog shows up
/// immediately rather than being absorbed by a per-pass count.
#[cfg(test)]
fn counted_scan<T>(_data: &[u8], walk: impl FnOnce(&mut FrameScan<'_>) -> T) -> T {
    let mut count = || {
        probe_counter::record();
        core::ops::ControlFlow::Continue(())
    };
    walk(&mut FrameScan::from_probe(&mut count))
}

/// Non-test build: the walk runs unchanged, its probes going nowhere.
#[cfg(not(test))]
#[inline(always)]
fn counted_scan<T>(_data: &[u8], walk: impl FnOnce(&mut FrameScan<'_>) -> T) -> T {
    walk(&mut FrameScan::new())
}

/// Upper bound, in bytes, on one per-PID audio carry buffer (issue #1160).
///
/// A carry only ever holds the *unfinished tail of one frame* — strictly fewer
/// bytes than that frame's own length, or a header prefix — so it is bounded by
/// the largest frame any of the framings can declare: DTS core's 14-bit
/// `FSIZE` (`FSIZE + 1` <= 16384, ETSI TS 102 114 Table 5-1), which exceeds the
/// 13-bit ADTS `aac_frame_length` (max 8191, ISO/IEC 13818-7 §6.2), E-AC-3's
/// 11-bit `frmsiz` of 16-bit words (4096) and AC-3's 3840 (Table 4.13), and the
/// MPEG audio maximum (1729, Layer II at 384 kbit/s / 32 kHz, ISO/IEC 11172-3
/// §2.4.2.3). A tail that somehow exceeds it is discarded rather than held, so
/// hostile input can never grow this buffer.
const AUDIO_CARRY_MAX_BYTES: usize = 16_384;

/// Largest AC-4 sync frame: the 24-bit `frame_size` of the extended form (ETSI
/// TS 103 190-1 Annex G.3, transcribed in
/// `private/specs-verified/mpeg/transmux/codec/ac4-dac4.md`) plus the sync
/// word, the 16-bit size field, the 24-bit extension and the `crc_word`.
/// AC-4 is the one framing here whose frames are not bounded by
/// [`AUDIO_CARRY_MAX_BYTES`].
const AC4_CARRY_MAX_BYTES: usize = 0x00FF_FFFF + 2 + 2 + 3 + 2;

/// The most one audio PID's carry may hold for `kind`.
fn audio_carry_limit(kind: &AudioKind) -> usize {
    match kind {
        AudioKind::Ac4 { .. } => AC4_CARRY_MAX_BYTES,
        _ => AUDIO_CARRY_MAX_BYTES,
    }
}

/// A long-form PSI section's `current_next_indicator` (§2.4.4.1, byte 5 bit 0):
/// `true` when the table is applicable now, `false` for a not-yet-applicable
/// "next" table. Only ever called on a section that already cleared
/// [`mpeg_ts::section::crc_ok`], which guarantees byte 5 exists.
fn section_current_next(section: &[u8]) -> bool {
    section
        .get(CURRENT_NEXT_INDICATOR_OFFSET)
        .is_some_and(|b| b & CURRENT_NEXT_INDICATOR_BIT != 0)
}

// ── Streaming core (issue #555) ─────────────────────────────────────────────

/// One buffered access unit awaiting codec-config recovery, held until the
/// owning [`ConfigProbe`] finds enough header data to build a [`CodecConfig`]
/// (mirrors the old whole-file `find_map` scans this replaces, just applied
/// incrementally — see the module docs' bounded-memory note).
struct BufferedAu {
    data: bytes::Bytes,
    pts_uw: i128,
    dts_uw: i128,
    /// How `dts_uw` was obtained; a timeline break needs two wire
    /// observations consistent with the program clock.
    dts_source: DtsSource,
    /// Input byte offset of the PES packet the access unit arrived in.
    pes_offset: u64,
    /// Whether the access unit lost bytes and is delivered flagged.
    damaged: bool,
}

/// What holding one access unit costs against a probe backlog bound: its bytes
/// plus the entry that carries them, so many tiny units cannot hide behind a
/// byte count that ignores what they are held in.
fn held_cost(data: &bytes::Bytes) -> usize {
    data.len()
        .saturating_add(core::mem::size_of::<BufferedAu>())
}

/// `data` as a backlog holds it: a view smaller than one TS payload is copied
/// out, so it does not keep the whole PES buffer it was cut from alive.
fn retained_view(data: &bytes::Bytes) -> bytes::Bytes {
    if data.len() < TS_MAX_PAYLOAD_BYTES {
        bytes::Bytes::copy_from_slice(data)
    } else {
        data.clone()
    }
}

/// A payload held for a PID no PMT has claimed yet, with what the transport
/// layer established about its packet.
struct PendingPacket {
    pusi: bool,
    scrambled: bool,
    gap: bool,
    index: u64,
    payload: Vec<u8>,
}

/// One payload-bearing TS packet of an elementary-stream PID, with what the
/// transport layer established about it.
struct EsPacket<'a> {
    pusi: bool,
    scrambled: bool,
    cc_verdict: CcVerdict,
    index: u64,
    payload: &'a [u8],
}

impl PendingPacket {
    /// What holding this packet costs against
    /// [`TsDemuxLimits::max_unattributed_bytes`]: its bytes plus the queue
    /// slots that carry it.
    fn cost(&self) -> usize {
        Self::cost_of(self.payload.len())
    }

    /// [`Self::cost`] of a packet carrying `payload_len` bytes.
    fn cost_of(payload_len: usize) -> usize {
        payload_len
            .saturating_add(core::mem::size_of::<Self>())
            .saturating_add(core::mem::size_of::<u16>())
    }
}

/// The sections of the PAT version in flight, by `section_number`.
#[derive(Default)]
struct PatReceiving {
    version: Option<u8>,
    last: u8,
    sections: BTreeMap<u8, Vec<Pid>>,
}

/// The duration a sample states when the true span does not fit its 32-bit
/// field: every bit set, the largest the field holds.
const SATURATED_SAMPLE_DURATION: u32 = !0;

/// Per-PID state accumulated while scanning access units for the codec
/// config. The moment enough header data is seen, [`finalize_probe`] returns
/// the finished [`CodecConfig`] and the owning [`TrackState`] moves to
/// `Parked` (backlog carried over as-is, still accumulating — see
/// [`TrackState`]). A live track whose in-band config header later changes is
/// re-probed through the same function (r04-W51).
enum ConfigProbe {
    H264 {
        sps: Option<Vec<u8>>,
        pps: Option<Vec<u8>>,
    },
    Hevc {
        vps: Option<Vec<u8>>,
        sps: Option<Vec<u8>>,
        pps: Option<Vec<u8>>,
        hdr_sei: Vec<Vec<u8>>,
    },
    Vvc {
        vps: Option<Vec<u8>>,
        sps: Option<Vec<u8>>,
        pps: Option<Vec<u8>>,
    },
    Mpeg2Video,
    MpegAudio {
        is_mpeg2: bool,
    },
    Aac,
    Ac3,
    Eac3,
    /// DTS core substream (issue #560): resolves from the first frame whose
    /// header parses — see [`broadcast_bitstream::dts_core::DtsCoreFrameInfo`].
    Dts,
    /// MPEG-H 3D Audio (issue #579): resolves from the first access unit
    /// whose MHAS packets contain a `PACTYP_MPEGH3DACFG` — see
    /// [`broadcast_bitstream::mhas::find_mpegh3da_config`].
    MpegH,
    /// AC-4: the configuration is the `ac4_dsi` the PMT's AC-4 descriptor
    /// carries, so it resolves on the first access unit.
    Ac4,
    /// Opaque PES data (#557): the config (`stream_type` + descriptors) is
    /// already fully known from the PMT, so this probe finalizes on the very
    /// first access unit — no header scan needed.
    Data,
}

fn initial_probe(codec: Codec) -> ConfigProbe {
    match codec {
        Codec::H264 => ConfigProbe::H264 {
            sps: None,
            pps: None,
        },
        Codec::Hevc => ConfigProbe::Hevc {
            vps: None,
            sps: None,
            pps: None,
            hdr_sei: Vec::new(),
        },
        Codec::Vvc => ConfigProbe::Vvc {
            vps: None,
            sps: None,
            pps: None,
        },
        Codec::Mpeg2Video => ConfigProbe::Mpeg2Video,
        Codec::MpegAudio(is_mpeg2) => ConfigProbe::MpegAudio { is_mpeg2 },
        Codec::Aac => ConfigProbe::Aac,
        Codec::Ac3 => ConfigProbe::Ac3,
        Codec::Eac3 => ConfigProbe::Eac3,
        Codec::Dts => ConfigProbe::Dts,
        Codec::MpegH => ConfigProbe::MpegH,
        Codec::Ac4 => ConfigProbe::Ac4,
        Codec::Data(_) => ConfigProbe::Data,
    }
}

/// Video codec family for a [`LiveKind::Video`] track — selects the sample
/// byte transform (Annex B → length-prefixed, or raw ES bytes for MPEG-2) and
/// the keyframe classification.
#[derive(Clone, Copy, PartialEq, Eq)]
enum VideoCodec {
    H264,
    Hevc,
    Vvc,
    Mpeg2,
}

/// Split-frame family for a [`LiveKind::Audio`] track — a PES access unit may
/// carry more than one coded frame (issue #556); each is emitted immediately
/// with its intrinsic duration (no lookahead needed, unlike video/data).
enum AudioKind {
    Aac,
    Ac3,
    Eac3,
    Dts,
    MpegAudio {
        samples_per_frame: u32,
    },
    /// AC-4 sync frames; every frame lasts `sample_delta` ticks of the track
    /// timescale (ETSI TS 103 190-1 Table E.1).
    Ac4 {
        sample_delta: u32,
    },
}

/// Frame-exact dts/pts accumulator for a live [`LiveKind::Audio`] track
/// (issue B5, media plane step-2 fix wave 1).
///
/// An AAC/AC-3/E-AC-3/DTS/MPEG-audio frame's duration is *exact* in the
/// track's own timescale (e.g. always 1024 samples for an AAC frame), but the
/// 90 kHz PES clock every access unit is stamped with (ISO/IEC 13818-1
/// §2.4.3.7) is a lossy representation of that same instant — 90000 does not
/// evenly divide a typical audio sample rate — so re-deriving the track-tick
/// anchor from the wire clock on *every* access unit (via
/// [`rescale_to_track`]) injects up to ±1 track tick of jitter at every PES
/// boundary, even though the intrinsic per-frame durations within one access
/// unit are exact. The fix: anchor once from the first access unit, then
/// advance the running cursor purely by the accumulated intrinsic durations;
/// only re-anchor — and only then, signal a [`DemuxEvent::Discontinuity`] —
/// when the wire clock drifts from the predicted position by more than
/// [`audio_discontinuity_threshold_90k`], a genuine gap (splice, encoder
/// restart), never the sub-tick rounding noise the old per-AU rescale
/// mistook for one.
#[derive(Default)]
struct AudioAnchor {
    seed: Option<AudioAnchorSeed>,
    /// Track ticks per intrinsic audio sample, `0` meaning `1`: `2` for an
    /// explicitly signalled HE-AAC track, whose media timescale is the SBR
    /// output rate while the ADTS frame spans 1024 core-rate samples.
    duration_scale: u32,
    /// Per-PID cross-PES carry (issue #1160): the unfinished tail of the last
    /// frame of the previous PES payload — bytes that begin a valid frame
    /// header (or a 1..`HEADER_LEN` byte prefix of one) but run past that
    /// payload. Prepended to the next PES payload of the *same* PID by
    /// [`emit_audio_au`], for every audio family (MPEG audio, ADTS, AC-3,
    /// E-AC-3, DTS core). Strictly bounded by [`audio_carry_limit`]; empty
    /// after a continuity gap, a dropped PES, a codec-config change or a
    /// re-anchor ([`clear_audio_carry`]); a dangling tail at end of stream is
    /// simply never emitted.
    carry: Vec<u8>,
    /// E-AC-3 with dependent substreams (issue #1186): hold the *final* whole
    /// access unit of each PES back in `carry` instead of emitting it, because
    /// a dependent substream that belongs to it may begin the next PES
    /// (ETSI TS 102 366 §E.1.3.1.2: dependent substreams follow their
    /// independent substream). Set from the track's `dec3` before each
    /// access unit; released with the next PES, or by `finish()`.
    hold_final_au: bool,
    /// The wire stamps of the PES that last set `carry`, for a held access
    /// unit emitted by `finish()` (no later PES supplies one).
    carry_provenance: Option<Provenance>,
}

#[derive(Clone, Copy)]
struct AudioAnchorSeed {
    /// Track-tick cursor for the *next* frame's dts.
    next_dts: i64,
    /// Track-tick cursor for the *next* frame's pts.
    next_pts: i64,
    /// The unwrapped 90 kHz dts this anchor was last (re-)established from —
    /// used only to predict where the wire clock should land next (drift
    /// detection), never to re-derive a per-frame dts/pts.
    anchor_dts_uw: i128,
    /// The unwrapped 90 kHz pts this anchor was last (re-)established from.
    anchor_pts_uw: i128,
    /// Track ticks advanced since `anchor_dts_uw`/`anchor_pts_uw` were set.
    ticks_since_anchor: i64,
}

/// Audio dts/pts re-anchor threshold, in milliseconds of 90 kHz clock —
/// see [`audio_discontinuity_threshold_90k`] for the derivation.
const AUDIO_REANCHOR_THRESHOLD_MS: i128 = 20;

/// Fewest intrinsic sample periods the re-anchor threshold may span.
const MIN_THRESHOLD_SAMPLE_PERIODS: i128 = 2;

/// The track configuration of an MPEG-1/2 audio stream from its first frame
/// header; `is_mpeg2` selects the ISO/IEC 13818-3 object type over the
/// ISO/IEC 11172-3 one.
///
/// maxBitrate/avgBitrate (ISO/IEC 14496-1 §7.2.6.6.1) come from the header's
/// `bitrate_index` (constant-bitrate MPEG audio: both equal the nominal rate),
/// so `CodecConfig::nominal_bitrate` needs no re-parse (#1162 R2).
pub(crate) fn mpeg_audio_config(first: &MpegAudioFrameHeader, is_mpeg2: bool) -> CodecConfig {
    let oti = if is_mpeg2 {
        OTI_MPEG2_AUDIO
    } else {
        OTI_MPEG1_AUDIO
    };
    CodecConfig::MpegAudio {
        esds: EsdsBox::for_stream(
            AUDIO_ES_ID,
            oti,
            STREAM_TYPE_AUDIO,
            first.bitrate_bps(),
            first.bitrate_bps(),
            None,
        ),
        layer: first.layer(),
        channel_count: first.channels(),
        sample_rate: first.sample_rate(),
        sample_size: AUDIO_SAMPLE_SIZE_BITS,
    }
}

/// Discontinuity threshold for the audio dts/pts anchor (issue B5): a wire PES
/// timestamp further than this from where the frame-exact accumulator predicts
/// it should be is a genuine gap (splice, encoder restart, PID reuse); anything
/// closer is muxer noise the anchor absorbs silently.
///
/// # Derivation
///
/// The original threshold was **one intrinsic sample period** (`ceil(90000 /
/// sample_rate)`, i.e. 3 ticks at 44.1 kHz). That is below what real muxers
/// actually produce, so it fired constantly on clean streams. An AAC frame at
/// 44.1 kHz is `1024 / 44100 s = 2089.795…` ticks of 90 kHz; a muxer that
/// stamps each PES with a constant *integer* increment (2090 is what the
/// common `1024 * 90000 / 44100` rounding yields) therefore accrues
/// `+0.204…` ticks per frame **by construction, on a perfectly continuous
/// stream** — crossing a 3-tick threshold after ~15 frames and every ~15
/// frames thereafter. Non-frame-aligned MP2 PES (issue #638) crosses it on
/// essentially every access unit. So the B5 anchor was inert and
/// [`DiscontinuityKind::TimelineReanchored`] was pure noise.
///
/// The bound instead comes from what a drift of this size *means*: audio that
/// is out of step with the media timeline by less than roughly 15–20 ms is
/// below the lip-sync detectability floor the broadcast recommendations work
/// to (ITU-R BT.1359-1's subjective detectability limits; ATSC A/85's ±15 ms
/// production tolerance), and re-anchoring inside that band trades a real,
/// visible `Discontinuity` event for an inaudible correction. Above it, the
/// wire clock has genuinely moved and the accumulator must follow it.
/// [`AUDIO_REANCHOR_THRESHOLD_MS`] = 20 ms = **1800 ticks** of 90 kHz, which
/// the constant-rounding muxer above reaches only after ~8800 frames (~3.4
/// minutes) — at which point the accumulated error really is 20 ms and
/// re-anchoring is the correct call, not a false positive.
///
/// Floored at two intrinsic sample periods so a degenerate/absurd sample rate
/// (below ~100 Hz, where one frame period exceeds the millisecond bound) still
/// gets a threshold wider than its own quantisation noise.
///
/// `pub(crate)`: also used by [`crate::ps_demux::build_ac3_track`], which has
/// the identical 90 kHz-PES-stamp-vs-sample_rate-track-clock re-anchoring
/// problem (found via the FIX C invariant test, media plane step-2 fix
/// wave 1).
pub(crate) fn audio_discontinuity_threshold_90k(sample_rate: Timescale) -> i128 {
    let one_sample_period =
        u128::from(VIDEO_TIMESCALE.get()).div_ceil(u128::from(sample_rate.get())) as i128;
    let ms_bound = (i128::from(VIDEO_TIMESCALE.get()) * AUDIO_REANCHOR_THRESHOLD_MS)
        / i128::from(broadcast_core::units::MILLIS_PER_SEC);
    ms_bound.max(one_sample_period * MIN_THRESHOLD_SAMPLE_PERIODS)
}

/// How an access unit's decode timestamp was obtained, for the timeline-break
/// rule of [`advance_one_behind`].
#[derive(Clone, Copy, PartialEq, Eq)]
enum DtsSource {
    /// Derived forward from the previous access unit because the PES carried
    /// no stamp (ISO/IEC 13818-1 §2.4.2.6) — a guess, not an observation.
    Interpolated,
    /// The PES carried no stamp and no earlier access unit on this PID did
    /// either, so there is nothing to derive one from (§2.4.2.6 derives only
    /// forward from a stamped access unit). The resolved `(pts, dts)` are
    /// placeholders, never a time.
    Unanchored,
    /// A wire stamp that sits behind the program's own clock: a track-local
    /// shift, not a program timeline break.
    TrackLocal,
    /// A wire stamp consistent with the program clock.
    Wire,
}

/// Whether a wire decode timestamp sits behind the program's own clock.
///
/// A track-local backward step leaves the timestamps behind a program clock
/// that keeps running, while a program-wide timeline break restarts the clock
/// with them. The two 33-bit values are compared under the wrap rule of
/// ISO/IEC 13818-1 §2.4.3.7 around the PCR, which is the closer reference.
fn dts_behind_program_clock(dts: u64, pcr_base: u64) -> bool {
    let pcr = i128::from(pcr_base);
    unwrap_ts(pcr, pcr_base, dts) < pcr
}

/// A completed-but-not-yet-durationed sample, held until the *next* access
/// unit resolves its duration (video: DTS delta; data: PTS delta — mirrors
/// the old batch demuxer's "duration = delta to the next access unit, last
/// sample reuses the previous duration" rule).
struct PendingOneBehind {
    data: bytes::Bytes,
    is_sync: bool,
    damaged: bool,
    pts_uw: i128,
    dts_uw: i128,
    /// The most recent decode timestamp this track observed on the wire (the
    /// slot's own, or an earlier one when the slot's `dts` was interpolated
    /// forward for a PES that carried no stamp). Only a step between two wire
    /// observations is a timeline break; an interpolated value overshooting
    /// the next real stamp is a derived guess being corrected.
    last_wire_dts_uw: Option<i128>,
    /// The display geometry of the AU this slot was **filled** with, so its
    /// `Sample` carries the state that was in force when it arrived (the
    /// tracker may advance one access unit later).
    display: Option<Arc<DisplayInfo>>,
    /// The `TrackUpdated` / `DisplayChanged` this access unit itself raised,
    /// released immediately before this slot's `Sample` and carrying *this*
    /// access unit's `dts`/`pts`/sync flag (design §6.5).
    pending_events: PendingDisplayEvents,
}

/// The display events one access unit raises when its slot is released
/// (`docs/display-geometry/DESIGN.md` §6.5): a `TrackUpdated` (the codec
/// config bytes changed at this AU) and/or a `DisplayChanged` (the parsed
/// geometry changed at this AU), pushed immediately before its `Sample`.
#[derive(Default)]
struct PendingDisplayEvents {
    config: Option<TrackSpec>,
    display: Option<(Arc<DisplayInfo>, DisplayChangeSet)>,
}

/// H.264 PAFF (field-coded) pairing state of one video track (issue #1161).
///
/// Broadcast PAFF carries one coded *field* per PES, but an ISO/IEC 14496-15:2017
/// sample is a whole access unit — both fields of a complementary field pair
/// (ITU-T H.264 §3.35-3.37). While a first field is the pending (one-behind)
/// sample, `first_field` remembers its identity so the next access unit can be
/// merged into it instead of becoming a sample of its own. The pair keeps the
/// first field's PTS/DTS.
#[derive(Default)]
struct PaffPairing {
    /// In-band SPS/PPS, for parsing slice headers.
    params: broadcast_bitstream::slice_header::AvcParamSets,
    /// The pending sample is a first field still awaiting its second field.
    first_field: Option<broadcast_bitstream::slice_header::AvcFieldInfo>,
}

/// Largest first-field to second-field DTS distance accepted as one frame: a
/// timestamp jump (discontinuity, rebase) between the two fields is not a pair.
const MAX_FIELD_PAIR_DTS_TICKS: i128 = MAX_FRAME_PERIOD_TICKS as i128;

/// Clamp an unwrapped 33-bit-derived `i128` timestamp into the `i64` range
/// `Sample::timing` (`.dts`)/`Sample::timing` (`.pts`) carry. `i128` is only used internally for
/// wrap arithmetic headroom; every real value here is a small non-negative
/// multiple of the 33-bit range and fits `i64` with room to spare for
/// centuries of continuous 90 kHz runtime, so this never actually clamps in
/// practice — it exists to make the conversion a checked one, not a silent
/// truncation.
fn to_ticks(uw: i128) -> i64 {
    uw.clamp(i64::MIN as i128, i64::MAX as i128) as i64
}

/// Debug-only [`Provenance`] for a 33-bit-wrapped TS/PES clock: the raw wire
/// value is exactly the absolute unwrapped value modulo the wrap (unwrap only
/// ever adds whole multiples of it), so it is recovered losslessly from the
/// already-unwrapped `dts`/`pts` with no extra state threaded through the
/// demux (issue #556 successor — media plane step 2c).
fn ts_provenance(dts: i64, pts: i64) -> Provenance {
    Provenance {
        wire_dts: Some(broadcast_common::clock33::PTS_SPACE.reduce(dts.cast_unsigned())),
        wire_pts: Some(broadcast_common::clock33::PTS_SPACE.reduce(pts.cast_unsigned())),
    }
}

/// Per-track live (config-known) processing state.
enum LiveKind {
    /// H.264/HEVC/MPEG-2 video: one `Sample` per access unit.
    Video {
        pending: Option<PendingOneBehind>,
        last_duration: u32,
        codec: VideoCodec,
        /// H.264 PAFF field-pair state (issue #1161); inert for other codecs.
        paff: PaffPairing,
    },
    /// AAC/AC-3/E-AC-3/MPEG audio: zero-lookahead, intrinsic-duration frames.
    Audio {
        sample_rate: Timescale,
        kind: AudioKind,
        /// Frame-exact dts/pts accumulator (issue B5, media plane step-2 fix
        /// wave 1) — see [`AudioAnchor`].
        anchor: AudioAnchor,
        /// The track's gapless trim, when the stream states one in-band (an
        /// MP3 LAME tag).
        padding: GaplessTrim,
    },
    /// Opaque PES data (#557): one `Sample` per access unit.
    Data {
        pending: Option<PendingOneBehind>,
        last_duration: u32,
    },
    /// MPEG-H 3D Audio (issue #579): one opaque `Sample` per MHAS access
    /// unit — no MHAS bitstream decode, so (like [`LiveKind::Data`]) there
    /// is no intrinsic per-sample duration to split on; duration is the
    /// one-behind PTS delta. `is_sync` is set from whether the access unit's
    /// MHAS packets contain a `PACTYP_MPEGH3DACFG` (a random-access point,
    /// ETSI TS 101 154 §6.8.4.1), not hardcoded `true`.
    MpegH {
        pending: Option<PendingOneBehind>,
        last_duration: u32,
    },
    /// Opaque section data (#576): each reassembled PSI/private section is
    /// emitted immediately as one `Sample` — sections carry no PTS/DTS, so
    /// there is no one-behind duration lookahead (every duration is `0`).
    Section,
}

impl LiveKind {
    /// The gapless trim this kind states (audio only).
    fn padding(&self) -> GaplessTrim {
        match self {
            Self::Audio { padding, .. } => *padding,
            _ => GaplessTrim::NONE,
        }
    }
}

struct LiveTrack {
    track_id: TrackId,
    kind: LiveKind,
    /// This track's current codec config, retained so a later PMT metadata
    /// change (issue #774) and a mid-stream config change (r04-W51) can
    /// rebuild a full [`TrackSpec`] for [`DemuxEvent::TrackUpdated`].
    config: CodecConfig,
    /// This track's media timescale, for the same [`DemuxEvent::TrackUpdated`]
    /// reconstruction.
    timescale: broadcast_core::timescale::Timescale,
    /// The AVC/HEVC parameter sets this track has seen, tracked as each appears
    /// so a re-probe can tell a real change from a repeat and is not blind to a
    /// parameter set that arrived in an earlier access unit (r04-W51).
    parameter_sets: ParameterSets,
    /// The in-band codec-config header bytes this track's current config was
    /// built from, so a *changed* header can be told apart from a repeat
    /// (r04-W51).
    ///
    /// A broadcast stream changes its parameter sets mid-flight routinely —
    /// an SD↔HD ad break, a re-encode, a multiplex reconfiguration — and a
    /// mid-stream SPS/PPS (or AAC config) otherwise left the track labelled
    /// with the original `avcC`/`esds` for the rest of the stream, so the init
    /// segment described a stream that had stopped being sent. The parameters
    /// are compared byte-for-byte because encoders also repeat them
    /// unchanged, often on every keyframe; an identical repeat must not
    /// trigger a `TrackUpdated` (which tells a consumer to rebuild its init
    /// segment).
    config_header: Option<Vec<u8>>,
    /// Which SPS this track's pictures activate, and the display geometry
    /// that implies (`docs/display-geometry/DESIGN.md` §6.1/§6.2). `Some`
    /// only for AVC/HEVC: those are the demuxers that track display state
    /// (`Sample::display` is `None` elsewhere).
    /// `Some` for AVC/HEVC only: MPEG-2 picture geometry is not an AVC/HEVC
    /// parameter set, so that path stays untracked (`Sample::display` is
    /// `None`).
    sps_tracker: Option<SpsTracker>,
    /// MPEG-2 video's display tracker (`docs/display-geometry/DESIGN.md`
    /// §6.4, Phase 3b): the sequence geometry in force plus the AFD / bar data
    /// under the H.262 `sequence_header()` persistence rule. `Some` only for
    /// `Codec::Mpeg2Video`.
    mpeg2_tracker: Option<Mpeg2DisplayTracker>,
    /// The `TrackUpdated` raised by the access unit being applied, released
    /// with its slot.
    pending_config: Option<TrackSpec>,
    /// The change resolved for the access unit being applied, not yet
    /// attached to its slot.
    display: Option<(Arc<DisplayInfo>, DisplayChangeSet)>,
    /// Suppress the first display change after a damaged-unit promotion
    /// (issue G1), since the tracker state was seeded from a partial backlog.
    suppress_next_display_change: bool,
    /// Persistent marker that this track was promoted from a damaged access
    /// unit (issue G1): AFD-only changes are suppressed, since the backlog
    /// that seeded the tracker may have lacked them.
    damaged_promotion: bool,
    /// Skip the first re-probe after a damaged-unit promotion (issue G1), so
    /// the first intact access unit does not report a spurious config change.
    skip_next_reprobe: bool,
    /// Whether the first access unit carried an HDR10+ T.35 prefix SEI.
    hdr10plus: bool,
    /// Whether the access unit being applied lost bytes; its samples carry
    /// [`SampleFlags::damaged`].
    damaged_au: bool,
}

impl LiveTrack {
    /// Fold one access unit through the display tracker, returning the state
    /// its `Sample` carries and remembering a resolved change for
    /// [`push_live_au`] to park on that sample's slot.
    ///
    /// Before the first resolved access unit the change is *seed-pending*:
    /// it is released with the first sample (the level-triggered start of
    /// design §5.2, Q2 = emit).
    fn display(
        &mut self,
        au: &[u8],
        findings: &mut broadcast_bitstream::Findings,
    ) -> Option<Arc<DisplayInfo>> {
        if let Some(tracker) = self.mpeg2_tracker.as_mut() {
            if let Mpeg2Outcome::Changed {
                display, changed, ..
            } = tracker.observe(au)
            {
                self.display = Some((display, changed));
            }
            return tracker.state().cloned();
        }
        let tracker = self.sps_tracker.as_mut()?;
        if let ActivationOutcome::Changed {
            display, changed, ..
        } = tracker.observe(au)
        {
            self.display = Some((display, changed));
        }
        findings.absorb(tracker.take_findings());
        tracker.state().cloned()
    }
}

/// A [`StreamState`]'s codec-config **and** PMT-declaration-order lifecycle.
///
/// Track IDs and `DemuxEvent::TrackAdded` order must match the PMT's
/// declaration order (codec tracks first, then data tracks, each group in
/// PMT order — the old batch demuxer's invariant), which need not be the
/// order each PID's config happens to resolve in. So a PID whose config is
/// already known still waits, `Parked`, until every earlier-ranked PID has
/// itself resolved (see [`StreamingTsDemux::try_promote_ready`]) — at which
/// point it becomes `Live` and its whole backlog replays as a burst of
/// `DemuxEvent::Sample`s.
enum TrackState {
    /// No config recovered yet; `backlog` accumulates every access unit seen
    /// so far (replayed once config resolves and it's this PID's turn).
    Probing {
        probe: ConfigProbe,
        backlog: Vec<BufferedAu>,
    },
    /// Config resolved, but an earlier-ranked PID hasn't resolved yet.
    /// `backlog` keeps accumulating every access unit that arrives while
    /// parked.
    Parked(Box<ParkedTrack>),
    /// Config resolved and this PID's turn has come: `TrackAdded` has fired
    /// and samples stream directly.
    Live(Box<LiveTrack>),
    /// [`TsDemuxLimits::max_probe_backlog_bytes`] overflowed while `Probing` or `Parked`
    /// (issue B8): permanently resolved without ever promoting to `Live` —
    /// every further access unit for this PID is silently discarded (no
    /// further growth). Matches [`StreamingTsDemux::finish`]'s own
    /// "never recoverable, skip" conclusion for a probe that never resolves,
    /// just reached early via the byte cap instead of end-of-input.
    Abandoned,
}

/// The live track of a [`TrackState::Live`] PID, boxed inside the variant: it
/// dwarfs the other arms (a video `kind` owns an SPS-activation tracker, a
/// `BTreeMap` of geometries and PPS bindings), and a per-PID `StreamState`
/// must stay small.
///
/// The fields of a [`TrackState::Parked`] PID, boxed inside the variant so the
/// per-PID `StreamState` stays small.
struct ParkedTrack {
    config: CodecConfig,
    timescale: broadcast_core::timescale::Timescale,
    kind: LiveKind,
    backlog: Vec<BufferedAu>,
}

/// What [`WrapState::rebase_at_discontinuity`] concluded about a stamp that
/// arrived after a signalled time-base discontinuity (r04-W50 review).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DiscontinuityVerdict {
    /// This stamp reads as a forward step — the old time base's own cadence, or
    /// the new base already starting ahead — so the offset was left alone and
    /// the caller keeps waiting.
    Forward,
    /// This stamp moved backwards, so it is the new time base: the offset was
    /// lifted to make it continue from the last stamp emitted.
    Lifted,
}

/// Incremental 33-bit PTS/DTS wrap-unroll, one access unit at a time —
/// produces the identical sequence the old whole-stream unroll would, applied
/// access-unit-by-access-unit (ISO/IEC 13818-1 §2.4.3.7). A raw value of
/// exactly `0` before any genuine value has been observed is always the
/// caller's fallback for a PES with no header timing at all (never a real
/// 90 kHz wire timestamp landing on tick 0 in practice — e.g. a sparse opaque
/// data-stream "heartbeat" access unit preceding the first timestamped one,
/// issue #557): wrap-jump detection does not run against it.
#[derive(Default)]
struct WrapState {
    initialized: bool,
    dts_seen_real: bool,
    prev_dts_raw: u64,
    prev_dts_uw: i128,
    /// Ticks added to every unwrapped timestamp from the most recent
    /// signalled time-base discontinuity onwards (r04-W50).
    ///
    /// `discontinuity_indicator` (ISO/IEC 13818-1 §2.4.3.5) marks "a sample of
    /// a new system time clock": the new time base may start *below* the old
    /// one — the ordinary splice case — and the 33-bit unroll alone cannot see
    /// that (a backward step within half the range is read as a real backward
    /// jump, not a wrap). Every sample after it then carries a `dts` earlier
    /// than the sample before it, which violates the IR's "samples in decode
    /// order with a non-decreasing absolute dts" invariant and makes every
    /// downstream muxer emit negative deltas.
    ///
    /// The demux rebases instead of leaving it to consumers: the offset is the
    /// smallest non-negative constant that keeps the new time base continuing
    /// from the old one, so the decode timeline stays monotonic across the
    /// discontinuity while the *intervals* inside each time base are
    /// untouched.
    discontinuity_offset: i128,
}

impl WrapState {
    /// Feed the next access unit's raw 33-bit `(pts, dts)`, returning the
    /// unwrapped `(pts, dts)` with any accumulated discontinuity offset
    /// applied.
    fn push(&mut self, raw_pts: u64, raw_dts: u64, epoch: &mut ProgramEpoch) -> (i128, i128) {
        let (pts, dts) = self.push_unshared(raw_pts, raw_dts, epoch);
        if raw_dts != 0 {
            epoch.last = Some((raw_dts, self.prev_dts_uw));
        }
        (pts, dts)
    }

    fn push_unshared(&mut self, raw_pts: u64, raw_dts: u64, epoch: &ProgramEpoch) -> (i128, i128) {
        if !self.initialized {
            self.initialized = true;
            self.dts_seen_real = raw_dts != 0;
            self.prev_dts_raw = raw_dts;
            self.prev_dts_uw = match epoch.last {
                Some((anchor_raw, anchor_uw)) if raw_dts != 0 => {
                    unwrap_ts(anchor_uw, anchor_raw, raw_dts)
                }
                _ => raw_dts as i128,
            };
            self.discontinuity_offset = epoch.splice_offset.unwrap_or(0);
            return (
                pts_on_dts(self.prev_dts_uw, raw_dts, raw_pts)
                    .saturating_add(self.discontinuity_offset),
                self.prev_dts_uw.saturating_add(self.discontinuity_offset),
            );
        }
        let dts_uw = if self.dts_seen_real {
            unwrap_ts(self.prev_dts_uw, self.prev_dts_raw, raw_dts)
        } else {
            self.dts_seen_real = raw_dts != 0;
            raw_dts as i128
        };
        let pts_uw = pts_on_dts(dts_uw, raw_dts, raw_pts);
        // Remember the *un-offset* unwrapped values: the next access unit's
        // wrap arithmetic is a property of the wire clock, which the offset
        // does not move.
        self.prev_dts_raw = raw_dts;
        self.prev_dts_uw = dts_uw;
        (
            pts_uw.saturating_add(self.discontinuity_offset),
            dts_uw.saturating_add(self.discontinuity_offset),
        )
    }

    /// Fold in a signalled time-base discontinuity (r04-W50): decide whether
    /// this stamp is the first of the new time base, and if so lift the offset
    /// so the decode timeline continues rather than jumping backwards.
    ///
    /// Returns [`DiscontinuityVerdict::Lifted`] when the offset moved (this
    /// stamp really was the new base) and
    /// [`DiscontinuityVerdict::Forward`] when it reads as a forward step — which
    /// the *old* base also produces, so the caller keeps `pending_rebase` set
    /// and tests the next access unit the same way.
    ///
    /// The rules, each fixing a defect of the earlier attempt:
    ///
    /// * **Lift only, never subtract.** The offset moves *up* only when the
    ///   incoming stamp would land at or before the last one emitted. A forward
    ///   step is a continuation, not a shrinkable jump: the earlier code
    ///   computed `wanted - next` and added a *negative* shortfall, pulling a
    ///   legitimate forward splice back to a single frame period — while its
    ///   doc claimed the lift was "the smallest non-negative constant".
    /// * **Decide by a backward move, never by exact equality.** The earlier
    ///   attempt treated `shortfall == 0` as "still the old base", which cadence
    ///   jitter breaks: at 23.976 fps the frame period alternates 3754/3753
    ///   ticks and at 44.1 kHz 2351/2352, so the old base's last access unit
    ///   lands a tick early or late and the flag is consumed by the wrong unit.
    ///   A backward step is something the old base cannot produce, so that — not
    ///   an exact match — is the signal.
    /// * **Only the new base consumes the flag.** An old-base access unit
    ///   completing after the indicator reads as a forward step, so
    ///   `pending_rebase` stays set for the next access unit.
    fn rebase_at_discontinuity(
        &mut self,
        raw_dts: u64,
        step: i128,
        epoch: &mut ProgramEpoch,
    ) -> DiscontinuityVerdict {
        if !self.initialized {
            return DiscontinuityVerdict::Forward;
        }
        // Unrolled position of this stamp *before* the current offset is
        // applied, and the value the caller last received (which already
        // includes any earlier lift).
        let next_uw = if self.dts_seen_real {
            unwrap_ts(self.prev_dts_uw, self.prev_dts_raw, raw_dts)
        } else {
            raw_dts as i128
        };
        let last_emitted = self.prev_dts_uw.saturating_add(self.discontinuity_offset);
        let next_emitted = next_uw.saturating_add(self.discontinuity_offset);
        // `step` bounds the jump the *old* base could still produce: a decoder
        // polled with a nominal frame period may hand out one access unit of
        // slack either way. A move further back than that is the new base.
        let slack = step.max(1);
        if next_emitted + slack > last_emitted {
            // Forward, or level within one nominal period: the old base's own
            // cadence. Never a lift, and never a reduction.
            return DiscontinuityVerdict::Forward;
        }
        // Lift so the new base's first stamp lands *one nominal period past*
        // the last one emitted, not merely level with it: a stamp equal to its
        // predecessor gives the IR a zero step, and every writer in this crate
        // rejects a zero-duration sample. `step` is the track's own last
        // measured frame period, so a steady stream keeps its cadence across
        // the seam.
        let lift = last_emitted
            .saturating_sub(next_emitted)
            .saturating_add(slack);
        let own_offset = self.discontinuity_offset.saturating_add(lift);
        // The first stream of the program to reach the new base fixes the
        // offset for all of them: the new base is one clock, so lifting every
        // stream by the same amount keeps the A/V skew the new base carries
        // instead of replacing it with the old base's. A stream the shared
        // offset would put at or before its own last stamp (or implausibly far
        // past it) falls back to its own lift.
        let offset = match epoch.splice_offset {
            Some(shared) => {
                let landed = next_uw.saturating_add(shared);
                if landed > last_emitted
                    && landed.saturating_sub(last_emitted)
                        < broadcast_common::clock33::WRAP_33BIT_HALF as i128
                {
                    shared
                } else {
                    own_offset
                }
            }
            None => {
                epoch.splice_offset = Some(own_offset);
                own_offset
            }
        };
        self.discontinuity_offset = offset;
        self.prev_dts_raw = raw_dts;
        self.prev_dts_uw = next_uw;
        self.dts_seen_real = true;
        DiscontinuityVerdict::Lifted
    }
}

/// The most recent raw and unwrapped 33-bit decode stamp any elementary stream
/// of one program produced. A PID's first stamp is unrolled against it, so
/// every stream of a program lands in one epoch even when their first stamps
/// straddle the 2^33 wrap (ISO/IEC 13818-1 §2.4.3.7).
#[derive(Default)]
struct ProgramEpoch {
    last: Option<(u64, i128)>,
    /// The program's most recent `PCR_base` on the 90 kHz clock
    /// (ISO/IEC 13818-1 §2.4.3.5), the reference a wire decode timestamp is
    /// checked against before a backward step is called a timeline break.
    last_pcr_90k: Option<u64>,
    /// The `discontinuity_offset` the first stream to reach the new time base
    /// after a signalled discontinuity settled on, for the rest of the program
    /// to share; cleared when the next discontinuity is signalled.
    splice_offset: Option<i128>,
}

/// The PMT PID of the program that declares `pid` — the key of its
/// [`ProgramEpoch`] (the PID itself when no PMT declares it yet).
fn program_key(declarers: &BTreeMap<Pid, BTreeSet<Pid>>, pid: Pid) -> Pid {
    declarers
        .get(&pid)
        .and_then(|pmts| pmts.iter().next().copied())
        .unwrap_or(pid)
}

/// A PID's reassembly engine: PES access units, or PSI/private sections
/// (issue #576) — chosen once at PID discovery from [`data_carriage`] (a
/// decoded [`Codec`] or a PES-carried [`Codec::Data`] always gets
/// [`Carrier::Pes`]).
enum Carrier {
    Pes(PesAssembler),
    Section(SectionReassembler),
}

/// The reassembly engine a newly-discovered `codec` should use.
fn initial_carrier(codec: Codec, max_pes_unit_bytes: NonZeroUsize) -> Carrier {
    match codec {
        Codec::Data(stream_type) if data_carriage(stream_type) == DataCarriage::Sections => {
            Carrier::Section(SectionReassembler::default())
        }
        _ => Carrier::Pes(PesAssembler::new(max_pes_unit_bytes.get())),
    }
}

/// Whether the PES the assembler is currently building is whole.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PesAssembly {
    Whole,
    Damaged,
}

/// Per-PID (elementary stream) engine state.
struct StreamState {
    codec: Codec,
    descriptors: Vec<u8>,
    carrier: Carrier,
    /// Previous access unit's resolved `(pts, dts)` — the base a PES carrying
    /// none of its own is interpolated *forward* from (see
    /// [`StreamState::frame_period`]).
    fallback: (u64, u64),
    /// Estimated per-access-unit frame period (90 kHz ticks), measured from
    /// the last two *stamped* PES access units on this PID.
    ///
    /// A PES packet may legally omit both PTS and DTS (ISO/IEC 13818-1
    /// §2.4.3.7: `PTS_DTS_flags == '00'`), and the 2.7.4 interval constraint
    /// only requires them periodically. The demux used to reuse the previous
    /// access unit's stamps verbatim for such a packet, so consecutive video
    /// access units received *identical* `dts` — the one-behind duration rule
    /// then gave the earlier one `duration = 0` and the next stamped access
    /// unit absorbed the whole gap, producing zero-duration samples plus one
    /// long one (r04-W48). The T-STD instead derives them: "Decoding times
    /// tdn(j + 1), tdn(j + 2),... of access units without encoded DTS or PTS
    /// fields which directly follow access unit j may be derived from
    /// information in the elementary stream" (§2.4.2.6). The closest
    /// container-level estimate of that information is the observed spacing
    /// between stamped access units, which is what this holds.
    ///
    /// `None` until two stamped access units have been seen — a lone
    /// unstamped packet has nothing to interpolate from and keeps the old
    /// verbatim-fallback behaviour rather than inventing a period.
    frame_period: Option<u64>,
    /// The DTS of the most recent *stamped* access unit, which is what a new
    /// stamped access unit measures its period against. Kept separate from
    /// [`StreamState::fallback`] because an unstamped access unit advances
    /// `fallback` (that is the interpolation) without being a clock
    /// observation to measure against.
    last_stamped_dts: Option<u64>,
    /// Access units seen since that stamped one, so the span it covers is
    /// divided by the right count when the next stamp arrives.
    units_since_stamped: u64,
    has_any: bool,
    wrap: WrapState,
    /// Key of the [`ProgramEpoch`] this PID's stamps are unrolled in, fixed at
    /// registration.
    epoch_key: Pid,
    /// Always `Some` except transiently inside [`advance_track`].
    track: Option<TrackState>,
    /// This PID's most recent observed inter-access-unit spacing (90 kHz
    /// ticks), used as the step when a signalled discontinuity rebases the
    /// timeline (r04-W50). `0` until a plausible step has been seen, in which
    /// case the rebase falls back to a single tick — monotonic, which is the
    /// invariant that matters.
    last_frame_period: i128,
    /// The last [`FRAME_PERIOD_WINDOW`] plausible inter-access-unit steps, from
    /// which the median — and so both the interpolation period and the rebase
    /// step — is taken (r04-W48/W50 review).
    recent_steps: FramePeriodWindow,
    /// A signalled time-base discontinuity was observed on this program and
    /// this PID has not yet seen the first access unit of the new base: the
    /// next `(pts, dts)` it resolves is fed to
    /// [`WrapState::rebase_at_discontinuity`] so its decode timeline continues
    /// from where the old base left off instead of jumping backwards
    /// (r04-W50).
    pending_rebase: bool,
    /// Whether the PES the assembler is currently building is whole: `false`
    /// once a continuity-counter gap — or a signalled discontinuity — lost one
    /// of its 184-byte payloads. It is dropped on completion rather than
    /// delivered truncated (r04-W49). Set once and never cleared by a later
    /// packet in the same unit; only the next `payload_unit_start` starts a
    /// fresh, whole unit. Unused for a non-PES carrier.
    pes_assembly: PesAssembly,
    /// Whether the last packet delivered on this PID filled its whole
    /// 184-byte payload. The final packet of an unbounded PES is normally
    /// short (adaptation-field stuffing), so a full one directly before a
    /// continuity gap at the next `payload_unit_start` is the only evidence an
    /// unbounded PES lost its tail rather than ended at a seam.
    last_payload_full: bool,
    /// The `PES_packet_length` this PID's in-progress PES declared, once its
    /// header bytes have been received; `0` while unknown or for an unbounded
    /// PES (ISO/IEC 13818-1 §2.4.3.7 — `0` means unbounded, the ordinary
    /// video case). Compared against [`StreamState::pes_received`] at
    /// completion to decide whether a gap on the *next* packet actually lost
    /// anything (r04-W49).
    pes_declared_len: u16,
    /// The first bytes of the unit in progress, up to its `PES_packet_length`.
    pes_header: [u8; PES_LENGTH_FIELD_END],
    /// Bytes of the in-progress PES received so far (header + payload), for
    /// the [`StreamState::pes_declared_len`] comparison. Reset on every
    /// `payload_unit_start`.
    pes_received: usize,
    /// Byte offset of the in-progress PES unit's first packet in the input,
    /// so a unit dropped whole can report where it was.
    pes_start_offset: u64,
    /// Running total of bytes held in `track`'s `Probing`/`Parked` backlog —
    /// enforces [`TsDemuxLimits::max_probe_backlog_bytes`] (issue B8). Kept in sync on every
    /// [`advance_track`] push (never re-walked from the `Vec`), and reset to
    /// `0` when the backlog is abandoned (see [`abandon_backlog`]); `0` and
    /// unused once `track` is `Live` or `Abandoned`.
    backlog_bytes: usize,
    /// The caller's [`TsDemuxLimits::max_probe_backlog_bytes`].
    max_backlog_bytes: usize,
    /// Bytes this PID's PES assembler has allocated, as last counted into
    /// [`StreamingTsDemux::pes_total`].
    pes_held: usize,
    /// While an audio PID is still `Probing`: the last bytes (at most
    /// [`audio_probe_window`]) of the access units already seen, joined in
    /// front of the next one so a frame header (or, for E-AC-3, a whole frame)
    /// that straddles a PES boundary can still resolve the track's config
    /// (issue #1160). Empty otherwise.
    probe_tail: Vec<u8>,
    /// Access units pushed while this PID was `Probing` (saturating). Bounds
    /// how long an unresolved probe may hold back later PIDs
    /// ([`PROBE_HEAD_BLOCK_AUS`]).
    probe_aus: u32,
    /// E-AC-3 only: payloads that re-walked a non-empty held window (saturating). Past
    /// [`EAC3_PROBE_FULL_WALKS`] the walk is gated (see there).
    probe_walks: u32,
    /// E-AC-3 only: length of the window at the last full walk.
    probe_walked_len: usize,
    /// Payload-bearing TS packets delivered to this PID (saturating), counting
    /// those replayed from `unattributed`. Zero means the PID has been
    /// completely silent since it was declared (half the backlog bound).
    payload_packets: u32,
    /// Whether this PID's probe was resolved from a damaged access unit
    /// (issue G1), so its initial `DisplayChanged` is suppressed.
    damaged_promotion: bool,
    /// [`StreamingTsDemux::packet_index`] when this PID was declared, the age
    /// base for [`StreamingTsDemux::stuck_head_input_packets`].
    declared_at_packet: u64,
    /// Set by [`StreamingTsDemux::release_silent_heads`] while this PID had
    /// sent nothing: it no longer blocks the PIDs behind it, even after it
    /// starts sending.
    unit_released: bool,
    /// Bytes were lost from the unit being assembled (a continuity gap on one
    /// of its own continuation packets), under
    /// [`UnitLossPolicy::DeliverFlagged`].
    unit_lost: bool,
    /// The unit now being handed on lost bytes: its samples carry the flag.
    unit_damaged: bool,
    /// PES units of this PID dropped whole because they lost bytes.
    units_dropped: u64,
    /// Whether the unit in progress is already counted in `units_dropped`.
    unit_drop_counted: bool,
    /// Whether [`report_never_intact`] has already spoken for this PID.
    never_intact_reported: bool,
}

/// Report a completed PES unit dropped whole because bytes were lost from it.
fn events_dropped_unit(
    stream: &StreamState,
    unit_start: Option<ByteRange>,
    unit: &[u8],
    events: &mut VecDeque<DemuxEvent>,
) {
    let range = unit_start.map(|start| {
        ByteRange::new(
            start.offset(),
            u64::try_from(unit.len()).unwrap_or(u64::MAX),
        )
    });
    events.push_back(DemuxEvent::damage(stream.damage(
        DamageKind::MediaUnitDropped,
        Severity::Degraded,
        "PES packet",
        range,
    )));
}

/// The [`Damage`] a repaired timeline always publishes: the reader re-derived
/// a track's decode timestamps, which `docs/API-CONVENTIONS.md`'s
/// best-effort-reading rule requires it to say, located at the track, the new
/// time base and, when the reader knows it, the packet that began it.
///
/// The media time range runs from where the track's timeline stood to where it
/// landed, so `end - start` is the signed step applied (negative for a step
/// back).
fn timeline_repair_damage(
    track_id: TrackId,
    step: TimelineStep,
    landed: i64,
    provenance: EventProvenance,
) -> Damage {
    let mut damage = Damage::new(
        DamageKind::TimelineRepaired,
        Severity::Informational,
        "decode timestamp",
    )
    .with_track(track_id)
    .with_media_time(MediaTimeRange::new(
        step.timescale(),
        landed.saturating_sub(step.ticks()),
        landed,
    ));
    if let Some(index) = provenance.packet_index {
        damage = damage.with_byte_range(ByteRange::new(index.saturating_mul(TS_PACKET_BYTES), 0));
    }
    damage
}

/// The signed step from `from` to `to`, in [`VIDEO_TIMESCALE`] ticks.
fn video_step(from: i128, to: i128) -> TimelineStep {
    TimelineStep::new(to_ticks(to.saturating_sub(from)), VIDEO_TIMESCALE)
}

/// Report one track's timeline break (issue #4196): the per-track
/// [`DiscontinuityKind::TimelineReanchored`] event a consumer flushes its
/// decoder on, and beside it the [`DamageKind::TimelineRepaired`] report. The
/// event's contract is per track — its `track` field names the one the break
/// was observed on — so every track whose timeline stepped is reported, not
/// only the audio one. Both carry the signed step from `from` to `to`.
fn report_timeline_break(
    track_id: TrackId,
    from: i128,
    to: i128,
    provenance: EventProvenance,
    events: &mut VecDeque<DemuxEvent>,
) {
    let step = video_step(from, to);
    events.push_back(DemuxEvent::Discontinuity {
        track: Some(track_id),
        kind: DiscontinuityKind::TimelineReanchored { step },
        provenance,
    });
    events.push_back(DemuxEvent::damage(timeline_repair_damage(
        track_id,
        step,
        to_ticks(to),
        provenance,
    )));
}

/// Forward the findings of one bitstream parser call as the demuxer's one
/// report: each [`broadcast_bitstream::ParseFinding`] becomes a
/// [`DemuxEvent::Damage`], shifted by `base` (the byte offset of the bytes the
/// parser read) and located at the track and media time the demuxer knows.
fn report_parse_findings(
    events: &mut VecDeque<DemuxEvent>,
    findings: broadcast_bitstream::Findings,
    base: u64,
    track: Option<TrackId>,
    media_time: Option<MediaTimeRange>,
) {
    for finding in findings.into_vec() {
        let offset = finding
            .offset()
            .map_or(base, |offset| base.saturating_add(offset as u64));
        let mut damage = Damage::from(finding).with_byte_range(ByteRange::new(offset, 0));
        if let Some(track) = track {
            damage = damage.with_track(track);
        }
        if let Some(time) = media_time {
            damage = damage.with_media_time(time);
        }
        events.push_back(DemuxEvent::damage(damage));
    }
}

/// Report one degradation: the existing [`DemuxEvent::InputDegraded`] and,
/// beside it, the one [`DemuxEvent::Damage`] report every reader publishes.
fn report_degradation(
    events: &mut VecDeque<DemuxEvent>,
    track: Option<TrackId>,
    media_time: Option<MediaTimeRange>,
    degradation: InputDegradation,
    provenance: EventProvenance,
) {
    let damage = degradation.to_damage(track, media_time, provenance);
    events.push_back(DemuxEvent::InputDegraded {
        track,
        kind: degradation,
        provenance,
    });
    events.push_back(DemuxEvent::damage(damage));
}

impl StreamState {
    /// This PID's live track id, once it has one.
    fn live_track(&self) -> Option<TrackId> {
        match &self.track {
            Some(TrackState::Live(live)) => Some(live.track_id),
            _ => None,
        }
    }

    /// The media time of this PID's most recently delivered access unit, in
    /// the 90 kHz PES clock, when it has one.
    fn media_time(&self) -> Option<MediaTimeRange> {
        if !self.has_any {
            return None;
        }
        let pts = i64::try_from(self.fallback.0).ok()?;
        Some(MediaTimeRange::at(VIDEO_TIMESCALE, pts))
    }

    /// Count the unit in progress as dropped, once.
    fn note_unit_dropped(&mut self) {
        if !self.unit_drop_counted {
            self.unit_drop_counted = true;
            self.units_dropped = self.units_dropped.saturating_add(1);
        }
    }

    /// Report a degradation on this PID.
    fn report(
        &self,
        events: &mut VecDeque<DemuxEvent>,
        degradation: InputDegradation,
        provenance: EventProvenance,
    ) {
        report_degradation(
            events,
            self.live_track(),
            self.media_time(),
            degradation,
            provenance,
        );
    }

    /// Count `payload` into the unit in progress and read the unit's declared
    /// `PES_packet_length` once the first [`PES_LENGTH_FIELD_END`] bytes of
    /// the PES have arrived, however many packets they were split across (a
    /// long adaptation field leaves a PUSI packet with fewer).
    fn note_pes_bytes(&mut self, pusi: bool, payload: &[u8]) -> Result<()> {
        let before = if pusi {
            self.pes_declared_len = 0;
            0
        } else {
            self.pes_received
        };
        self.pes_received = if pusi {
            payload.len()
        } else {
            self.pes_received.saturating_add(payload.len())
        };
        if before < PES_LENGTH_FIELD_END {
            let take = (PES_LENGTH_FIELD_END - before).min(payload.len());
            if let (Some(room), Some(bytes)) = (
                self.pes_header.get_mut(before..before + take),
                payload.get(..take),
            ) {
                room.copy_from_slice(bytes);
            }
            if before + take == PES_LENGTH_FIELD_END {
                self.pes_declared_len = Reader::at(
                    &self.pes_header,
                    PES_LENGTH_FIELD_END - core::mem::size_of::<u16>(),
                )
                .u16("PES header")?;
            }
        }
        Ok(())
    }

    /// A report about this PID's content, located at `range`, at this PID's
    /// live track and its most recent media time.
    fn damage(
        &self,
        kind: DamageKind,
        severity: Severity,
        what: &'static str,
        range: Option<ByteRange>,
    ) -> Damage {
        let mut damage = Damage::new(kind, severity, what);
        if let Some(range) = range {
            damage = damage.with_byte_range(range);
        }
        if let Some(track) = self.live_track() {
            damage = damage.with_track(track);
        }
        if let Some(media) = self.media_time() {
            damage = damage.with_media_time(media);
        }
        damage
    }

    /// Forget this PID's old-timeline timing (see
    /// [`StreamingTsDemux::restart_timeline`]); the resolved track stays.
    fn restart_timeline(&mut self, max_pes_unit_bytes: NonZeroUsize) {
        self.carrier = initial_carrier(self.codec, max_pes_unit_bytes);
        self.fallback = (0, 0);
        self.frame_period = None;
        self.last_stamped_dts = None;
        self.units_since_stamped = 0;
        self.has_any = false;
        self.wrap = WrapState::default();
        self.last_frame_period = 0;
        self.recent_steps.clear();
        self.pending_rebase = false;
        self.pes_assembly = PesAssembly::Whole;
        self.last_payload_full = false;
        self.pes_declared_len = 0;
        self.pes_received = 0;
        self.pes_start_offset = 0;
        match &mut self.track {
            Some(TrackState::Probing { backlog, .. }) => {
                backlog.clear();
                self.backlog_bytes = 0;
                self.probe_tail.clear();
            }
            Some(TrackState::Live(live)) => match &mut live.kind {
                LiveKind::Audio { anchor, .. } => {
                    anchor.seed = None;
                    anchor.carry.clear();
                    anchor.carry_provenance = None;
                }
                LiveKind::Video { paff, .. } => paff.first_field = None,
                LiveKind::Data { .. } | LiveKind::MpegH { .. } | LiveKind::Section => {}
            },
            _ => {}
        }
    }
}

/// One access unit entering a one-behind slot: the payload and sync flag of the
/// sample it becomes, the timing it was given, and the display events it raised.
struct OneBehindAu {
    data: bytes::Bytes,
    is_sync: bool,
    damaged: bool,
    pts_uw: i128,
    dts_uw: i128,
    dts_source: DtsSource,
    display: Option<Arc<DisplayInfo>>,
    pending_events: PendingDisplayEvents,
}

/// Advance a one-behind (video/data) pending slot with a newly-built sample,
/// emitting the *previous* pending sample now that its duration is known
/// (`duration_from_pts` selects the PTS delta for data tracks, DTS delta for
/// video).
///
/// The display events an access unit raised travel **inside its slot**
/// ([`PendingOneBehind::pending_events`]) and are pushed immediately before
/// that slot's own `Sample`, with that sample's `dts`/`pts`/sync flag
/// (`docs/display-geometry/DESIGN.md` §6.5): a consumer sees the last
/// old-geometry sample, then `TrackUpdated` (if the codec config changed),
/// then `DisplayChanged`, then the first new-geometry sample - exactly the
/// order Phase 1a established for `TrackUpdated`.
fn advance_one_behind(
    pending: &mut Option<PendingOneBehind>,
    last_duration: &mut u32,
    au: OneBehindAu,
    duration_from_pts: bool,
    track_id: TrackId,
    provenance: EventProvenance,
    events: &mut VecDeque<DemuxEvent>,
) {
    let OneBehindAu {
        data,
        is_sync,
        damaged,
        pts_uw,
        dts_uw,
        dts_source,
        display,
        pending_events,
    } = au;
    // A decode timestamp that steps backwards between two wire observations is
    // a timeline break in this track (issue #4196): the IR keeps samples in
    // decode order with a non-decreasing absolute `dts`, so the reader
    // re-derives the pending sample's span from zero. The report is published
    // *after* that last old-base sample and before the first new-base one, per
    // track, with the new time base and the packet that began it.
    //
    // An unstamped access unit gets a dts interpolated forward from the
    // previous one (ISO/IEC 13818-1 §2.4.2.6), and that guess can overshoot
    // the next real stamp — a `0xBE` padding PES between two sparse subtitle
    // access units does exactly that on a real capture. The correction back to
    // the wire value is then a backward step in the emitted samples, but the
    // track's own timeline never stepped: only a wire value is evidence.
    //
    // A wire value that sits behind the program's still-running PCR is the
    // other non-break: the track moved, the program clock did not, so the
    // client's own jump detector owns that decision.
    let last_wire_dts_uw = pending.as_ref().and_then(|prev| prev.last_wire_dts_uw);
    let stepped_back_from =
        last_wire_dts_uw.filter(|&last_wire| dts_source == DtsSource::Wire && dts_uw < last_wire);
    if let Some(prev) = pending.take() {
        let span = if duration_from_pts {
            pts_uw.saturating_sub(prev.pts_uw)
        } else {
            dts_uw.saturating_sub(prev.dts_uw)
        };
        let duration = u32::try_from(span.max(0)).unwrap_or_else(|_| {
            events.push_back(DemuxEvent::damage(
                Damage::new(
                    DamageKind::LimitReached,
                    Severity::Degraded,
                    "sample duration",
                )
                .with_track(track_id),
            ));
            SATURATED_SAMPLE_DURATION
        });
        *last_duration = duration;
        let dts = to_ticks(prev.dts_uw);
        let pts = to_ticks(prev.pts_uw);
        if let Some(spec) = prev.pending_events.config {
            events.push_back(DemuxEvent::TrackUpdated(spec));
        }
        if let Some((display, changed)) = prev.pending_events.display {
            events.push_back(DemuxEvent::DisplayChanged {
                track_id,
                display,
                changed,
                dts: Some(dts),
                pts: Some(pts),
                random_access: prev.is_sync,
                provenance,
            });
        }
        events.push_back(DemuxEvent::Sample {
            track_id,
            sample: Sample {
                data: prev.data,
                timing: Some(crate::ir::SampleTiming::timed_with_duration(
                    dts, pts, duration,
                )),
                flags: SampleFlags::new(prev.is_sync).with_damaged(prev.damaged),
                provenance: Some(ts_provenance(dts, pts)),
                display: prev.display,
                protection: None,
                trim: crate::ir::SampleTrim::NONE,
            },
        });
    }
    if let Some(last_wire) = stepped_back_from {
        report_timeline_break(track_id, last_wire, dts_uw, provenance, events);
    }
    *pending = Some(PendingOneBehind {
        data,
        is_sync,
        damaged,
        pts_uw,
        dts_uw,
        last_wire_dts_uw: match dts_source {
            DtsSource::Interpolated | DtsSource::Unanchored => last_wire_dts_uw,
            DtsSource::TrackLocal | DtsSource::Wire => Some(dts_uw),
        },
        display,
        pending_events: PendingDisplayEvents::default(),
    });
    if let Some(spec) = pending_events.config {
        events.push_back(DemuxEvent::TrackUpdated(spec));
    }
    // `PendingOneBehind::pending_events`' doc claims a change parked here is
    // released with this access unit's own sample; it was instead pushed
    // before the *previous* sample (`docs/display-geometry/DESIGN.md` §6.5
    // forbids that, and it labelled one picture early). The previous slot is
    // already out, so the change belongs to the new `*pending` slot.
    let pending_events = PendingDisplayEvents {
        config: None,
        display: pending_events.display,
    };
    if let Some((display, changed)) = pending_events.display {
        events.push_back(DemuxEvent::DisplayChanged {
            track_id,
            display,
            changed,
            dts: Some(to_ticks(dts_uw)),
            pts: Some(to_ticks(pts_uw)),
            random_access: is_sync,
            provenance,
        });
    }
}

/// Flush a trailing one-behind pending sample at end of stream, reusing the
/// last-known duration (mirrors the batch tail rule: the final sample repeats
/// the previous sample's duration, or `0` if there was only ever one sample),
/// after the display events that access unit raised.
fn flush_one_behind(
    pending: &mut Option<PendingOneBehind>,
    last_duration: u32,
    track_id: TrackId,
    provenance: EventProvenance,
    events: &mut VecDeque<DemuxEvent>,
) {
    if let Some(p) = pending.take() {
        let dts = to_ticks(p.dts_uw);
        let pts = to_ticks(p.pts_uw);
        if let Some(spec) = p.pending_events.config {
            events.push_back(DemuxEvent::TrackUpdated(spec));
        }
        if let Some((display, changed)) = p.pending_events.display {
            events.push_back(DemuxEvent::DisplayChanged {
                track_id,
                display,
                changed,
                dts: Some(dts),
                pts: Some(pts),
                random_access: p.is_sync,
                provenance,
            });
        }
        events.push_back(DemuxEvent::Sample {
            track_id,
            sample: Sample {
                data: p.data,
                timing: Some(crate::ir::SampleTiming::timed_with_duration(
                    dts,
                    pts,
                    last_duration,
                )),
                flags: SampleFlags::new(p.is_sync).with_damaged(p.damaged),
                provenance: Some(ts_provenance(dts, pts)),
                display: p.display,
                protection: None,
                trim: crate::ir::SampleTrim::NONE,
            },
        });
    }
}

/// [`annexb_to_length_prefixed`] without access unit delimiters (NAL type 9):
/// a second field merged into the first field's sample must not introduce a
/// second AUD into the access unit.
fn annexb_to_length_prefixed_no_aud(annexb: &[u8]) -> Vec<u8> {
    broadcast_bitstream::annexb::length_prefix(
        annexb.len(),
        iter_annexb_nals(annexb).filter(|nal| {
            nal_unit_type(NalCodec::Avc, nal) != Some(broadcast_bitstream::nal::AVC_NAL_AUD)
        }),
    )
}

/// Build a video sample's coded bytes + sync flag from one Annex B (or raw
/// MPEG-2) access unit.
fn video_sample_bytes(codec: VideoCodec, au_data: &bytes::Bytes) -> (bytes::Bytes, bool) {
    match codec {
        VideoCodec::H264 => {
            // Random-access anchor: IDR OR an open-GOP RAP signal (a
            // recovery-point SEI, or pragmatically an SPS in the AU) —
            // issue #595. Broadcast H.264 is frequently open-GOP and never
            // codes an IDR at all, so IDR-only detection would never anchor
            // a segment.
            let is_rap = access_unit_is_rap(NalCodec::Avc, au_data, false);
            (annexb_to_length_prefixed(au_data).into(), is_rap)
        }
        VideoCodec::Hevc => {
            let mut irap = false;
            let bytes = annexb_to_length_prefixed_with(au_data, |nal| {
                irap |= is_keyframe_nal(NalCodec::Hevc, nal);
            });
            (bytes.into(), irap)
        }
        VideoCodec::Vvc => {
            let mut irap = false;
            let bytes = annexb_to_length_prefixed_with(au_data, |nal| {
                irap |= is_keyframe_nal(NalCodec::Vvc, nal);
            });
            (bytes.into(), irap)
        }
        VideoCodec::Mpeg2 => (
            au_data.clone(),
            broadcast_bitstream::h262::mpeg2_is_sync(au_data),
        ),
    }
}

fn scale_plan_durations(plan: &mut Option<AudioPlan<'_>>, scale: u32) {
    if scale > 1
        && let Some(p) = plan
    {
        for f in &mut p.frames {
            f.duration = f.duration.saturating_mul(scale);
        }
    }
}

/// One audio frame resolved by [`plan_audio_frames`].
struct PlannedFrame<'a> {
    /// Sample bytes to emit; `None` for a frame with no payload after its
    /// header (still advances the cursor by its duration).
    data: Option<alloc::borrow::Cow<'a, [u8]>>,
    /// Intrinsic duration in track-timescale ticks (= samples).
    duration: u32,
    /// The frame *began* in the carried bytes, i.e. in the previous PES.
    from_carry: bool,
    /// Offset in the planned buffer where the frame (with any E-AC-3 dependent
    /// substreams folded into it) starts.
    start: usize,
    /// Offset in the planned buffer one past the frame's last byte.
    end: usize,
}

/// The frames cut from `carry ++ payload`, plus what to carry forward.
struct AudioPlan<'a> {
    frames: Vec<PlannedFrame<'a>>,
    /// Unfinished tail to carry into the next PES payload.
    tail: &'a [u8],
    /// Some frame (or the start of the tail) *commenced* in this payload —
    /// only then does this PES's wire PTS describe a frame boundary
    /// (ISO/IEC 13818-1 §2.4.3.7: the PTS is of the first access unit that
    /// *commences* in the PES packet).
    commences: bool,
    /// `false` when a non-empty carry did not join cleanly onto this payload
    /// (the carried bytes were not really a frame start, or the frame they
    /// began is not followed by another valid header): the caller drops the
    /// carry and plans the payload alone.
    carry_ok: bool,
}

fn plan_with<'a, F: FrameSync>(
    data: &'a [u8],
    carry_len: usize,
    shape: impl Fn(&F::Hdr) -> (usize, u32),
    findings: &mut broadcast_bitstream::Findings,
) -> AudioPlan<'a> {
    let split = split_frames_with_tail::<F>(data, findings);
    let carry_ok = carry_len == 0
        || match split.frames().first() {
            // The carried frame must start at byte 0 and, when enough bytes
            // follow to tell, be followed by another valid header — otherwise
            // a false sync in the previous payload's last bytes would swallow
            // real frames of this one. (An E-AC-3 access unit's dependent
            // substreams are folded in, so what follows is the next AU.)
            Some(&(0, f, _)) => {
                data.len() == f.len() || !matches!(F::parse(&data[f.len()..]), SyncParse::NotSync)
            }
            Some(_) => false,
            None => split.tail_start() == 0,
        };
    let frames: Vec<PlannedFrame<'a>> = split
        .frames()
        .iter()
        .map(|&(start, f, ref h)| {
            let (header_len, duration) = shape(h);
            PlannedFrame {
                data: F::payload(h, f, header_len),
                duration,
                from_carry: start < carry_len,
                start,
                end: start + f.len(),
            }
        })
        .collect();
    let tail = &data[split.tail_start()..];
    let commences = frames.iter().any(|f| !f.from_carry)
        || (!tail.is_empty() && split.tail_start() >= carry_len && F::tail_starts_new_unit(tail));
    AudioPlan {
        frames,
        tail,
        commences,
        carry_ok,
    }
}

/// Cut `data` (= carry ++ one PES payload; the first `carry_len` bytes are the
/// carry) into frames for the two families whose frames can straddle a PES
/// boundary. `None` for the other families.
fn plan_audio_frames<'a>(
    kind: &AudioKind,
    data: &'a [u8],
    carry_len: usize,
    findings: &mut broadcast_bitstream::Findings,
) -> Option<AudioPlan<'a>> {
    match kind {
        AudioKind::Aac => Some(plan_with::<AdtsSync>(
            data,
            carry_len,
            |h| {
                (
                    adts_header_len(h),
                    AAC_SAMPLES_PER_FRAME * (h.num_raw_data_blocks() as u32 + 1),
                )
            },
            findings,
        )),
        AudioKind::MpegAudio { samples_per_frame } => {
            let spf = *samples_per_frame;
            Some(plan_with::<MpegAudioSync>(
                data,
                carry_len,
                move |_| (0, spf),
                findings,
            ))
        }
        AudioKind::Ac3 => Some(plan_with::<Ac3Sync>(
            data,
            carry_len,
            |_| (0, AC3_SAMPLES_PER_SYNCFRAME),
            findings,
        )),
        AudioKind::Eac3 => Some(plan_with::<Eac3Sync>(
            data,
            carry_len,
            |h| (0, h.samples_per_frame()),
            findings,
        )),
        AudioKind::Dts => Some(plan_with::<DtsSync>(
            data,
            carry_len,
            |h| (0, h.samples_per_frame()),
            findings,
        )),
        AudioKind::Ac4 { sample_delta } => {
            let delta = *sample_delta;
            Some(plan_with::<Ac4Sync>(
                data,
                carry_len,
                move |h| (h.header_len(), delta),
                findings,
            ))
        }
    }
}

/// How many leading bytes of `data` merely finish the ADTS frame held in the
/// track's carry (0 when nothing is carried or the carry is not a frame start).
/// Those bytes are mid-frame and must not be scanned for a codec-config header.
fn carried_frame_remainder(live: &LiveTrack, data: &[u8]) -> usize {
    let LiveKind::Audio {
        kind: AudioKind::Aac,
        anchor,
        ..
    } = &live.kind
    else {
        return 0;
    };
    if anchor.carry.is_empty() {
        return 0;
    }
    let mut head = [0u8; ADTS_HEADER_SIZE];
    let have = anchor.carry.len().min(ADTS_HEADER_SIZE);
    head[..have].copy_from_slice(&anchor.carry[..have]);
    let need = ADTS_HEADER_SIZE - have;
    if need > data.len() {
        // Header still incomplete after this payload: all of it is mid-frame.
        return data.len();
    }
    head[have..].copy_from_slice(&data[..need]);
    match AdtsSync::parse(&head) {
        SyncParse::Frame(_, flen) => flen.saturating_sub(anchor.carry.len()).min(data.len()),
        _ => 0,
    }
}

/// Drop any held cross-PES carry on a live audio track (issue #1160): called
/// when bytes were lost between two payloads (continuity gap, dropped or
/// over-budget PES) or the codec config changed, so the held tail can no
/// longer be joined to what follows.
///
/// An E-AC-3 track holding back its final access unit (issue #1186) holds a
/// COMPLETE access unit received intact in an earlier PES alongside the
/// partial tail: only the tail is damaged, so the whole held access unit is
/// emitted ([`flush_audio_carry`]) before the carry is dropped.
fn clear_audio_carry(stream: &mut StreamState, events: &mut VecDeque<DemuxEvent>) -> Result<()> {
    if let Some(TrackState::Live(live)) = stream.track.as_mut()
        && let LiveTrack {
            track_id,
            kind: LiveKind::Audio { kind, anchor, .. },
            ..
        } = live.as_mut()
    {
        if anchor.hold_final_au {
            flush_audio_carry(kind, anchor, *track_id, events)?;
        }
        anchor.carry.clear();
    }
    Ok(())
}

/// `slice` as a view of `buffer` when it lies inside it (no copy), else a copy.
fn view_of(buffer: &bytes::Bytes, slice: &[u8]) -> bytes::Bytes {
    let start = buffer.as_ptr() as usize;
    let at = slice.as_ptr() as usize;
    let inside =
        at >= start && at.saturating_add(slice.len()) <= start.saturating_add(buffer.len());
    if inside {
        buffer.slice_ref(slice)
    } else {
        bytes::Bytes::copy_from_slice(slice)
    }
}

/// The bytes of one planned frame: a view of the buffer it was planned over
/// (the joined carry and payload, or the payload alone after a failed join), a
/// copy only when the planner rebuilt the frame.
fn shared_frame(joined: &bytes::Bytes, payload: &bytes::Bytes, frame: &[u8]) -> bytes::Bytes {
    let in_joined = view_of(joined, frame);
    if core::ptr::eq(in_joined.as_ptr(), frame.as_ptr()) {
        in_joined
    } else {
        view_of(payload, frame)
    }
}

/// Split one access unit into its coded frames and emit each immediately
/// (audio needs no lookahead: duration is intrinsic per split-frame family).
///
/// `anchor` carries the frame-exact running dts/pts cursor across access
/// units (issue B5, media plane step-2 fix wave 1): this access unit's base
/// track-tick position (`dts0`/`pts0`) is either that running cursor (the
/// steady state — no dependency on the lossy 90 kHz wire stamp at all) or a
/// fresh rescale of `dts_uw`/`pts_uw` on the very first access unit or a
/// genuine discontinuity (see [`AudioAnchor`]); every frame split out of
/// this AU then advances from that base by its own `elapsed` intrinsic
/// samples, exactly as before.
fn emit_audio_au(
    kind: &AudioKind,
    sample_rate: Timescale,
    anchor: &mut AudioAnchor,
    au_data: &bytes::Bytes,
    pts_uw: i128,
    dts_uw: i128,
    track_id: TrackId,
    provenance: EventProvenance,
    events: &mut VecDeque<DemuxEvent>,
) -> Result<TrackId> {
    // Resolve this AU's track-tick base: reuse the running frame-exact
    // cursor in the steady state, or (re-)anchor from the wire clock when
    // there is no cursor yet or it has drifted beyond the discontinuity
    // threshold — a genuine gap, not the ±1-tick rounding noise the old
    // per-AU rescale mistook for one.
    // Snapshot the (all-`Copy`) seed up front, so every later "is there a
    // cursor?" decision reads the same value without needing a second
    // borrow-and-`expect` of `anchor.seed` to restate an invariant the
    // compiler cannot see.
    //
    // Cross-PES carry (issue #1160). For the MPEG-audio and ADTS families the
    // unfinished tail of the previous PES payload (`anchor.carry`) is joined in
    // front of this payload, so a frame straddling the boundary is recovered
    // whole. It takes the cursor position — which is exactly the time of the
    // PES in which it *started* (the PES's PTS, plus the intrinsic durations
    // of the frames before it) — and every later frame follows from it by the
    // usual frame-exact accumulation. This PES's own wire stamp refers to the
    // first frame that *commences* in it, i.e. one carried-frame duration
    // past the cursor, so the drift check below compares against
    // `cursor + lead`. When the wire stamp instead re-anchors the track, the
    // carried frame is placed `lead` before it. A carry that does not really
    // continue (a genuine splice: the new payload does not follow the held
    // tail with a valid header) is rejected by `plan_with`, never emitted.
    let carry = core::mem::take(&mut anchor.carry);
    let (shared, carry_len): (bytes::Bytes, usize) = if carry.is_empty() {
        (au_data.clone(), 0)
    } else {
        (
            bytes::Bytes::from([carry.as_slice(), &au_data[..]].concat()),
            carry.len(),
        )
    };
    let data: &[u8] = &shared;
    let mut findings = broadcast_bitstream::Findings::new();
    let mut plan = plan_audio_frames(kind, data, carry_len, &mut findings);
    if carry_len > 0 && plan.as_ref().is_none_or(|p| !p.carry_ok) {
        // The carried bytes did not join cleanly (a false sync at the end of
        // the previous payload): resync on this payload alone.
        plan = plan_audio_frames(kind, au_data, 0, &mut findings);
    }
    report_parse_findings(
        events,
        findings,
        provenance
            .packet_index
            .unwrap_or(0)
            .saturating_mul(TS_PACKET_BYTES),
        Some(track_id),
        Some(MediaTimeRange::at(VIDEO_TIMESCALE, to_ticks(dts_uw))),
    );
    scale_plan_durations(&mut plan, anchor.duration_scale);
    let lead_ticks: i64 = plan.as_ref().map_or(0, |p| {
        p.frames
            .iter()
            .filter(|f| f.from_carry)
            .map(|f| f.duration as i64)
            .sum()
    });
    let seed = anchor.seed;
    let mut expected_dts_uw = None;
    let mut fresh_anchor = match &seed {
        None => true,
        Some(seed) => {
            let expected = seed.anchor_dts_uw
                + ((seed.ticks_since_anchor + lead_ticks) as i128
                    * i128::from(VIDEO_TIMESCALE.get()))
                    / i128::from(sample_rate.get());
            expected_dts_uw = Some(expected);
            (dts_uw - expected).abs() > audio_discontinuity_threshold_90k(sample_rate)
        }
    };
    // No frame commences in this payload (it only finishes the carried one):
    // its wire stamp, if any, does not describe a frame boundary, so it is
    // no evidence of a discontinuity.
    if seed.is_some() && plan.as_ref().is_some_and(|p| !p.commences) {
        fresh_anchor = false;
    }
    // A COMPLETE access unit held back from the previous PES (E-AC-3
    // dependent-substream hold-back, #1186) belongs to the OLD timeline: it was
    // received whole in that PES and only held for a possible dependent frame.
    // When this PES re-anchors, those frames are emitted at the old cursor
    // (where the hold-back left it) and only a frame that really straddles the
    // PES boundary is placed `lead` before the new wire stamp. (When the PES
    // continues the old timeline, cursor and wire agree and nothing differs.)
    let mut held_done = 0usize;
    let mut held_ticks = 0i64;
    if fresh_anchor
        && carry_len > 0
        && let (Some(seed), Some(p)) = (&seed, &plan)
    {
        for f in p
            .frames
            .iter()
            .take_while(|f| f.from_carry && f.end <= carry_len)
        {
            if let Some(payload) = &f.data {
                let mut sample = Sample::from_raw(
                    shared_frame(&shared, au_data, payload),
                    Some(seed.next_dts + held_ticks),
                    Some(seed.next_pts + held_ticks),
                    Some(f.duration),
                )?;
                if let Some(prov) = anchor.carry_provenance {
                    sample = sample.with_provenance(prov);
                }
                events.push_back(DemuxEvent::Sample { track_id, sample });
            }
            held_ticks += f.duration as i64;
            held_done += 1;
        }
    }
    let lead_ticks = lead_ticks - held_ticks;
    // Only signal a discontinuity when re-anchoring an ALREADY-seeded track
    // (the very first access unit establishes the anchor, it doesn't
    // "discontinue" from anything). The re-anchor re-derives the track's
    // decode timestamps from the wire clock, so it is reported per track and
    // as a timeline repair (issue #4196).
    if fresh_anchor && let Some(expected) = expected_dts_uw {
        report_timeline_break(track_id, expected, dts_uw, provenance, events);
    }
    let (dts0, pts0) = match (fresh_anchor, &seed) {
        (false, Some(seed)) => (seed.next_dts, seed.next_pts),
        // (Re-)anchoring on the wire stamp: it describes the first frame that
        // commences in this PES, which is `lead_ticks` after a carried frame.
        _ => (
            rescale_to_track(dts_uw, sample_rate) - lead_ticks,
            rescale_to_track(pts_uw, sample_rate) - lead_ticks,
        ),
    };

    // A live observation of a dependent substream (one folded into its access
    // unit, ETSI TS 102 366 §E.1.3.1.2) turns the hold-back on even when the
    // announced `dec3` carries none: a track promoted from an unverified or
    // broken-chain first frame (a lossy capture) announces no dependent
    // substream, yet a dependent frame can still begin a later PES. The
    // `dec3` is not changed after announcement; this only stops later
    // dependent frames being orphaned. A dependent frame that began a PES
    // before any was observed is still lost (it has nothing to join).
    if matches!(kind, AudioKind::Eac3)
        && !anchor.hold_final_au
        && let Some(p) = &plan
        && p.frames.iter().any(|f| {
            matches!(
                Eac3Sync::parse(&data[f.start..f.end]),
                SyncParse::Frame(_, first_len) if first_len < f.end - f.start
            )
        })
    {
        anchor.hold_final_au = true;
    }

    let mut elapsed = 0u64;
    // E-AC-3 dependent-substream hold-back (issue #1186): the final whole
    // access unit may still gain a dependent substream from the next PES, so it
    // is carried instead of emitted — together with whatever partial tail
    // follows it, provided the two are contiguous and fit the carry bound.
    let carry_limit = audio_carry_limit(kind);
    let held_from: Option<usize> = plan.as_ref().and_then(|p| {
        let last = p.frames.last()?;
        let tail_start = data.len() - p.tail.len();
        (matches!(kind, AudioKind::Eac3)
            && anchor.hold_final_au
            && last.data.is_some()
            && last.end == tail_start
            && data.len() - last.start <= carry_limit)
            .then_some(last.start)
    });
    // Every frame split out of this access unit came from the same PES packet,
    // so they share that PES header's raw 90 kHz wire stamps — that, not the
    // rescaled per-frame value, is what `Provenance` means (media plane step
    // 2c: the source container's original stamps, pre-unwrap).
    let au_provenance = ts_provenance(to_ticks(dts_uw), to_ticks(pts_uw));
    // Build one audio Sample at `elapsed` samples into this access unit:
    // `dts0`/`pts0` (the AU's resolved track-tick base) plus the per-frame
    // `elapsed` intrinsic samples (issue #556 semantics preserved exactly —
    // media plane step 2c stores them directly instead of discarding them
    // into a write-only `SourceTiming`; issue B5: `dts0`/`pts0` are now
    // frame-exact rather than re-derived from the lossy wire clock per AU).
    let audio_sample = |data: bytes::Bytes, duration: u32, elapsed: u64| -> Result<Sample> {
        let dts = dts0 + elapsed as i64;
        let pts = pts0 + elapsed as i64;
        Ok(
            Sample::from_raw(data, Some(dts), Some(pts), Some(duration))?
                .with_provenance(au_provenance),
        )
    };
    match kind {
        // AAC (ISO/IEC 13818-7 §6.2): the CRC (if present) is stripped with the
        // header (C11, #1012) and duration scales with the raw data blocks the
        // frame carries — both folded into `plan_audio_frames`.
        AudioKind::Aac
        | AudioKind::MpegAudio { .. }
        | AudioKind::Ac3
        | AudioKind::Eac3
        | AudioKind::Dts
        | AudioKind::Ac4 { .. } => {
            if let Some(plan) = &plan {
                for (i, f) in plan.frames.iter().enumerate().skip(held_done) {
                    if held_from.is_some() && i + 1 == plan.frames.len() {
                        // Held back in `anchor.carry` below: neither emitted
                        // nor counted into the cursor.
                        break;
                    }
                    if let Some(payload) = &f.data {
                        events.push_back(DemuxEvent::Sample {
                            track_id,
                            sample: audio_sample(
                                shared_frame(&shared, au_data, payload),
                                f.duration,
                                elapsed,
                            )?,
                        });
                    }
                    elapsed += f.duration as u64;
                }
            }
        }
    }

    // Advance the persistent anchor by this AU's total intrinsic duration so
    // the *next* AU continues the frame-exact cursor instead of re-deriving
    // it from the wire clock (issue B5). `anchor_dts_uw`/`anchor_pts_uw`/
    // `ticks_since_anchor` stay fixed at the point they were last
    // (re-)established (this AU's own values, on a fresh anchor; carried
    // forward otherwise) — they exist purely to predict the *next* AU's
    // expected wire position for drift detection, never to derive a dts/pts.
    let (anchor_dts_uw, anchor_pts_uw, ticks_since_anchor) = match (fresh_anchor, &seed) {
        (false, Some(seed)) => (
            seed.anchor_dts_uw,
            seed.anchor_pts_uw,
            seed.ticks_since_anchor,
        ),
        // The wire anchor sits `lead_ticks` past the cursor's start (the
        // carried frame precedes it), so the cursor is already that far on.
        _ => (dts_uw, pts_uw, -lead_ticks),
    };
    anchor.seed = Some(AudioAnchorSeed {
        next_dts: dts0 + elapsed as i64,
        next_pts: pts0 + elapsed as i64,
        anchor_dts_uw,
        anchor_pts_uw,
        ticks_since_anchor: ticks_since_anchor + elapsed as i64,
    });
    // Hold the unfinished tail for the next PES of this PID — never more than
    // one frame's worth (see [`audio_carry_limit`]).
    if let Some(from) = held_from {
        anchor.carry = data[from..].to_vec();
        anchor.carry_provenance = Some(au_provenance);
    } else if let Some(plan) = &plan {
        if plan.tail.len() <= carry_limit {
            anchor.carry = plan.tail.to_vec();
            anchor.carry_provenance = Some(au_provenance);
        } else {
            events.push_back(DemuxEvent::damage(
                Damage::new(
                    DamageKind::MediaUnitDropped,
                    Severity::Degraded,
                    "audio frame tail",
                )
                .with_track(track_id),
            ));
        }
    }
    Ok(track_id)
}

/// Emit the whole frames still held in a live audio track's carry at end of
/// input (issue #1186): the E-AC-3 final access unit held back for a possible
/// dependent substream (see [`AudioAnchor::hold_final_au`]). A partial frame
/// tail yields no whole frame and is dropped, as before.
fn flush_audio_carry(
    kind: &AudioKind,
    anchor: &mut AudioAnchor,
    track_id: TrackId,
    events: &mut VecDeque<DemuxEvent>,
) -> Result<()> {
    let carry = core::mem::take(&mut anchor.carry);
    let (Some(seed), false) = (anchor.seed, carry.is_empty()) else {
        return Ok(());
    };
    let mut findings = broadcast_bitstream::Findings::new();
    let mut plan = plan_audio_frames(kind, &carry, 0, &mut findings);
    for finding in findings.into_vec() {
        events.push_back(DemuxEvent::damage(
            Damage::from(finding).with_track(track_id),
        ));
    }
    scale_plan_durations(&mut plan, anchor.duration_scale);
    let Some(plan) = plan else {
        return Ok(());
    };
    let mut elapsed = 0i64;
    for f in &plan.frames {
        if let Some(payload) = &f.data {
            let mut sample = Sample::from_raw(
                payload.to_vec(),
                Some(seed.next_dts + elapsed),
                Some(seed.next_pts + elapsed),
                Some(f.duration),
            )?;
            if let Some(p) = anchor.carry_provenance {
                sample = sample.with_provenance(p);
            }
            events.push_back(DemuxEvent::Sample { track_id, sample });
        }
        elapsed += f.duration as i64;
    }
    // Advance the cursor past what was emitted: on a mid-stream flush (the
    // carry is dropped after a loss) the next access unit must not be stamped
    // on top of the one just flushed.
    anchor.seed = Some(AudioAnchorSeed {
        next_dts: seed.next_dts + elapsed,
        next_pts: seed.next_pts + elapsed,
        ticks_since_anchor: seed.ticks_since_anchor + elapsed,
        ..seed
    });
    Ok(())
}

/// Does this E-AC-3 config carry dependent substreams (a `dec3` substream entry
/// with `num_dep_sub > 0`, ETSI TS 102 366 §F.6.2.12, or a `chan_loc` built
/// from a dependent frame's `chanmap`, §F.6.2.13)? Only then can a dependent
/// frame begin a PES, so only then is the final access unit held back (see
/// [`AudioAnchor::hold_final_au`]). `num_dep_sub` alone is not enough: it is
/// the dependent frame's `substreamid`, which is 0 for the first one.
fn eac3_has_dependent_substreams(config: &CodecConfig) -> bool {
    matches!(config, CodecConfig::Eac3 { config, .. }
        if config.substreams.iter().any(|s| s.num_dep_sub > 0 || s.chan_loc.is_some()))
}

/// Apply one access unit to an already-live track, emitting whatever
/// [`DemuxEvent::Sample`]s it resolves.
///
/// `provenance` is the track's PID sidecar, stamped on any
/// [`DemuxEvent::DisplayChanged`] raised for this access unit. `display` is
/// the display state decided for it by [`LiveTrack::display`] (after that
/// tracker has advanced), which its `Sample` carries.
fn push_live_au(
    live: &mut LiveTrack,
    data: &bytes::Bytes,
    pts_uw: i128,
    dts_uw: i128,
    dts_source: DtsSource,
    provenance: EventProvenance,
    display: Option<Arc<DisplayInfo>>,
    events: &mut VecDeque<DemuxEvent>,
) -> Result<()> {
    (|| -> Result<()> {
        let track_id = live.track_id;
        let live_damaged = live.damaged_au;
        match &mut live.kind {
            LiveKind::Video {
                pending,
                last_duration,
                codec,
                paff,
            } => {
                use broadcast_bitstream::slice_header::AvcPicture;
                // The events this access unit raises travel with its own slot and
                // are pushed immediately before its Sample (design §6.5). A PAFF
                // second field merges into the first field's slot below, so its
                // events are carried over into that slot.
                let raised = PendingDisplayEvents {
                    config: live.pending_config.take(),
                    display: live.display.take(),
                };
                let (bytes, is_sync) = video_sample_bytes(*codec, data);
                let mut this_field = None;
                if *codec == VideoCodec::H264
                    && let AvcPicture::Field(second) = paff.params.classify_au(data)
                {
                    if let (Some(first), Some(p)) = (paff.first_field, pending.as_mut())
                        && first.pairs_with(&second)
                        && (0..=MAX_FIELD_PAIR_DTS_TICKS).contains(&(dts_uw - p.dts_uw))
                    {
                        // Second field of a complementary pair: one sample, the
                        // first field's timestamps; drop its AUD (one AU = one AUD).
                        let raised = PendingDisplayEvents {
                            config: p.pending_events.config.take().or(raised.config),
                            display: p.pending_events.display.take().or(raised.display),
                        };
                        let second = annexb_to_length_prefixed_no_aud(data);
                        let mut merged = Vec::with_capacity(p.data.len() + second.len());
                        merged.extend_from_slice(&p.data);
                        merged.extend_from_slice(&second);
                        p.data = merged.into();
                        p.damaged |= live_damaged;
                        p.pending_events = raised;
                        paff.first_field = None;
                        return Ok(());
                    }
                    this_field = Some(second);
                }
                paff.first_field = this_field;
                advance_one_behind(
                    pending,
                    last_duration,
                    OneBehindAu {
                        data: bytes,
                        is_sync,
                        damaged: live_damaged,
                        pts_uw,
                        dts_uw,
                        dts_source,
                        display,
                        pending_events: raised,
                    },
                    false,
                    track_id,
                    provenance,
                    events,
                );
            }
            LiveKind::Data {
                pending,
                last_duration,
            } if dts_source == DtsSource::Unanchored => {
                // A data access unit with no time to give it (a padding PES or
                // an unstamped private PES ahead of the PID's first stamp) is
                // delivered untimed, as a section is, rather than stamped
                // 0: a zero there read as a time tens of thousands of seconds
                // before the media (broadcast-client #4859).
                flush_one_behind(pending, *last_duration, track_id, provenance, events);
                let mut sample = Sample::new(data.clone(), None, None, None, true)?;
                sample.flags = sample.flags.with_damaged(live_damaged);
                events.push_back(DemuxEvent::Sample { track_id, sample });
            }
            LiveKind::Data {
                pending,
                last_duration,
            } => {
                advance_one_behind(
                    pending,
                    last_duration,
                    OneBehindAu {
                        data: data.clone(),
                        is_sync: true,
                        damaged: live_damaged,
                        pts_uw,
                        dts_uw,
                        dts_source,
                        display,
                        pending_events: PendingDisplayEvents::default(),
                    },
                    true,
                    track_id,
                    provenance,
                    events,
                );
            }
            LiveKind::Audio {
                sample_rate,
                kind,
                anchor,
                ..
            } => {
                // Sticky: the announced config says whether dependents exist, and
                // `emit_audio_au` also sets it on seeing one (a track promoted from
                // an unverified first frame announces no dependent substream).
                anchor.hold_final_au |= eac3_has_dependent_substreams(&live.config);
                let first_new = events.len();
                emit_audio_au(
                    kind,
                    *sample_rate,
                    anchor,
                    data,
                    pts_uw,
                    dts_uw,
                    track_id,
                    provenance,
                    events,
                )?;
                if live_damaged {
                    for event in events.iter_mut().skip(first_new) {
                        if let DemuxEvent::Sample { sample, .. } = event {
                            sample.flags = sample.flags.with_damaged(true);
                        }
                    }
                }
            }
            LiveKind::MpegH {
                pending,
                last_duration,
            } => {
                let is_sync = find_mpegh3da_config(data).is_some();
                advance_one_behind(
                    pending,
                    last_duration,
                    OneBehindAu {
                        data: data.clone(),
                        is_sync,
                        damaged: live_damaged,
                        pts_uw,
                        dts_uw,
                        dts_source,
                        display,
                        pending_events: PendingDisplayEvents::default(),
                    },
                    true,
                    track_id,
                    provenance,
                    events,
                );
            }
            LiveKind::Section => {
                // Sections carry no timestamp at all (`pts_uw`/`dts_uw` are dummy
                // zeros from `on_completed_section`, never read here) — emit
                // immediately, no lookahead, and never fabricate a dts/pts/duration.
                events.push_back(DemuxEvent::Sample {
                    track_id,
                    sample: Sample::new(data.clone(), None, None, None, true)?,
                });
            }
        }
        Ok(())
    })()
}

/// Track a live track's in-band codec-configuration **content**, access unit by
/// access unit, returning the new config when that content actually changes
/// (r04-W51).
///
/// "The content a decoder configuration would contain" — never the framing, and
/// never a single access unit's view of it:
///
/// * **AVC/HEVC**: the parameter sets themselves. A probe over *one* access
///   unit cannot see an SPS that arrived in an earlier one, and encoders
///   routinely split SPS and PPS across access units (and put both in the
///   first). Each set is therefore remembered as it appears — VPS, SPS and PPS
///   tracked separately — and the event fires only when one of them actually
///   changes value, or one goes from absent to present. That also makes an
///   identical repeat (the common case: the same SPS+PPS in every keyframe)
///   emit nothing.
/// * **AAC**: the `AudioSpecificConfig` the ADTS header implies — its
///   `audioObjectType`, `samplingFrequencyIndex` and `channelConfiguration`
///   only (ISO/IEC 14496-3 §1.6.2.1). The *raw* ADTS header must never be
///   compared: it also carries the 13-bit `aac_frame_length`, which differs on
///   every single frame, so comparing it reported a config change for
///   practically every AAC access unit.
/// * **Anything else** (no in-band config): `None` — MPEG-2 video's config is
///   only geometry and opaque data's comes from the PMT, so a change cannot be
///   seen here. Those keep their original config, exactly as documented.
fn reprobe_if_config_changed(
    stream: &mut StreamState,
    live: &mut LiveTrack,
    data: &[u8],
    findings: &mut broadcast_bitstream::Findings,
) -> Option<(CodecConfig, Timescale)> {
    let changed = match stream.codec {
        Codec::H264 | Codec::Hevc => {
            observe_parameter_sets(stream.codec, data, &mut live.parameter_sets)
        }
        Codec::Aac => {
            let (_, hdr) = counted_scan(data, |scan| find_sync::<AdtsSync>(data, scan))?;
            // Serializing an ADTS-derived config cannot fail (no `trailing`,
            // buffer sized by `serialized_len`); degrade to "no observation"
            // rather than carry an `unwrap` in library code.
            let asc = AudioSpecificConfig::from_adts_header(&hdr)
                .try_to_bytes()
                .ok()?;
            if live.config_header.as_deref() == Some(asc.as_slice()) {
                false
            } else {
                live.config_header = Some(asc);
                true
            }
        }
        _ => return None,
    };
    if !changed {
        return None;
    }
    // A fresh probe recovers the new config with the same code path the first
    // one used. For AVC/HEVC the probe needs the parameter sets, which may be
    // spread over several access units, so it is fed the accumulated set: the
    // probe's own accumulation is seeded from the track's, and this access
    // unit's copies are appended.
    let descriptors = stream.descriptors.clone();
    let mut probe = initial_probe(stream.codec);
    seed_probe_parameter_sets(&mut probe, &live.parameter_sets);
    let recovered = finalize_probe(stream.codec, &descriptors, &mut probe, data, findings);
    let (config, timescale, _kind) = recovered?;
    Some((config, timescale))
}

/// The [`NalCodec`] of a video [`Codec`] whose parameter sets are validated.
fn nal_codec_of(codec: Codec) -> NalCodec {
    match codec {
        Codec::Hevc => NalCodec::Hevc,
        _ => NalCodec::Avc,
    }
}

/// Count the parameter-set NALs in `data` that look like one (header type
/// SPS/PPS, or VPS/SPS/PPS for HEVC) but fail
/// [`parameter_set_is_valid`](broadcast_bitstream::nal::parameter_set_is_valid).
fn count_invalid_parameter_sets(codec: Codec, data: &[u8]) -> usize {
    match codec {
        Codec::H264 | Codec::Hevc => {
            broadcast_bitstream::annexb::parameter_sets(nal_codec_of(codec), data).invalid_count()
        }
        _ => 0,
    }
}

/// The parameter sets a track has seen, each remembered separately so an
/// SPS/PPS split across access units still compares as a whole (r04-W51).
#[derive(Default, Clone)]
struct ParameterSets {
    vps: ParamSlot,
    sps: ParamSlot,
    pps: ParamSlot,
}

/// Upper bound on distinct PPS ids remembered: `pic_parameter_set_id` is in
/// the range 0 to 255 for H.264 (ITU-T H.264 clause 7.4.2.2,
/// `private/specs/itu_t_h264_avc.pdf`) and 0 to 63 for H.265 (ITU-T H.265
/// clause 7.4.3.3, `private/specs/itu_t_h265_hevc.pdf`), so a conformant
/// stream never names more than 256 distinct ids; it only bounds a hostile
/// one.
const MAX_SEEN_PARAMETER_SETS: usize = 256;

/// One parameter-set type's state: the NAL the track's config is built from
/// (`current`) and, for PPS, the content last announced for each id (`by_id`).
///
/// Encoders routinely carry several PPS ids at once — orf1 cycles three
/// (issue #1166) — and re-send them in a rotating order. A single "last seen"
/// slot compared against each arrival reads every rotation step as a change
/// (A, B, A, B, ...). The PPS is therefore keyed by its
/// `pic_parameter_set_id` (the first syntax element of H.264 §7.3.2.2 and
/// H.265 §7.3.2.3.1): re-sending an id with the **same** bytes is never a
/// change, however the ids interleave; an id announced for the first time, or
/// re-announced with **different** bytes, is. The latter makes A -> B -> A on
/// one id (an encoder switching settings and back) a change at *every* switch
/// — a "never seen before" test misses the return to an already-seen A
/// (issue #1186). SPS/VPS do not rotate and use [`ParamSlot::record_current`].
#[derive(Default, Clone)]
struct ParamSlot {
    current: Option<Vec<u8>>,
    by_id: Vec<(u64, Vec<u8>)>,
}

impl ParamSlot {
    /// Fold in one NAL of a type that does **not** rotate (SPS, VPS): any
    /// difference from the current set is a change, so switching A -> B -> A
    /// (a resolution change and back) is reported at every switch.
    fn record_current(&mut self, bytes: &[u8]) -> bool {
        if self.current.as_deref() == Some(bytes) {
            return false;
        }
        self.current = Some(bytes.to_vec());
        true
    }

    /// Fold in one PPS announced for `id`; `true` if that id is new or its
    /// bytes changed (it then becomes the `current` set the config is built
    /// from).
    fn record_pps(&mut self, id: u64, bytes: &[u8]) -> bool {
        match self.by_id.iter_mut().find(|(i, _)| *i == id) {
            Some((_, known)) if known.as_slice() == bytes => return false,
            Some((_, known)) => *known = bytes.to_vec(),
            None => {
                if self.by_id.len() >= MAX_SEEN_PARAMETER_SETS {
                    self.by_id.remove(0);
                }
                self.by_id.push((id, bytes.to_vec()));
            }
        }
        self.current = Some(bytes.to_vec());
        true
    }
}

/// A PPS NAL's rotation slot: its `pic_parameter_set_id` (H.264) or
/// `pps_pic_parameter_set_id` (H.265), widened for the slot table. `u64::MAX`
/// when it does not decode, so a damaged PPS still compares by its bytes as
/// one slot.
///
/// The slot key of a PPS: the whole `pic_parameter_set_id`, which a damaged
/// stream may code above the legal range, and `u64::MAX` when it does not
/// decode.
fn pps_id(codec: Codec, nal: &[u8]) -> u64 {
    broadcast_bitstream::nal::pps_pic_parameter_set_id(nal_codec_of(codec), nal).unwrap_or(u64::MAX)
}

impl ParameterSets {
    /// Fold in `data`'s parameter sets, reporting whether any of them
    /// **changed**: a NAL whose bytes this track has never carried before
    /// (a set that was absent and is now present, a new id, or a replaced
    /// one). A NAL already seen — which is what an encoder repeating its
    /// headers on every keyframe, in any rotation of its PPS/SPS ids, produces
    /// — is not a change.
    fn observe(&mut self, codec: Codec, data: &[u8]) -> bool {
        if !matches!(codec, Codec::H264 | Codec::Hevc) {
            return false;
        }
        let found = broadcast_bitstream::annexb::parameter_sets(nal_codec_of(codec), data);
        let mut changed = false;
        for nal in found.vps() {
            changed |= self.vps.record_current(nal);
        }
        for nal in found.sps() {
            changed |= self.sps.record_current(nal);
        }
        for nal in found.pps() {
            changed |= self.pps.record_pps(pps_id(codec, nal), nal);
        }
        changed
    }
}

/// Record `data`'s parameter sets on `sets`, returning whether any changed.
fn observe_parameter_sets(codec: Codec, data: &[u8], sets: &mut ParameterSets) -> bool {
    sets.observe(codec, data)
}

/// Harvest parameter sets from a damaged H.264/H.265 access unit: count the
/// invalid ones as `InputDegraded` and, while the track is still probing,
/// resolve its config from the valid sets so a lossy start does not wait for
/// the next access unit (issue G1). Damaged slice data is never delivered.
fn harvest_damaged_au(
    stream: &mut StreamState,
    pid: Pid,
    data: &[u8],
    events: &mut VecDeque<DemuxEvent>,
) {
    if !matches!(stream.codec, Codec::H264 | Codec::Hevc) {
        return;
    }
    // A parameter set from a damaged access unit may only seed a track
    // that is still at its very first access unit: a stray damaged fragment
    // later in a stream must not promote a phantom track.
    if stream.probe_aus > 0 || stream.backlog_bytes > 0 {
        return;
    }
    let Ok((pes, _)) = PesPacket::parse_unit(data) else {
        return;
    };
    if pes.payload.is_empty() {
        return;
    }
    let data = pes.payload;

    let track_id = match &stream.track {
        Some(TrackState::Live(live)) => Some(live.track_id),
        _ => None,
    };
    for _ in 0..count_invalid_parameter_sets(stream.codec, data) {
        report_degradation(
            events,
            track_id,
            stream.media_time(),
            InputDegradation::InvalidParameterSet,
            EventProvenance {
                pid: Some(pid),
                packet_index: None,
                program_number: None,
            },
        );
    }
    // Only probing tracks benefit; live tracks are left untouched.
    if !matches!(stream.track, Some(TrackState::Probing { .. })) {
        return;
    }

    let descriptors = stream.descriptors.clone();
    let Some(track) = stream.track.take() else {
        stream.track = None;
        return;
    };
    let new_track = match track {
        TrackState::Probing { mut probe, backlog } => {
            let mut findings = broadcast_bitstream::Findings::new();
            let resolved =
                finalize_probe(stream.codec, &descriptors, &mut probe, data, &mut findings);
            report_parse_findings(events, findings, stream.pes_start_offset, None, None);
            match resolved {
                Some((config, timescale, kind)) => {
                    stream.damaged_promotion = true;
                    TrackState::Parked(Box::new(ParkedTrack {
                        config,
                        timescale,
                        kind,
                        backlog,
                    }))
                }
                None => TrackState::Probing { probe, backlog },
            }
        }
        other => other,
    };
    stream.track = Some(new_track);
}

/// Seed a fresh [`ConfigProbe`] with parameter sets already known for the
/// track, so a re-probe of a single access unit is not blind to an SPS that
/// arrived in an earlier one (r04-W51).
fn seed_probe_parameter_sets(probe: &mut ConfigProbe, sets: &ParameterSets) {
    match probe {
        ConfigProbe::H264 { sps, pps } => {
            sps.clone_from(&sets.sps.current);
            pps.clone_from(&sets.pps.current);
        }
        ConfigProbe::Hevc { vps, sps, pps, .. } => {
            vps.clone_from(&sets.vps.current);
            sps.clone_from(&sets.sps.current);
            pps.clone_from(&sets.pps.current);
        }
        _ => {}
    }
}

/// Feed the newest access unit into a probing [`ConfigProbe`], returning the
/// finished config the moment it becomes recoverable. The caller owns
/// transferring the PID's backlog into [`TrackState::Parked`].
///
/// **Only `latest` is ever scanned.** Every probe below used to walk the whole
/// backlog from the start (`backlog.iter().find_map(..)`) on *every* incoming
/// access unit, with byte-by-byte sync scans inside (r04-W47): a PID whose
/// config never resolves — garbage payload, or an ADTS `sampling_frequency_
/// index` of 13/14 that [`sfi_to_hz`] rejects — grew toward
/// [`TsDemuxLimits::max_probe_backlog_bytes`] while re-scanning it each access unit, costing
/// O(n²) byte probes per PID (≈4 × 10⁹ on a 2 000-PES PID). Scanning only the
/// newest access unit is both what the H.264/HEVC arms already did and
/// sufficient: a codec's config header is repeated in-band often enough that
/// one access unit is representative (a parameter set / frame header / MHAS
/// config arrives within the first access unit or two in any real stream).
fn finalize_probe(
    codec: Codec,
    descriptors: &[u8],
    probe: &mut ConfigProbe,
    latest: &[u8],
    findings: &mut broadcast_bitstream::Findings,
) -> Option<(CodecConfig, Timescale, LiveKind)> {
    // One pass over the newest access unit — the thing the r04-W47 bound is
    // about. Counted here so the H.264/HEVC arms, whose NAL walk has no
    // byte-by-byte sync scanner to count, are covered too.
    record_probe_pass();
    match probe {
        ConfigProbe::Data => {
            let Codec::Data(stream_type) = codec else {
                // Probe/codec mismatch. Unreachable by construction today: a
                // PMT version change that reclassifies a PID's `stream_type`
                // tears the PID down and re-registers it
                // (`StreamingTsDemux::apply_pmt_diff`), which rebuilds the
                // `ConfigProbe` — and the `Carrier` — for the *new* codec,
                // rather than writing `stream.codec` in place under a probe
                // built for the old one.
                //
                // It is not asserted, though. This is a
                // `#![forbid(unsafe_code)]` library parsing untrusted remote
                // broadcast input, so a broken invariant must degrade, never
                // abort the host process: returning `None` simply leaves the
                // PID unresolved, and the existing abandonment paths conclude
                // it — `MAX_PROBE_BACKLOG_BYTES` while running, or `finish()`'s
                // `TrackAbandoned { reason: AbandonReason::ConfigUnrecoverable }`
                // at end of input.
                return None;
            };
            let carriage = data_carriage(stream_type);
            let kind = match carriage {
                DataCarriage::Pes => LiveKind::Data {
                    pending: None,
                    last_duration: 0,
                },
                DataCarriage::Sections => LiveKind::Section,
            };
            Some((
                CodecConfig::Data {
                    identity: crate::ir::DataIdentity::Ts {
                        stream_type,
                        descriptors: descriptors.to_vec(),
                        carriage,
                    },
                },
                VIDEO_TIMESCALE,
                kind,
            ))
        }
        ConfigProbe::H264 { sps, pps } => {
            // Accumulate across access units: a parameter set is often split
            // over one access unit per NAL (an encoder emits SPS and PPS in
            // separate PES packets), and since r04-W47 only the newest access
            // unit is scanned — so the field that held the SPS two access
            // units ago is what carries it forward.
            let found = broadcast_bitstream::annexb::parameter_sets(nal_codec_of(codec), latest);
            if sps.is_none() {
                *sps = found.sps().first().map(|nal| nal.to_vec());
            }
            if pps.is_none() {
                *pps = found.pps().first().map(|nal| nal.to_vec());
            }
            let (sps_bytes, pps_bytes) = (sps.as_ref()?, pps.as_ref()?);
            // Coded dimensions + high-profile chroma/bit-depth from the SPS
            // (ISO/IEC 14496-10 §7.3.2.1.1) — the TS in-band parameter set
            // carries them (0/None if undecodable).
            let info = broadcast_bitstream::sps::decode_avc_sps(sps_bytes).ok();
            let (width, height) = info
                .as_ref()
                .map(|i| {
                    (
                        i.width().min(u16::MAX as u32) as u16,
                        i.height().min(u16::MAX as u32) as u16,
                    )
                })
                .unwrap_or((0, 0));
            let config = broadcast_bitstream::codec_config_ext::avc_config_from_sps_pps(
                alloc::vec![AvcSps::new(sps_bytes.clone())],
                alloc::vec![AvcPps::new(pps_bytes.clone())],
            )
            .ok()?;
            Some((
                CodecConfig::Avc {
                    config,
                    width,
                    height,
                },
                VIDEO_TIMESCALE,
                LiveKind::Video {
                    pending: None,
                    last_duration: 0,
                    codec: VideoCodec::H264,
                    paff: PaffPairing::default(),
                },
            ))
        }
        ConfigProbe::Hevc {
            vps,
            sps,
            pps,
            hdr_sei,
        } => {
            // Accumulated across access units, exactly like the H.264 arm
            // above (r04-W47: only the newest access unit is scanned).
            let found = broadcast_bitstream::annexb::parameter_sets(NalCodec::Hevc, latest);
            if vps.is_none() {
                *vps = found.vps().first().map(|nal| nal.to_vec());
            }
            if sps.is_none() {
                *sps = found.sps().first().map(|nal| nal.to_vec());
            }
            if pps.is_none() {
                *pps = found.pps().first().map(|nal| nal.to_vec());
            }
            for nal in iter_annexb_nals(latest) {
                if nal_unit_type(NalCodec::Hevc, nal) != Some(HEVC_PREFIX_SEI_NUT) {
                    continue;
                }
                let mut have = HdrStaticMetadata::default();
                for kept in hdr_sei.iter() {
                    have.absorb_hevc_sei_nal(kept, findings);
                }
                let mut with = have;
                with.absorb_hevc_sei_nal(nal, findings);
                if with != have
                    && let Ok(Some(declarative)) = with.to_hevc_declarative_sei_nal()
                {
                    hdr_sei.clear();
                    hdr_sei.push(declarative);
                }
            }
            // Decode the SPS for geometry + profile/tier/level/chroma/bit-depth.
            // Without it the hvcC PTL fields cannot be filled — stay probing
            // (never fatal — issue #467). VPS/PPS are optional: whichever have
            // been seen by the time SPS resolves are included (real encoders
            // always bundle VPS+SPS+PPS in the same access unit).
            let sps_bytes = sps.as_ref()?;
            let info = broadcast_bitstream::sps::decode_hevc_sps(sps_bytes).ok()?;
            let width = info.width().min(u16::MAX as u32) as u16;
            let height = info.height().min(u16::MAX as u32) as u16;

            let config = broadcast_bitstream::codec_config_ext::hevc_config_from_sps_pps_vps(
                vps.clone(),
                sps_bytes.clone(),
                pps.clone(),
                hdr_sei.to_vec(),
            )
            .ok()?;
            Some((
                CodecConfig::Hevc {
                    config,
                    width,
                    height,
                },
                VIDEO_TIMESCALE,
                LiveKind::Video {
                    pending: None,
                    last_duration: 0,
                    codec: VideoCodec::Hevc,
                    paff: PaffPairing::default(),
                },
            ))
        }
        ConfigProbe::Vvc { vps, sps, pps } => {
            let found = broadcast_bitstream::annexb::parameter_sets(NalCodec::Vvc, latest);
            if vps.is_none() {
                *vps = found.vps().first().map(|nal| nal.to_vec());
            }
            if sps.is_none() {
                *sps = found.sps().first().map(|nal| nal.to_vec());
            }
            if pps.is_none() {
                *pps = found.pps().first().map(|nal| nal.to_vec());
            }
            let sps_bytes = sps.as_ref()?;
            let info = broadcast_bitstream::sps::decode_vvc_sps(sps_bytes).ok()?;
            let width = info.width().min(u16::MAX as u32) as u16;
            let height = info.height().min(u16::MAX as u32) as u16;
            let config = broadcast_bitstream::codec_config_ext::vvc_config_from_parameter_sets(
                vps.clone(),
                sps_bytes.clone(),
                pps.clone(),
            )
            .ok()?;
            Some((
                CodecConfig::Vvc {
                    config,
                    width,
                    height,
                },
                VIDEO_TIMESCALE,
                LiveKind::Video {
                    pending: None,
                    last_duration: 0,
                    codec: VideoCodec::Vvc,
                    paff: PaffPairing::default(),
                },
            ))
        }
        ConfigProbe::Ac4 => {
            let dsi = ac4_dsi_from_descriptors(descriptors)?;
            let timing = Ac4FrameTiming::from_dsi(&dsi).ok()?;
            let timescale = Timescale::try_new(timing.timescale()).ok()?;
            Some((
                CodecConfig::Ac4 {
                    config: isobmff::ac4::Ac4SpecificBox::new(dsi),
                    channel_count: AC4_CHANNEL_COUNT_UNSPECIFIED,
                    sample_rate: timing.base_sampling_frequency(),
                    sample_size: AUDIO_SAMPLE_SIZE_BITS,
                },
                timescale,
                LiveKind::Audio {
                    sample_rate: timescale,
                    kind: AudioKind::Ac4 {
                        sample_delta: timing.sample_delta(),
                    },
                    anchor: AudioAnchor::default(),
                    padding: GaplessTrim::NONE,
                },
            ))
        }
        ConfigProbe::Mpeg2Video => {
            // Geometry from the first sequence_header() seen in the stream.
            let seq = Mpeg2SeqHeader::find(latest).ok()?;
            let esds = mpeg2_video_esds();
            Some((
                CodecConfig::Mpeg2Video {
                    esds,
                    width: seq.width(),
                    height: seq.height(),
                },
                VIDEO_TIMESCALE,
                LiveKind::Video {
                    pending: None,
                    last_duration: 0,
                    codec: VideoCodec::Mpeg2,
                    paff: PaffPairing::default(),
                },
            ))
        }
        ConfigProbe::MpegAudio { is_mpeg2 } => {
            // Resync within the newest buffered PES payload (issue #638) -- a
            // real broadcast payload is not guaranteed to start on a frame
            // sync.
            let (sync_offset, first) =
                counted_scan(latest, |scan| find_sync::<MpegAudioSync>(latest, scan))?;
            let lame_window = &latest[sync_offset..];
            if broadcast_bitstream::parse_lame_tag(lame_window).is_err() {
                findings.push(broadcast_bitstream::ParseFinding::lame_tag(0));
            }
            let padding = lame_padding(lame_window).unwrap_or(GaplessTrim::NONE);
            let timescale = Timescale::try_new(first.sample_rate()).ok()?;
            let samples_per_frame = first.samples_per_frame();
            Some((
                mpeg_audio_config(&first, *is_mpeg2),
                timescale,
                LiveKind::Audio {
                    sample_rate: timescale,
                    kind: AudioKind::MpegAudio { samples_per_frame },
                    anchor: AudioAnchor::default(),
                    padding,
                },
            ))
        }
        ConfigProbe::Aac => {
            // Resync within the newest buffered PES payload (issue #638) -- a
            // real broadcast payload is not guaranteed to start on a frame
            // sync.
            let (_, first_hdr) = counted_scan(latest, |scan| find_sync::<AdtsSync>(latest, scan))?;
            let asc = AudioSpecificConfig::from_adts_header(&first_hdr);
            let sample_rate =
                SamplingFrequencyIndex::from(first_hdr.sampling_frequency_index()).table_hz()?;
            // ISO/IEC 14496-3 Table 1.19: `channel_configuration` is a
            // configuration *index*, not a count — 7 means eight channels
            // (7.1), and 0 means the mapping is carried in-band by a
            // `program_config_element` in the raw data stream, so no count is
            // derivable from the header at all. Using the raw field as the
            // count reported 7.1 as 7 channels and a PCE-signalled stream as
            // zero (r04-W51, extending W16).
            let channel_count = broadcast_bitstream::aac_asc::aac_channel_count(&asc);
            let esds = EsdsBox::for_stream(
                AUDIO_ES_ID,
                OTI_MPEG4_AUDIO,
                STREAM_TYPE_AUDIO,
                0,
                0,
                Some(asc.try_to_bytes().ok()?),
            );
            let config = CodecConfig::Aac {
                esds,
                channel_count,
                sample_rate,
                sample_size: AUDIO_SAMPLE_SIZE_BITS,
            };
            let config = match crate::AudioMetadata::from_es_info(descriptors).he_aac {
                Some(profile) => config
                    .clone()
                    .with_explicit_he_aac(profile)
                    .unwrap_or(config),
                None => config,
            };
            let core_rate = Timescale::try_new(sample_rate).ok()?;
            let timescale = match config.audio_sample_rate() {
                Some(rate) => Timescale::try_new(rate).ok()?,
                None => core_rate,
            };
            Some((
                config,
                timescale,
                LiveKind::Audio {
                    sample_rate: timescale,
                    kind: AudioKind::Aac,
                    anchor: AudioAnchor {
                        duration_scale: timescale.get() / core_rate.get(),
                        ..AudioAnchor::default()
                    },
                    padding: GaplessTrim::NONE,
                },
            ))
        }
        ConfigProbe::Ac3 => {
            let start = first_sync_offset::<Ac3Sync>(latest)?;
            let info = Ac3SyncframeInfo::from_es(&latest[start..]).ok()?;
            let timescale = Timescale::try_new(info.sample_rate()).ok()?;
            Some((
                ac3_config(&info),
                timescale,
                LiveKind::Audio {
                    sample_rate: timescale,
                    kind: AudioKind::Ac3,
                    anchor: AudioAnchor::default(),
                    padding: GaplessTrim::NONE,
                },
            ))
        }
        ConfigProbe::Eac3 => eac3_probe_result(latest, Eac3Accept::ChainVerified),
        ConfigProbe::Dts => {
            let info = DtsCoreFrameInfo::from_es(latest).ok()?;
            let sample_rate = info.sample_rate();
            let timescale = Timescale::try_new(sample_rate).ok()?;
            let channel_count = info.channels() as u16;
            let config = info.into_ddts();
            Some((
                CodecConfig::Dts {
                    config,
                    codec_fourcc: isobmff::dts::DTSC_FOURCC,
                    channel_count,
                    sample_rate,
                    sample_size: AUDIO_SAMPLE_SIZE_BITS,
                },
                timescale,
                LiveKind::Audio {
                    sample_rate: timescale,
                    kind: AudioKind::Dts,
                    anchor: AudioAnchor::default(),
                    padding: GaplessTrim::NONE,
                },
            ))
        }
        ConfigProbe::MpegH => {
            // Scan the newest access unit's MHAS packets for a
            // PACTYP_MPEGH3DACFG (issue #579) — mirrors the Ac3/Eac3/Dts
            // header scans above, just over MHAS packets instead of a
            // sync-frame header.
            let config_bytes = find_mpegh3da_config(latest)?;
            // ATSC A/342-3 §5.2.2.1 / ISO/IEC 23008-3 §5.3.2: the
            // `mpegh3daConfig()` bitstream's leading byte *is*
            // `mpegh3daProfileLevelIndication` — the same value the
            // `MHADecoderConfigurationRecord` duplicates as its own field.
            if config_bytes.len() > MPEGH_CONFIG_LEN_MAX {
                return None;
            }
            let profile_level_indication = *config_bytes.first()?;
            let config = MHADecoderConfigurationRecord::new(
                profile_level_indication,
                MPEGH_REFERENCE_CHANNEL_LAYOUT_UNSPECIFIED,
                config_bytes.to_vec(),
            );
            Some((
                CodecConfig::MpegH {
                    config,
                    channel_count: MPEGH_CHANNEL_COUNT_UNSPECIFIED,
                    sample_rate: MPEGH_SAMPLE_RATE_UNSPECIFIED,
                    sample_size: AUDIO_SAMPLE_SIZE_BITS,
                },
                VIDEO_TIMESCALE,
                LiveKind::MpegH {
                    pending: None,
                    last_duration: 0,
                },
            ))
        }
    }
}

/// [`TsDemuxLimits::max_probe_backlog_bytes`] tripped for `pid` (issue B8): free the
/// backlog, signal the loss, and permanently abandon this PID's probe —
/// [`StreamingTsDemux::try_promote_ready`] treats [`TrackState::Abandoned`]
/// as resolved-without-promotion on its next pass, exactly like
/// [`StreamingTsDemux::finish`]'s own end-of-input conclusion. Emits
/// [`DemuxEvent::TrackAbandoned`] with [`AbandonReason::BudgetExceeded`]
/// (issue #774) — this PID never reached `Live`, so no `track_id` exists to
/// report; this replaces the mis-typed [`DemuxEvent::Discontinuity`] this
/// path used to emit (a budget overflow is an abandonment, not a
/// discontinuity — no track survives it to "continue" from).
fn abandon_backlog(
    stream: &mut StreamState,
    pid: Pid,
    events: &mut VecDeque<DemuxEvent>,
) -> TrackState {
    stream.backlog_bytes = 0;
    events.push_back(DemuxEvent::TrackAbandoned {
        track_id: None,
        reason: AbandonReason::BudgetExceeded,
        provenance: EventProvenance {
            pid: Some(pid),
            packet_index: None,
            program_number: None,
        },
    });
    events.push_back(DemuxEvent::damage(Damage::new(
        DamageKind::TrackDropped,
        Severity::Degraded,
        "elementary stream",
    )));
    TrackState::Abandoned
}

/// Advance a [`StreamState`]'s track lifecycle by one access unit: apply it
/// directly if already live, append it to the backlog if parked, or feed the
/// probe (transitioning `Probing` → `Parked` the moment config becomes
/// recoverable) otherwise. Never assigns a track ID or emits
/// [`DemuxEvent::TrackAdded`] itself — that is
/// [`StreamingTsDemux::try_promote_ready`]'s job, since a `Parked` track must
/// still wait for its PMT-declaration-order turn.
///
/// Every push to a `Probing`/`Parked` backlog counts against
/// [`TsDemuxLimits::max_probe_backlog_bytes`] (issue B8); an access unit for an already
/// [`TrackState::Abandoned`] PID is silently discarded (no further growth,
/// no re-abandonment).
fn advance_track(
    stream: &mut StreamState,
    pid: Pid,
    data: &bytes::Bytes,
    pts_uw: i128,
    dts_uw: i128,
    dts_source: DtsSource,
    events: &mut VecDeque<DemuxEvent>,
) -> Result<()> {
    // `StreamState.track` is `None` only transiently, inside this function and
    // `try_promote_ready` — never on entry. Degrade (drop this access unit)
    // instead of panicking if that ever stops holding: this crate is
    // `#![forbid(unsafe_code)]` and must not abort on remote input.
    let Some(track) = stream.track.take() else {
        return Ok(());
    };
    // Damaged input (issue #1171): count parameter-set NALs this access unit
    // carries that were rejected (see [`parameter_set_is_valid`]), so a consumer
    // can see the damage without the garbage ever reaching a config.
    let track_id = match &track {
        TrackState::Live(live) => Some(live.track_id),
        _ => None,
    };
    for _ in 0..count_invalid_parameter_sets(stream.codec, data) {
        report_degradation(
            events,
            track_id,
            stream.media_time(),
            InputDegradation::InvalidParameterSet,
            EventProvenance {
                pid: Some(pid),
                packet_index: None,
                program_number: None,
            },
        );
    }
    let new_track = match track {
        TrackState::Live(mut live) => {
            // A changed in-band codec-config header re-probes the track and
            // reports the new config (r04-W51). The config used to be
            // single-shot for the life of the stream, so a mid-stream SPS/PPS
            // or AAC-config change (SD↔HD ad break, re-encode, multiplex
            // reconfiguration) left the track labelled with the original
            // `avcC`/`hvcC`/`esds` and the init segment describing a stream
            // that was no longer being sent. An *unchanged* repeat emits
            // nothing — encoders re-send their headers routinely.
            //
            // The first bytes of an ADTS payload that continues a carried frame
            // are mid-frame (issue #1160): they are skipped, because a
            // header-looking byte pair there (`aac_frame_length` bits and
            // `adts_buffer_fullness` routinely read as a 12-bit `0xFFF`
            // syncword) is not a header and would flap the config.
            let mut findings = broadcast_bitstream::Findings::new();
            let skip = carried_frame_remainder(&live, data);
            let new_config = if live.skip_next_reprobe {
                let changed =
                    observe_parameter_sets(stream.codec, &data[skip..], &mut live.parameter_sets);
                if changed || count_invalid_parameter_sets(stream.codec, &data[skip..]) > 0 {
                    live.skip_next_reprobe = false;
                }
                None
            } else {
                reprobe_if_config_changed(stream, &mut live, &data[skip..], &mut findings)
            };
            // The display geometry the access unit activates (see
            // [`LiveTrack::display`]); it must be decided before the access
            // unit is applied, whether or not its codec config changed.
            let display = live.display(data, &mut findings);
            report_parse_findings(
                events,
                findings,
                stream.pes_start_offset,
                Some(live.track_id),
                Some(MediaTimeRange::at(VIDEO_TIMESCALE, to_ticks(dts_uw))),
            );
            if live.suppress_next_display_change {
                live.display = None;
                live.suppress_next_display_change = false;
            }
            if live.damaged_promotion
                && let Some((_, changed)) = &live.display
                && changed.afd
                && !changed.aspect_ratio
                && !changed.output_rect
                && !changed.default_display_rect
                && !changed.video_signal
                && !changed.overscan
                && !changed.bar_data
                && !changed.initial
            {
                live.display = None;
            }
            let provenance = EventProvenance {
                pid: Some(pid),
                packet_index: Some(stream.pes_start_offset / TS_PACKET_BYTES),
                program_number: None,
            };
            live.damaged_au = stream.unit_damaged;
            if let Some((config, timescale)) = new_config {
                live.config = config;
                live.timescale = timescale;
                let updated = TrackSpec::new(live.track_id, live.timescale, live.config.clone())
                    .with_source(pid, stream.descriptors.clone())
                    .with_padding(live.kind.padding())
                    .with_hdr10plus(live.hdr10plus);
                // Video is emitted one access unit behind ([`advance_one_behind`]):
                // an event raised while filling this access unit belongs to
                // it and is released (after the previous access unit's
                // sample) when this access unit's own slot is. So the event
                // is parked on the slot the access unit goes into, never
                // pushed immediately — pushing it first labelled the last
                // old-config picture with the new config (Phase 1a fix).
                // Audio emits an access unit's frames immediately, so the new
                // config correctly precedes them.
                if matches!(live.kind, LiveKind::Video { .. }) {
                    // Parked on the video slot this access unit goes into, so
                    // it is released immediately before that sample (§6.5).
                    live.pending_config = Some(updated);
                    push_live_au(
                        &mut live, data, pts_uw, dts_uw, dts_source, provenance, display, events,
                    )?;
                } else {
                    events.push_back(DemuxEvent::TrackUpdated(updated));
                    push_live_au(
                        &mut live, data, pts_uw, dts_uw, dts_source, provenance, display, events,
                    )?;
                }
            } else {
                push_live_au(
                    &mut live, data, pts_uw, dts_uw, dts_source, provenance, display, events,
                )?;
            }
            TrackState::Live(live)
        }
        TrackState::Abandoned => TrackState::Abandoned,
        TrackState::Parked(boxed) => {
            let mut parked = *boxed;
            stream.backlog_bytes = stream.backlog_bytes.saturating_add(held_cost(data));
            parked.backlog.push(BufferedAu {
                data: retained_view(data),
                pts_uw,
                dts_uw,
                dts_source,
                pes_offset: stream.pes_start_offset,
                damaged: stream.unit_damaged,
            });
            if stream.backlog_bytes > stream.max_backlog_bytes {
                abandon_backlog(stream, pid, events)
            } else {
                TrackState::Parked(Box::new(parked))
            }
        }
        TrackState::Probing {
            mut probe,
            mut backlog,
        } => {
            stream.backlog_bytes = stream.backlog_bytes.saturating_add(held_cost(data));
            backlog.push(BufferedAu {
                data: retained_view(data),
                pts_uw,
                dts_uw,
                dts_source,
                pes_offset: stream.pes_start_offset,
                damaged: stream.unit_damaged,
            });
            // `backlog` is never empty here: the newest access unit was just
            // pushed above. Degrade to "not resolvable yet" rather than
            // panicking if that ever stops holding.
            let Some(latest) = backlog.last() else {
                return Ok(());
            };
            // E-AC-3 prefers the window that starts at the EARLIEST held
            // independent frame, so the config describes the stream's first
            // access unit (not whichever later one happens to complete inside
            // the newest PES alone); issue #1186.
            // The held tail joined to the newest payload, built ONCE per
            // payload and shared by the three E-AC-3 users below (the
            // early-window probe, the broken-chain fallback and the next held
            // tail) instead of one allocation + copy each.
            // Gate (see `EAC3_PROBE_FULL_WALKS`): after that many full walks a
            // payload that grew the held window by less than an eighth is not
            // re-walked; it is only appended. Never reached by a stream that
            // resolves in a sane number of payloads.
            let eac3_gated = stream.codec == Codec::Eac3
                && stream.probe_walks >= EAC3_PROBE_FULL_WALKS
                && !stream.probe_tail.is_empty()
                && stream.probe_tail.len() + latest.data.len()
                    < stream.probe_walked_len
                        + Eac3Sync::MIN_FRAME_LEN
                            .max(stream.probe_walked_len / EAC3_PROBE_GROWTH_DIVISOR);
            let eac3_all: Option<Vec<u8>> = (stream.codec == Codec::Eac3 && !eac3_gated)
                .then(|| [stream.probe_tail.as_slice(), &latest.data[..]].concat());
            if let Some(all) = &eac3_all
                && !stream.probe_tail.is_empty()
            {
                // A re-walk of held bytes (a payload walked alone is cheap and
                // is not counted).
                stream.probe_walks = stream.probe_walks.saturating_add(1);
                stream.probe_walked_len = all.len();
            }
            let eac3_window: Option<&[u8]> = eac3_all
                .as_deref()
                .filter(|_| !stream.probe_tail.is_empty());
            let mut probe_findings = broadcast_bitstream::Findings::new();
            let mut resolved = match eac3_window {
                Some(w) => finalize_probe(
                    stream.codec,
                    &stream.descriptors,
                    &mut probe,
                    w,
                    &mut probe_findings,
                ),
                None => None,
            };
            if resolved.is_none() {
                resolved = finalize_probe(
                    stream.codec,
                    &stream.descriptors,
                    &mut probe,
                    &latest.data,
                    &mut probe_findings,
                );
            }
            // Audio config recovery across PES boundaries (issue #1160): a PES
            // may be shorter than a frame header, or a header may straddle two
            // of them. When the newest access unit alone does not resolve, the
            // probe is retried over a bounded window joining it to the held
            // tail of the earlier ones. (Tried only after the plain probe
            // fails, so a resolving stream pays nothing.)
            if resolved.is_none()
                && stream.codec != Codec::Eac3
                && let Some(window) =
                    audio_probe_window(stream.codec, &stream.probe_tail, &latest.data)
            {
                resolved = finalize_probe(
                    stream.codec,
                    &stream.descriptors,
                    &mut probe,
                    &window,
                    &mut probe_findings,
                );
            }
            report_parse_findings(events, probe_findings, stream.pes_start_offset, None, None);
            stream.probe_aus = stream.probe_aus.saturating_add(1);
            // Fallbacks for a first access unit that is never proven complete
            // (a lossy capture), tried only after the chain-verified attempts
            // above failed on this payload: accept one whose frame chain broke
            // (a lossy capture's frames are isolated by lost packets, and
            // waiting for a chain-verified one stalls the track, and in PMT
            // order everything behind it, for as long as the loss lasts); and,
            // after `EAC3_PROBE_MAX_FRAMES` chained frames, whatever the access
            // unit holds (as `finish` does).
            if resolved.is_none()
                && let Some(window) = eac3_all.as_deref()
                // A window shorter than one minimum syncframe cannot hold a
                // whole frame, so no fallback can resolve (all need a first
                // frame): skip the walk. Result-identical.
                && window.len() >= Eac3Sync::MIN_FRAME_LEN
            {
                resolved = eac3_probe_result(window, Eac3Accept::BrokenChain);
                // No CRC-valid access unit is held yet. Announce the track from
                // the first (unverified) frame rather than wait for one: on a
                // lossy capture intact frames can be minutes apart and every
                // track behind this one in PMT order waits too. A verified frame
                // is preferred whenever one is already held (the attempts
                // above), and `bsmod` still comes from one when the window has
                // it (`eac3_probe_result`).
                if resolved.is_none() {
                    resolved = eac3_probe_result(window, Eac3Accept::UnverifiedBrokenChain);
                }
                if resolved.is_none()
                    && let Some(start) = first_eac3_independent_offset(window, false)
                    && Ec3SyncframeInfo::from_es_all(&window[start..]).len()
                        >= EAC3_PROBE_MAX_FRAMES
                {
                    resolved = eac3_probe_result(window, Eac3Accept::Anything);
                }
            }
            stream.probe_tail = if resolved.is_some() {
                Vec::new()
            } else if eac3_gated {
                // The held tail already starts at an independent header and
                // only grows here.
                let mut tail = core::mem::take(&mut stream.probe_tail);
                tail.extend_from_slice(&latest.data);
                if tail.len() > EAC3_PROBE_TAIL_MAX {
                    tail.clear();
                }
                tail
            } else if let Some(all) = eac3_all.as_deref() {
                eac3_probe_tail(all)
            } else {
                audio_probe_next_tail(stream.codec, &stream.probe_tail, &latest.data)
            };
            // `probe_walked_len` describes the held window: it follows every
            // clear or replacement of `probe_tail`, else a stale length above
            // ~58 KiB made the gate demand growth past the tail cap, so the
            // tail cleared first and the window was never re-walked in full.
            stream.probe_walked_len = if eac3_gated && !stream.probe_tail.is_empty() {
                stream.probe_walked_len
            } else {
                stream.probe_tail.len()
            };
            match resolved {
                Some((config, timescale, kind)) => TrackState::Parked(Box::new(ParkedTrack {
                    config,
                    timescale,
                    kind,
                    backlog,
                })),
                None if stream.backlog_bytes > stream.max_backlog_bytes => {
                    stream.probe_tail = Vec::new();
                    stream.probe_walked_len = 0;
                    abandon_backlog(stream, pid, events)
                }
                None => TrackState::Probing { probe, backlog },
            }
        }
    };
    stream.track = Some(new_track);
    Ok(())
}

/// Bytes of the earlier access units an audio probe keeps/joins at a PES
/// boundary for the header-only framings (MPEG audio, ADTS, AC-3, DTS): a frame
/// header is at most a dozen or so bytes (DTS core's 88-bit fixed fields are the
/// longest), so a window this size across the boundary catches a header split
/// there (issue #1160).
const AUDIO_PROBE_BOUNDARY_BYTES: usize = 16;

/// A re-walk is only worth it when the held window grew by at least an eighth
/// since the last one.
const EAC3_PROBE_GROWTH_DIVISOR: usize = 8;

/// Syncframes an E-AC-3 probe may hold while waiting for its first access unit
/// to complete (an independent frame, its dependent frames, then the next
/// access unit's independent frame; issue #1186). An implementation bound, not
/// a spec value: an access unit this long never completing means the data is
/// not E-AC-3 framing. Once the probe holds this many chained frames without
/// the access unit completing it resolves from them anyway (as end of input
/// does) rather than wait for a completion that is not coming and, in PMT
/// order, hold up the tracks behind it. Counted in frames, not PES payloads,
/// so it does not depend on how a muxer cuts PES packets (a 1-byte PES must
/// not trigger it). The price is the #1186 hazard in its worst case: a
/// dependent substream that never arrives is not signalled.
const EAC3_PROBE_MAX_FRAMES: usize = 16;

/// Access units a `Probing` PID may hold back later-ranked `Parked` PIDs. PMT
/// declaration order is kept whenever the earlier PID resolves in time, but a
/// probe that has seen this many access units without resolving no longer
/// blocks them: they are promoted past it, and it is promoted whenever (if
/// ever) it does resolve. An implementation bound. It applies to non-video
/// heads only: a *video* probe legitimately waits a whole GOP for its
/// parameter sets, and skipping it would give the video a later track id than
/// audio PIDs that were promoted past it, so a video head blocks until it
/// resolves or [`TsDemuxLimits::max_probe_backlog_bytes`] abandons it.
const PROBE_HEAD_BLOCK_AUS: u32 = 512;

/// Bytes the PIDs *behind* a completely silent head (not one payload-bearing TS
/// packet since it was declared) must have parked before the head stops holding
/// them back, whatever its codec. This is the bound [`PROBE_HEAD_BLOCK_AUS`]
/// cannot provide: with no packet there is no access unit to count, and nothing
/// on the head's own PID grows toward [`TsDemuxLimits::max_probe_backlog_bytes`], so a video
/// PID declared in the PMT but never sent (a radio service with a stale video
/// entry, a feed whose video is dropped upstream) blocked every later track
/// until end of input (`finish()`) in 0.26.0, which has no step-over at all
/// (it held later tracks behind a head that never resolved until the byte cap
/// abandoned them, and for a silent head not even then).
///
/// The criterion is the sum of [`StreamState::backlog_bytes`] over every
/// unresolved PID other than the head, compared with half of
/// [`TsDemuxLimits::max_probe_backlog_bytes`] (2 MiB). The per-PID cap is 4 MiB and a PID that
/// reaches it is abandoned (its track lost), so stepping over at half the cap
/// always happens while the parked audio is still intact, yet never before a
/// late video has had 2 MiB of the *other* tracks' elementary stream (about
/// 2 minutes at 128 kbit/s of audio, regardless of the mux bitrate) to start.
/// A PID that has delivered *any* payload keeps blocking exactly as in 0.26.0
/// (scrambled-but-present video stays bounded by the byte cap only), and a
/// *video* head with data is never stepped over. The silent PID is stepped
/// over, not abandoned: if packets arrive later it resolves, is promoted with a
/// later id and its backlog, and re-arms [`DemuxEvent::TracksResolved`].
#[cfg(test)]
const SILENT_HEAD_PARKED_BYTES: usize = MAX_PROBE_BACKLOG_BYTES / HEAD_STEP_OVER_DIVISOR;

/// Bytes of its own payload-bearing TS packets after which a `Probing` head
/// that has not produced a single access unit stops holding back the PIDs
/// behind it, whatever its codec (video included). A clear PID completes an
/// access unit within a few packets, so this many bytes with none means the
/// payload cannot be framed (scrambled, mis-framed): [`TsDemuxLimits::max_probe_backlog_bytes`]
/// never trips for it because no access unit ever enters the backlog, so the
/// PIDs behind it, already resolved, waited until `finish()`. Half the byte
/// cap. A head that does produce access units and still cannot resolve (video
/// waiting for parameter sets) is untouched: its backlog reaches the byte cap
/// and abandons it. The head is stepped over, not abandoned: it keeps probing
/// and is announced by a later [`DemuxEvent::TrackAdded`] if it ever resolves,
/// re-arming [`DemuxEvent::TracksResolved`].
#[cfg(test)]
const STUCK_HEAD_OWN_BYTES: usize = MAX_PROBE_BACKLOG_BYTES / HEAD_STEP_OVER_DIVISOR;

/// Payloads an E-AC-3 probe gets a full window re-walk for before the walk is
/// gated. Each unresolved payload re-joins the held tail (up to
/// [`EAC3_PROBE_TAIL_MAX`], ~64 KiB) to itself and re-walks it, so a stream of
/// tiny PES whose frames are large would cost O(PES count x 64 KiB). After this
/// many walks a payload that grew the window by less than an eighth (and
/// [`Eac3Sync::MIN_FRAME_LEN`]) is appended without a walk, which bounds the
/// total at this many walks plus a logarithmic number more. A stream that
/// resolves in fewer payloads (every real capture, and the unchanged 16-frame
/// bound for sane PES sizes) is untouched; only the pathological one defers its
/// fallbacks until the window has grown by an eighth (the gate is dropped
/// whenever the held tail is cleared, see `StreamState::probe_walked_len`).
const EAC3_PROBE_FULL_WALKS: u32 = 4096;

/// The most an E-AC-3 probe holds: [`EAC3_PROBE_MAX_FRAMES`] syncframes of at
/// most `2^11` 16-bit words each (ETSI TS 102 366 Annex E §E.1.3.1.3 `frmsiz`),
/// plus a header's worth.
const EAC3_PROBE_TAIL_MAX: usize = EAC3_PROBE_MAX_FRAMES * 2 * 2048 + AUDIO_PROBE_BOUNDARY_BYTES;

/// The window to retry an audio config probe over when the newest access unit
/// alone did not resolve (see [`StreamState::probe_tail`]); `None` when there is
/// nothing held to join (or the codec is not an audio one).
fn audio_probe_window(codec: Codec, tail: &[u8], latest: &[u8]) -> Option<Vec<u8>> {
    if tail.is_empty() {
        return None;
    }
    match codec {
        // A header was found in the newest access unit alone (and still did not
        // resolve, e.g. a reserved sampling-frequency index): joining more
        // bytes cannot help.
        Codec::MpegAudio(_) if first_sync_offset::<MpegAudioSync>(latest).is_some() => None,
        Codec::Aac if first_sync_offset::<AdtsSync>(latest).is_some() => None,
        Codec::Ac3 if first_sync_offset::<Ac3Sync>(latest).is_some() => None,
        Codec::Dts if first_sync_offset::<DtsSync>(latest).is_some() => None,
        Codec::MpegAudio(_) | Codec::Aac | Codec::Ac3 | Codec::Dts => {
            let head = &latest[..latest.len().min(AUDIO_PROBE_BOUNDARY_BYTES)];
            Some([tail, head].concat())
        }
        Codec::Eac3 => Some([tail, latest].concat()),
        _ => None,
    }
}

/// What to hold for the next access unit after an unresolved probe: the last
/// [`AUDIO_PROBE_BOUNDARY_BYTES`] bytes (header-only framings), or for E-AC-3
/// everything from the first valid syncframe header on (bounded by
/// [`EAC3_PROBE_TAIL_MAX`]; a frame that has not completed by then never will).
fn audio_probe_next_tail(codec: Codec, tail: &[u8], latest: &[u8]) -> Vec<u8> {
    match codec {
        Codec::MpegAudio(_) | Codec::Aac | Codec::Ac3 | Codec::Dts => {
            let all = [tail, latest].concat();
            all[all.len().saturating_sub(AUDIO_PROBE_BOUNDARY_BYTES)..].to_vec()
        }
        Codec::Eac3 => eac3_probe_tail(&[tail, latest].concat()),
        _ => Vec::new(),
    }
}

/// The E-AC-3 probe tail to hold after an unresolved payload, given the held
/// tail already joined to that payload (`all`): from the first valid
/// *independent* header (a dependent frame is mid-access-unit, #1186), or a
/// header prefix not yet judgeable; empty when it exceeds
/// [`EAC3_PROBE_TAIL_MAX`] (a frame not complete by then never will be).
fn eac3_probe_tail(all: &[u8]) -> Vec<u8> {
    let start = (0..all.len()).find(|&at| match Eac3Sync::parse(&all[at..]) {
        SyncParse::Frame(hdr, _) => hdr.strmtyp() != EAC3_STRMTYP_DEPENDENT,
        SyncParse::NeedMore => Eac3Sync::is_partial_sync(&all[at..]),
        _ => false,
    });
    match start {
        Some(start) if all.len() - start <= EAC3_PROBE_TAIL_MAX => all[start..].to_vec(),
        _ => Vec::new(),
    }
}

/// Offset of the first valid *independent* (or AC-3-derived) E-AC-3 frame in
/// `data`. A leading dependent frame belongs to an access unit that began
/// before `data` (ETSI TS 102 366 §E.1.3.1.2: dependent substreams follow the
/// independent substream they belong to), so a config must not be built from it.
///
/// With `crc`, the frame must also be whole in `data` and carry a valid `crc2`
/// (ETSI TS 102 366 §E.2.2): a header-shaped `0B 77` inside coded data, or a
/// frame a lost packet damaged, is skipped instead of becoming the stream's
/// description.
fn first_eac3_independent_offset(data: &[u8], crc: bool) -> Option<usize> {
    (0..data.len()).find(|&at| match Eac3Sync::parse(&data[at..]) {
        SyncParse::Frame(hdr, len) => {
            len >= Eac3Sync::MIN_FRAME_LEN
                && hdr.strmtyp() != EAC3_STRMTYP_DEPENDENT
                && (!crc
                    || data
                        .get(at..at + len)
                        .is_some_and(broadcast_bitstream::ac3_syncframe::eac3_frame_crc_ok))
        }
        _ => false,
    })
}

/// How sure an E-AC-3 probe must be that the first access unit is whole (and
/// intact) before it builds a config from it (see [`eac3_probe_result`]).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Eac3Accept {
    /// The next access unit's independent frame was seen (issue #1186): the
    /// access unit is provably complete, and every frame of it passed its
    /// `crc2` check. What a plain probe requires.
    ChainVerified,
    /// Also an access unit followed by bytes that are not a syncword, or by a
    /// frame whose `crc2` fails (lost packets); see
    /// `Ec3SyncframeInfo::from_es_first_au_crc_verified`. Its own frames are
    /// still CRC-verified.
    BrokenChain,
    /// [`Self::BrokenChain`] without the CRC requirement: the fallback for a
    /// lossy capture that has shown no verified frame yet.
    UnverifiedBrokenChain,
    /// Whatever the access unit holds, unverified: end of input, or the
    /// frame-count backstop ([`EAC3_PROBE_MAX_FRAMES`]).
    Anything,
}

/// Recover an E-AC-3 track config from `latest`.
///
/// The `dec3` describes the bitstream's substream layout and is built from the
/// *first access unit* found: one independent frame plus the dependent frames
/// that follow it (the dependent substreams make a programme 7.1). Scanning the
/// whole backlog would emit one substream per repeated access unit (and
/// re-scan it on every access unit — see the O(n²) note above
/// `finalize_probe`).
///
/// The access unit must be **provably complete** (issue #1186): until a
/// following independent frame has been seen, a dependent frame may still be
/// on its way in the next PES, and a `dec3` built now would silently signal 5.1
/// for a 7.1 stream. And it must be **intact**: frames are chosen by their
/// `crc2` (ETSI TS 102 366 §E.2.2), so on a capture that lost packets the config
/// is never read from a corrupted frame, and `bsmod` is the one the stream's
/// verified frames carry (`Ec3SyncframeInfo::first_crc_verified_bsmod`: a frame
/// without `infomdate` carries none, which says nothing about the stream).
/// [`Eac3Accept`] says how much of that the first access unit must show.
fn eac3_probe_result(
    latest: &[u8],
    accept: Eac3Accept,
) -> Option<(CodecConfig, Timescale, LiveKind)> {
    let verified = matches!(accept, Eac3Accept::ChainVerified | Eac3Accept::BrokenChain);
    let start = first_eac3_independent_offset(latest, verified)?;
    let frames: alloc::vec::Vec<Ec3SyncframeInfo> = match accept {
        Eac3Accept::Anything => Ec3SyncframeInfo::from_es_first_au(&latest[start..]),
        Eac3Accept::ChainVerified => {
            Ec3SyncframeInfo::from_es_first_au_crc_verified(&latest[start..], false)?
        }
        Eac3Accept::BrokenChain => {
            Ec3SyncframeInfo::from_es_first_au_crc_verified(&latest[start..], true)?
        }
        Eac3Accept::UnverifiedBrokenChain => {
            Ec3SyncframeInfo::from_es_first_au_or_broken_chain(&latest[start..])?
        }
    };
    let config = eac3_config(frames, &latest[start..])?;
    let timescale = Timescale::try_new(config.audio_sample_rate()?).ok()?;
    Some((
        config,
        timescale,
        LiveKind::Audio {
            sample_rate: timescale,
            kind: AudioKind::Eac3,
            anchor: AudioAnchor::default(),
            padding: GaplessTrim::NONE,
        },
    ))
}

/// The AC-3 track configuration (`dac3`) of a stream whose first syncframe is
/// `info`.
pub(crate) fn ac3_config(info: &Ac3SyncframeInfo) -> CodecConfig {
    CodecConfig::Ac3 {
        config: info.into_dac3(),
        channel_count: u16::from(info.channel_count()),
        sample_rate: info.sample_rate(),
        sample_size: AUDIO_SAMPLE_SIZE_BITS,
    }
}

/// The E-AC-3 track configuration (`dec3`) of the access unit whose syncframes
/// are `frames` and whose bytes are `es`: each independent substream's
/// `bsmod` is the one the stream's CRC-verified frames carry, when there is
/// one.
pub(crate) fn eac3_config(
    mut frames: alloc::vec::Vec<Ec3SyncframeInfo>,
    es: &[u8],
) -> Option<CodecConfig> {
    for f in frames
        .iter_mut()
        .filter(|f| f.strmtyp() != EAC3_STRMTYP_DEPENDENT)
    {
        if let Some(bsmod) = Ec3SyncframeInfo::first_crc_verified_bsmod(es, f.substreamid()) {
            *f = f.with_bsmod(bsmod);
        }
    }
    let info = *frames.first()?;
    Some(CodecConfig::Eac3 {
        config: ec3_specific_box_from_syncframes(&frames).ok()?,
        channel_count: u16::from(info.channel_count()),
        sample_rate: info.sample_rate(),
        sample_size: AUDIO_SAMPLE_SIZE_BITS,
    })
}

/// Offset of the first *valid* frame header in `data` (a header that parses and
/// declares a plausible length), for config recovery from a PES that starts
/// mid-frame. Unlike a bare syncword scan it is not fooled by a `0x0B77` that
/// merely occurs inside coded data.
fn first_sync_offset<F: FrameSync>(data: &[u8]) -> Option<usize> {
    (0..data.len()).find(
        |&at| matches!(F::parse(&data[at..]), SyncParse::Frame(_, len) if len >= F::MIN_FRAME_LEN),
    )
}

/// Feeds one TS payload to a PID's `Carrier::Pes` assembler with the
/// caller-supplied `max_pes_unit_bytes` enforced (issue #663 P5.2; the bound
/// moved from a library constant to a caller field in #4146). Mirrors [`mpeg_pes::PesAssembler::feed`]'s own bookkeeping
/// (reset the running total on `payload_unit_start`, else add) so the cap can
/// be checked without a private accessor into the assembler's buffer. On
/// overflow the in-progress PES is dropped (`assembler.flush()`'s return
/// discarded) and a [`DemuxEvent::Discontinuity`] is raised for `pid`: any PES
/// that had *already* completed at this same call (a `payload_unit_start`
/// whose previous buffer was ready) is still returned normally; only the
/// newly-started, now-oversized buffer is affected.
fn feed_pes_bounded(
    stream: &mut StreamState,
    pid: Pid,
    pusi: bool,
    payload: &[u8],
    max_pes_unit_bytes: NonZeroUsize,
    events: &mut VecDeque<DemuxEvent>,
) -> Result<Option<Vec<u8>>> {
    if !matches!(stream.carrier, Carrier::Pes(_)) {
        return Ok(None);
    }
    stream.note_pes_bytes(pusi, payload)?;
    let Carrier::Pes(assembler) = &mut stream.carrier else {
        return Ok(None);
    };
    // Track how much of the in-progress PES has arrived and what it declared,
    // so a later CC gap can tell "the unit was already complete" from "the unit
    // lost bytes" (r04-W49). The declared length sits at bytes 4..6 of the PES
    // (start code prefix + stream_id + `PES_packet_length`), which the first
    // packet of a unit always carries.

    let was_started = assembler.is_started();
    let prev_len = assembler.len();
    let projected = if pusi {
        payload.len()
    } else if was_started {
        prev_len.saturating_add(payload.len())
    } else {
        0
    };
    let overflow = if pusi {
        payload.len() > max_pes_unit_bytes.get()
    } else {
        was_started && prev_len.saturating_add(payload.len()) > max_pes_unit_bytes.get()
    };
    let completed = assembler.feed(pusi, payload);
    if overflow {
        let _ = assembler.flush();
        clear_audio_carry(stream, events)?;
        report_pes_budget(stream, pid, projected, events);
    }
    Ok(completed)
}

/// Report a PES unit dropped for the caller's byte budget: the
/// [`DiscontinuityKind::BudgetExceeded`] a consumer resyncs on and the
/// [`DamageKind::LimitReached`] beside it.
fn report_pes_budget(
    stream: &StreamState,
    pid: Pid,
    dropped_bytes: usize,
    events: &mut VecDeque<DemuxEvent>,
) {
    let track = match stream.track.as_ref() {
        Some(TrackState::Live(live)) => Some(live.track_id),
        _ => None,
    };
    let dropped = u64::try_from(dropped_bytes).unwrap_or(u64::MAX);
    events.push_back(DemuxEvent::discontinuity(
        track,
        DiscontinuityKind::BudgetExceeded { bytes: dropped },
        EventProvenance {
            pid: Some(pid),
            packet_index: None,
            program_number: None,
        },
    ));
    events.push_back(DemuxEvent::damage(stream.damage(
        DamageKind::LimitReached,
        Severity::Degraded,
        "PES packet",
        Some(ByteRange::new(stream.pes_start_offset, dropped)),
    )));
}

/// A [`DamageKind::LimitReached`] report for something a caller-supplied
/// count refused to track.
fn limit_reached(what: &'static str) -> DemuxEvent {
    DemuxEvent::damage(Damage::new(
        DamageKind::LimitReached,
        Severity::Degraded,
        what,
    ))
}

/// Count `stream`'s PES buffer allocation into `total` and, when the total
/// passes `limit`, drop this PID's in-progress unit: the buffer is the one
/// that just grew, and the PID resynchronises at its next PUSI.
fn account_pes_held(
    stream: &mut StreamState,
    pid: Pid,
    total: &mut usize,
    limit: usize,
    events: &mut VecDeque<DemuxEvent>,
) {
    let Carrier::Pes(assembler) = &mut stream.carrier else {
        return;
    };
    let held = assembler.capacity();
    *total = total.saturating_sub(stream.pes_held).saturating_add(held);
    stream.pes_held = held;
    if *total <= limit {
        return;
    }
    let _ = assembler.flush();
    *total = total.saturating_sub(stream.pes_held);
    stream.pes_held = 0;
    stream.pes_assembly = PesAssembly::Damaged;
    report_pes_budget(stream, pid, held, events);
}

/// Resolve a completed PES packet's `(pts, dts)` and drive it through
/// [`advance_track`] (parked/probing) or [`push_live_au`] (already live).
///
/// A PES packet may legally carry neither PTS nor DTS (`PTS_DTS_flags ==
/// '00'`, ISO/IEC 13818-1 §2.4.3.7) — the 2.7.4 constraint only requires them
/// periodically. Such an access unit is interpolated *forward* from the
/// previous one by [`StreamState::frame_period`] (the measured spacing
/// between the last two stamped access units), rather than being handed the
/// previous stamps verbatim: an identical `dts` pair gave the earlier of the
/// two access units `duration = 0` and made the next stamped one absorb the
/// whole gap (r04-W48). The T-STD permits exactly this derivation —
/// "Decoding times tdn(j + 1), tdn(j + 2),... of access units without encoded
/// DTS or PTS fields which directly follow access unit j may be derived from
/// information in the elementary stream" (§2.4.2.6).
///
/// With no measured period yet (fewer than two stamped access units seen) the
/// previous stamps are reused, exactly as before — there is nothing to
/// interpolate from, and inventing a frame rate would fabricate a timeline.
fn on_completed_pes(
    stream: &mut StreamState,
    pid: Pid,
    unit_start: Option<ByteRange>,
    pes_bytes: &bytes::Bytes,
    epoch: &mut ProgramEpoch,
    events: &mut VecDeque<DemuxEvent>,
) -> Result<()> {
    let Ok((pes, truncation)) = PesPacket::parse_unit(pes_bytes) else {
        let range = unit_start.map(|start| {
            ByteRange::new(
                start.offset(),
                u64::try_from(pes_bytes.len()).unwrap_or(u64::MAX),
            )
        });
        events.push_back(DemuxEvent::damage(stream.damage(
            DamageKind::MediaUnitDropped,
            Severity::Degraded,
            "PES packet",
            range,
        )));
        return Ok(());
    };
    // A unit that ended before its declared `PES_packet_length` is a normal
    // stream join, not lost data: report it so a consumer notices, but keep
    // the samples exactly as received.
    if let Some(short) = truncation {
        stream.report(
            events,
            InputDegradation::PesUnitTruncated {
                declared: short.declared,
                available: short.available,
            },
            EventProvenance {
                pid: Some(pid),
                packet_index: None,
                program_number: None,
            },
        );
    }
    if pes.payload.is_empty() {
        return Ok(());
    }
    // `(pts, dts)` this access unit resolved, and whether either came off the
    // wire — the only values that may update the measured frame period.
    let (pts, dts, stamped) = match pes.header.as_ref() {
        Some(h) => {
            let hp = h.pts.map(|p| p.ticks());
            let hd = h.dts.map(|d| d.ticks());
            match (hp, hd) {
                // Both present (PTS_DTS_flags '11').
                (Some(p), Some(d)) => (p, d, true),
                // PTS only ('10'): DTS defaults to PTS, and the pair is a
                // real observation of the clock.
                (Some(p), None) => (p, p, true),
                // DTS only is not a legal wire combination, but a PES parsed
                // from a stream that set only `DTS` (or an in-band PES the
                // assembler synthesised) still yields one — treat it as
                // stamped, with PTS defaulting to DTS.
                (None, Some(d)) => (d, d, true),
                // Neither: interpolate (§2.4.2.6). Never a clock observation.
                (None, None) => (0, 0, false),
            }
        }
        None => (0, 0, false),
    };
    let (pts, dts) = if stamped {
        // The span to the previous stamped access unit covers one period per
        // access unit between them (`units_since_stamped` counts the *other*
        // units, plus one for this one) — what §2.4.3.7's periodic-only
        // requirement makes the raw difference over-count by.
        //
        // The first stamp after a rebase spans the discontinuity itself, so its
        // "period" is meaningless: the estimate is left alone in that case.
        // Both the interpolation period and the rebase step come from this one
        // measurement, behind one validity gate — only a small forward step is
        // evidence of the stream's own cadence, so a gap or a clock jump cannot
        // become either.
        if let Some(prev) = stream.last_stamped_dts
            && !stream.pending_rebase
        {
            let span = broadcast_common::clock33::wrapping_forward_distance(prev, dts);
            let periods = stream.units_since_stamped.saturating_add(1);
            let period = span / periods;
            // Feed the window with every *plausible* step and take the median:
            // a single late access unit (or one short gap inside the window)
            // then cannot become "the frame period", which is what a
            // last-observation estimate did. An implausible step is not
            // evidence of cadence at all, so it is not recorded.
            if period > 0 && period <= MAX_FRAME_PERIOD_TICKS {
                stream.recent_steps.push(period);
                let median = stream.recent_steps.median();
                stream.frame_period = Some(median);
                stream.last_frame_period = median as i128;
            }
        }
        stream.last_stamped_dts = Some(dts);
        stream.units_since_stamped = 0;
        stream.fallback = (pts, dts);
        stream.has_any = true;
        (pts, dts)
    } else if stream.has_any {
        // Unstamped: continue the timeline one measured frame period past the
        // previous access unit. Until a period has been measured (the first
        // stamped pair may not have arrived yet) the previous stamps are
        // reused, exactly as before this fix — there is nothing to
        // interpolate from, and inventing a frame rate would fabricate a
        // timeline.
        let step = stream.frame_period.unwrap_or(0);
        stream.units_since_stamped = stream.units_since_stamped.saturating_add(1);
        let pts = broadcast_common::clock33::add(stream.fallback.0, step);
        let dts = broadcast_common::clock33::add(stream.fallback.1, step);
        stream.fallback = (pts, dts);
        (pts, dts)
    } else {
        // First access unit on this PID carries no timing at all: nothing to
        // anchor to. The `(0, 0)` returned is a placeholder, marked
        // `DtsSource::Unanchored` below (`WrapState` already treats a leading
        // zero as "no genuine value yet"; a data track delivers the unit
        // untimed) — and it must **not** seed the timeline,
        // because a `(0, 0)` anchor would make the first *stamped* access unit
        // look like a jump of however far the real clock is from zero, and that
        // inflated span would become both the interpolation period and the
        // rebase step. `has_any` stays false, so the next stamped access unit
        // anchors from the wire clock, and `units_since_stamped` still counts
        // this one so a later measurement divides by the right count.
        stream.units_since_stamped = stream.units_since_stamped.saturating_add(1);
        (0, 0)
    };
    let mut lifted = false;
    let mut last_emitted = 0i128;
    if stream.pending_rebase {
        // The first stamp of the new time base lifts the whole timeline by
        // whatever the jump backwards would have been, so decode order stays
        // monotonic across the discontinuity (r04-W50). The indicator may
        // arrive while the *old* base's last unit is still completing, in which
        // case this call is a no-op and the wait continues.
        last_emitted = stream
            .wrap
            .prev_dts_uw
            .saturating_add(stream.wrap.discontinuity_offset);
        let verdict = stream
            .wrap
            .rebase_at_discontinuity(dts, stream.last_frame_period, epoch);
        stream.pending_rebase = verdict == DiscontinuityVerdict::Forward;
        lifted = verdict == DiscontinuityVerdict::Lifted;
    }
    let (pts_uw, dts_uw) = stream.wrap.push(pts, dts, epoch);
    if lifted && let Some(track_id) = stream.live_track() {
        // A rebased time base is a repaired timeline, which the best-effort
        // rule requires publishing beside the break itself (the `Signalled`
        // discontinuity already reported that at the indicator; issue #4196).
        let provenance = EventProvenance {
            pid: Some(pid),
            packet_index: Some(stream.pes_start_offset / TS_PACKET_BYTES),
            program_number: None,
        };
        events.push_back(DemuxEvent::damage(timeline_repair_damage(
            track_id,
            video_step(last_emitted, dts_uw),
            to_ticks(dts_uw),
            provenance,
        )));
    }
    let dts_source = if !stamped && !stream.has_any {
        DtsSource::Unanchored
    } else if !stamped {
        DtsSource::Interpolated
    } else if epoch
        .last_pcr_90k
        .is_some_and(|pcr_base| dts_behind_program_clock(dts, pcr_base))
    {
        DtsSource::TrackLocal
    } else {
        DtsSource::Wire
    };
    let payload = view_of(pes_bytes, pes.payload);
    advance_track(stream, pid, &payload, pts_uw, dts_uw, dts_source, events)
}

/// Drive one reassembled PSI/private section through [`advance_track`]
/// (issue #576) — sections carry no PTS/DTS at all, so `pts_uw`/`dts_uw` are
/// dummy zeros (never read by [`LiveKind::Section`]'s immediate-emit push).
fn on_completed_section(
    stream: &mut StreamState,
    pid: Pid,
    section: &bytes::Bytes,
    events: &mut VecDeque<DemuxEvent>,
) -> Result<()> {
    if section.is_empty() {
        return Ok(());
    }
    advance_track(stream, pid, section, 0, 0, DtsSource::Interpolated, events)
}

/// [`DemuxEvent`] moved to `crate::ir::event` (media plane step 2e: it is
/// not TS-only — [`crate::flv_stream::StreamingFlvDemux`] emits it too).
/// Re-exported from this path so `transmux::ts_demux::DemuxEvent` keeps
/// resolving unchanged.
pub use crate::ir::{
    AbandonReason, DegradationRecord, DemuxEvent, DiscontinuityKind, EventProvenance,
    InputDegradation, TimelineStep,
};

/// `program_clock_reference`'s native clock rate (ISO/IEC 13818-1 §2.4.3.5) —
/// the `clock_hz` [`DemuxEvent::ClockReference`] carries for every PCR this
/// demuxer emits.
const PCR_CLOCK_HZ: Timescale = broadcast_common::clock33::PCR_TIMESCALE;

/// Per-PID continuity-counter state for [`StreamingTsDemux`] (issue #778).
///
/// Tracks the last-seen CC and its payload bytes for duplicate detection
/// (ISO/IEC 13818-1 §2.4.3.3: a legal duplicate is a re-transmitted packet
/// with same CC + identical payload). Skipping non-payload-bearing packets
/// (AFC `00`/`10`) on this PID, as they do not advance the counter.
#[derive(Debug, Clone)]
struct CcState {
    /// Whether we've seen the first payload-bearing packet for this PID.
    initialized: bool,
    /// Last continuity counter value on this PID (payload-bearing only).
    last_cc: ContinuityCounter,
    /// The whole last packet, for the §2.4.3.3 legal-duplicate comparison —
    /// which is defined over every byte with only the PCR field excepted, so
    /// the payload slice alone is not enough (r04-W49).
    last_packet: Option<[u8; TS_PACKET_SIZE]>,
    /// Whether `last_packet` was itself already accepted as the one legal
    /// repeat of its predecessor: §2.4.3.3 permits "two, and only two
    /// consecutive" packets, so a third identical repeat is a fault.
    dup_used_for_last: bool,
}

/// What [`StreamingTsDemux::check_cc`] concluded about a payload-bearing
/// packet (r04-W49).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CcVerdict {
    /// Feed the packet to the reassembler as normal.
    Deliver,
    /// A legal §2.4.3.3 duplicate: the decoder shall discard it, so its
    /// payload must not reach the reassembler (it would duplicate 184 bytes
    /// inside the access unit under construction).
    Duplicate,
    /// A continuity-counter gap: at least one packet on this PID was lost, so
    /// the access unit currently being reassembled is missing bytes and must
    /// be dropped rather than delivered truncated. The packet itself is still
    /// fed, since a `payload_unit_start` begins a *new* access unit that is
    /// intact from its first byte.
    Gap,
}

/// Event-driven, incremental MPEG-2 Transport Stream demuxer (issue #555) —
/// the one demux core.
///
/// Feed TS bytes of any size/alignment with [`feed`](Self::feed) (backed by
/// [`mpeg_ts::resync::TsResync`], so mid-packet chunk boundaries — down to a
/// single byte at a time — and 204-byte RS-coded input are both handled
/// transparently); drain [`DemuxEvent`]s with [`poll_event`](Self::poll_event);
/// call [`finish`](Self::finish) once, at end of input, to flush trailing
/// partial access units.
///
/// # Memory
///
/// Per-PID PES reassembly + PSI section-reassembly state, one pending
/// (duration-incomplete) sample per live video/data track, and — until a
/// track's codec config first becomes recoverable — a small backlog of that
/// PID's buffered access units. Every one of these is bounded by the
/// caller's [`TsDemuxLimits`]: the PES unit buffer by `max_pes_unit_bytes`,
/// each PID's probe backlog by `max_probe_backlog_bytes` and all of them
/// together by `max_probe_backlog_total_bytes` (a PID past either is
/// abandoned and reported). In real broadcast streams parameter sets / frame
/// headers appear in the first access unit or two, so the probe backlog is
/// tiny in practice.
///
/// One more source has the same shape: a captured excerpt need not start at
/// a clean PAT/PMT boundary, so a PID's own payload can arrive on the wire
/// before its PMT registration has finished reassembling (observed in a
/// committed real DVB capture). Those payloads are held in `unattributed`
/// (keyed by PID) and replayed the instant that PID's PMT entry resolves —
/// restoring the full-file view the old two-pass batch demuxer had "for
/// free". A PID that never appears in any PMT (e.g. an unrelated service's
/// traffic in a full-multiplex capture) is FIFO-evicted once the total
/// buffered size exceeds a fixed byte cap (`MAX_UNATTRIBUTED_BYTES`), keeping
/// this buffer bounded regardless of stream length; null packets (PID `0x1FFF`)
/// are excluded from it entirely.
///
/// Track IDs / `TrackAdded` order follow PMT declaration order (codec tracks
/// first, then data tracks, each group in PMT order — the old batch
/// demuxer's invariant, see `TrackState`), tracked via `codec_order` /
/// `data_order` / `resolved`; these hold one `u16` PID per known ES, not
/// per-sample data, so they stay tiny regardless of stream length.
///
/// The one exception to strict PMT order is a *non-video* head PID whose probe
/// has seen `PROBE_HEAD_BLOCK_AUS` (512) access units without resolving: the
/// PIDs behind it are promoted past it (it gets a later id if it ever
/// resolves). A *video* head is never stepped over — a long GOP legitimately
/// takes that long, and a video PID must keep the lower track id (track 1 for
/// a video-first PMT), which `ts_hls`/`multimux` rely on. A video that never
/// resolves is bounded by the 4 MiB probe-backlog cap instead (it is then
/// abandoned and the PIDs behind it proceed) — unless it is *silent*: a
/// declared PID (of any codec) that has delivered no payload packet at all for
/// while the PIDs behind it have parked `SILENT_HEAD_PARKED_BYTES` (2 MiB) in
/// total is stepped over too, since nothing would ever grow toward the cap. A stepped-over PID counts
/// toward [`DemuxEvent::TracksResolved`] and, if it resolves later, is promoted
/// with a later track id and re-arms that signal.
///
/// # Chunk-size invariance
///
/// The event stream is a function of the input *bytes*, not of how they are
/// split across [`feed`](Self::feed) calls: for any partition of the same
/// input (1 byte at a time, 188-byte packets, 189, 64 KiB, random sizes) the
/// complete sequence of [`DemuxEvent`]s — kinds, order, track ids,
/// provenance, and every sample's `pts`/`dts`/`duration`/bytes — is identical,
/// and so is the result of draining with [`poll_event`](Self::poll_event) after
/// every `feed` versus only after [`finish`](Self::finish). Input need not
/// start on a packet boundary (`TsResync` locks on `0x47`); an event is never
/// withheld waiting for "the rest of a chunk". This is pinned by
/// `tests/it/streaming_chunk_invariance.rs` (whole buffer vs 1, 7, 187, 188, 189,
/// 1000, 65536 B and 32 fixed-seed random chunkings, over audio+video,
/// multi-track, discontinuity and track-update captures). Only the *moment*
/// (which `feed` call) an event becomes pollable depends on chunking, never
/// its content or position in the sequence.
///
/// # Event semantics worth knowing
///
/// - **`TrackAdded`** fires once per track, once its codec config is
///   recoverable (PMT order for codec tracks, then data tracks; see
///   `TrackState`). The `track_id` is stable for the life of the PID.
/// - **`TrackUpdated`** carries the track's full current [`TrackSpec`] on the
///   *same* `track_id` and fires in two cases: (1) the PMT-derived metadata
///   changed (its `es_info_descriptors`, e.g. a corrected language) with the
///   codec config unchanged (#774); (2) the in-band AVC/HEVC parameter sets or
///   the AAC ADTS header changed (SD↔HD switch, re-encode) so the config
///   itself differs (r04-W51) — treat it as "rebuild the init segment /
///   decoder". An unchanged repeat of a parameter set emits nothing.
///   A whole-input collector folds these into the final track spec.
/// - **`Discontinuity`** says the *timeline or data* is not continuous at this
///   point, and carries a [`DiscontinuityKind`]: `Signalled` — an adaptation
///   field `discontinuity_indicator` (§2.4.3.5) on any packet (`track` is the
///   PID's track when already resolved, else `None`); when that packet's PID is
///   a program's PCR_PID, that program's elementary streams are re-based so
///   the first sample of the new time base continues one nominal frame period
///   past the last emitted `dts` (sample timestamps stay monotonic across the
///   seam; a forward step is left untouched). `TimelineReanchored` — one
///   track's timeline was re-anchored and its timestamps *do* jump at this
///   point: a live audio track's frame-exact clock drifted past a threshold
///   (splice, encoder restart), or any track's decode timestamp stepped
///   backwards. The event is per track (`track` names the one that stepped),
///   so a multi-track break publishes one event per affected track, each with
///   the packet that began the new time base, and a
///   `DamageKind::TimelineRepaired` report beside it (issue #4196).
///   `BudgetExceeded` — a caller-supplied PES unit cap or the
///   probe backlog cap was hit and in-flight data was dropped. A consumer
///   should flush/resync its decoder on `Discontinuity`;
///   [`LiveJoin::rejoin`](crate::LiveJoin::rejoin) is the video-side helper.
///   Transport errors (TEI) and continuity-counter gaps are **not**
///   `Discontinuity`: they are [`DemuxEvent::InputDegraded`].
/// - **`ClockReference`** is every PCR on a program's PMT-announced `PCR_PID` (issue #1354; see [`DemuxEvent::ClockReference`] for the pre-PMT policy), carrying `provenance.program_number`, with `discontinuous` set on the packet
///   that carries the indicator.
pub struct StreamingTsDemux {
    resync: TsResync,
    packet_index: u64,
    /// Cap on queued [`DemuxEvent::InputDegraded`] events, the caller's
    /// [`TsDemuxLimits::max_degraded_events`].
    degraded_cap: usize,
    /// `InputDegraded` events dropped because `degraded_cap` was reached.
    degraded_dropped: u64,
    /// Leading `events` entries already counted against `degraded_cap`.
    queue_scanned: usize,
    /// `InputDegraded` events among those `queue_scanned` entries.
    degraded_queued: usize,
    pat_reasm: SectionReassembler,
    pmt_reasm: BTreeMap<Pid, PmtState>,
    /// The PAT version being received, section by section.
    pat_receiving: PatReceiving,
    /// The PMT PIDs the last complete PAT listed: the baseline the next one
    /// is diffed against.
    pat_applied: BTreeSet<Pid>,
    es_seen: BTreeSet<Pid>,
    streams: BTreeMap<Pid, StreamState>,
    /// One 33-bit unroll epoch per program (keyed by PMT PID), shared by all
    /// of that program's elementary streams.
    program_epochs: BTreeMap<Pid, ProgramEpoch>,
    /// Payloads for a PID not yet classified as PAT/PMT/a known ES — a real
    /// capture excerpt need not start at a clean PAT/PMT boundary, so an ES's
    /// own packets can arrive before its PMT registration completes (see the
    /// module-level `# Memory` note). Replayed into the new [`StreamState`]
    /// the moment that PID is discovered in a PMT, restoring the same
    /// full-file view the old two-pass batch demuxer had for free. FIFO-bounded
    /// by [`TsDemuxLimits::max_unattributed_bytes`] (see `unattributed_order` /
    /// `unattributed_bytes`).
    unattributed: BTreeMap<Pid, VecDeque<PendingPacket>>,
    /// ES PIDs whose declaration was withdrawn by an applied PMT diff, and
    /// which no PMT has declared since. Payload arriving on such a PID is
    /// dropped outright rather than buffered into `unattributed`: that buffer
    /// is strictly a *pre*-registration replay window, and replaying
    /// post-removal orphan traffic into a later re-registration would deliver
    /// stale bytes as the re-added track's first samples and anchor its
    /// `start_decode_time` in the past. Cleared per PID by
    /// [`Self::register_new_es`]. Bounded by the 13-bit PID space.
    removed_pids: BTreeSet<Pid>,
    /// Which PMT PIDs currently declare each elementary PID — the refcount
    /// behind PMT-diff removal. `streams`/`es_seen` are global but `applied_es`
    /// is per-PMT, so without this a PID declared by two programs is torn down
    /// the moment *either* program's PMT stops listing it.
    es_declarers: BTreeMap<Pid, BTreeSet<Pid>>,
    /// One entry per buffered `unattributed` payload, in insertion order — the
    /// FIFO eviction queue backing [`TsDemuxLimits::max_unattributed_bytes`]. Stale entries
    /// (for a PID already replayed into `streams`) are skipped harmlessly when
    /// popped.
    unattributed_order: VecDeque<u16>,
    /// Running total of bytes held in `unattributed`, kept in sync on push,
    /// eviction, and replay to enforce [`TsDemuxLimits::max_unattributed_bytes`].
    unattributed_bytes: usize,
    /// Entries of `unattributed_order` whose PID's buffer has since been
    /// replayed or dropped; compacted away once they outnumber the live ones.
    unattributed_stale: usize,
    /// Codec-track PIDs, in PMT discovery order.
    codec_order: Vec<Pid>,
    /// Data-track (opaque PES, issue #557) PIDs, in PMT discovery order.
    data_order: Vec<Pid>,
    /// PIDs that have reached a final disposition: promoted to `Live` (a
    /// track_id assigned and `TrackAdded` fired) or abandoned (config never
    /// recoverable / no access units ever arrived, concluded at `finish()`).
    resolved: BTreeSet<Pid>,
    /// Unresolved `Probing` heads that [`PROBE_HEAD_BLOCK_AUS`] (or
    /// half the backlog bound) stepped over. Disjoint from `resolved`.
    /// They count toward [`DemuxEvent::TracksResolved`] (the declared set is
    /// "stable enough": nothing more is being waited on) but are *not*
    /// resolved: such a PID is still promoted, with a `TrackAdded` and its
    /// whole backlog, if it later resolves, and that promotion re-arms
    /// `TracksResolved` so a consumer learns of the late track.
    skipped: BTreeSet<Pid>,
    next_track_id: TrackId,
    events: VecDeque<DemuxEvent>,
    /// Monotonic track-set generation (issue #774): bumped exactly once per
    /// *applied* PMT diff (add/update/remove), never per PID count. This is
    /// the [`DemuxEvent::TracksResolved`] de-dup key — a PID count is not
    /// reliable (a removal immediately followed by an addition can return the
    /// count to a previously-seen value, which a count-keyed de-dup would
    /// wrongly treat as "already signalled").
    generation: u32,
    /// The [`generation`](Self::generation) value at which
    /// [`DemuxEvent::TracksResolved`] last fired, if ever — re-arms whenever
    /// `generation` advances past this value (issue #624 original mechanism;
    /// re-keyed off `generation` instead of a PID count by issue #774).
    tracks_resolved_signalled_at: Option<u32>,
    /// Per-PID continuity-counter state for `InputDegraded::ContinuityGap`
    /// detection (issue #778). Only populated for payload-bearing, non-null
    /// packets; non-payload-bearing packets (AFC `00`/`10`) are skipped and do
    /// not create entries or advance the counter. Null PID (0x1FFF) is always
    /// excluded. Removing a PID removes its state: a PMT that toggles an ES
    /// PID must not leak one 188-byte packet record per flip.
    cc_states: BTreeMap<Pid, CcState>,
    afd_persistence: AfdPersistence,
    strict_pmt_order: bool,
    /// The input-packet index from which a promotion pass can change its
    /// outcome without a packet on a waiting PID (a stepped-over head's
    /// timeout); `None` when only such a packet can. Recomputed by every
    /// pass, so a packet on a PID already `Live` costs no pass.
    promote_deadline: Option<u64>,
    /// Bytes allocated across every PID's in-progress PES buffer, the sum of
    /// [`StreamState::pes_held`] against [`TsDemuxLimits::max_pes_total_bytes`].
    pes_total: usize,
    /// Whether a programme over [`TsDemuxLimits::max_programs`] has been
    /// reported since the count last fell below it.
    programs_over: bool,
    /// As `programs_over`, for [`TsDemuxLimits::max_es_pids`].
    es_over: bool,
    /// The caller's memory bounds.
    limits: TsDemuxLimits,
    /// An upper bound on the bytes held across every PID's probe backlog:
    /// raised as a backlog grows, recounted when it passes
    /// [`TsDemuxLimits::max_probe_backlog_total_bytes`].
    backlog_estimate: usize,
    /// What each [`Damage`] this demuxer publishes means to the caller.
    damage_policy: DamagePolicy,
    /// The `stream_type` each declared PID's PMT entry last stated, for the
    /// report of a stream that never yielded an intact unit.
    es_stream_types: BTreeMap<Pid, u8>,
}

/// Per-PMT-PID reassembly + version-diffing state (issue #774): the
/// `program_number` this PID was learned under from the PAT (a defensive
/// cross-check against the PMT section's own `program_number`), the last
/// **applied** `version_number` (so a carousel-repeated identical-version
/// section — PMTs repeat several times a second on a real broadcast — is
/// parsed but never re-diffed), and the ES PID set this PMT last applied (the
/// diff baseline: only PIDs *this* PMT declared can be removed by it, never
/// another program's).
struct PmtState {
    reasm: SectionReassembler,
    program_number: u16,
    /// The program's `PCR_PID` (§2.4.4.9 Table 2-33), or `None` until a PMT
    /// has been applied. A system time-base discontinuity is signalled on this
    /// PID (§2.4.3.5), and only this program's elementary streams are rebased
    /// by it (r04-W50 review).
    pcr_pid: Option<Pid>,
    last_applied_version: Option<u8>,
    applied_es: BTreeSet<Pid>,
}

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

impl TsDemuxLimits {
    /// These limits with the damaged-unit policy set to `damaged_units`.
    #[must_use]
    pub const fn with_damaged_units(mut self, damaged_units: UnitLossPolicy) -> Self {
        self.damaged_units = damaged_units;
        self
    }
}

/// Lock after five consecutive sync bytes at a 188-, 192- or 204-byte stride
/// (the values `TsResync` always used).
const RESYNC: mpeg_ts::resync::ResyncConfig = mpeg_ts::resync::ResyncConfig::standard()
    .with_confirmations(
        match core::num::NonZeroUsize::new(mpeg_ts::resync::LOCK_CONFIRMATIONS) {
            Some(n) => n,
            None => core::num::NonZeroUsize::MIN,
        },
    )
    .with_strides(&mpeg_ts::resync::PacketStride::ALL)
    .with_unlocked(mpeg_ts::resync::Unlocked::KeepWindow);

impl StreamingTsDemux {
    /// Create a new streaming demuxer bounded by the caller's `limits`.
    pub fn new(limits: TsDemuxLimits) -> Self {
        Self {
            resync: TsResync::new(RESYNC),
            packet_index: 0,
            degraded_cap: limits.max_degraded_events,
            degraded_dropped: 0,
            queue_scanned: 0,
            degraded_queued: 0,
            pat_reasm: SectionReassembler::default(),
            pmt_reasm: BTreeMap::new(),
            pat_receiving: PatReceiving::default(),
            pat_applied: BTreeSet::new(),
            es_seen: BTreeSet::new(),
            streams: BTreeMap::new(),
            program_epochs: BTreeMap::new(),
            unattributed: BTreeMap::new(),
            removed_pids: BTreeSet::new(),
            es_declarers: BTreeMap::new(),
            unattributed_order: VecDeque::new(),
            unattributed_bytes: 0,
            unattributed_stale: 0,
            codec_order: Vec::new(),
            data_order: Vec::new(),
            resolved: BTreeSet::new(),
            skipped: BTreeSet::new(),
            next_track_id: TrackId::new(1),
            events: VecDeque::new(),
            generation: 0,
            tracks_resolved_signalled_at: None,
            cc_states: BTreeMap::new(),
            afd_persistence: AfdPersistence::UntilReplaced,
            strict_pmt_order: false,
            promote_deadline: None,
            pes_total: 0,
            programs_over: false,
            es_over: false,
            limits,
            backlog_estimate: 0,
            damage_policy: DamagePolicy::default(),
            es_stream_types: BTreeMap::new(),
        }
    }

    /// Promote tracks strictly in PMT-declaration order across *all*
    /// programs, with only the pre-existing step-over bounds
    /// (`PROBE_HEAD_BLOCK_AUS`, `SILENT_HEAD_PARKED_BYTES`).
    ///
    /// The default is the live policy: an unresolved head holds back only the
    /// PIDs of its own program, and a head that cannot be a legitimate wait is
    /// stepped over after `STUCK_HEAD_OWN_BYTES` bytes of its own packets or the number of input packets
    /// the caller's [`TsDemuxLimits::max_probe_backlog_bytes`] spans,
    /// so a stuck PID never keeps a multi-program capture from delivering
    /// until `finish()`. The cost is that track ids follow resolution order,
    /// not PMT order. A caller that holds the whole input and calls `finish()`
    /// has no liveness to protect and wants stable PMT-order ids; this keeps
    /// them (the whole-input collector uses it).
    #[must_use]
    pub fn with_strict_pmt_order(mut self) -> Self {
        self.strict_pmt_order = true;
        self
    }

    /// Set whether AFD and bar data persist until replaced or reset at a
    /// random-access picture without AFD (ANSI/SCTE 128-1 §8.2.3-8.2.4).
    #[must_use]
    pub fn with_afd_persistence(mut self, policy: AfdPersistence) -> Self {
        self.afd_persistence = policy;
        self
    }

    /// Set what each damage report this demuxer publishes means: the default
    /// reports everything and fails on nothing.
    #[must_use]
    pub fn with_damage_policy(mut self, damage_policy: DamagePolicy) -> Self {
        self.damage_policy = damage_policy;
        self
    }

    /// Packets of input after a PID was declared past which a still
    /// `Probing` non-video head stops holding back its program: the packets
    /// [`TsDemuxLimits::max_step_over_bytes`] spans. The backstop for a head too sparse
    /// for the step-over criteria (a data PID with ten packets in 20 MB, an
    /// audio PID whose PES trickles). Never applied to video: its legitimate
    /// wait for an IDR scales with the video bitrate.
    fn stuck_head_input_packets(&self) -> u64 {
        u64::try_from(self.limits.max_step_over_bytes / TS_PACKET_SIZE).unwrap_or(u64::MAX)
    }

    /// The caller-supplied PES unit ceiling.
    #[must_use]
    pub fn max_pes_unit_bytes(&self) -> NonZeroUsize {
        self.limits.max_pes_unit_bytes
    }

    /// The number of degraded-input events dropped by the caller-supplied
    /// queue cap since this demuxer was built.
    pub fn degraded_events_dropped(&self) -> u64 {
        self.degraded_dropped
    }

    /// Enforce `degraded_cap` over the events queued since the last call.
    fn enforce_degraded_cap(&mut self) {
        let cap = self.degraded_cap;
        if self.queue_scanned == self.events.len() {
            return;
        }
        let fresh_degraded = self
            .events
            .iter()
            .skip(self.queue_scanned)
            .filter(|ev| matches!(ev, DemuxEvent::InputDegraded { .. }))
            .count();
        if self.degraded_queued.saturating_add(fresh_degraded) <= cap {
            self.degraded_queued += fresh_degraded;
            self.queue_scanned = self.events.len();
            return;
        }
        let tail: Vec<DemuxEvent> = self.events.drain(self.queue_scanned..).collect();
        for ev in tail {
            if matches!(ev, DemuxEvent::InputDegraded { .. }) {
                if self.degraded_queued >= cap {
                    self.degraded_dropped += 1;
                    continue;
                }
                self.degraded_queued += 1;
            }
            self.events.push_back(ev);
        }
        self.queue_scanned = self.events.len();
    }

    /// Feed `data` — any size, any alignment (mid-packet chunk boundaries are
    /// legal, including one byte at a time). Internally resynchronises to
    /// `0x47` TS packet boundaries via [`mpeg_ts::resync::TsResync`] and
    /// processes every newly-aligned packet.
    ///
    /// **Drain after every call.** Every event produced is appended to an
    /// internal queue that only [`poll_event`](Self::poll_event) empties; a
    /// caller that feeds without polling grows memory linearly with the input
    /// (samples, and — on lossy input — roughly two `InputDegraded` events per
    /// loss). Loop `while let Some(ev) = demux.poll_event()` after each
    /// `feed`. If events may legitimately go undrained, the diagnostic volume
    /// is bounded by [`TsDemuxLimits::max_degraded_events`].
    pub fn feed(&mut self, data: &[u8]) -> Result<()> {
        let from = self.events.len();
        let packets = self.resync.feed(data);
        self.process_resynced(&packets)?;
        self.enforce_degraded_cap();
        demux_damage::admit_new(&self.events, &self.damage_policy, from)
    }

    /// Process `packets` the resynchroniser just emitted, interleaving the
    /// losses it recorded with them.
    fn process_resynced(&mut self, packets: &[[u8; TS_PACKET_SIZE]]) -> Result<()> {
        let mut losses = self.resync.take_losses().into_iter().peekable();
        for raw in packets {
            // A loss sits *between* two packets: report it before the first
            // intact packet that follows it.
            while let Some(loss) = losses.next_if(|l| l.packet_index <= self.packet_index) {
                self.push_resync_loss(loss);
            }
            self.process_packet(raw)?;
        }
        for loss in losses {
            self.push_resync_loss(loss);
        }
        Ok(())
    }

    /// Surface one [`mpeg_ts::resync::ResyncLoss`] as a
    /// [`DemuxEvent::InputDegraded`]: a bad sync byte, garbage or a truncated
    /// tail is data the demuxer discarded and must not pass silently.
    fn push_resync_loss(&mut self, loss: mpeg_ts::resync::ResyncLoss) {
        let kind = if loss.truncated_tail {
            InputDegradation::TruncatedPacket {
                offset: loss.offset,
                dropped_bytes: loss.dropped_bytes,
            }
        } else {
            InputDegradation::SyncLoss {
                offset: loss.offset,
                dropped_bytes: loss.dropped_bytes,
            }
        };
        report_degradation(
            &mut self.events,
            None,
            None,
            kind,
            EventProvenance {
                pid: None,
                packet_index: Some(loss.packet_index),
                program_number: None,
            },
        );
    }

    /// Best-effort resolved track ID for `pid`, when it has already been
    /// promoted to [`TrackState::Live`] — used to populate
    /// [`DemuxEvent::Discontinuity`]'s `track` field. `None` (never
    /// fabricated) when the PID is not yet known, still `Probing`/`Parked`,
    /// or has no [`StreamState`] at all (e.g. a discontinuity observed before
    /// this PID's PMT entry has been seen).
    fn live_track_id(&self, pid: Pid) -> Option<TrackId> {
        match self.streams.get(&pid)?.track.as_ref()? {
            TrackState::Live(live) => Some(live.track_id),
            _ => None,
        }
    }

    fn process_packet(&mut self, raw: &[u8; TS_PACKET_SIZE]) -> Result<()> {
        let idx = self.packet_index;
        self.packet_index += 1;
        (|| {
            let Ok(pkt) = TsPacket::parse(raw) else {
                // A packet whose sync byte locked but whose header or
                // adaptation field does not parse: dropped, reported, and the
                // next packet is read normally.
                report_degradation(
                    &mut self.events,
                    None,
                    None,
                    InputDegradation::MalformedUnit {
                        position: idx
                            .saturating_mul(u64::try_from(TS_PACKET_SIZE).unwrap_or(u64::MAX)),
                    },
                    EventProvenance::default(),
                );
                return Ok(());
            };

            // TEI degradation (issue #778) — the demodulator-set flag on an
            // uncorrectable packet error, independent of PID classification or
            // adaptation field handling.
            if pkt.header.tei {
                let provenance = EventProvenance {
                    pid: Some(pkt.header.pid),
                    packet_index: Some(idx),
                    program_number: None,
                };
                let track = self.live_track_id(pkt.header.pid);
                let media = self
                    .streams
                    .get(&pkt.header.pid)
                    .and_then(StreamState::media_time);
                report_degradation(
                    &mut self.events,
                    track,
                    media,
                    InputDegradation::TransportError,
                    provenance,
                );
            }

            // CC check (issue #778) — payload-bearing, non-null packets only,
            // excluding signalled discontinuities (the adaptation-field check
            // that follows).
            let discontinuity_signalled = pkt.header.has_adaptation()
                && raw.get(AF_LENGTH_OFFSET).is_some_and(|af_len| {
                    *af_len > 0
                        && raw
                            .get(AF_FLAGS_OFFSET)
                            .is_some_and(|b| b & mpeg_ts::ts::AF_DISCONTINUITY != 0)
                });

            // PCR / discontinuity — independent of PID classification, matches
            // every packet's adaptation field regardless of payload routing.
            if let Some(Ok(af)) = pkt.adaptation_field() {
                let provenance = EventProvenance {
                    pid: Some(pkt.header.pid),
                    packet_index: Some(idx),
                    program_number: None,
                };
                if af.discontinuity_indicator {
                    // §2.4.3.5: a system time-base discontinuity is signalled by
                    // the `discontinuity_indicator` in a packet of the program's
                    // **PCR_PID** — "When the discontinuity state is true for a
                    // transport stream packet of a PID designated as a PCR_PID, the
                    // next PCR in a transport stream packet with that same PID
                    // represents a sample of a new system time clock for the
                    // associated program." So the rebase is scoped twice over:
                    // only the packet's own PID can carry it, and only that PID's
                    // *program* is rebased. A multi-program multiplex therefore
                    // leaves the other programs' timelines untouched (r04-W50
                    // review), where the first attempt marked every stream in the
                    // demux.
                    let pid = pkt.header.pid;
                    let program_ok = self.pmt_reasm.values().any(|pmt| pmt.pcr_pid == Some(pid));
                    if program_ok {
                        // Every elementary stream of this program: the ones whose
                        // declaring PMT is this PCR_PID's.
                        let members: Vec<Pid> = self
                            .es_declarers
                            .iter()
                            .filter(|(_, pmt_pids)| {
                                pmt_pids.iter().any(|pmt_pid| {
                                    self.pmt_reasm
                                        .get(pmt_pid)
                                        .is_some_and(|pmt| pmt.pcr_pid == Some(pid))
                                })
                            })
                            .map(|(&es_pid, _)| es_pid)
                            .collect();
                        for es_pid in members {
                            if let Some(stream) = self.streams.get_mut(&es_pid) {
                                stream.pending_rebase = true;
                                self.program_epochs
                                    .entry(stream.epoch_key)
                                    .or_default()
                                    .splice_offset = None;
                            }
                        }
                    }
                    self.events.push_back(DemuxEvent::Discontinuity {
                        track: self.live_track_id(pid),
                        kind: DiscontinuityKind::Signalled,
                        provenance,
                    });
                }
                if let Some(pcr) = af.pcr {
                    // Issue #1354 / §2.4.3.5 + §2.4.4.9: only a program's
                    // PCR_PID carries that program's clock. One event per
                    // program naming this PID; see `DemuxEvent::ClockReference`
                    // for the pre-PMT (`program_number: None`) policy.
                    //
                    // The base is also kept per program: a track's backward
                    // decode timestamp is only a *program* timeline break when
                    // it is not behind the program's still-running clock
                    // (issue #4196).
                    let pcr_base = pcr.base();
                    for (pmt_pid, pmt) in &self.pmt_reasm {
                        if pmt.pcr_pid == Some(pkt.header.pid) {
                            self.program_epochs
                                .entry(*pmt_pid)
                                .or_default()
                                .last_pcr_90k = Some(pcr_base);
                        }
                    }
                    let pmts_pending = self.pmt_reasm.is_empty()
                        || self.pmt_reasm.values().any(|pmt| pmt.pcr_pid.is_none());
                    let ticks = pcr.as_27mhz();
                    let emit = |events: &mut VecDeque<DemuxEvent>, program_number: Option<u16>| {
                        events.push_back(DemuxEvent::ClockReference {
                            ticks,
                            pcr: Some(pcr),
                            clock_hz: PCR_CLOCK_HZ,
                            discontinuous: af.discontinuity_indicator,
                            provenance: EventProvenance {
                                program_number,
                                ..provenance
                            },
                        });
                    };
                    // The distinct program numbers in ascending order, found
                    // without collecting a Vec on every PCR: repeated PMT
                    // versions share a program number and must emit one event.
                    let mut after = None;
                    let events = &mut self.events;
                    while let Some(next) = self
                        .pmt_reasm
                        .values()
                        .filter(|pmt| pmt.pcr_pid == Some(pkt.header.pid))
                        .map(|pmt| pmt.program_number)
                        .filter(|program| after.is_none_or(|previous| *program > previous))
                        .min()
                    {
                        emit(events, Some(next));
                        after = Some(next);
                    }
                    if after.is_none() && pmts_pending {
                        emit(events, None);
                    }
                }
            }

            let mut cc_verdict = CcVerdict::Deliver;
            // CC gap degradation (issue #778) — payload-bearing, non-null packets
            // only. The discontinuity flag is passed in so check_cc can suppress
            // the EVENT but STILL UPDATE the per-PID state (matching both in-repo
            // reference implementations: dvb-conformance's check_cc at
            // lib.rs:979-982 and media-doctor's CcAnomalyCheck at cc_anomaly.rs:110-113
            // — both update last_cc unconditionally on every payload-bearing packet,
            // including those with discontinuity_indicator set).
            if pkt.header.has_payload() && pkt.header.pid != NULL_PACKET_PID {
                cc_verdict = self.check_cc(
                    pkt.header.pid,
                    pkt.header.continuity_counter,
                    raw,
                    discontinuity_signalled,
                    idx,
                );
            }

            let pid = pkt.header.pid;
            let pusi = pkt.header.pusi;
            let Some(payload) = pkt.payload else {
                return Ok(());
            };

            // r04-W49. A legal §2.4.3.3 duplicate is discarded outright — feeding
            // it on would append its 184 payload bytes a second time to the access
            // unit under construction. (`check_cc` already updated the per-PID
            // baseline, exactly as the spec's "same continuity_counter as the
            // original" requires.)
            if cc_verdict == CcVerdict::Duplicate {
                return Ok(());
            }
            // A gap left the access unit currently in the reassembler short of
            // bytes, so it must not be delivered: the IR cannot tell a complete
            // PES from a truncated one, and every downstream muxer would write the
            // corruption out. Mark it abandoned (`keep_payload = false`) rather
            // than resetting the assembler — a reset would also stop the byte
            // accounting that bounds a runaway PES. A `payload_unit_start` clears
            // the mark, because it begins a new, intact access unit from its first
            // byte. Adaptation-field-only packets never reach here.

            if pid == PAT_PID {
                self.pat_reasm.feed(payload, pusi);
                while let Some(section) = self.pat_reasm.pop_section() {
                    // A corrupt PAT must never rebind a PID: an ES PID wrongly
                    // landing in `pmt_reasm` shadows `streams` for the rest of the
                    // stream (see `mpeg_ts::section::crc_ok`).
                    if !mpeg_ts::section::crc_ok(&section) {
                        continue;
                    }
                    // A "next" PAT (§2.4.4.1) is parsed but not applied — the same
                    // `current_next_indicator == 1` rule PMT application uses.
                    if !section_current_next(&section) {
                        continue;
                    }
                    if let Ok(pat) = dvb_si::tables::pat::PatSection::parse(&section) {
                        let mut programme_pids = Vec::new();
                        for entry in pat.entries {
                            if entry.program_number != dvb_si::tables::pat::PROGRAM_NUMBER_NIT {
                                self.learn_pmt_pid(entry.pid, entry.program_number);
                                programme_pids.push(entry.pid);
                            }
                        }
                        self.note_pat_section(
                            pat.version_number,
                            pat.section_number,
                            pat.last_section_number,
                            programme_pids,
                        )?;
                    }
                }
                return Ok(());
            }

            if let Some(pmt_state) = self.pmt_reasm.get_mut(&pid) {
                pmt_state.reasm.feed(payload, pusi);
                let mut sections: Vec<bytes::Bytes> = Vec::new();
                while let Some(section) = pmt_state.reasm.pop_section() {
                    sections.push(section);
                }
                let program_number = pmt_state.program_number;
                let mut to_apply: Option<Vec<(Pid, Codec, Vec<u8>)>> = None;
                for section in &sections {
                    // CRC first, before *anything* observable happens: PMT
                    // application is destructive (it can tear a live track down
                    // and reassign track_ids), and even bumping
                    // `last_applied_version` off a corrupt section would suppress
                    // the genuine version that follows. See `mpeg_ts::section::crc_ok`.
                    if !mpeg_ts::section::crc_ok(section) {
                        continue;
                    }
                    let Ok(pmt) = dvb_si::tables::pmt::PmtSection::parse(section) else {
                        continue;
                    };
                    if pmt.program_number != program_number {
                        // Defensive cross-check (issue #774): a PMT PID's
                        // program_number must match the PAT entry it was learned
                        // under. A mismatch is stream corruption or a PAT/PMT
                        // race — never act on it.
                        continue;
                    }
                    if pmt.section_number != 0 || pmt.last_section_number != 0 {
                        // A PMT is always single-section (§2.4.4.9) — a
                        // multi-section claim is malformed, ignore it.
                        continue;
                    }
                    if !pmt.current_next_indicator {
                        // A "next" table: parsed, never applied.
                        continue;
                    }
                    if pmt_state.last_applied_version == Some(pmt.version_number) {
                        // Carousel repeat (identical applied version) — dropped
                        // before the diff, never re-processed.
                        continue;
                    }
                    // The version is consumed only by a body that parses: a
                    // CRC-valid but unparseable section must not suppress the
                    // intact repeat of the same version.
                    let mut es_list: Vec<(Pid, Codec, Vec<u8>)> = Vec::new();
                    for stream in &pmt.streams {
                        let descriptors = stream.es_info.raw().to_vec();
                        let codec = Codec::from_stream_type(stream.stream_type.to_u8())
                            .refine_with_descriptors(stream.stream_type.to_u8(), &descriptors);
                        self.es_stream_types
                            .insert(stream.elementary_pid, stream.stream_type.to_u8());
                        es_list.push((stream.elementary_pid, codec, descriptors));
                    }
                    pmt_state.last_applied_version = Some(pmt.version_number);
                    // Record the PCR_PID the program just declared: it is the
                    // PID on which a system time-base discontinuity for this
                    // program is signalled (§2.4.3.5), and the key for scoping
                    // a rebase to this program's streams (r04-W50 review).
                    pmt_state.pcr_pid = Some(pmt.pcr_pid);
                    to_apply = Some(es_list);
                }
                if let Some(es_list) = to_apply {
                    let old_applied_es = pmt_state.applied_es.clone();
                    let es_list = self.admit_es_list(es_list);
                    let new_applied_es: BTreeSet<Pid> =
                        es_list.iter().map(|(p, _, _)| *p).collect();
                    self.apply_pmt_diff(pid, &old_applied_es, es_list)?;
                    if let Some(pmt_state) = self.pmt_reasm.get_mut(&pid) {
                        pmt_state.applied_es = new_applied_es;
                    }
                }
                self.try_promote_ready()?;
                return Ok(());
            }

            let scrambled = pkt.header.scrambling != ScramblingControl::NotScrambled;
            let mut grown = 0usize;
            match self.feed_es_packet(
                pid,
                EsPacket {
                    pusi,
                    scrambled,
                    cc_verdict,
                    index: idx,
                    payload,
                },
            )? {
                Some(delta) => grown = delta,
                None if pid != NULL_PACKET_PID && !self.removed_pids.contains(&pid) => {
                    self.hold_unattributed(
                        pid,
                        PendingPacket {
                            pusi,
                            scrambled,
                            gap: cc_verdict == CcVerdict::Gap,
                            index: idx,
                            payload: payload.to_vec(),
                        },
                    );
                }
                None => {}
            }
            self.bound_backlog_total(pid, grown);
            self.promote_if_due(pid)?;
            Ok(())
        })()
    }

    /// One payload-bearing packet of a PID the PMT declares, whether it arrives
    /// live or is replayed from the pre-PMT buffer: the one place the
    /// continuity, declared-length and scrambling rules meet elementary-stream
    /// bytes. A unit that lost packets or ended short of its declared length is
    /// dropped or delivered flagged by the caller's [`UnitLossPolicy`], the
    /// same for both arrivals; scrambled bytes are dropped under either.
    /// Returns how far the PID's probe backlog grew, or `None` when the PID
    /// has no declared stream (the caller then buffers it before a PMT).
    fn feed_es_packet(&mut self, pid: Pid, packet: EsPacket<'_>) -> Result<Option<usize>> {
        let EsPacket {
            pusi,
            scrambled,
            cc_verdict,
            index: idx,
            payload,
        } = packet;
        {
            let Some(stream) = self.streams.get_mut(&pid) else {
                return Ok(None);
            };
            let backlog_before = stream.backlog_bytes;
            stream.payload_packets = stream.payload_packets.saturating_add(1);
            let epoch = self.program_epochs.entry(stream.epoch_key).or_default();
            if scrambled {
                drop_scrambled_payload(
                    stream,
                    pid,
                    pusi,
                    idx,
                    epoch,
                    self.limits.damaged_units,
                    &mut self.events,
                )?;
                return Ok(Some(0));
            }
            let unit_start = Some(ByteRange::new(stream.pes_start_offset, 0));
            if pusi {
                stream.pes_start_offset = idx.saturating_mul(TS_PACKET_BYTES);
            }
            let mut sections: Vec<bytes::Bytes> = Vec::new();
            // ── r04-W49 intactness rule ────────────────────────────────────
            //
            // An access unit is delivered only when nothing was lost from it:
            //
            //  * **A gap on a continuation packet** (`cc_verdict == Gap`,
            //    `pusi == false`) means 184 bytes of the unit in progress are
            //    missing. It is marked damaged, and the mark survives to the
            //    end of the unit — no later packet may clear it.
            //  * **A gap on a `payload_unit_start` packet** is benign: a
            //    `payload_unit_start` *ends* the previous unit, so nothing
            //    after the jump belongs to it. The byte stream simply
            //    restarts — which is what every independently muxed segment
            //    does (its counter begins wherever its own muxer chose), and
            //    what a splice looks like when the source sets no
            //    `discontinuity_indicator`. Anything genuinely lost inside the
            //    completing unit shows up as a gap on one of its own
            //    continuation packets, which the first rule catches.
            //  * **A signalled discontinuity** (`discontinuity_indicator`) is
            //    **This is not, by itself, a reason to drop anything.** The
            //    indicator says the source's byte stream is discontinuous here,
            //    and when it lands on a *continuation* packet that packet's
            //    bytes are indeed missing (the gap rule above marks it). But a
            //    packet carrying the indicator which *completes* a whole unit —
            //    a normal HLS or splice seam, where the last unit of the old
            //    segment is intact and the indicator merely precedes the new
            //    one — must still be delivered. Dropping it lost the last old
            //    access unit at every seam, which is exactly the loss this
            //    rule exists to avoid. Only an actual CC gap inside the unit,
            //    or a bounded PES short of its declared length, damages it.
            //
            // A `payload_unit_start` always begins a *new*, whole unit.
            let deliver = self.limits.damaged_units == UnitLossPolicy::DeliverFlagged;
            let gap = cc_verdict == CcVerdict::Gap;
            let gap_here = gap && !deliver;
            // An independent, length-based check: a *bounded* PES
            // (`PES_packet_length != 0`) that received fewer bytes than its own
            // header declared is truncated, whatever the continuity counter
            // says. `PES_packet_length` counts the bytes after its own field,
            // so the whole packet is `PES_LENGTH_FIELD_END + declared`; the
            // received count is TS-payload bytes, which can exceed that by the
            // last packet's `0xFF` stuffing, so the test is `<`.
            let short_of_declared = stream.pes_declared_len > 0
                && stream.pes_received < PES_LENGTH_FIELD_END + stream.pes_declared_len as usize;
            // A unit is damaged only by something that actually lost bytes from
            // it: a continuity-counter gap on one of its own packets (the mark)
            // or a bounded PES that arrived short of its declared length. A
            // `discontinuity_indicator` is *not* such evidence on its own —
            // see the rule above.
            let tail_lost = gap && pusi && stream.pes_declared_len == 0 && stream.last_payload_full;
            let damaged_unit = stream.unit_lost || short_of_declared || tail_lost;
            let completed_intact =
                matches!(stream.pes_assembly, PesAssembly::Whole) && (deliver || !damaged_unit);
            let mut completed_pes = None;
            if gap_here
                && !pusi
                && matches!(stream.codec, Codec::H264 | Codec::Hevc)
                && matches!(stream.carrier, Carrier::Pes(_))
            {
                if let Carrier::Pes(assembler) = &mut stream.carrier
                    && let Some(bytes) = assembler.flush()
                {
                    harvest_damaged_au(stream, pid, &bytes, &mut self.events);
                }
                stream.pes_assembly = PesAssembly::Damaged;
                stream.note_unit_dropped();
                clear_audio_carry(stream, &mut self.events)?;
            } else if matches!(stream.carrier, Carrier::Pes(_)) {
                completed_pes = feed_pes_bounded(
                    stream,
                    pid,
                    pusi,
                    payload,
                    self.limits.max_pes_unit_bytes,
                    &mut self.events,
                )?;
            } else if let Carrier::Section(reasm) = &mut stream.carrier {
                if gap {
                    *reasm = SectionReassembler::default();
                }
                reasm.feed(payload, pusi);
                while let Some(s) = reasm.pop_section() {
                    sections.push(s);
                }
            }
            let deliver_flagged = deliver && damaged_unit && completed_pes.is_some();
            if deliver_flagged {
                self.events.push_back(DemuxEvent::damage(stream.damage(
                    DamageKind::MediaUnitDamaged,
                    Severity::Degraded,
                    "PES unit that lost packets or ended short of its declared length",
                    unit_start,
                )));
            }
            stream.unit_damaged = deliver_flagged;
            account_pes_held(
                stream,
                pid,
                &mut self.pes_total,
                self.limits.max_pes_total_bytes,
                &mut self.events,
            );
            // `completed_intact` false means dropped, not delivered (r04-W49).
            if let Some(completed) = completed_pes.as_ref()
                && !completed_intact
            {
                events_dropped_unit(stream, unit_start, completed, &mut self.events);
                stream.note_unit_dropped();
            }
            if completed_pes.is_some() && !completed_intact {
                // A dropped unit loses its bytes, so an audio frame tail held
                // from the previous unit can no longer be joined to what
                // follows (issue #1160).
                clear_audio_carry(stream, &mut self.events)?;
            }
            if completed_intact && let Some(completed) = completed_pes {
                on_completed_pes(
                    stream,
                    pid,
                    unit_start,
                    &bytes::Bytes::from(completed),
                    epoch,
                    &mut self.events,
                )?;
            } else if let Some(completed) = completed_pes
                && matches!(stream.codec, Codec::H264 | Codec::Hevc)
            {
                harvest_damaged_au(stream, pid, &completed, &mut self.events);
            }
            stream.unit_damaged = false;
            if gap_here {
                // Bytes were lost on this PID: whatever frame tail an audio
                // track holds (including the one the unit just completed
                // above may have left) is no longer contiguous with the next
                // payload (issue #1160).
                clear_audio_carry(stream, &mut self.events)?;
            }
            stream.last_payload_full = payload.len() == TS_MAX_PAYLOAD_BYTES;
            if matches!(stream.carrier, Carrier::Pes(_)) {
                if pusi {
                    // A new unit begins whole from its first byte.
                    stream.pes_assembly = PesAssembly::Whole;
                    stream.unit_lost = false;
                    stream.unit_drop_counted = false;
                } else if gap && deliver {
                    stream.unit_lost = true;
                } else if gap_here {
                    // The unit in progress lost bytes. Two things are needed:
                    // the mark (so the unit is dropped, never delivered
                    // truncated), and an assembler reset — without it the
                    // bytes arriving *after* the gap would be appended to the
                    // pre-gap bytes as if contiguous, welding two unrelated
                    // fragments into one buffer that some later
                    // `payload_unit_start` would hand on. The byte accounting
                    // is deliberately left alone: `pes_bytes` continues to
                    // count what this PID is buffering, so a runaway PES is
                    // still bounded.
                    stream.pes_assembly = PesAssembly::Damaged;
                    stream.note_unit_dropped();
                    if let Carrier::Pes(assembler) = &mut stream.carrier {
                        let _ = assembler.flush();
                    }
                }
            }
            for s in sections {
                on_completed_section(stream, pid, &s, &mut self.events)?;
            }
            Ok(Some(stream.backlog_bytes.saturating_sub(backlog_before)))
        }
    }

    /// Keep the probe backlogs of every PID within the caller's
    /// [`TsDemuxLimits::max_probe_backlog_total_bytes`]: when `pid`'s backlog
    /// just grew by `grown` and the total passes the bound, `pid` is abandoned
    /// as a PID past its own bound is.
    fn bound_backlog_total(&mut self, pid: Pid, grown: usize) {
        if grown == 0 {
            return;
        }
        self.backlog_estimate = self.backlog_estimate.saturating_add(grown);
        let limit = self.limits.max_probe_backlog_total_bytes;
        if self.backlog_estimate <= limit {
            return;
        }
        let total = self.streams.values().fold(0usize, |sum, stream| {
            sum.saturating_add(stream.backlog_bytes)
        });
        self.backlog_estimate = total;
        if total <= limit {
            return;
        }
        let Some(stream) = self.streams.get_mut(&pid) else {
            return;
        };
        if !matches!(
            stream.track,
            Some(TrackState::Probing { .. } | TrackState::Parked(_))
        ) {
            return;
        }
        let freed = stream.backlog_bytes;
        stream.probe_tail = Vec::new();
        stream.probe_walked_len = 0;
        stream.track = Some(abandon_backlog(stream, pid, &mut self.events));
        self.backlog_estimate = total.saturating_sub(freed);
    }

    /// Check the continuity counter for `pid` against the tracking state,
    /// emitting [`DemuxEvent::InputDegraded`]`(`[`InputDegradation::ContinuityGap`]`)`
    /// when a genuine gap is detected (issue #778), and returning what the
    /// caller must do with this packet's payload (r04-W49).
    ///
    /// Does **not** fire for:
    /// - Signalled discontinuities (`discontinuity_signalled`): the event is
    ///   suppressed, but `last_cc` and `last_payload` are still updated to
    ///   this packet (matching the dvb-conformance and media-doctor reference
    ///   implementations — both update the CC baseline unconditionally).
    /// - Legal duplicates: same CC + byte-identical packet with only the PCR
    ///   field excepted (ITU-T H.222.0 §2.4.3.3) — see [`CcVerdict::Duplicate`].
    ///
    /// # Arguments
    /// - `pid` — the TS PID.
    /// - `cc` — the 4-bit continuity counter from the packet header.
    /// - `raw` — the whole 188-byte packet, for the §2.4.3.3 duplicate
    ///   comparison (which the adapter must have handled: `pkt.payload`
    ///   excludes the adaptation field, so a PCR-only difference between an
    ///   original and its duplicate is invisible to it).
    /// - `discontinuity_signalled` — `true` when the adaptation field's
    ///   `discontinuity_indicator` is set. Suppresses the event but NOT the
    ///   state update.
    /// - `packet_index` — 0-based index of this packet in the stream.
    fn check_cc(
        &mut self,
        pid: Pid,
        cc: ContinuityCounter,
        raw: &[u8; TS_PACKET_SIZE],
        discontinuity_signalled: bool,
        packet_index: u64,
    ) -> CcVerdict {
        let state = match self.cc_states.entry(pid) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                entry.insert(CcState {
                    initialized: true,
                    last_cc: cc,
                    last_packet: Some(*raw),
                    dup_used_for_last: false,
                });
                return CcVerdict::Deliver;
            }
        };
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
                    let expected = state.last_cc.next();
                    state.last_packet = Some(*raw);
                    if !discontinuity_signalled {
                        self.report_cc_gap(pid, cc, packet_index, expected);
                    }
                    return CcVerdict::Duplicate;
                }
                _ => {}
            }
        }
        let expected = state.last_cc.next();
        let mut verdict = CcVerdict::Deliver;
        if !discontinuity_signalled && cc != expected {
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
        if verdict == CcVerdict::Gap {
            self.report_cc_gap(pid, cc, packet_index, expected);
        }
        verdict
    }

    /// Emit one continuity-gap degradation, looking up the PID's diagnostic
    /// context only when a gap is actually reported (issue #778).
    fn report_cc_gap(
        &mut self,
        pid: Pid,
        cc: ContinuityCounter,
        packet_index: u64,
        expected: ContinuityCounter,
    ) {
        let (track, media) = match self.streams.get(&pid) {
            Some(stream) => (stream.live_track(), stream.media_time()),
            None => (None, None),
        };
        report_degradation(
            &mut self.events,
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
    }

    /// Bind `pmt_pid` to the `program_number` a currently-applicable PAT
    /// (§2.4.4.4) just listed it under.
    ///
    /// The binding is **updatable**, not write-once. A PAT may legitimately
    /// remap a PMT PID to a different program mid-stream, and the previous
    /// `entry().or_insert_with()` froze the first `program_number` ever seen —
    /// after which the defensive `header.program_number != program_number`
    /// cross-check in [`Self::process_packet`] rejected *every* PMT on that
    /// PID forever, silently demuxing the program to zero tracks.
    ///
    /// A re-bind also clears `last_applied_version`: the version counter
    /// belongs to the program's PMT, not to the PID, so the new program's PMT
    /// may legitimately re-use a `version_number` the old program had already
    /// applied. `applied_es` is deliberately kept — it is the diff baseline of
    /// what this PID last put into `streams`, and the incoming PMT must still
    /// be diffed against it so the outgoing program's tracks are torn down.
    fn learn_pmt_pid(&mut self, pmt_pid: Pid, program_number: u16) {
        match self.pmt_reasm.get_mut(&pmt_pid) {
            Some(state) if state.program_number != program_number => {
                state.program_number = program_number;
                state.last_applied_version = None;
            }
            Some(_) => {}
            None => {
                if self.pmt_reasm.len() >= self.limits.max_programs {
                    if !self.programs_over {
                        self.programs_over = true;
                        self.events.push_back(limit_reached("programme"));
                    }
                    return;
                }
                self.programs_over = false;
                self.removed_pids.remove(&pmt_pid);
                self.pmt_reasm.insert(
                    pmt_pid,
                    PmtState {
                        reasm: SectionReassembler::default(),
                        program_number,
                        pcr_pid: None,
                        last_applied_version: None,
                        applied_es: BTreeSet::new(),
                    },
                );
            }
        }
    }

    /// Buffer a payload for a PID no PMT has claimed yet and enforce
    /// [`TsDemuxLimits::max_unattributed_bytes`].
    fn hold_unattributed(&mut self, pid: Pid, packet: PendingPacket) {
        self.unattributed_bytes = self.unattributed_bytes.saturating_add(packet.cost());
        self.unattributed.entry(pid).or_default().push_back(packet);
        self.unattributed_order.push_back(pid.value());
        self.evict_unattributed();
    }

    /// Release one PID's pre-PMT buffer, leaving its order entries stale.
    fn take_unattributed(&mut self, pid: Pid) -> Option<VecDeque<PendingPacket>> {
        let buffered = self.unattributed.remove(&pid)?;
        for packet in &buffered {
            self.unattributed_bytes = self.unattributed_bytes.saturating_sub(packet.cost());
        }
        self.unattributed_stale = self.unattributed_stale.saturating_add(buffered.len());
        self.compact_unattributed_order();
        Some(buffered)
    }

    fn compact_unattributed_order(&mut self) {
        let live = self
            .unattributed_order
            .len()
            .saturating_sub(self.unattributed_stale);
        if self.unattributed_stale <= live {
            return;
        }
        let held = &self.unattributed;
        self.unattributed_order
            .retain(|pid| held.contains_key(&Pid::from_wire_masked(*pid)));
        self.unattributed_stale = 0;
    }

    /// Collect one PAT section of the version being received and, once every
    /// section of it has arrived, drop the programmes the previous complete PAT
    /// carried and this one does not (ISO/IEC 13818-1 §2.4.4.4, transcribed in
    /// `private/specs-verified/mpeg/mpeg-ts/tables/h222_0/psi_section.md`: the
    /// PAT is the whole `program_number` to `program_map_PID` table of its
    /// version, so a programme absent from it is gone).
    fn note_pat_section(
        &mut self,
        version: u8,
        section_number: u8,
        last_section_number: u8,
        programme_pids: Vec<Pid>,
    ) -> Result<()> {
        if self.pat_receiving.version != Some(version)
            || self.pat_receiving.last != last_section_number
        {
            self.pat_receiving = PatReceiving {
                version: Some(version),
                last: last_section_number,
                sections: BTreeMap::new(),
            };
        }
        if section_number > last_section_number {
            return Ok(());
        }
        self.pat_receiving
            .sections
            .insert(section_number, programme_pids);
        if self.pat_receiving.sections.len() != usize::from(last_section_number) + 1 {
            return Ok(());
        }
        let complete: BTreeSet<Pid> = core::mem::take(&mut self.pat_receiving.sections)
            .into_values()
            .flatten()
            .collect();
        let gone: Vec<Pid> = self
            .pat_applied
            .iter()
            .filter(|pid| !complete.contains(pid))
            .copied()
            .collect();
        self.pat_applied = complete;
        if gone.is_empty() {
            return Ok(());
        }
        for pmt_pid in gone {
            self.drop_programme(pmt_pid)?;
        }
        self.try_promote_ready()
    }

    /// Forget a programme the PAT no longer lists: its PMT state goes, its
    /// elementary streams are released as an empty PMT would release them
    /// (`TrackRemoved` for each live one), and the PID is free to carry
    /// whatever the current tables say it does.
    fn drop_programme(&mut self, pmt_pid: Pid) -> Result<()> {
        let Some(state) = self.pmt_reasm.remove(&pmt_pid) else {
            return Ok(());
        };
        self.programs_over = false;
        self.removed_pids.insert(pmt_pid);
        self.cc_states.remove(&pmt_pid);
        self.apply_pmt_diff(pmt_pid, &state.applied_es, Vec::new())
    }

    /// Enforce [`TsDemuxLimits::max_unattributed_bytes`] by FIFO-evicting the oldest buffered
    /// `unattributed` payloads. Order entries whose PID has already been
    /// replayed into `streams` (and thus removed from the map) are stale and
    /// skipped without touching the byte counter.
    fn evict_unattributed(&mut self) {
        while self.unattributed_bytes > self.limits.max_unattributed_bytes {
            let Some(pid) = self.unattributed_order.pop_front() else {
                break;
            };
            let pid = Pid::from_wire_masked(pid);
            let Some(buf) = self.unattributed.get_mut(&pid) else {
                self.unattributed_stale = self.unattributed_stale.saturating_sub(1);
                continue;
            };
            if let Some(packet) = buf.pop_front() {
                self.unattributed_bytes = self.unattributed_bytes.saturating_sub(packet.cost());
            }
            if buf.is_empty() {
                self.unattributed.remove(&pid);
            }
        }
    }

    /// Register a genuinely new elementary-stream PID discovered from an
    /// applied PMT (first ever registration, or a version diff's "added"
    /// side — issue #774): rank it into `codec_order`/`data_order`, build its
    /// fresh [`StreamState`] (`Probing` from scratch), and replay any
    /// `unattributed` payloads that arrived on this PID before its PMT
    /// registration completed. Never emits an event itself — `TrackAdded`
    /// fires once this PID reaches its PMT-declaration-order turn in
    /// [`Self::try_promote_ready`].
    ///
    /// Appends to the back of its destination order list — the correct slot
    /// for a PID never seen before. A codec-changed *re*-registration (see
    /// `apply_pmt_diff`) instead goes through [`Self::register_new_es_at`] to
    /// preserve the PID's original PMT-declaration-order slot.
    fn register_new_es(&mut self, es_pid: Pid, codec: Codec, descriptors: Vec<u8>) -> Result<()> {
        self.register_new_es_at(es_pid, codec, descriptors, None)
    }

    /// As [`Self::register_new_es`], but inserts the PID at `reinsert_at`
    /// within its destination order list instead of always appending
    /// (issue: re-registration losing PMT-declaration order). Used by
    /// `apply_pmt_diff`'s codec-changed path to restore the PID to the slot
    /// it occupied before `remove_track` erased it, instead of losing that
    /// slot to the back of the list — which would reorder `TrackAdded`
    /// emission and could block a later-ranked PID's promotion behind it.
    /// `None` (this PID has never been ranked, or it is crossing between the
    /// codec/data lists — see the caller) appends, exactly like
    /// `register_new_es`.
    fn register_new_es_at(
        &mut self,
        es_pid: Pid,
        codec: Codec,
        descriptors: Vec<u8>,
        reinsert_at: Option<usize>,
    ) -> Result<()> {
        // A PID declared again is no longer an orphan: lift the post-removal
        // buffering blacklist (see `remove_track`) so its fresh traffic is
        // routed normally from here on.
        self.removed_pids.remove(&es_pid);
        let order = if matches!(codec, Codec::Data(_)) {
            &mut self.data_order
        } else {
            &mut self.codec_order
        };
        match reinsert_at {
            Some(idx) if idx <= order.len() => order.insert(idx, es_pid),
            _ => order.push(es_pid),
        }
        let stream = StreamState {
            codec,
            descriptors,
            carrier: initial_carrier(codec, self.limits.max_pes_unit_bytes),
            last_frame_period: 0,
            recent_steps: FramePeriodWindow::new(),
            pending_rebase: false,
            pes_assembly: PesAssembly::Whole,
            last_payload_full: false,
            pes_declared_len: 0,
            pes_header: [0; PES_LENGTH_FIELD_END],
            pes_received: 0,
            pes_start_offset: 0,
            fallback: (0, 0),
            frame_period: None,
            last_stamped_dts: None,
            units_since_stamped: 0,
            has_any: false,
            wrap: WrapState::default(),
            epoch_key: program_key(&self.es_declarers, es_pid),
            track: Some(TrackState::Probing {
                probe: initial_probe(codec),
                backlog: Vec::new(),
            }),
            backlog_bytes: 0,
            max_backlog_bytes: self.limits.max_probe_backlog_bytes,
            pes_held: 0,
            probe_tail: Vec::new(),
            probe_aus: 0,
            probe_walks: 0,
            probe_walked_len: 0,
            payload_packets: 0,
            damaged_promotion: false,
            declared_at_packet: self.packet_index,
            unit_released: false,
            unit_lost: false,
            unit_damaged: false,
            units_dropped: 0,
            unit_drop_counted: false,
            never_intact_reported: false,
        };
        let buffered = self.take_unattributed(es_pid);
        self.streams.insert(es_pid, stream);
        let mut grown = 0usize;
        for packet in buffered.into_iter().flatten() {
            let delta = self
                .feed_es_packet(
                    es_pid,
                    EsPacket {
                        pusi: packet.pusi,
                        scrambled: packet.scrambled,
                        cc_verdict: if packet.gap {
                            CcVerdict::Gap
                        } else {
                            CcVerdict::Deliver
                        },
                        index: packet.index,
                        payload: &packet.payload,
                    },
                )?
                .unwrap_or(0);
            grown = grown.saturating_add(delta);
        }
        self.bound_backlog_total(es_pid, grown);
        Ok(())
    }

    /// Drop a PID that a PMT no longer declares (issue #774): remove it from
    /// every bookkeeping set (`es_seen`/`codec_order`/`data_order`/`resolved`)
    /// and drop its [`StreamState`] entirely after flushing what it still holds
    /// whole, so no [`DemuxEvent::Sample`] can ever follow the
    /// [`DemuxEvent::TrackRemoved`] this emits below. Only emits
    /// `TrackRemoved` when the PID had actually reached `Live` (a real
    /// `track_id` a consumer has seen via `TrackAdded`) — a PID removed while
    /// still `Probing`/`Parked`/`Abandoned` was never surfaced to a consumer
    /// in the first place, so there is nothing to report removing.
    ///
    /// Also purges — and then blacklists — this PID's `unattributed` backlog.
    /// That buffer exists solely to replay payloads that arrived *before* a
    /// PID's very first PMT registration; anything on a PID the declaration has
    /// since dropped is orphan traffic. Left in place it would accumulate to
    /// [`TsDemuxLimits::max_unattributed_bytes`] and then be replayed as the *re-added*
    /// track's first samples, anchoring its `start_decode_time` in the past.
    /// The blacklist is lifted by [`Self::register_new_es`] the moment a PMT
    /// declares the PID again.
    fn remove_track(&mut self, pid: Pid) -> Result<()> {
        self.remove_tracks(&[pid])
    }

    /// [`Self::remove_track`] for several PIDs, dropping them from the
    /// declaration-order lists in one pass instead of one scan each.
    fn remove_tracks(&mut self, pids: &[Pid]) -> Result<()> {
        let gone: BTreeSet<Pid> = pids.iter().copied().collect();
        self.codec_order.retain(|p| {
            record_promote_visit();
            !gone.contains(p)
        });
        self.data_order.retain(|p| {
            record_promote_visit();
            !gone.contains(p)
        });
        for &pid in pids {
            self.remove_track_state(pid)?;
        }
        Ok(())
    }

    fn remove_track_state(&mut self, pid: Pid) -> Result<()> {
        self.es_seen.remove(&pid);
        self.resolved.remove(&pid);
        self.skipped.remove(&pid);
        let _ = self.take_unattributed(pid);
        self.removed_pids.insert(pid);
        // Drop the continuity-counter baseline too: the PID's reassembly state
        // is gone with the track, so the CC of the first packet after a re-add
        // is judged against nothing, not against the pre-removal sequence
        // (which the source is under no obligation to continue — r04-W49's
        // gap handling would otherwise drop that first, perfectly good access
        // unit as truncated).
        self.cc_states.remove(&pid);
        if let Some(mut stream) = self.streams.remove(&pid) {
            self.pes_total = self.pes_total.saturating_sub(stream.pes_held);
            // Everything that arrived whole before the PMT change is still
            // owed to the consumer: the access unit complete in the PES
            // assembler, the one-behind pending sample and any held audio
            // carry go out before `TrackRemoved`, as `finish()` would emit them.
            let epoch = self.program_epochs.entry(stream.epoch_key).or_default();
            flush_stream_pes_tail(
                pid,
                &mut stream,
                epoch,
                self.limits.damaged_units,
                &mut self.events,
            )?;
            flush_stream_live_tail(pid, &mut stream, &mut self.events)?;
            report_never_intact(
                pid,
                self.es_stream_types.remove(&pid),
                &mut stream,
                &mut self.events,
            );
            if let Some(TrackState::Live(live)) = stream.track {
                self.events.push_back(DemuxEvent::TrackRemoved {
                    track_id: live.track_id,
                    provenance: EventProvenance {
                        pid: Some(pid),
                        packet_index: None,
                        program_number: None,
                    },
                });
            }
        }
        Ok(())
    }

    /// Keep the PIDs of a PMT's `es_list` that are already tracked or fit
    /// under [`TsDemuxLimits::max_es_pids`]; report the rest once.
    fn admit_es_list(&mut self, es_list: Vec<(Pid, Codec, Vec<u8>)>) -> Vec<(Pid, Codec, Vec<u8>)> {
        let mut room = self.limits.max_es_pids.saturating_sub(self.es_seen.len());
        let mut over = false;
        let kept = es_list
            .into_iter()
            .filter(|(pid, _, _)| {
                if self.es_seen.contains(pid) {
                    return true;
                }
                if room == 0 {
                    over = true;
                    return false;
                }
                room -= 1;
                true
            })
            .collect();
        if over && !self.es_over {
            self.events.push_back(limit_reached("elementary stream"));
        }
        self.es_over = over;
        kept
    }

    /// Apply one PMT's newly-parsed, version-changed ES list against
    /// `old_applied_es` (that same PMT's previous applied ES set — issue
    /// #774): diff removed/added/kept-but-changed PIDs, then bump
    /// [`Self::generation`] once so [`Self::maybe_signal_tracks_resolved`]
    /// re-evaluates `TracksResolved`. Called only for a section that has
    /// already been confirmed `current_next_indicator == 1` with a
    /// genuinely new `version_number` — a carousel repeat never reaches here.
    fn apply_pmt_diff(
        &mut self,
        pmt_pid: Pid,
        old_applied_es: &BTreeSet<Pid>,
        es_list: Vec<(Pid, Codec, Vec<u8>)>,
    ) -> Result<()> {
        let new_pids: BTreeSet<Pid> = es_list.iter().map(|(p, _, _)| *p).collect();

        let removed: Vec<Pid> = old_applied_es
            .iter()
            .copied()
            .filter(|p| !new_pids.contains(p))
            .collect();
        let mut torn_down: Vec<Pid> = Vec::new();
        for pid in removed {
            // Refcounted by declaring PMT (`es_declarers`): the same
            // elementary PID may legally appear in more than one program's
            // PMT (a shared audio/subtitle component), and `streams`/`es_seen`
            // are global while `applied_es` is per-PMT — so one program
            // dropping the PID must not tear down a stream another program
            // still declares. Only the *last* declarer's drop removes it.
            let declarers = self.es_declarers.get_mut(&pid);
            let still_declared = match declarers {
                Some(declarers) => {
                    declarers.remove(&pmt_pid);
                    let empty = declarers.is_empty();
                    if empty {
                        self.es_declarers.remove(&pid);
                    }
                    !empty
                }
                None => false,
            };
            if !still_declared {
                torn_down.push(pid);
            }
        }
        self.remove_tracks(&torn_down)?;

        for (es_pid, codec, descriptors) in es_list {
            self.es_declarers.entry(es_pid).or_default().insert(pmt_pid);
            if self.es_seen.insert(es_pid) {
                self.register_new_es(es_pid, codec, descriptors)?;
                continue;
            }
            // Compare through a shared borrow first, then act — the two
            // outcomes need different (and mutually exclusive) mutable
            // borrows of `self`.
            let Some(existing) = self.streams.get(&es_pid) else {
                continue;
            };
            let old_codec = existing.codec;
            let codec_changed = old_codec != codec;
            let descriptors_changed = existing.descriptors != descriptors;
            if !codec_changed && !descriptors_changed {
                continue;
            }
            if codec_changed {
                // Refcount check (the same one the "removed" loop above
                // applies, F1): the same elementary PID may legally be
                // declared by more than one program's PMT (a shared
                // audio/subtitle component). `es_declarers[es_pid]` already
                // has `pmt_pid` inserted (the unconditional insert above), so
                // any *other* entry means some other program still declares
                // this PID — and `streams`/`codec_order`/`data_order` are
                // global, not per-program, so tearing down here would also
                // destroy that other program's still-valid track (wrong
                // `track_id` churn: a spurious `TrackRemoved` + `TrackAdded`
                // for a change only *this* program asked for).
                //
                // Two programs declaring the same PID under two different
                // codecs is a malformed multiplex — there is only one global
                // stream for a PID, so at most one classification can be
                // active. Decision (stated here, not left implicit): refuse
                // to reclassify while any other declarer remains. The
                // existing classification wins and this PMT's update is
                // dropped for this PID; last-writer-wins was rejected because
                // it would let either program's routine version bump flip the
                // shared track back and forth. Once every *other* declarer
                // has itself dropped or stopped disagreeing, `es_declarers`
                // shrinks to just this PMT and a later reclassification by it
                // proceeds normally below.
                let other_declarers_remain = self
                    .es_declarers
                    .get(&es_pid)
                    .is_some_and(|declarers| declarers.iter().any(|&p| p != pmt_pid));
                if other_declarers_remain {
                    continue;
                }

                // A reclassified `stream_type` is a **different elementary
                // stream**, not an in-place relabel. Writing `stream.codec`
                // through (as this used to) left three pieces of derived state
                // built for the OLD codec:
                //
                //  * the `ConfigProbe` — e.g. `stream_type` 0x06 gaining an
                //    AC-3 descriptor turns `Codec::Data(0x06)` into
                //    `Codec::Ac3` while `ConfigProbe::Data` remains, which
                //    used to reach an `unreachable!` in `finalize_probe`;
                //  * the `Carrier` — ISO/IEC 13818-1 Table 2-34 splits
                //    `stream_type` into PES- and section-carried families, and
                //    feeding one family's bytes to the other's reassembler
                //    (0x86 → 0x1B: H.264 PES into a `SectionReassembler`)
                //    silently yields nothing while the track claims to exist;
                //  * any buffered access units, decoded under the old
                //    framing.
                //
                // Teardown-and-re-register rebuilds all three in one move:
                // `remove_track` drops the stream (emitting `TrackRemoved` if
                // it had reached `Live`) and `register_new_es_at` rebuilds
                // `initial_carrier`/`initial_probe` for the new codec.
                //
                // F3: capture this PID's current slot in its *old*
                // classification's order list before `remove_track` erases it,
                // so re-registration can restore the same slot instead of
                // losing it to the back of the list (which would reorder
                // `TrackAdded` emission and could block a later-ranked PID's
                // promotion behind it). Only meaningful when the old and new
                // classification share the same order list (codec vs. data):
                // a PID crossing between the two has no old slot to preserve
                // in the list it's moving to, so it appends there like any
                // other first-time registration into that list.
                let old_is_data = matches!(old_codec, Codec::Data(_));
                let new_is_data = matches!(codec, Codec::Data(_));
                let order_slot = if old_is_data == new_is_data {
                    let order = if old_is_data {
                        &self.data_order
                    } else {
                        &self.codec_order
                    };
                    order.iter().position(|&p| p == es_pid)
                } else {
                    None
                };
                self.remove_track(es_pid)?;
                // `es_seen` is the "currently declared" set, which
                // `remove_track` clears — but this PID *is* still declared,
                // just as something else.
                self.es_seen.insert(es_pid);
                self.register_new_es_at(es_pid, codec, descriptors, order_slot)?;
                continue;
            }
            // Descriptors-only change: nothing derived from the codec is
            // stale, so the track keeps its identity and is updated in place.
            let Some(stream) = self.streams.get_mut(&es_pid) else {
                continue;
            };
            stream.descriptors = descriptors.clone();
            if let Some(TrackState::Live(live)) = stream.track.as_ref() {
                let spec = TrackSpec::new(live.track_id, live.timescale, live.config.clone())
                    .with_source(es_pid, descriptors)
                    .with_padding(live.kind.padding())
                    .with_hdr10plus(live.hdr10plus);
                self.events.push_back(DemuxEvent::TrackUpdated(spec));
            }
        }

        self.generation = self.generation.wrapping_add(1);
        Ok(())
    }

    /// Promote every `Parked` PID that has reached its PMT-declaration-order
    /// turn to `Live`: assign the next sequential track ID, emit
    /// `DemuxEvent::TrackAdded`, and replay its accumulated backlog as a
    /// burst of `DemuxEvent::Sample`s — repeating while the *next*-ranked PID
    /// is also already `Parked`. A PID that is still `Probing` blocks the PIDs
    /// after it *of its own program* only (other programs' PIDs are promoted
    /// past it unless [`with_strict_pmt_order`](Self::with_strict_pmt_order));
    /// a PID not yet known at all stops the scan — except that a `Probing`
    /// PID that has seen [`PROBE_HEAD_BLOCK_AUS`] access units without
    /// resolving is stepped over rather than stopped at, so one probe that
    /// cannot resolve never holds back every track behind it.
    fn try_promote_ready(&mut self) -> Result<()> {
        let mut deadline: Option<u64> = None;
        let mut complete = true;
        let mut unresolved_backlog: Option<usize> = None;
        // PIDs still awaiting promotion, in PMT-declaration order. A snapshot:
        // nothing below adds or reorders PIDs.
        let pending: Vec<Pid> = self
            .codec_order
            .iter()
            .chain(self.data_order.iter())
            .copied()
            .filter(|p| !self.resolved.contains(p))
            .collect();
        let mut held_programs: BTreeSet<Option<Pid>> = BTreeSet::new();
        for next_pid in pending {
            record_promote_visit();
            let program = self
                .es_declarers
                .get(&next_pid)
                .and_then(|pmt_pids| pmt_pids.iter().next())
                .copied();
            if held_programs.contains(&program) {
                continue;
            }
            let Some(stream) = self.streams.get_mut(&next_pid) else {
                complete = false;
                break;
            };
            // See `advance_track`: `track` is `None` only transiently, inside
            // these two functions. Degrade rather than panic.
            let Some(track) = stream.track.take() else {
                complete = false;
                break;
            };
            match track {
                TrackState::Parked(boxed) => {
                    let ParkedTrack {
                        config,
                        timescale,
                        kind,
                        backlog,
                    } = *boxed;
                    let track_id = self.next_track_id;
                    self.next_track_id = crate::ir::following_track_id(track_id)?;
                    // `Track::start_decode_time` is no longer carried by this
                    // event (issue #774 reshape dropped it along with
                    // `samples`/`encryption` when `TrackAdded` became
                    // `TrackSpec`-only) — every consumer that builds a `Track`
                    // derives it from `samples[0].timing.and_then(|t| t.dts())` instead (media plane
                    // step 2c invariant: the two are always equal), so no
                    // anchor value needs computing here at all.
                    let hdr10plus = matches!(config, CodecConfig::Hevc { .. })
                        && backlog.first().is_some_and(|au| {
                            broadcast_bitstream::Hdr10PlusMetadata::annexb_access_unit_carries_hdr10plus(
                                &au.data,
                            )
                        });
                    let spec = TrackSpec::new(track_id, timescale, config.clone())
                        .with_source(next_pid, stream.descriptors.clone())
                        .with_padding(kind.padding())
                        .with_hdr10plus(hdr10plus);
                    // Look up the program_number for this ES PID via its
                    // declaring PMT.
                    let program_number = self
                        .es_declarers
                        .get(&next_pid)
                        .and_then(|pmt_pids| pmt_pids.iter().next())
                        .and_then(|&pmt_pid| self.pmt_reasm.get(&pmt_pid))
                        .map(|state| ProgramNumber::new(state.program_number));
                    let spec = if let Some(pn) = program_number {
                        spec.with_program(pn)
                    } else {
                        spec
                    };
                    let sps_tracker = match stream.codec {
                        Codec::H264 => Some(
                            SpsTracker::new(TrackCodec::Avc)
                                .with_afd_persistence(self.afd_persistence),
                        ),
                        Codec::Hevc => Some(
                            SpsTracker::new(TrackCodec::Hevc)
                                .with_afd_persistence(self.afd_persistence),
                        ),
                        _ => None,
                    };
                    let mpeg2_tracker =
                        (stream.codec == Codec::Mpeg2Video).then(Mpeg2DisplayTracker::new);

                    let mut live = LiveTrack {
                        track_id,
                        kind,
                        config,
                        timescale,
                        parameter_sets: ParameterSets::default(),
                        config_header: None,
                        sps_tracker,
                        mpeg2_tracker,
                        pending_config: None,
                        display: None,
                        suppress_next_display_change: stream.damaged_promotion,
                        damaged_promotion: stream.damaged_promotion,
                        skip_next_reprobe: stream.damaged_promotion,
                        hdr10plus,
                        damaged_au: false,
                    };
                    // Geometry-only seed state (active format filled in below from
                    // the first access unit, if any).
                    // The config's own geometry, except for MPEG-2: its probe
                    // carries only the two sizes (no sequence header in the
                    // `esds`), so its geometry comes from the backlog's first
                    // `sequence_header()` and is `None` until one was seen.
                    let config_geometry =
                        TrackSpec::new(track_id, timescale, live.config.clone()).display;
                    let geom_display = if live.mpeg2_tracker.is_some() {
                        let es: Vec<u8> = backlog
                            .iter()
                            .flat_map(|au| au.data.iter().copied())
                            .collect();
                        crate::ir::DisplayGeometry::from_mpeg2_es(&es).ok()
                    } else {
                        config_geometry
                    }
                    .and_then(|g| DisplayInfo::from_geometry(Some(g)));
                    if let Some(display) = &geom_display
                        && let Some(tracker) = live.sps_tracker.as_mut()
                    {
                        tracker.seed_state(display.geometry.clone());
                    }
                    // Process the whole backlog through the tracker (suppressing
                    // events) so its parameter sets and AFD are folded into the
                    // state before the initial event is emitted (one event, not
                    // two).
                    for au in &backlog {
                        if let Some(tracker) = live.sps_tracker.as_mut() {
                            let _ = tracker.observe(&au.data);
                        }
                        if let Some(tracker) = live.mpeg2_tracker.as_mut() {
                            let _ = tracker.observe(&au.data);
                        }
                    }
                    // Restore the sequence geometry to the (authoritative)
                    // TrackSpec value while keeping the backlog-derived active
                    // format.
                    if let Some(tracker) = live.sps_tracker.as_mut() {
                        let af = tracker.state().and_then(|s| s.active_format.clone());
                        let geom = geom_display.as_ref().and_then(|d| d.geometry.clone());
                        tracker.set_state(Some(Arc::new(
                            DisplayInfo::new(geom).with_active_format(af),
                        )));
                    }
                    // MPEG-2 keeps its own (backlog-derived) geometry: AFD
                    // persistence is the H.262 rule, so the tracker's state is
                    // authoritative, not the config's sizes.

                    let initial_display = live
                        .sps_tracker
                        .as_ref()
                        .and_then(|t| t.state().cloned())
                        .or_else(|| live.mpeg2_tracker.as_ref().and_then(|t| t.state().cloned()))
                        .or_else(|| geom_display.clone().map(Arc::new));
                    self.events.push_back(DemuxEvent::TrackAdded(spec));
                    if let Some(display) = &initial_display {
                        self.events.push_back(DemuxEvent::DisplayChanged {
                            track_id,
                            display: display.clone(),
                            changed: DisplayChangeSet::initial(),
                            dts: None,
                            pts: None,
                            random_access: false,
                            provenance: EventProvenance {
                                pid: Some(next_pid),
                                packet_index: None,
                                program_number: None,
                            },
                        });
                    }
                    // seed_state already done; ensure state matches initial_display
                    if let Some(display) = &initial_display
                        && let Some(tracker) = live.sps_tracker.as_mut()
                        && tracker.state().is_none()
                    {
                        tracker.seed_full(Some(display.clone()));
                    }
                    if let Some(tracker) = live.mpeg2_tracker.as_mut()
                        && tracker.state().is_none()
                    {
                        tracker.seed_full(initial_display.clone());
                    }
                    // Seed the changed-config comparison from the access units
                    // the config was actually recovered from, so the track's
                    // first header repeat after promotion is not mistaken for a
                    // change (r04-W51). The whole backlog is walked, not just
                    // its last access unit: SPS and PPS may be split across
                    // several of them, and the sets must be complete before the
                    // next access unit is compared against them.
                    for au in &backlog {
                        let _ = observe_parameter_sets(
                            stream.codec,
                            &au.data,
                            &mut live.parameter_sets,
                        );
                    }
                    if stream.codec == Codec::Aac
                        && let Some(au) = backlog.last()
                        && let Some((_, hdr)) =
                            counted_scan(&au.data, |scan| find_sync::<AdtsSync>(&au.data, scan))
                    {
                        live.config_header = AudioSpecificConfig::from_adts_header(&hdr)
                            .try_to_bytes()
                            .ok();
                    }
                    let provenance = EventProvenance {
                        pid: Some(next_pid),
                        packet_index: None,
                        program_number: None,
                    };
                    for au in backlog {
                        let mut findings = broadcast_bitstream::Findings::new();
                        let display = live.display(&au.data, &mut findings);
                        live.damaged_au = au.damaged;
                        report_parse_findings(
                            &mut self.events,
                            findings,
                            au.pes_offset,
                            Some(live.track_id),
                            Some(MediaTimeRange::at(VIDEO_TIMESCALE, to_ticks(au.dts_uw))),
                        );
                        push_live_au(
                            &mut live,
                            &au.data,
                            au.pts_uw,
                            au.dts_uw,
                            au.dts_source,
                            provenance,
                            display,
                            &mut self.events,
                        )?;
                    }
                    stream.track = Some(TrackState::Live(Box::new(live)));
                    if let Some(total) = unresolved_backlog.as_mut() {
                        *total = total.saturating_sub(stream.backlog_bytes);
                    }
                    stream.backlog_bytes = 0;
                    self.resolved.insert(next_pid);
                    if self.skipped.remove(&next_pid) {
                        // A previously stepped-over head resolved late:
                        // `TracksResolved` already fired without it, so
                        // re-arm the signal (consumers learn of the new
                        // track via this `TrackAdded` + a fresh signal).
                        self.tracks_resolved_signalled_at = None;
                    }
                    // loop again: the next-ranked PID may also already be parked
                }
                other @ TrackState::Probing { .. } => {
                    stream.track = Some(other);
                    let never_sent = stream.payload_packets == 0;
                    let aus_stalled = stream.probe_aus >= PROBE_HEAD_BLOCK_AUS
                        && !matches!(
                            stream.codec,
                            Codec::H264 | Codec::Hevc | Codec::Vvc | Codec::Mpeg2Video
                        );
                    let is_video = matches!(
                        stream.codec,
                        Codec::H264 | Codec::Hevc | Codec::Vvc | Codec::Mpeg2Video
                    );
                    let no_access_bound = if is_video {
                        self.limits.max_probe_backlog_bytes
                    } else {
                        self.limits.max_step_over_bytes
                    };
                    let no_access_unit = stream.probe_aus == 0
                        && usize::try_from(stream.payload_packets)
                            .map_or(usize::MAX, |n| n.saturating_mul(TS_PACKET_SIZE))
                            >= no_access_bound / HEAD_STEP_OVER_DIVISOR;
                    let declared_at = stream.declared_at_packet;
                    let released = stream.unit_released;
                    let own_backlog = stream.backlog_bytes;
                    let silent = never_sent && {
                        let total =
                            *unresolved_backlog.get_or_insert_with(|| self.unresolved_backlog());
                        total.saturating_sub(own_backlog)
                            >= self.limits.max_step_over_bytes / HEAD_STEP_OVER_DIVISOR
                    };
                    let live_stuck = !self.strict_pmt_order
                        && (no_access_unit
                            || (!is_video
                                && self.packet_index.saturating_sub(declared_at)
                                    >= self.stuck_head_input_packets()));
                    let stuck = released || live_stuck;
                    if silent || aus_stalled || stuck {
                        // Stalled: it no longer holds back the PIDs after it
                        // (see `PROBE_HEAD_BLOCK_AUS`); it stays unresolved and
                        // is promoted whenever it does resolve. Never applied
                        // to a *video* head: its probe legitimately waits a
                        // whole GOP, and stepping over it would hand the
                        // video a later (higher) track id than the audio that
                        // overtook it — consumers (ts_hls, multimux) expect
                        // PMT order. A video that truly never resolves is
                        // bounded by `MAX_PROBE_BACKLOG_BYTES` instead —
                        // unless it is entirely silent (`silent`: no packet
                        // at all while the PIDs behind it parked
                        // `SILENT_HEAD_PARKED_BYTES`), which is stepped over
                        // whatever its codec.
                        self.skipped.insert(next_pid);
                        continue;
                    }
                    if self.strict_pmt_order {
                        break;
                    }
                    if !is_video {
                        let due = declared_at.saturating_add(self.stuck_head_input_packets());
                        deadline = Some(deadline.map_or(due, |d| d.min(due)));
                    }
                    held_programs.insert(program);
                    continue;
                }
                other @ TrackState::Live(_) => {
                    // Already resolved; `resolved` should already contain it,
                    // but stay consistent defensively and keep scanning.
                    stream.track = Some(other);
                    self.resolved.insert(next_pid);
                    self.skipped.remove(&next_pid);
                }
                TrackState::Abandoned => {
                    // [`MAX_PROBE_BACKLOG_BYTES`] overflowed for this PID
                    // (issue B8): permanently resolved without ever
                    // promoting — the same conclusion `finish()` reaches for
                    // a probe that never resolves at end-of-input, just
                    // reached early. Marking it resolved here is what lets a
                    // later-ranked `Parked` PID (blocked behind this one)
                    // proceed on the next loop iteration.
                    stream.track = Some(TrackState::Abandoned);
                    self.resolved.insert(next_pid);
                    self.skipped.remove(&next_pid);
                }
            }
        }
        self.promote_deadline = if complete { deadline } else { Some(0) };
        self.maybe_signal_tracks_resolved();
        Ok(())
    }

    /// Run [`Self::try_promote_ready`] after a packet on `pid` only when it
    /// can change the outcome: `pid` still waits (probing, parked or
    /// abandoned, so its backlog or packet count moved) or a stepped-over
    /// head's timeout has been reached. A packet on a track already `Live`, a
    /// null packet or an unattributed PID leaves the pass's inputs as they
    /// were, so a hostile PAT/PMT set costs nothing per packet it never sends
    /// on.
    fn promote_if_due(&mut self, pid: Pid) -> Result<()> {
        let waiting = self
            .streams
            .get(&pid)
            .is_some_and(|stream| !matches!(stream.track, Some(TrackState::Live(_))));
        let due = self
            .promote_deadline
            .is_some_and(|deadline| self.packet_index >= deadline);
        if waiting || due {
            self.try_promote_ready()
        } else {
            Ok(())
        }
    }

    /// Declare that the input fed so far is a complete, self-contained unit
    /// (an HLS media segment: it carries its own PAT/PMT and every PID that
    /// is in it), so a PID the PMT declares that has not sent a single
    /// payload packet is absent from it, not late. Such a head stops holding
    /// back the rest of its program (`SILENT_HEAD_PARKED_BYTES` is a
    /// parked-bytes bound a short unit never reaches).
    ///
    /// The head is stepped over, not abandoned: if packets arrive later it
    /// resolves and is announced by a later [`DemuxEvent::TrackAdded`] with a
    /// later track id, re-arming [`DemuxEvent::TracksResolved`]. Nothing else
    /// changes: a PES that continues into the next unit is untouched, so a
    /// conformant or non-conformant cut yields the same samples as without
    /// this call, only earlier.
    pub fn release_silent_heads(&mut self) -> Result<()> {
        for stream in self.streams.values_mut() {
            if stream.payload_packets == 0
                && matches!(stream.track, Some(TrackState::Probing { .. }))
            {
                stream.unit_released = true;
            }
        }
        self.try_promote_ready()
    }

    /// Bytes held in the backlogs of every unresolved PID.
    fn unresolved_backlog(&self) -> usize {
        self.codec_order
            .iter()
            .chain(self.data_order.iter())
            .filter(|p| !self.resolved.contains(*p))
            .inspect(|_| record_promote_visit())
            .filter_map(|p| self.streams.get(p))
            .fold(0usize, |sum, s| sum.saturating_add(s.backlog_bytes))
    }

    /// Emit [`DemuxEvent::TracksResolved`] (issue #624) when every currently
    /// known PID (`codec_order` + `data_order`) has resolved to `Live` — i.e.
    /// [`try_promote_ready`](Self::try_promote_ready) just ran to a fixed
    /// point with no PID left `Probing` — and [`Self::generation`] differs
    /// from the generation the signal last fired at (de-dup: a PMT
    /// re-processed with no applied change, or plain sample traffic on an
    /// already-fully-resolved stream, must not re-fire the event every time
    /// this is called).
    ///
    /// De-duping on `generation` rather than the known-PID count (issue
    /// #774) fixes a real bug the count-keyed version had: once a track is
    /// removable, the count can return to a previously-seen value (a removal
    /// immediately followed by an addition), which a count-keyed de-dup would
    /// wrongly treat as "already signalled" and never re-fire for.
    fn maybe_signal_tracks_resolved(&mut self) {
        let known = self.codec_order.len() + self.data_order.len();
        if known == 0 {
            return;
        }
        if self.resolved.len() + self.skipped.len() == known
            && self.tracks_resolved_signalled_at != Some(self.generation)
        {
            self.tracks_resolved_signalled_at = Some(self.generation);
            self.events.push_back(DemuxEvent::TracksResolved {
                generation: self.generation,
            });
        }
    }

    /// Drain the next pending event, if any (FIFO).
    ///
    /// This is the only thing that empties the event queue: call it in a loop
    /// after every [`feed`](Self::feed) / [`finish`](Self::finish) (see
    /// `feed` for what an undrained queue costs).
    pub fn poll_event(&mut self) -> Option<DemuxEvent> {
        let ev = self.events.pop_front()?;
        if self.queue_scanned > 0 {
            self.queue_scanned -= 1;
            if matches!(ev, DemuxEvent::InputDegraded { .. }) {
                self.degraded_queued -= 1;
            }
        }
        Some(ev)
    }

    /// Flush trailing partial access units (no more input coming): completes
    /// every PID's buffered PES payload, definitively abandons any PID whose
    /// config never became recoverable (unblocking later-ranked `Parked`
    /// PIDs — mirrors the old batch demuxer's own "never resolved, skip"
    /// conclusion, which likewise needed the whole file), and emits the
    /// final one-behind pending sample for every live video/data track.
    pub fn finish(&mut self) -> Result<()> {
        let from = self.events.len();
        self.flush_pes_tails()?;
        self.resolve_eac3_probes_from_tail();
        self.try_promote_ready()?;

        while let Some(&next_pid) = self
            .codec_order
            .iter()
            .chain(self.data_order.iter())
            .find(|p| !self.resolved.contains(p))
        {
            match self.streams.get(&next_pid).and_then(|s| s.track.as_ref()) {
                Some(TrackState::Probing { .. }) => {
                    self.resolved.insert(next_pid);
                    // A head stepped over earlier is still in `skipped`;
                    // keep the two sets disjoint (their sizes are summed).
                    self.skipped.remove(&next_pid);
                    // This PID's codec config never became recoverable before
                    // end of input — `TrackAdded` never fired for it, so no
                    // `track_id` exists to report (issue #774).
                    self.events.push_back(DemuxEvent::TrackAbandoned {
                        track_id: None,
                        reason: AbandonReason::ConfigUnrecoverable,
                        provenance: EventProvenance {
                            pid: Some(next_pid),
                            packet_index: None,
                            program_number: None,
                        },
                    });
                    self.events.push_back(DemuxEvent::damage(Damage::new(
                        DamageKind::TrackDropped,
                        Severity::Degraded,
                        "elementary stream",
                    )));
                    self.try_promote_ready()?;
                }
                _ => break,
            }
        }

        for (&pid, stream) in self.streams.iter_mut() {
            report_never_intact(
                pid,
                self.es_stream_types.get(&pid).copied(),
                stream,
                &mut self.events,
            );
        }
        self.flush_live_tails()?;
        self.enforce_degraded_cap();
        demux_damage::admit_new(&self.events, &self.damage_policy, from)
    }

    /// Declare that a new, unrelated timeline begins with the next input (an
    /// HLS `EXT-X-DISCONTINUITY`): flush everything the old timeline still
    /// holds, then forget its timing, but keep what the stream *is*.
    ///
    /// Unlike [`finish`](Self::finish) nothing is abandoned. Resolved tracks
    /// keep their id, codec config and parameter sets, so a PID that carried a
    /// track before the seam carries the same track after it, and a new
    /// timeline that opens mid-GOP (no parameter sets until the next IDR)
    /// does not lose a track a fresh demuxer could never re-probe. What is
    /// reset is per-PID timing — 33-bit unwrap, interpolated frame periods,
    /// the audio frame anchor and carry, the in-flight PES, continuity
    /// counters — so the first access unit of the new timeline is stamped from
    /// the wire exactly as a fresh demuxer would. PMT versions are forgotten
    /// so the new timeline's PMT is diffed against the old (an unchanged PMT
    /// is a no-op; a changed one adds, removes or updates tracks). PIDs still
    /// `Probing` keep probing but drop their old-timeline backlog, and stop
    /// holding back the PIDs behind them (as [`finish`](Self::finish) would
    /// have released them).
    pub fn restart_timeline(&mut self) -> Result<()> {
        self.flush_pes_tails()?;
        for stream in self.streams.values_mut() {
            if matches!(stream.track, Some(TrackState::Probing { .. })) {
                stream.unit_released = true;
            }
        }
        self.try_promote_ready()?;
        self.flush_live_tails()?;
        for pmt in self.pmt_reasm.values_mut() {
            pmt.last_applied_version = None;
        }
        self.cc_states.clear();
        self.program_epochs.clear();
        for stream in self.streams.values_mut() {
            stream.restart_timeline(self.limits.max_pes_unit_bytes);
        }
        self.enforce_degraded_cap();
        Ok(())
    }

    /// Complete every PID's buffered PES payload at end of a timeline.
    fn flush_pes_tails(&mut self) -> Result<()> {
        self.resync.finish();
        let tail = self.resync.take_tail_packets();
        self.process_resynced(&tail)?;
        for (&pid, stream) in self.streams.iter_mut() {
            let epoch = self.program_epochs.entry(stream.epoch_key).or_default();
            flush_stream_pes_tail(
                pid,
                stream,
                epoch,
                self.limits.damaged_units,
                &mut self.events,
            )?;
        }
        Ok(())
    }

    fn resolve_eac3_probes_from_tail(&mut self) {
        // End of input is the only thing that can complete a first E-AC-3 access
        // unit that no later independent frame closed (issue #1186): resolve
        // from what the probe holds rather than abandoning the track.
        for stream in self.streams.values_mut() {
            if stream.codec != Codec::Eac3
                || stream.probe_tail.is_empty()
                || !matches!(stream.track, Some(TrackState::Probing { .. }))
            {
                continue;
            }
            let Some(TrackState::Probing { probe, backlog }) = stream.track.take() else {
                continue;
            };
            let resolved = eac3_probe_result(&stream.probe_tail, Eac3Accept::Anything);
            stream.probe_tail = Vec::new();
            stream.track = Some(match resolved {
                Some((config, timescale, kind)) => TrackState::Parked(Box::new(ParkedTrack {
                    config,
                    timescale,
                    kind,
                    backlog,
                })),
                None => TrackState::Probing { probe, backlog },
            });
        }
    }

    /// Emit the one-behind pending sample and the held audio carry of every
    /// live track.
    fn flush_live_tails(&mut self) -> Result<()> {
        for (&pid, stream) in self.streams.iter_mut() {
            flush_stream_live_tail(pid, stream, &mut self.events)?;
        }
        Ok(())
    }
}

/// A scrambled payload on a PES-carried PID is ciphertext: report it, drop it,
/// and mark the unit in progress damaged. A scrambled `payload_unit_start`
/// still ends the previous unit, which is judged by the usual intactness rule.
fn drop_scrambled_payload(
    stream: &mut StreamState,
    pid: Pid,
    pusi: bool,
    packet_index: u64,
    epoch: &mut ProgramEpoch,
    policy: UnitLossPolicy,
    events: &mut VecDeque<DemuxEvent>,
) -> Result<()> {
    let track = match &stream.track {
        Some(TrackState::Live(live)) => Some(live.track_id),
        _ => None,
    };
    report_degradation(
        events,
        track,
        stream.media_time(),
        InputDegradation::Scrambled,
        EventProvenance {
            pid: Some(pid),
            packet_index: Some(packet_index),
            program_number: None,
        },
    );
    if let Carrier::Section(reasm) = &mut stream.carrier {
        *reasm = SectionReassembler::default();
    }
    if pusi {
        flush_stream_pes_tail(pid, stream, epoch, policy, events)?;
        stream.unit_drop_counted = false;
    } else if let Carrier::Pes(assembler) = &mut stream.carrier
        && let Some(bytes) = assembler.flush()
        && matches!(stream.codec, Codec::H264 | Codec::Hevc)
    {
        harvest_damaged_au(stream, pid, &bytes, events);
    }
    stream.pes_assembly = PesAssembly::Damaged;
    stream.note_unit_dropped();
    stream.last_payload_full = false;
    clear_audio_carry(stream, events)?;
    Ok(())
}

/// One report for a declared PID that never yielded an intact unit: it has
/// dropped units and no track. A PID whose track resolved says nothing.
fn report_never_intact(
    pid: Pid,
    stream_type: Option<u8>,
    stream: &mut StreamState,
    events: &mut VecDeque<DemuxEvent>,
) {
    let configured = matches!(stream.track, Some(TrackState::Live(_)));
    if configured || stream.units_dropped == 0 || stream.never_intact_reported {
        return;
    }
    stream.never_intact_reported = true;
    report_degradation(
        events,
        None,
        None,
        InputDegradation::StreamNeverIntact {
            stream_type,
            units_dropped: stream.units_dropped,
        },
        EventProvenance {
            pid: Some(pid),
            packet_index: None,
            program_number: None,
        },
    );
}

/// Complete one PID's buffered PES payload at end of a timeline.
fn flush_stream_pes_tail(
    pid: Pid,
    stream: &mut StreamState,
    epoch: &mut ProgramEpoch,
    policy: UnitLossPolicy,
    events: &mut VecDeque<DemuxEvent>,
) -> Result<()> {
    // Only a PES assembler has a trailing partial payload to flush; a trailing
    // partial (incomplete) section is genuinely undecodable and is simply
    // dropped by `SectionReassembler` itself.
    let completed = match &mut stream.carrier {
        Carrier::Pes(assembler) => assembler.flush(),
        Carrier::Section(_) => None,
    };
    if let Some(completed) = completed {
        // The same two-part intactness rule the mid-stream path uses
        // (r04-W49): the CC mark, *and* — for a bounded PES — the declared
        // length actually having arrived. A trailing PES that stopped short of
        // what its own header declared is truncated, and flushing it at end of
        // input would deliver that truncation as if it were complete.
        let short_of_declared = stream.pes_declared_len > 0
            && completed.len() < PES_LENGTH_FIELD_END + stream.pes_declared_len as usize;
        let deliver = policy == UnitLossPolicy::DeliverFlagged;
        let damaged_unit = stream.unit_lost || short_of_declared;
        stream.unit_lost = false;
        if matches!(stream.pes_assembly, PesAssembly::Whole) && (deliver || !damaged_unit) {
            let unit_start = Some(ByteRange::new(stream.pes_start_offset, 0));
            stream.unit_damaged = deliver && damaged_unit;
            if stream.unit_damaged {
                events.push_back(DemuxEvent::damage(stream.damage(
                    DamageKind::MediaUnitDamaged,
                    Severity::Degraded,
                    "PES unit that lost packets or ended short of its declared length",
                    unit_start,
                )));
            }
            let delivered = on_completed_pes(
                stream,
                pid,
                unit_start,
                &bytes::Bytes::from(completed),
                epoch,
                events,
            );
            stream.unit_damaged = false;
            delivered?;
        } else {
            let range = ByteRange::new(
                stream.pes_start_offset,
                u64::try_from(completed.len()).unwrap_or(u64::MAX),
            );
            events.push_back(DemuxEvent::damage(stream.damage(
                DamageKind::MediaUnitDropped,
                Severity::Degraded,
                "PES packet",
                Some(range),
            )));
            stream.note_unit_dropped();
            if matches!(stream.codec, Codec::H264 | Codec::Hevc) {
                harvest_damaged_au(stream, pid, &completed, events);
            }
        }
    }
    Ok(())
}

/// Emit one PID's one-behind pending sample and held audio carry.
fn flush_stream_live_tail(
    pid: Pid,
    stream: &mut StreamState,
    events: &mut VecDeque<DemuxEvent>,
) -> Result<()> {
    if let Some(TrackState::Live(live)) = &mut stream.track {
        let provenance = EventProvenance {
            pid: Some(pid),
            packet_index: None,
            program_number: None,
        };
        match &mut live.kind {
            LiveKind::Video {
                pending,
                last_duration,
                ..
            } => {
                flush_one_behind(pending, *last_duration, live.track_id, provenance, events);
            }
            LiveKind::Data {
                pending,
                last_duration,
            }
            | LiveKind::MpegH {
                pending,
                last_duration,
            } => {
                flush_one_behind(pending, *last_duration, live.track_id, provenance, events);
            }
            LiveKind::Audio { kind, anchor, .. } => {
                flush_audio_carry(kind, anchor, live.track_id, events)?;
            }
            LiveKind::Section => {}
        }
    }
    Ok(())
}

/// [`Stage`] adoption (media plane step 2e): a thin, honest delegation to the
/// inherent [`feed`](StreamingTsDemux::feed)/[`poll_event`
/// ](StreamingTsDemux::poll_event)/[`finish`](StreamingTsDemux::finish) —
/// every existing inherent method keeps working unchanged; this trait impl is
/// an additional, uniform way to drive the same engine, not a replacement.
///
/// `StreamingTsDemux` never needs deadline-driven work: it only ever produces
/// output in reaction to `feed`/`finish`, so `next_deadline` is always `None`
/// and `on_deadline` is a no-op.
impl Stage for StreamingTsDemux {
    type In<'a> = &'a [u8];
    type Out = DemuxEvent;
    /// Malformed TS never errors (it resynchronises on `0x47` and skips what it
    /// cannot parse); the one error `feed`/`finish` can report is a sample
    /// whose timing cannot be represented (`Error::InvalidInput` on a PTS
    /// with no DTS), carried out instead of a fabricated value.
    type Error = crate::Error;

    fn feed(&mut self, input: &[u8], _now: Instant) -> core::result::Result<(), Self::Error> {
        StreamingTsDemux::feed(self, input)
    }

    fn poll(&mut self) -> Option<Self::Out> {
        self.poll_event()
    }

    fn finish(&mut self) -> core::result::Result<(), Self::Error> {
        StreamingTsDemux::finish(self)
    }

    /// Honest against the one fixed bound this demuxer enforces end-to-end:
    /// `MAX_UNATTRIBUTED_BYTES` (the never-claimed-PID replay buffer). That
    /// buffer self-corrects (evicts) *within* the same `feed` call that trips
    /// it, so `unattributed_bytes` is never observed sitting exactly at or over
    /// the cap once `feed` returns; only, in the flooding steady state, within
    /// one TS packet's payload of it. Reporting `saturated` only once that
    /// exact byte count is reached would therefore be true in name only
    /// (unreachable in practice); this instead predicts it one packet ahead:
    /// `saturated` once the worst case (another full-size payload) would push
    /// the buffer past the cap, which the eviction dynamics above make an
    /// always-reachable, real signal in sustained-flood conditions, not a
    /// fabricated one. The PES unit ceiling is the caller's
    /// ([`TsDemuxLimits::max_pes_unit_bytes`]) and is not reported here.
    fn demand(&self) -> Demand {
        if self
            .unattributed_bytes
            .saturating_add(PendingPacket::cost_of(TS_MAX_PAYLOAD_BYTES))
            > self.limits.max_unattributed_bytes
        {
            Demand::Saturated
        } else {
            Demand::Next {
                hint: TS_PACKET_SIZE,
            }
        }
    }
}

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
