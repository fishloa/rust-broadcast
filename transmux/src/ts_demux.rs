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
                .expect("stream was just inserted");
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
pub(crate) mod tests {
    use broadcast_bitstream::nal::{
        AVC_NAL_PPS, AVC_NAL_SPS, HEVC_PPS_NUT as H265_NAL_PPS, HEVC_SPS_NUT as H265_NAL_SPS,
        HEVC_VPS_NUT as H265_NAL_VPS, NAL_TYPE_MASK, parameter_set_is_valid,
    };

    #[test]
    fn a_stamp_exactly_half_the_clock_ahead_unwraps_forward() {
        let half = broadcast_common::clock33::WRAP_33BIT_HALF;
        assert_eq!(unwrap_ts(100, 100, 100 + half), i128::from(100 + half));
        assert_eq!(
            unwrap_ts(i128::from(100 + half), 100 + half, 100),
            i128::from(100 + 2 * half)
        );
    }
    use super::*;
    use crate::ir::DataIdentity;
    use broadcast_bitstream::MpegAudioFrameHeader;
    use broadcast_bitstream::aac_asc::{ADTS_CRC_SIZE, parse_adts_header};
    use broadcast_bitstream::dts_core::DTS_CORE_SYNC_WORD;
    use broadcast_core::Parse;

    use broadcast_core::timescale::Timescale;

    /// The PES unit bound the former library constant enforced, kept by the
    /// tests that pin the overflow behaviour a caller can still ask for.
    const TEST_PES_CAP: usize = 4 * 1024 * 1024;
    const TEST_PES_CAP_NZ: NonZeroUsize = NonZeroUsize::new(TEST_PES_CAP).unwrap();

    use test_harness::values::timescale;
    /// Every section-carried `stream_type` (Table 2-34) classifies as
    /// [`DataCarriage::Sections`]; the historical PES-carried 0x06/0x15 and
    /// any unrecognised `stream_type` classify as [`DataCarriage::Pes`]
    /// (issue #576).
    #[test]
    fn data_carriage_classifies_every_known_stream_type() {
        assert_eq!(data_carriage(0x06), DataCarriage::Pes, "PES private data");
        assert_eq!(data_carriage(0x15), DataCarriage::Pes, "metadata in PES");
        assert_eq!(data_carriage(0x7F), DataCarriage::Pes, "unrecognised → PES");

        for &st in &[
            STREAM_TYPE_PRIVATE_SECTIONS,
            STREAM_TYPE_DSMCC_TYPE_A,
            STREAM_TYPE_DSMCC_TYPE_B,
            STREAM_TYPE_DSMCC_TYPE_C,
            STREAM_TYPE_DSMCC_TYPE_D,
            STREAM_TYPE_DSMCC_SYNC_DOWNLOAD,
            STREAM_TYPE_SCTE35,
        ] {
            assert_eq!(
                data_carriage(st),
                DataCarriage::Sections,
                "stream_type {st:#04X} must be section-carried"
            );
        }
    }

    /// Any `stream_type` not mapped to a decoded codec becomes opaque
    /// [`Codec::Data`] (never `None`/dropped — issue #576).
    #[test]
    fn from_stream_type_unknown_becomes_opaque_data() {
        assert_eq!(Codec::from_stream_type(STREAM_TYPE_AVC), Codec::H264);
        assert_eq!(Codec::from_stream_type(0x7F), Codec::Data(0x7F));
        assert_eq!(
            Codec::from_stream_type(STREAM_TYPE_SCTE35),
            Codec::Data(STREAM_TYPE_SCTE35)
        );
    }

    /// Bytes of TS payload each crafted payload-only packet contributes
    /// (188 − 4-byte TS header, adaptation_field_control = payload-only).
    const PACKET_PAYLOAD_LEN: usize = TS_PACKET_SIZE - 4;

    /// One valid payload-only TS packet on `pid` (no adaptation field), payload
    /// filled with stuffing. `cc` is the 4-bit continuity counter.
    fn payload_only_packet(pid: Pid, cc: u8) -> [u8; TS_PACKET_SIZE] {
        let mut p = [0xFFu8; TS_PACKET_SIZE];
        p[0] = 0x47; // sync_byte
        p[1] = ((pid.value() >> 8) as u8) & PID_HI_MASK; // pusi=0, priority=0, PID hi
        p[2] = (pid.value() & 0xFF) as u8; // PID lo
        p[3] = 0x10 | (cc & 0x0F); // AFC=01 (payload only) + continuity counter
        p
    }

    /// A PID whose payload floods in but which never appears in any PAT/PMT
    /// (the full-multiplex unrelated-service case) must not grow the
    /// `unattributed` buffer without bound: it is FIFO-capped at
    /// `MAX_UNATTRIBUTED_BYTES` regardless of how much arrives.
    #[test]
    fn unattributed_buffer_is_bounded_for_never_claimed_pid() {
        // Enough packets that the raw payload total is several times the cap,
        // so eviction must have run.
        let target_bytes = MAX_UNATTRIBUTED_BYTES * 3;
        let packet_count = target_bytes / PACKET_PAYLOAD_LEN + 1;
        let unclaimed_pid: Pid = Pid::from_const(0x0123); // never introduced via PAT/PMT

        let mut demux = StreamingTsDemux::new(test_limits());
        for i in 0..packet_count {
            demux
                .feed(&payload_only_packet(unclaimed_pid, i as u8))
                .expect("valid timing");
        }

        // The counter is capped …
        assert!(
            demux.unattributed_bytes <= MAX_UNATTRIBUTED_BYTES,
            "unattributed_bytes {} exceeded cap {}",
            demux.unattributed_bytes,
            MAX_UNATTRIBUTED_BYTES
        );
        // … eviction genuinely fired (we fed far more than the cap) …
        assert!(
            demux.unattributed_bytes > 0,
            "expected the never-claimed PID's payload to be buffered"
        );
        // … and the counter matches the bytes actually retained in the map
        // (accounting stays consistent through eviction).
        let actual: usize = demux
            .unattributed
            .values()
            .flat_map(|q| q.iter())
            .map(PendingPacket::cost)
            .sum();
        assert_eq!(
            actual, demux.unattributed_bytes,
            "unattributed_bytes drifted from the real retained size"
        );
    }

    /// A PID whose PES never completes (`payload_unit_start` never recurs —
    /// a wedged encoder, a lossy capture, or a hostile stream) must not grow
    /// its `Carrier::Pes` buffer when the caller supplies a bound:
    /// `max_pes_unit_bytes` must trip, dropping the partial PES and raising a
    /// [`DemuxEvent::Discontinuity`], and the PID must keep working normally
    /// afterward (resync proof) rather than being wedged or OOMing.
    #[test]
    fn runaway_pes_without_payload_unit_start_is_bounded_when_the_caller_sets_a_cap() {
        use crate::collect::{Collected as Media, CollectedTrack as Track};
        use crate::pipeline::{CodecConfig, Sample, TrackSpec};
        use crate::rtp_sdp::avc_config_from_sprop;

        // A tiny real single-video-track TS (PAT + PMT + a few PES access
        // units), muxed by this crate's own `TsMuxStage` — registers one H.264 ES
        // (`Carrier::Pes`) at the single-track convention PID (`ES_PID_BASE`
        // in `ts_mux.rs`, `0x0100`).
        const ES_PID: Pid = Pid::from_const(0x0100);
        let avc = avc_config_from_sprop("Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA==").unwrap();
        let spec = TrackSpec::new(
            TrackId::new(1),
            VIDEO_TIMESCALE,
            CodecConfig::Avc {
                config: avc,
                width: 0,
                height: 0,
            },
        );
        let frame_dur = VIDEO_TIMESCALE.get() / 30;
        let samples: Vec<Sample> = (0..3u32)
            .map(|i| {
                let nal = [0x65u8, 0xAA, i as u8];
                let mut data = (nal.len() as u32).to_be_bytes().to_vec();
                data.extend_from_slice(&nal);
                let dts = i64::from(i) * i64::from(frame_dur);
                Sample::new(data, Some(dts), Some(dts), Some(frame_dur), i == 0)
            })
            .collect::<Result<Vec<_>>>()
            .expect("valid timing");
        let track = Track::new(spec, samples);
        let media = Media::new(vec![track], VIDEO_TIMESCALE);
        let ts_bytes = crate::ts_mux::mux_media_with(&media, Some(crate::DEFAULT_PSI_INTERVAL))
            .expect("mux to TS");

        let mut demux = StreamingTsDemux::new(TsDemuxLimits {
            max_pes_unit_bytes: TEST_PES_CAP_NZ,
            ..test_limits()
        });
        demux.feed(&ts_bytes).expect("valid timing");
        // Drain the legitimate startup events (TrackAdded/Sample/…) — not
        // under test here, just clearing the queue for a clean assertion
        // below.
        while demux.poll_event().is_some() {}
        assert!(
            demux.streams.contains_key(&ES_PID),
            "expected the muxed video ES at PID {ES_PID:#06X} — TsMuxStage's ES_PID_BASE convention"
        );

        // Now flood that PID with continuation-only packets (pusi = 0): the
        // PES never completes, exactly the audit-ingest scenario.
        // Each continuation packet contributes `PACKET_PAYLOAD_LEN` (184)
        // bytes; comfortably more than `TEST_PES_CAP / 184` packets
        // are fed so the cap must trip well before the loop ends.
        // Start an in-progress PES on this PID so the continuation flood
        // below actually accumulates (a bare continuation before any PUSI is
        // ignored, mirroring PesAssembler).
        let mut cc: u8 = 0;
        let mut pkt = [0xFFu8; TS_PACKET_SIZE];
        pkt[0] = 0x47;
        pkt[1] = 0x40 | (((ES_PID.value() >> 8) as u8) & PID_HI_MASK);
        pkt[2] = (ES_PID.value() & 0xFF) as u8;
        pkt[3] = 0x10 | (cc & 0x0F);
        cc = cc.wrapping_add(1);
        demux.feed(&pkt).expect("valid timing");
        let mut hit_cap = false;
        for _ in 0..30_000u32 {
            let mut pkt = [0xFFu8; TS_PACKET_SIZE];
            pkt[0] = 0x47;
            pkt[1] = ((ES_PID.value() >> 8) as u8) & PID_HI_MASK; // pusi = 0
            pkt[2] = (ES_PID.value() & 0xFF) as u8;
            pkt[3] = 0x10 | (cc & 0x0F);
            cc = cc.wrapping_add(1);
            demux.feed(&pkt).expect("valid timing");
            if matches!(
                demux.poll_event(),
                Some(DemuxEvent::Discontinuity {
                    provenance,
                    kind: DiscontinuityKind::BudgetExceeded { .. },
                    ..
                }) if provenance.pid == Some(ES_PID)
            ) {
                hit_cap = true;
                break;
            }
        }
        assert!(
            hit_cap,
            "expected the caller's TEST_PES_CAP to trip well within 30000 continuation \
             packets (never grow past the supplied bound)"
        );
        let cap_len = match &demux.streams.get(&ES_PID).unwrap().carrier {
            Carrier::Pes(a) => a.len(),
            Carrier::Section(_) => 0,
        };
        assert_eq!(cap_len, 0, "carrier must reset to 0 once the cap trips");

        // Resync proof: a fresh payload_unit_start after the overflow is
        // accepted normally (the assembler was reset, not wedged).
        const PUSI_BIT: u8 = 0x40; // payload_unit_start_indicator (ISO/IEC 13818-1 §2.4.3.2)
        let mut pkt = [0xFFu8; TS_PACKET_SIZE];
        pkt[0] = 0x47;
        pkt[1] = PUSI_BIT | (((ES_PID.value() >> 8) as u8) & PID_HI_MASK);
        pkt[2] = (ES_PID.value() & 0xFF) as u8;
        pkt[3] = 0x10 | (cc & 0x0F);
        pkt[4] = 0; // pointer/no-op first byte for a PES (not a pointer_field — PES has none)
        demux.feed(&pkt).expect("valid timing");
        assert_eq!(
            {
                let s = demux.streams.get(&ES_PID).unwrap();
                match &s.carrier {
                    Carrier::Pes(a) => a.len(),
                    Carrier::Section(_) => 0,
                }
            },
            PACKET_PAYLOAD_LEN,
            "a fresh payload_unit_start must be accepted and start a new count"
        );
    }

    /// A legitimate high-bitrate access unit larger than the former 4 MiB
    /// library cap comes back whole with the default (unlimited)
    /// configuration (#4146).
    #[test]
    fn an_access_unit_larger_than_four_mebibytes_is_whole_by_default() {
        use crate::collect::{Collected as Media, CollectedTrack as Track};
        use crate::pipeline::{CodecConfig, Sample, TrackSpec};
        use crate::rtp_sdp::avc_config_from_sprop;

        const BIG_NAL_BYTES: usize = TEST_PES_CAP + 1024;
        /// A leading AVC access unit delimiter, so neither the muxer nor the
        /// demux inserts or drops one and the bytes round-trip exactly.
        const AUD: [u8; 6] = [0, 0, 0, 2, 0x09, 0xF0];
        let avc = avc_config_from_sprop("Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA==").unwrap();
        let spec = TrackSpec::new(
            TrackId::new(1),
            VIDEO_TIMESCALE,
            CodecConfig::Avc {
                config: avc,
                width: 0,
                height: 0,
            },
        );
        let frame_dur = VIDEO_TIMESCALE.get() / 30;
        let mut small = AUD.to_vec();
        small.extend_from_slice(&[0, 0, 0, 3, 0x65, 0xAA, 0x00]);
        let mut big = AUD.to_vec();
        big.extend_from_slice(&(BIG_NAL_BYTES as u32).to_be_bytes());
        big.push(0x41);
        big.extend_from_slice(&alloc::vec![0xA5u8; BIG_NAL_BYTES - 1]);
        let samples = alloc::vec![
            Sample::new(small, Some(0), Some(0), Some(frame_dur), true).expect("valid timing"),
            Sample::new(
                big.clone(),
                Some(i64::from(frame_dur)),
                Some(i64::from(frame_dur)),
                Some(frame_dur),
                false,
            )
            .expect("valid timing"),
        ];
        let media = Media::new(alloc::vec![Track::new(spec, samples)], VIDEO_TIMESCALE);
        let ts = crate::ts_mux::mux_media_with(&media, Some(crate::DEFAULT_PSI_INTERVAL))
            .expect("mux to TS");

        let mut demux = StreamingTsDemux::new(test_limits());
        assert_eq!(
            demux.max_pes_unit_bytes(),
            NonZeroUsize::MAX,
            "the test configuration sets no reachable ceiling"
        );
        demux.feed(&ts).expect("valid timing");
        demux.finish().expect("valid timing");
        let mut big_sample = None;
        while let Some(event) = demux.poll_event() {
            match event {
                DemuxEvent::Sample { sample, .. } if sample.data.len() > TEST_PES_CAP => {
                    big_sample = Some(sample);
                }
                DemuxEvent::Discontinuity {
                    kind: DiscontinuityKind::BudgetExceeded { .. },
                    ..
                } => panic!("the default configuration must not drop the access unit"),
                _ => {}
            }
        }
        let got = big_sample.expect("the >4 MiB access unit is delivered");
        assert_eq!(got.data, big, "the access unit comes back whole");
    }

    /// A caller-supplied PES unit limit reports the existing typed overflow
    /// event for a unit above it (#4146).
    #[test]
    fn a_caller_pes_limit_reports_the_typed_overflow_event() {
        use crate::collect::{Collected as Media, CollectedTrack as Track};
        use crate::pipeline::{CodecConfig, Sample, TrackSpec};
        use crate::rtp_sdp::avc_config_from_sprop;

        const CAP: usize = 1024;
        const UNIT_BYTES: usize = 2048;
        let avc = avc_config_from_sprop("Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA==").unwrap();
        let spec = TrackSpec::new(
            TrackId::new(1),
            VIDEO_TIMESCALE,
            CodecConfig::Avc {
                config: avc,
                width: 0,
                height: 0,
            },
        );
        let mut data = alloc::vec![0, 0, 0, 2, 0x09, 0xF0];
        data.extend_from_slice(&(UNIT_BYTES as u32).to_be_bytes());
        data.push(0x41);
        data.extend_from_slice(&alloc::vec![0xA5u8; UNIT_BYTES - 1]);
        let sample = Sample::new(data, Some(0), Some(0), Some(3_000), false).expect("valid timing");
        let media = Media::new(
            alloc::vec![Track::new(spec, alloc::vec![sample])],
            VIDEO_TIMESCALE,
        );
        let ts = crate::ts_mux::mux_media_with(&media, Some(crate::DEFAULT_PSI_INTERVAL))
            .expect("mux to TS");

        let cap = NonZeroUsize::new(CAP).expect("a non-zero cap");
        let mut demux = StreamingTsDemux::new(TsDemuxLimits {
            max_pes_unit_bytes: cap,
            ..test_limits()
        });
        demux.feed(&ts).expect("valid timing");
        demux.finish().expect("valid timing");
        let mut overflow = None;
        while let Some(event) = demux.poll_event() {
            if let DemuxEvent::Discontinuity {
                kind: DiscontinuityKind::BudgetExceeded { bytes },
                ..
            } = event
            {
                overflow = Some(bytes);
            }
        }
        let dropped = overflow.expect("the unit above the caller's cap raises the typed event");
        assert!(
            dropped > CAP as u64,
            "the event reports the dropped unit's size ({dropped} > {CAP})"
        );
    }

    /// The B8 attack (media plane step 2 fix wave 3): a PMT declares two
    /// PIDs — PID A (rank 0, H.264) whose parameter sets never arrive (a
    /// broken encoder, not malice: every sample here is deliberately
    /// non-sync so `TsMuxStage` never injects SPS/PPS in-band), and PID B (rank
    /// 1, opaque data) whose config resolves on its very first access unit.
    /// PID A's `ConfigProbe` never resolves, so it stays `Probing` forever;
    /// before this fix its `backlog` grew without bound, and — because
    /// `try_promote_ready` `break`s at the first still-`Probing` PID — PID
    /// B's `Parked` backlog grew as collateral for exactly as long. Both
    /// PIDs' own `backlog_bytes` must stay capped at
    /// `MAX_PROBE_BACKLOG_BYTES` regardless of which path (its own overflow,
    /// or being unblocked once the other is abandoned) it actually takes.
    /// #4338: the per-PID backlog bound alone let a PMT that names many PIDs
    /// multiply it. A head H.264 PID that never resolves holds thirty parked
    /// data PIDs behind it; their backlogs together stay within the caller's
    /// `max_probe_backlog_total_bytes`, the PIDs past it are abandoned and
    /// reported.
    #[test]
    fn probe_backlogs_together_stay_within_the_caller_total() {
        use crate::collect::{Collected as Media, CollectedTrack as Track};
        use crate::pipeline::{CodecConfig, DataCarriage, Sample, TrackSpec};
        use crate::rtp_sdp::avc_config_from_sprop;

        const DATA_TRACKS: u32 = 30;
        const SAMPLE_COUNT: u32 = 400;
        const SAMPLE_BYTES: usize = 1024;
        const TOTAL: usize = 2 << 20;
        let frame_dur = VIDEO_TIMESCALE.get() / 30;
        let avc = avc_config_from_sprop("Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA==").unwrap();
        let video_spec = TrackSpec::new(
            TrackId::new(1),
            VIDEO_TIMESCALE,
            CodecConfig::Avc {
                config: avc,
                width: 0,
                height: 0,
            },
        );
        let samples = |byte: u8, sync: bool, nal: bool| -> Vec<Sample> {
            (0..SAMPLE_COUNT)
                .map(|i| {
                    let mut body = alloc::vec![byte; SAMPLE_BYTES];
                    if nal {
                        body[0] = 0x41;
                        let mut data = (body.len() as u32).to_be_bytes().to_vec();
                        data.extend_from_slice(&body);
                        body = data;
                    }
                    let dts = i64::from(i) * i64::from(frame_dur);
                    Sample::new(body, Some(dts), Some(dts), Some(frame_dur), sync)
                })
                .collect::<Result<Vec<_>>>()
                .expect("valid timing")
        };
        let mut tracks = alloc::vec![Track::new(video_spec, samples(0xAA, false, true))];
        for n in 0..DATA_TRACKS {
            let spec = TrackSpec::new(
                TrackId::new(2 + n),
                VIDEO_TIMESCALE,
                CodecConfig::Data {
                    identity: DataIdentity::Ts {
                        stream_type: 0x7F,
                        descriptors: Vec::new(),
                        carriage: DataCarriage::Pes,
                    },
                },
            );
            tracks.push(Track::new(spec, samples(0xBB, true, false)));
        }
        let media = Media::new(tracks, VIDEO_TIMESCALE);
        let ts_bytes = crate::ts_mux::mux_media_with(&media, Some(crate::DEFAULT_PSI_INTERVAL))
            .expect("mux to TS");
        drop(media);

        let mut demux = StreamingTsDemux::new(TsDemuxLimits {
            max_probe_backlog_total_bytes: TOTAL,
            ..test_limits()
        });
        let mut peak = 0usize;
        let mut abandoned = 0usize;
        for chunk in ts_bytes.chunks(TS_PACKET_SIZE * 64) {
            demux.feed(chunk).expect("feed");
            let held = demux.streams.values().fold(0usize, |sum, stream| {
                sum.saturating_add(stream.backlog_bytes)
            });
            peak = peak.max(held);
            while let Some(event) = demux.poll_event() {
                if let DemuxEvent::TrackAbandoned {
                    reason: AbandonReason::BudgetExceeded,
                    ..
                } = event
                {
                    abandoned += 1;
                }
            }
        }
        assert!(
            peak <= TOTAL + SAMPLE_BYTES * 2,
            "{peak} bytes held across PIDs"
        );
        assert!(abandoned > 0, "the PIDs past the total are reported");
    }

    #[test]
    fn probe_backlog_is_bounded_for_both_the_never_resolving_pid_and_its_collateral_pid() {
        use crate::collect::{Collected as Media, CollectedTrack as Track};
        use crate::pipeline::{CodecConfig, DataCarriage, Sample, TrackSpec};
        use crate::rtp_sdp::avc_config_from_sprop;

        // Comfortably more than MAX_PROBE_BACKLOG_BYTES per track (~4.9 MiB).
        const SAMPLE_BYTES: usize = 4096;
        const SAMPLE_COUNT: u32 = 1200;
        let frame_dur = VIDEO_TIMESCALE.get() / 30;

        // PID A (rank 0, ES_PID_BASE = 0x0100 in `ts_mux.rs`): H.264, never
        // carries SPS/PPS — every sample is deliberately non-sync, so
        // `build_annexb_au` never injects the parameter sets it otherwise
        // would on a keyframe. This probe can never resolve.
        let avc = avc_config_from_sprop("Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA==").unwrap();
        let video_spec = TrackSpec::new(
            TrackId::new(1),
            VIDEO_TIMESCALE,
            CodecConfig::Avc {
                config: avc,
                width: 0,
                height: 0,
            },
        );
        let video_samples: Vec<Sample> = (0..SAMPLE_COUNT)
            .map(|i| {
                let mut nal = alloc::vec![0x41u8]; // nal_unit_type = 1 (non-IDR slice)
                nal.resize(SAMPLE_BYTES, 0xAA);
                let mut data = (nal.len() as u32).to_be_bytes().to_vec();
                data.extend_from_slice(&nal);
                let dts = i64::from(i) * i64::from(frame_dur);
                Sample::new(data, Some(dts), Some(dts), Some(frame_dur), false)
            })
            .collect::<Result<Vec<_>>>()
            .expect("valid timing");
        let video_track = Track::new(video_spec, video_samples);

        // PID B (rank 1): opaque data — `ConfigProbe::Data` resolves on its
        // very first access unit (already fully known from the PMT alone),
        // so it goes straight to `Parked` and stays there for as long as PID
        // A blocks it.
        let data_spec = TrackSpec::new(
            TrackId::new(2),
            VIDEO_TIMESCALE,
            CodecConfig::Data {
                identity: DataIdentity::Ts {
                    stream_type: 0x7F,
                    descriptors: Vec::new(),
                    carriage: DataCarriage::Pes,
                },
            },
        );
        let data_samples: Vec<Sample> = (0..SAMPLE_COUNT)
            .map(|i| {
                let payload = alloc::vec![0xBBu8; SAMPLE_BYTES];
                let dts = i64::from(i) * i64::from(frame_dur);
                Sample::new(payload, Some(dts), Some(dts), Some(frame_dur), true)
            })
            .collect::<Result<Vec<_>>>()
            .expect("valid timing");
        let data_track = Track::new(data_spec, data_samples);

        let media = Media::new(vec![video_track, data_track], VIDEO_TIMESCALE);
        let ts_bytes = crate::ts_mux::mux_media_with(&media, Some(crate::DEFAULT_PSI_INTERVAL))
            .expect("mux to TS");

        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&ts_bytes).expect("valid timing");
        let mut abandoned_pids: Vec<Pid> = Vec::new();
        while let Some(ev) = demux.poll_event() {
            if let DemuxEvent::TrackAbandoned {
                reason: AbandonReason::BudgetExceeded,
                provenance,
                ..
            } = ev
                && let Some(pid) = provenance.pid
            {
                abandoned_pids.push(pid);
            }
        }
        assert!(
            !abandoned_pids.is_empty(),
            "expected at least one TrackAbandoned{{BudgetExceeded}} from an abandoned probe backlog \
             (issue #774: this replaced the mis-typed Discontinuity this path used to emit)"
        );

        // issue #774: this path used to emit a mis-typed `Discontinuity` for
        // exactly this condition — re-feed and confirm none appears anymore.
        let mut demux2 = StreamingTsDemux::new(test_limits());
        demux2.feed(&ts_bytes).expect("valid timing");
        let saw_discontinuity_for_abandoned_pid = std::iter::from_fn(|| demux2.poll_event())
            .any(|ev| matches!(ev, DemuxEvent::Discontinuity { provenance, .. } if provenance.pid == Some(PID_A)));
        assert!(
            !saw_discontinuity_for_abandoned_pid,
            "a probe-backlog-budget abandonment (issue #774) must be a TrackAbandoned, \
             never a Discontinuity"
        );

        // The invariant this fix establishes: neither PID's own tracked
        // backlog byte total ever exceeded the cap.
        for (&pid, stream) in demux.streams.iter() {
            assert!(
                stream.backlog_bytes <= MAX_PROBE_BACKLOG_BYTES,
                "PID {pid:#06X} backlog_bytes {} exceeded cap {MAX_PROBE_BACKLOG_BYTES}",
                stream.backlog_bytes
            );
        }

        // PID A specifically must never have resolved — its parameter sets
        // never arrived, so it must be Abandoned, not Live.
        const PID_A: Pid = Pid::from_const(0x0100);
        let abandoned = matches!(
            demux.streams.get(&PID_A).and_then(|s| s.track.as_ref()),
            Some(TrackState::Abandoned)
        );
        assert!(abandoned, "PID A must be Abandoned, never Live");

        // PID B (rank 1, ES_PID_BASE + 1) must have made progress — either
        // promoted to Live once PID A was abandoned, or itself abandoned —
        // never left permanently wedged in Probing/Parked with an
        // ever-growing backlog.
        const PID_B: Pid = Pid::from_const(0x0101);
        let pid_b_resolved = matches!(
            demux.streams.get(&PID_B).and_then(|s| s.track.as_ref()),
            Some(TrackState::Live(_)) | Some(TrackState::Abandoned)
        );
        assert!(
            pid_b_resolved,
            "PID B must reach a final disposition (Live or Abandoned), not stay wedged"
        );
    }

    /// `TrackAbandoned { reason: AbandonReason::ConfigUnrecoverable, .. }`
    /// (issue #774): a PMT-listed H.264 PID whose SPS/PPS never arrive stays
    /// `Probing` for the life of the input — well under
    /// `MAX_PROBE_BACKLOG_BYTES` here (the B8 byte-cap path is a *different*
    /// abandonment reason, covered above), so it only reaches a final
    /// disposition once `finish()` concludes end-of-input that the config
    /// will never resolve. No `track_id` was ever assigned (`TrackAdded`
    /// never fired), so `track_id` must be `None`.
    #[test]
    fn track_abandoned_config_unrecoverable_fires_at_finish() {
        use crate::collect::{Collected as Media, CollectedTrack as Track};
        use crate::pipeline::{CodecConfig, Sample, TrackSpec};
        use crate::rtp_sdp::avc_config_from_sprop;

        const PID_A: Pid = Pid::from_const(0x0100);
        let frame_dur = VIDEO_TIMESCALE.get() / 30;
        let avc = avc_config_from_sprop("Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA==").unwrap();
        let video_spec = TrackSpec::new(
            TrackId::new(1),
            VIDEO_TIMESCALE,
            CodecConfig::Avc {
                config: avc,
                width: 0,
                height: 0,
            },
        );
        // A handful of small, deliberately non-sync access units — never
        // enough to trip MAX_PROBE_BACKLOG_BYTES, so the only way this PID
        // ever reaches a final disposition is `finish()`'s end-of-input
        // conclusion.
        let video_samples: Vec<Sample> = (0..5u32)
            .map(|i| {
                let nal = alloc::vec![0x41u8, 0xAA, 0xBB]; // non-IDR slice, no SPS/PPS
                let mut data = (nal.len() as u32).to_be_bytes().to_vec();
                data.extend_from_slice(&nal);
                let dts = i64::from(i) * i64::from(frame_dur);
                Sample::new(data, Some(dts), Some(dts), Some(frame_dur), false)
            })
            .collect::<Result<Vec<_>>>()
            .expect("valid timing");
        let video_track = Track::new(video_spec, video_samples);
        let media = Media::new(vec![video_track], VIDEO_TIMESCALE);
        let ts_bytes = crate::ts_mux::mux_media_with(&media, Some(crate::DEFAULT_PSI_INTERVAL))
            .expect("mux to TS");

        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&ts_bytes).expect("valid timing");
        assert!(
            !matches!(
                demux.streams.get(&PID_A).and_then(|s| s.track.as_ref()),
                Some(TrackState::Abandoned)
            ),
            "sanity: PID A must still be Probing before finish() — the byte cap must not \
             have tripped (this test is about the end-of-input path, not the budget one)"
        );
        while demux.poll_event().is_some() {}

        demux.finish().expect("valid timing");
        let mut saw_config_unrecoverable = false;
        while let Some(ev) = demux.poll_event() {
            if let DemuxEvent::TrackAbandoned {
                track_id,
                reason: AbandonReason::ConfigUnrecoverable,
                provenance,
            } = ev
            {
                assert_eq!(
                    track_id, None,
                    "a track abandoned before ever resolving has no track_id to report"
                );
                assert_eq!(provenance.pid, Some(PID_A));
                saw_config_unrecoverable = true;
            }
        }
        assert!(
            saw_config_unrecoverable,
            "expected TrackAbandoned{{ConfigUnrecoverable}} once finish() concludes PID A's \
             config will never resolve"
        );
    }

    /// Bytes of long-form section header between the 3-byte
    /// `table_id`/`section_length` prefix and the table body:
    /// `table_id_extension`(2) + `version`(1) + `section_number`(1) +
    /// `last_section_number`(1) -- ISO/IEC 13818-1 §2.4.4.1.
    const SECTION_BODY_PREFIX_LEN: usize = 5;

    /// PES `stream_id` for an H.264 video elementary stream (ISO/IEC
    /// 13818-1 Table 2-22).
    pub(crate) const ES_STREAM_ID_VIDEO: u8 = 0xE0;

    /// Wrap `au` in a PES packet that carries **no** timing at all:
    /// `PTS_DTS_flags == '00'` and an empty `PES_header_data_length`
    /// (ISO/IEC 13818-1 §2.4.3.7).
    fn pes_packet_untimed(stream_id: u8, au: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&[0x00, 0x00, 0x01, stream_id]);
        let payload_len = au.len() + 3;
        out.extend_from_slice(&(payload_len as u16).to_be_bytes());
        out.push(0x80); // '10' marker, not scrambled
        out.push(0x00); // PTS_DTS_flags = '00'
        out.push(0x00); // PES_header_data_length = 0
        out.extend_from_slice(au);
        out
    }

    /// `stream_id` for `private_stream_1` (ISO/IEC 13818-1 Table 2-22) —
    /// what a `stream_type` 0x06 PES uses.
    const ES_STREAM_ID_PRIVATE_DATA: u8 = 0xBD;

    /// One 300-byte access unit payload (fits in two TS packets).
    fn data_au(seed: usize) -> Vec<u8> {
        (0..300).map(|i| ((i + seed) & 0xFF) as u8).collect()
    }

    /// Access unit A for the CC-gap test.
    fn long_data_au() -> Vec<u8> {
        data_au(0)
    }

    /// Access unit B for the CC-gap test — different bytes, so a delivered
    /// sample is unambiguously one or the other.
    fn long_data_au_alt() -> Vec<u8> {
        data_au(0x55)
    }

    /// A PES carrying `au` with **no** timing and `PES_packet_length == 0`
    /// (unbounded — the ordinary video form, ISO/IEC 13818-1 §2.4.3.7).
    fn unbounded_pes(stream_id: u8, au: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&[0x00, 0x00, 0x01, stream_id]);
        out.extend_from_slice(&0u16.to_be_bytes()); // PES_packet_length = 0
        out.push(0x80); // '10' marker, not scrambled
        out.push(0x00); // PTS_DTS_flags = '00'
        out.push(0x00); // PES_header_data_length = 0
        out.extend_from_slice(au);
        out
    }

    /// A PES carrying `au` with no timing at all (`PTS_DTS_flags == '00'`).
    fn untimed_pes(stream_id: u8, au: &[u8]) -> Vec<u8> {
        pes_packet_untimed(stream_id, au)
    }

    /// PES `stream_id` for a private_stream_1-carried audio elementary
    /// stream (ISO/IEC 13818-1 Table 2-22) — the demux only requires a
    /// well-formed PES header, not a particular stream_id.
    const ES_STREAM_ID_AUDIO: u8 = 0xBD;

    /// Encode a 33-bit PTS/DTS field (ISO/IEC 13818-1 §2.4.3.7) with the
    /// given 4-bit prefix (`0010` for PTS-only, `0011` for PTS in a
    /// both-present pair, `0001` for DTS).
    fn encode_ts_field(prefix: u8, value: i64) -> [u8; 5] {
        broadcast_common::clock33::pack_marked(value as u64, prefix)
    }

    /// Wrap `au` in a PES packet with a PTS, and a DTS too when `dts` is
    /// `Some` (`PTS_DTS_flags` `10` / `11` — ISO/IEC 13818-1 §2.4.3.7).
    pub(crate) fn pes_packet(stream_id: u8, pts: i64, dts: Option<i64>, au: &[u8]) -> Vec<u8> {
        let header_data_len = if dts.is_some() { 10 } else { 5 };
        let mut out = Vec::new();
        out.extend_from_slice(&[0x00, 0x00, 0x01, stream_id]);
        let payload_len = au.len() + 3 + header_data_len;
        // A video access unit too long for the 16-bit field is sent unbounded
        // (`PES_packet_length == 0`, ISO/IEC 13818-1 §2.4.3.7) rather than
        // wrapped, which would silently truncate it.
        out.extend_from_slice(&u16::try_from(payload_len).unwrap_or(0).to_be_bytes());
        out.push(0x80); // '10' marker, not scrambled
        out.push(if dts.is_some() { 0xC0 } else { 0x80 });
        out.push(header_data_len as u8);
        if let Some(d) = dts {
            out.extend_from_slice(&encode_ts_field(0b0011, pts));
            out.extend_from_slice(&encode_ts_field(0b0001, d));
        } else {
            out.extend_from_slice(&encode_ts_field(0b0010, pts));
        }
        out.extend_from_slice(au);
        out
    }

    /// PID/table constants for [`probe_sync_scan_work_is_linear_in_the_input_not_quadratic`].
    pub(crate) const PAT_PID_UNDER_TEST: Pid = Pid::from_const(0x0000);
    pub(crate) const PMT_PID_UNDER_TEST: Pid = Pid::from_const(0x1000);
    pub(crate) const ES_PID_UNDER_TEST: Pid = Pid::from_const(0x1100);
    /// PMT `program_number` for the one-program PAT below.
    const PROGRAM_NUMBER_UNDER_TEST: u16 = 1;

    /// PAT section body (ISO/IEC 13818-1 Table 2-30): one program. Returned
    /// without the 8-byte section header and without the CRC, which
    /// [`psi_section_packets`] adds.
    pub(crate) fn pat_body() -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(&PROGRAM_NUMBER_UNDER_TEST.to_be_bytes());
        body.extend_from_slice(&(0xE000 | PMT_PID_UNDER_TEST.value()).to_be_bytes());
        body
    }

    /// PMT section body (ISO/IEC 13818-1 Table 2-33): one elementary stream.
    pub(crate) fn pmt_body(es_pid: Pid, stream_type: u8) -> Vec<u8> {
        pmt_body_with_pcr_pid(es_pid, stream_type, Pid::from_const(0))
    }

    /// A PMT body with **two** elementary streams, declaring `pcr_pid` as the
    /// program's `PCR_PID` (§2.4.4.9 Table 2-33) — the A/V program shape the
    /// multi-PID discontinuity tests need.
    fn pmt_body_two_es_with_pcr_pid(
        video_pid: Pid,
        video_type: u8,
        audio_pid: Pid,
        audio_type: u8,
        pcr_pid: Pid,
    ) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(&(0xE000 | pcr_pid.value()).to_be_bytes());
        body.extend_from_slice(&0xF000u16.to_be_bytes()); // program_info_length 0
        for (pid, stream_type) in [(video_pid, video_type), (audio_pid, audio_type)] {
            body.push(stream_type);
            body.extend_from_slice(&(0xE000 | pid.value()).to_be_bytes());
            body.extend_from_slice(&0xF000u16.to_be_bytes()); // ES_info_length 0
        }
        body
    }

    /// A PMT body declaring `pcr_pid` as the program's `PCR_PID`
    /// (§2.4.4.9 Table 2-33) — what a real multiplexer sets to the video PID
    /// (or a dedicated PCR PID).
    fn pmt_body_with_pcr_pid(es_pid: Pid, stream_type: u8, pcr_pid: Pid) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(&(0xE000 | pcr_pid.value()).to_be_bytes());
        body.extend_from_slice(&0xF000u16.to_be_bytes()); // reserved + program_info_length 0
        body.push(stream_type);
        body.extend_from_slice(&(0xE000 | es_pid.value()).to_be_bytes());
        body.extend_from_slice(&0xF000u16.to_be_bytes()); // reserved + ES_info_length 0
        body
    }

    /// Wrap `body` in a long-form PSI section (header + CRC_32) and packetise
    /// it onto `pid` with `pusi` set on the first packet. The CRC_32 is
    /// computed by the workspace's own `CRC-32/MPEG-2` so the section passes
    /// [`mpeg_ts::section::crc_ok`].
    pub(crate) fn psi_section_packets(pid: Pid, cc0: u8, table_id: u8, body: &[u8]) -> Vec<u8> {
        psi_section_packets_for(pid, cc0, table_id, PROGRAM_NUMBER_UNDER_TEST, body)
    }

    /// As [`psi_section_packets`], but with an explicit `table_id_extension`
    /// — the `program_number` for a PAT's entries and for a PMT's own header —
    /// so a multi-program multiplex can be built.
    fn psi_section_packets_for(
        pid: Pid,
        cc0: u8,
        table_id: u8,
        table_id_extension: u16,
        body: &[u8],
    ) -> Vec<u8> {
        psi_section_packets_versioned(pid, cc0, table_id, table_id_extension, 0, body)
    }

    /// As [`psi_section_packets_for`], with an explicit 5-bit `version_number`.
    fn psi_section_packets_versioned(
        pid: Pid,
        cc0: u8,
        table_id: u8,
        table_id_extension: u16,
        version: u8,
        body: &[u8],
    ) -> Vec<u8> {
        let mut section = Vec::new();
        let section_length = (SECTION_BODY_PREFIX_LEN + body.len() + CRC32_LEN) as u16;
        section.push(table_id);
        section.push(SECTION_SYNTAX_INDICATOR_BIT | (section_length >> 8) as u8);
        section.push(section_length as u8);
        // table_id_extension / version / current_next / section numbers.
        section.extend_from_slice(&table_id_extension.to_be_bytes());
        section.push(0xC1 | (version << 1)); // reserved '11', version, current_next 1
        section.push(0x00); // section_number
        section.push(0x00); // last_section_number
        section.extend_from_slice(body);
        let crc = broadcast_common::crc32_mpeg2::compute(&section);
        section.extend_from_slice(&crc.to_be_bytes());
        // A section starts with a `pointer_field` (§2.4.3.4 Table 2-6: the
        // number of bytes before the first section start in this packet's
        // payload) — here 0, i.e. the section begins immediately.
        let mut packetised = Vec::with_capacity(section.len() + 1);
        packetised.push(0x00);
        packetised.extend_from_slice(&section);
        pes_packets(pid, cc0, &packetised)
    }

    /// Packetise `payload` like [`pes_packets`], but with an 8-byte adaptation
    /// field whose `discontinuity_indicator` is set on the **first** packet
    /// (§2.4.3.4 Table 2-6). Used to build the "source says the stream broke
    /// here" packet a real multiplexer emits.
    fn pes_packets_with_discontinuity(pid: Pid, cc0: u8, payload: &[u8]) -> Vec<u8> {
        /// Adaptation-field bytes *after* the length byte: the flags byte plus
        /// stuffing.
        const AF_LEN: usize = 8;
        /// First payload byte: 4-byte TS header + the length byte + the field.
        const PAYLOAD_START: usize = 4 + 1 + AF_LEN;
        let first_take = (TS_PACKET_SIZE - PAYLOAD_START).min(payload.len());
        let mut out = Vec::new();
        let mut p = [0xFFu8; TS_PACKET_SIZE];
        p[0] = 0x47;
        p[1] = ((pid.value() >> 8) as u8 & PID_HI_MASK) | 0x40; // pusi
        p[2] = (pid.value() & 0xFF) as u8;
        p[3] = 0x30 | (cc0 & 0x0F); // afc = '11'
        p[4] = AF_LEN as u8;
        p[5] = 0x80; // discontinuity_indicator = 1
        p[6..PAYLOAD_START].fill(0xFF); // stuffing
        p[PAYLOAD_START..PAYLOAD_START + first_take].copy_from_slice(&payload[..first_take]);
        out.extend_from_slice(&p);
        // The remainder is a *continuation*, never a new unit start.
        out.extend_from_slice(&continuation_packets(
            pid,
            cc0.wrapping_add(1),
            &payload[first_take..],
        ));
        out
    }

    /// Packetise `payload` as **continuation** packets (`pusi` clear),
    /// `0xFF`-stuffed, counters incrementing from `cc0`.
    fn continuation_packets(pid: Pid, cc0: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut off = 0usize;
        let mut cc = cc0;
        while off < payload.len() {
            let take = (payload.len() - off).min(TS_PACKET_SIZE - 4);
            let mut p = [0xFFu8; TS_PACKET_SIZE];
            p[0] = 0x47;
            p[1] = (pid.value() >> 8) as u8 & PID_HI_MASK;
            p[2] = (pid.value() & 0xFF) as u8;
            p[3] = 0x10 | (cc & 0x0F);
            p[4..4 + take].copy_from_slice(&payload[off..off + take]);
            out.extend_from_slice(&p);
            off += take;
            cc = cc.wrapping_add(1);
        }
        out
    }

    /// Packetise `payload` onto `pid`, `payload_unit_start` set on the first
    /// 188-byte packet only, CC incrementing from `cc0`, `0xFF` stuff.
    pub(crate) fn pes_packets(pid: Pid, cc0: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut off = 0usize;
        let mut first = true;
        let mut cc = cc0;
        while off < payload.len() {
            let take = (payload.len() - off).min(TS_PACKET_SIZE - 4);
            let mut p = [0xFFu8; TS_PACKET_SIZE];
            p[0] = 0x47;
            p[1] = ((pid.value() >> 8) as u8 & PID_HI_MASK) | if first { 0x40 } else { 0x00 };
            p[2] = (pid.value() & 0xFF) as u8;
            p[3] = 0x10 | (cc & 0x0F);
            p[4..4 + take].copy_from_slice(&payload[off..off + take]);
            out.extend_from_slice(&p);
            off += take;
            first = false;
            cc = cc.wrapping_add(1);
        }
        out
    }

    /// Like [`pes_packets`], but the final packet is stuffed with an
    /// adaptation field the way a real muxer ends a PES, so a payload that does
    /// not fill 184 bytes marks the unit's end.
    fn pes_packets_af_stuffed(pid: Pid, cc0: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut off = 0usize;
        let mut first = true;
        let mut cc = cc0;
        while off < payload.len() {
            let take = (payload.len() - off).min(TS_PACKET_SIZE - 4);
            let mut p = [0xFFu8; TS_PACKET_SIZE];
            p[0] = 0x47;
            p[1] = ((pid.value() >> 8) as u8 & PID_HI_MASK) | if first { 0x40 } else { 0x00 };
            p[2] = (pid.value() & 0xFF) as u8;
            if take == TS_PACKET_SIZE - 4 {
                p[3] = 0x10 | (cc & 0x0F);
                p[4..4 + take].copy_from_slice(&payload[off..off + take]);
            } else {
                let af_len = TS_PACKET_SIZE - 4 - 1 - take;
                p[3] = 0x30 | (cc & 0x0F);
                p[4] = af_len as u8;
                if af_len > 0 {
                    p[5] = 0x00;
                }
                let start = 5 + af_len;
                p[start..start + take].copy_from_slice(&payload[off..off + take]);
            }
            out.extend_from_slice(&p);
            off += take;
            first = false;
            cc = cc.wrapping_add(1);
        }
        out
    }

    /// Mux a never-resolving head PID (rank 0) followed by `data_pids` opaque
    /// data PIDs (each resolves on its first access unit), `video_aus` access
    /// units on the head and `data_aus` on each data PID. The head is H.264
    /// with every sample non-sync (no SPS/PPS ever carried) unless
    /// `audio_head`, in which case it is an MPEG-2 audio (`stream_type` 0x04)
    /// PID whose payload never carries a frame sync.
    /// With `resolve_last` the final head access unit is a sync sample, so a
    /// *video* head does resolve (on the second-to-last access unit: the last one
    /// flushes the one-behind PES).
    fn stalled_head_ts(
        video_aus: u32,
        data_pids: usize,
        data_aus: u32,
        audio_head: bool,
        resolve_last: bool,
    ) -> Vec<u8> {
        use crate::collect::{Collected as Media, CollectedTrack as Track};
        use crate::pipeline::{CodecConfig, DataCarriage, Sample, TrackSpec};
        use crate::rtp_sdp::avc_config_from_sprop;

        let frame_dur = VIDEO_TIMESCALE.get() / 30;
        let avc = avc_config_from_sprop("Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA==").unwrap();
        let video_samples: Vec<Sample> = (0..video_aus)
            .map(|i| {
                let sync = resolve_last && i + 2 == video_aus;
                let nal = if audio_head {
                    alloc::vec![0xBBu8; 3]
                } else {
                    alloc::vec![0x41u8, 0xAA, 0xBB]
                };
                let mut data = if audio_head {
                    Vec::new()
                } else {
                    (nal.len() as u32).to_be_bytes().to_vec()
                };
                data.extend_from_slice(&nal);
                let dts = i64::from(i) * i64::from(frame_dur);
                Sample::new(data, Some(dts), Some(dts), Some(frame_dur), sync)
            })
            .collect::<Result<Vec<_>>>()
            .expect("valid timing");
        let head_config = if audio_head {
            CodecConfig::Data {
                identity: DataIdentity::Ts {
                    stream_type: 0x04,
                    descriptors: Vec::new(),
                    carriage: DataCarriage::Pes,
                },
            }
        } else {
            CodecConfig::Avc {
                config: avc,
                width: 0,
                height: 0,
            }
        };
        let mut tracks = vec![Track::new(
            TrackSpec::new(TrackId::new(1), VIDEO_TIMESCALE, head_config),
            video_samples,
        )];
        for k in 0..data_pids {
            let samples: Vec<Sample> = (0..data_aus)
                .map(|i| {
                    let dts = i64::from(i) * i64::from(frame_dur);
                    Sample::new(
                        alloc::vec![0xBBu8; 32],
                        Some(dts),
                        Some(dts),
                        Some(frame_dur),
                        true,
                    )
                })
                .collect::<Result<Vec<_>>>()
                .expect("valid timing");
            tracks.push(Track::new(
                TrackSpec::new(
                    TrackId::new(2 + k as u32),
                    VIDEO_TIMESCALE,
                    CodecConfig::Data {
                        identity: DataIdentity::Ts {
                            stream_type: 0x7F,
                            descriptors: Vec::new(),
                            carriage: DataCarriage::Pes,
                        },
                    },
                ),
                samples,
            ));
        }
        crate::ts_mux::mux_media_with(
            &Media::new(tracks, VIDEO_TIMESCALE),
            Some(crate::DEFAULT_PSI_INTERVAL),
        )
        .expect("mux to TS")
    }

    /// TrackAdded source PIDs seen while feeding `ts` (no `finish()`: a live
    /// feed never ends).
    fn live_track_added_pids(ts: &[u8]) -> Vec<u16> {
        let mut demux = StreamingTsDemux::new(test_limits());
        let mut pids = Vec::new();
        for chunk in ts.chunks(TS_PACKET_SIZE * 16) {
            demux.feed(chunk).expect("valid timing");
            while let Some(ev) = demux.poll_event() {
                if let DemuxEvent::TrackAdded(spec) = ev {
                    pids.push(spec.source_pid.map_or(0, |p| p.value()));
                }
            }
        }
        pids
    }

    /// A one-program TS whose only PID is an E-AC-3 stream (`stream_type` 0x87)
    /// with one PES per element of `payloads`.
    fn eac3_pes_ts(payloads: &[Vec<u8>]) -> Vec<u8> {
        single_es_pes_ts(STREAM_TYPE_EAC3, payloads)
    }

    /// A one-program TS whose only PID has `stream_type`, one PES (private
    /// stream 1, stamped) per element of `payloads`.
    fn single_es_pes_ts(stream_type: u8, payloads: &[Vec<u8>]) -> Vec<u8> {
        let mut ts = psi_section_packets(PAT_PID_UNDER_TEST, 0, 0x00, &pat_body());
        ts.extend(psi_section_packets(
            PMT_PID_UNDER_TEST,
            0,
            0x02,
            &pmt_body(ES_PID_UNDER_TEST, stream_type),
        ));
        let mut cc = 0u8;
        for (n, es) in payloads.iter().enumerate() {
            let pts = 90_000u64 + 2_880 * n as u64;
            let mut pes = alloc::vec![0, 0, 1, 0xBD];
            pes.extend_from_slice(&((3 + 5 + es.len()) as u16).to_be_bytes());
            pes.extend_from_slice(&[0x80, 0x80, 5]);
            pes.push(0x21 | ((pts >> 29) as u8 & 0x0E));
            pes.push((pts >> 22) as u8);
            pes.push(0x01 | ((pts >> 14) as u8 & 0xFE));
            pes.push((pts >> 7) as u8);
            pes.push(0x01 | ((pts << 1) as u8 & 0xFE));
            pes.extend_from_slice(es);
            ts.extend(pes_packets(ES_PID_UNDER_TEST, cc, &pes));
            cc = cc.wrapping_add(pes.len().div_ceil(TS_PACKET_SIZE - 4) as u8);
        }
        ts
    }

    /// E-AC-3 `TrackAdded`s seen feeding `ts` live (no `finish()`).
    fn live_eac3_tracks(ts: &[u8]) -> usize {
        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(ts).expect("valid timing");
        let mut n = 0;
        while let Some(ev) = demux.poll_event() {
            if let DemuxEvent::TrackAdded(spec) = ev
                && matches!(spec.config, CodecConfig::Eac3 { .. })
            {
                n += 1;
            }
        }
        n
    }

    /// `dec3.bsmod` of the first (only) track of `ts`, live (no `finish()`).
    fn live_eac3_bsmod(ts: &[u8]) -> Option<u8> {
        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(ts).expect("valid timing");
        while let Some(ev) = demux.poll_event() {
            if let DemuxEvent::TrackAdded(spec) = ev
                && let CodecConfig::Eac3 { config, .. } = spec.config
            {
                return Some(config.substreams[0].bsmod);
            }
        }
        None
    }

    /// The probe chooses its frame by `crc2` (ETSI TS 102 366 §E.2.2): a
    /// header-shaped frame a lost packet damaged, in front of an intact one,
    /// must not describe the stream. The damaged frame says `bsmod` 5, the
    /// intact one 0; the first PES holds both, then a second PES completes the
    /// first. Unfixed (the first header-valid frame was used) this is 5.
    #[test]
    fn eac3_probe_skips_a_damaged_frame_in_front_of_an_intact_one() {
        use test_harness::ac3::{damaged_for_tests, eac3_bsi};
        let bad = damaged_for_tests(eac3_bsi(0, 0, 63, 2, false, 0, 3, None, Some(5)));
        let good = eac3_bsi(0, 0, 63, 2, false, 0, 3, None, Some(0));
        let pes = [bad, good.clone(), good].concat();
        assert_eq!(live_eac3_bsmod(&eac3_pes_ts(&[pes.clone(), pes])), Some(0));
    }

    /// `bsmod` is the stream's, not the chosen frame's: the first intact frame
    /// carries no `infomdate` (so `0` in isolation, §F.6.2.8) and a later one
    /// in the same window carries `bsmod` 2 (the TNT audio-description track
    /// alternates exactly so). Unfixed (the isolated first frame's `bsmod`) this
    /// is 0, the value `m6-single`'s second track wrongly had before #1315.
    #[test]
    fn eac3_bsmod_comes_from_the_first_intact_frame_that_carries_it() {
        use test_harness::ac3::eac3_bsi;
        let none = eac3_bsi(0, 0, 63, 2, false, 0, 3, None, None);
        let two = eac3_bsi(0, 0, 63, 2, false, 0, 3, None, Some(2));
        let pes = [none.clone(), two, none].concat();
        assert_eq!(live_eac3_bsmod(&eac3_pes_ts(&[pes.clone(), pes])), Some(2));
    }

    /// Liveness is kept: when no intact frame is held at all (every frame of a
    /// very lossy capture damaged) the track is still announced from the first
    /// header-valid frame rather than never, as in #1315.
    #[test]
    fn eac3_probe_with_no_intact_frame_still_announces_the_track() {
        use test_harness::ac3::{damaged_for_tests, eac3_bsi};
        let bad = damaged_for_tests(eac3_bsi(0, 0, 63, 2, false, 0, 3, None, Some(2)));
        let pes = [bad.clone(), bad].concat();
        assert_eq!(live_eac3_bsmod(&eac3_pes_ts(&[pes.clone(), pes])), Some(2));
    }

    /// An E-AC-3 PID whose first access unit can never be proven complete (an
    /// independent frame followed only by dependent frames, every one chained,
    /// so neither a repeated independent frame nor a broken chain ever ends the
    /// access unit) resolves from the frames held once it has
    /// `EAC3_PROBE_MAX_FRAMES` of them, with no `finish()`. One frame fewer and
    /// it must still be waiting.
    #[test]
    fn eac3_probe_that_never_completes_resolves_after_the_bound() {
        use broadcast_bitstream::ac3_syncframe::Ec3SyncframeInfo;
        use test_harness::ac3::seven_one_eac3_es;

        let au = seven_one_eac3_es();
        let frames = Ec3SyncframeInfo::from_es_all(&au);
        assert_eq!(frames.len(), 2, "independent + dependent");
        let dep_at = (frames[0].frmsiz() as usize + 1) * 2;
        let dep_only = au[dep_at..].to_vec();
        let build = |pes_count: usize| {
            let mut v = alloc::vec![au.clone()];
            v.extend((1..pes_count).map(|_| dep_only.clone()));
            eac3_pes_ts(&v)
        };
        // A PES is only delivered when the next one starts, so `k` access units
        // reach the probe from `k + 1` PES; the first access unit holds two
        // frames and every later one a dependent, so `k` of them are `k + 1`
        // chained frames, i.e. as many frames as PES sent.
        let bound = EAC3_PROBE_MAX_FRAMES;
        assert_eq!(live_eac3_tracks(&build(bound - 1)), 0, "one frame short");
        assert_eq!(live_eac3_tracks(&build(bound)), 1, "bound reached");
    }

    /// A lossy capture: every PES is an access unit followed by bytes that are
    /// not a syncword, so a chain-verified access unit never appears. The probe
    /// settles for the broken-chain access unit on the first payload instead of
    /// stalling; but an access unit that merely ends (more of it may follow,
    /// #1186) is still waited on.
    #[test]
    fn eac3_probe_on_lossy_capture_settles_for_a_broken_chain() {
        use test_harness::ac3::seven_one_eac3_es;

        let clean = seven_one_eac3_es();
        let mut lossy = clean.clone();
        lossy.extend_from_slice(&[0x43, 0x8B, 0x88, 0xBC, 0xA9, 0xB4, 0x00, 0x15]);
        // A PES is only delivered when the next one starts: two PES, one payload.
        assert_eq!(
            live_eac3_tracks(&eac3_pes_ts(&[lossy.clone(), lossy])),
            1,
            "broken chain"
        );
        assert_eq!(
            live_eac3_tracks(&eac3_pes_ts(&[clean.clone(), clean])),
            0,
            "the access unit merely ends"
        );
    }

    /// `(source PID, track_id)` of every `TrackAdded`, in event order.
    fn live_track_added_ids(ts: &[u8]) -> Vec<(u16, u32)> {
        let mut demux = StreamingTsDemux::new(test_limits());
        let mut out = Vec::new();
        for chunk in ts.chunks(TS_PACKET_SIZE * 16) {
            demux.feed(chunk).expect("valid timing");
            while let Some(ev) = demux.poll_event() {
                if let DemuxEvent::TrackAdded(spec) = ev {
                    out.push((
                        spec.source_pid.map_or(0, |p| p.value()),
                        spec.track_id.value(),
                    ));
                }
            }
        }
        out
    }

    /// Head-of-line blocking: a PMT-first (non-video) PID whose probe never
    /// resolves must not hold back the PIDs after it forever. Two later PIDs
    /// (one stalled head, two unstalled followers) must both be promoted, in
    /// PMT order, once the head has been `Probing` for `PROBE_HEAD_BLOCK_AUS`
    /// access units — with no `finish()`.
    #[test]
    fn stalled_probe_does_not_block_later_pids_forever() {
        let ts = stalled_head_ts(PROBE_HEAD_BLOCK_AUS + 20, 2, 4, true, false);
        let pids = live_track_added_pids(&ts);
        assert_eq!(
            pids,
            vec![0x0101, 0x0102],
            "both data PIDs promoted, in PMT order, past the stalled head"
        );
    }

    /// The other half of the bound: below `PROBE_HEAD_BLOCK_AUS` the head
    /// still blocks, so PMT declaration order (track ids) is preserved for a
    /// probe that is merely slow.
    #[test]
    fn slow_probe_still_blocks_later_pids_below_the_bound() {
        let ts = stalled_head_ts(PROBE_HEAD_BLOCK_AUS - 20, 2, 4, true, false);
        assert!(
            live_track_added_pids(&ts).is_empty(),
            "a probe below the bound keeps PMT-order promotion"
        );
    }

    /// Round-2 audit: a *video* head that is slow to resolve (a long GOP: more
    /// than `PROBE_HEAD_BLOCK_AUS` access units before the first parameter
    /// sets) must NOT be stepped over. Otherwise the two later PIDs would be
    /// promoted first as tracks 1 and 2 and the video would surface as track
    /// 3, breaking consumers (`ts_hls`, `multimux`) that treat the PMT-first
    /// video as track 1. Video must be track 1 and the others 2 and 3, in PMT
    /// order, and nothing is announced before the video resolves.
    #[test]
    fn slow_video_head_keeps_track_id_one() {
        // Still unresolved after the bound: nothing may be promoted.
        let unresolved = stalled_head_ts(PROBE_HEAD_BLOCK_AUS + 20, 2, 4, false, false);
        assert!(
            live_track_added_ids(&unresolved).is_empty(),
            "a video head past the bound must still block later PIDs"
        );
        // Resolves late (after the bound): ids follow PMT order.
        let resolved = stalled_head_ts(PROBE_HEAD_BLOCK_AUS + 20, 2, 4, false, true);
        assert_eq!(
            live_track_added_ids(&resolved),
            vec![(0x0100, 1), (0x0101, 2), (0x0102, 3)],
            "slow video must be track 1, later PIDs 2 and 3"
        );
    }

    /// PMT body (Table 2-33) with one ES entry per `(pid, stream_type)`, in order.
    fn pmt_body_multi(es: &[(Pid, u8)]) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(&(0xE000 | es[0].0.value()).to_be_bytes());
        body.extend_from_slice(&0xF000u16.to_be_bytes());
        for &(pid, stream_type) in es {
            body.push(stream_type);
            body.extend_from_slice(&(0xE000 | pid.value()).to_be_bytes());
            body.extend_from_slice(&0xF000u16.to_be_bytes());
        }
        body
    }

    /// What a live feed reported, in order.
    #[derive(Debug, PartialEq, Eq, Clone)]
    enum Seen {
        Added(u16, u32),
        Resolved,
        Sample(u32),
        Removed(u32),
    }

    /// Feed `ts` live (never `finish()`) and record the events that matter.
    fn seen_events(ts: &[u8]) -> Vec<Seen> {
        let mut demux = StreamingTsDemux::new(test_limits());
        let mut out = Vec::new();
        for chunk in ts.chunks(TS_PACKET_SIZE * 16) {
            demux.feed(chunk).expect("valid timing");
            while let Some(ev) = demux.poll_event() {
                match ev {
                    DemuxEvent::TrackAdded(spec) => out.push(Seen::Added(
                        spec.source_pid.map_or(0, |p| p.value()),
                        spec.track_id.value(),
                    )),
                    DemuxEvent::TracksResolved { .. } => out.push(Seen::Resolved),
                    DemuxEvent::Sample { track_id, .. } => out.push(Seen::Sample(track_id.value())),
                    DemuxEvent::TrackRemoved { track_id, .. } => {
                        out.push(Seen::Removed(track_id.value()));
                    }
                    _ => {}
                }
            }
        }
        out
    }

    fn added(seen: &[Seen]) -> Vec<(u16, u32)> {
        seen.iter()
            .filter_map(|e| match e {
                Seen::Added(p, t) => Some((*p, *t)),
                _ => None,
            })
            .collect()
    }

    /// Round-3 audit A: a stalled non-video head that the 512-AU bound steps
    /// over counts toward `TracksResolved`, so a consumer that waits for it
    /// (multimux `ProgramTracker`) announces the programme. The signal comes
    /// after both promoted tracks' `TrackAdded`, exactly once.
    #[test]
    fn stalled_head_counts_toward_tracks_resolved() {
        let ts = stalled_head_ts(PROBE_HEAD_BLOCK_AUS + 20, 2, 4, true, false);
        let seen = seen_events(&ts);
        assert_eq!(added(&seen), vec![(0x0101, 1), (0x0102, 2)]);
        let resolved: Vec<usize> = seen
            .iter()
            .enumerate()
            .filter(|(_, e)| **e == Seen::Resolved)
            .map(|(i, _)| i)
            .collect();
        assert_eq!(resolved.len(), 1, "exactly one TracksResolved: {seen:?}");
        let last_added = seen
            .iter()
            .rposition(|e| matches!(e, Seen::Added(..)))
            .unwrap();
        assert!(resolved[0] > last_added, "after every TrackAdded");
        assert!(
            seen.contains(&Seen::Sample(1)) && seen.contains(&Seen::Sample(2)),
            "the promoted tracks' samples flow: {seen:?}"
        );
    }

    /// A TS with a PMT-first head `(0x100, head_type)` sending `head_pes`
    /// (stamped PES, after `flood_packets` TS packets of `flood` traffic) and a
    /// healthy flood PID `(0x101, flood_type)` sending `flood_payload(n)` as
    /// one PES each.
    fn silent_head_ts(
        head_type: u8,
        head_pes: &[Vec<u8>],
        flood_type: u8,
        flood_payload: impl Fn(usize) -> Vec<u8>,
        flood_packets: usize,
    ) -> Vec<u8> {
        let head = Pid::from_const(0x0100);
        let flood = Pid::from_const(0x0101);
        let mut ts = psi_section_packets(PAT_PID_UNDER_TEST, 0, 0x00, &pat_body());
        ts.extend(psi_section_packets(
            PMT_PID_UNDER_TEST,
            0,
            0x02,
            &pmt_body_multi(&[(head, head_type), (flood, flood_type)]),
        ));
        let mut cc = [0u8; 2];
        let mut push = |ts: &mut Vec<u8>, which: usize, pes: &[u8]| {
            let pid = if which == 0 { head } else { flood };
            let packets = pes_packets(pid, cc[which], pes);
            cc[which] = cc[which].wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
            ts.extend_from_slice(&packets);
        };
        let start = ts.len();
        let mut n = 0usize;
        while (ts.len() - start) / TS_PACKET_SIZE < flood_packets {
            let pes = pes_packet(
                ES_STREAM_ID_MPEG_AUDIO,
                CARRY_BASE_PTS_90K + n as i64 * 1920,
                None,
                &flood_payload(n),
            );
            push(&mut ts, 1, &pes);
            n += 1;
        }
        for (i, h) in head_pes.iter().enumerate() {
            let pes = pes_packet(
                ES_STREAM_ID_MPEG_AUDIO,
                CARRY_BASE_PTS_90K + i as i64 * 2160,
                None,
                h,
            );
            push(&mut ts, 0, &pes);
        }
        // Two more flood PES so the last head/flood PES is delivered.
        for k in 0..2 {
            let pes = pes_packet(
                ES_STREAM_ID_MPEG_AUDIO,
                CARRY_BASE_PTS_90K + (n + k) as i64 * 1920,
                None,
                &flood_payload(n + k),
            );
            push(&mut ts, 1, &pes);
        }
        ts
    }

    /// Round-3 audit A (late resolve): the stepped-over head still resolves
    /// when its frames arrive. It is promoted with a `TrackAdded` (a later id)
    /// and its backlog, and `TracksResolved` fires AGAIN so a consumer learns
    /// of the new track (multimux emits `TracksChanged` on that signal).
    #[test]
    fn stepped_over_head_resolving_late_is_promoted_and_rearms_the_signal() {
        let garbage: Vec<Vec<u8>> = (0..PROBE_HEAD_BLOCK_AUS as usize + 20)
            .map(|_| alloc::vec![0xBBu8; 3])
            .collect();
        let real = mp2_frame(1);
        let mut head = garbage;
        head.extend((0..4).map(|_| real.clone()));
        let ts = silent_head_ts(0x04, &head, 0x7F, |n| alloc::vec![n as u8; 32], 40);
        let seen = seen_events(&ts);
        assert_eq!(added(&seen), vec![(0x0101, 1), (0x0100, 2)], "{seen:?}");
        let resolved: Vec<usize> = seen
            .iter()
            .enumerate()
            .filter(|(_, e)| **e == Seen::Resolved)
            .map(|(i, _)| i)
            .collect();
        let head_added = seen
            .iter()
            .position(|e| *e == Seen::Added(0x0100, 2))
            .unwrap();
        assert_eq!(
            resolved.len(),
            2,
            "fires again after the late promotion: {seen:?}"
        );
        assert!(resolved[0] < head_added && resolved[1] > head_added);
        assert!(
            seen.contains(&Seen::Sample(2)),
            "the late track's samples flow"
        );
    }

    /// Feed `ts` one TS packet at a time; return the packet index at which the
    /// first `TrackAdded` appeared and the backlog bytes PID 0x0101 held just
    /// before that packet.
    fn first_announce(ts: &[u8]) -> Option<(usize, usize)> {
        let mut demux = StreamingTsDemux::new(test_limits());
        let mut prev = 0usize;
        for (i, chunk) in ts.chunks(TS_PACKET_SIZE).enumerate() {
            demux.feed(chunk).expect("valid timing");
            while let Some(ev) = demux.poll_event() {
                if matches!(ev, DemuxEvent::TrackAdded(_)) {
                    return Some((i, prev));
                }
            }
            prev = demux
                .streams
                .get(&Pid::from_const(0x0101))
                .map_or(0, |s| s.backlog_bytes);
        }
        None
    }

    /// Enough flood packets (one-frame ADTS PES, ~100 ES bytes per TS packet) to
    /// park well over `SILENT_HEAD_PARKED_BYTES`, but under the 4 MiB cap.
    const FLOOD_PAST_CRITERION: usize = 25_000;

    /// Flood packets past the old 8192-packet bound that still park less than
    /// `SILENT_HEAD_PARKED_BYTES`, each costing its bytes plus its entry.
    const FLOOD_BELOW_CRITERION: usize = 9_000;

    /// Round-4 audit 1: a video PID declared in the PMT that never sends a
    /// packet no longer holds the audio back forever, but is stepped over only
    /// once the audio behind it has parked `SILENT_HEAD_PARKED_BYTES`, not a
    /// packet earlier.
    #[test]
    fn declared_but_absent_video_does_not_block_audio() {
        let ts = silent_head_ts(
            STREAM_TYPE_AVC,
            &[],
            STREAM_TYPE_AAC_ADTS,
            adts_frame,
            FLOOD_PAST_CRITERION,
        );
        let seen = seen_events(&ts);
        assert_eq!(added(&seen), vec![(0x0101, 1)], "{seen:?}");
        assert!(seen.contains(&Seen::Resolved), "TracksResolved fires");
        assert!(seen.contains(&Seen::Sample(1)), "audio samples flow");
        // Exactly at the criterion: the announcing push is the one that took
        // the parked bytes from below to at-or-above it.
        let (_, before) = first_announce(&ts).expect("audio announced");
        assert!(
            before < SILENT_HEAD_PARKED_BYTES && before + 512 >= SILENT_HEAD_PARKED_BYTES,
            "announced with {before} parked bytes, criterion {SILENT_HEAD_PARKED_BYTES}"
        );
        // Below the criterion (past the old 8192-packet bound) the head blocks.
        let early = silent_head_ts(
            STREAM_TYPE_AVC,
            &[],
            STREAM_TYPE_AAC_ADTS,
            adts_frame,
            FLOOD_BELOW_CRITERION,
        );
        assert!(first_announce(&early).is_none());
    }

    /// Round-4 audit 1 (the regression): a video whose first packet arrives
    /// after 9000 TS packets of other traffic (past the old 8192-packet bound,
    /// well below the parked-bytes criterion) is still track 1, with the audio
    /// announced after it.
    #[test]
    fn late_video_after_8192_stream_packets_keeps_track_one() {
        let frames: Vec<Vec<u8>> = (0..4).map(|_| mp2_frame(1)).collect();
        let ts = silent_head_ts(0x04, &frames, STREAM_TYPE_AAC_ADTS, adts_frame, 9000);
        let seen = seen_events(&ts);
        assert_eq!(added(&seen), vec![(0x0100, 1), (0x0101, 2)], "{seen:?}");
    }

    /// The bound must not cost a slow-but-present head its place. A head whose
    /// first packet arrives after 5000 packets of other traffic is track 1; one
    /// that is silent past the criterion is stepped over (later id) but still
    /// announced when its frames do arrive.
    #[test]
    fn slow_but_present_head_keeps_track_one_and_a_late_one_is_still_announced() {
        let frames: Vec<Vec<u8>> = (0..4).map(|_| mp2_frame(1)).collect();
        let slow = silent_head_ts(0x04, &frames, STREAM_TYPE_AAC_ADTS, adts_frame, 5000);
        assert_eq!(
            added(&seen_events(&slow)),
            vec![(0x0100, 1), (0x0101, 2)],
            "present before the bound: PMT order"
        );
        let late = silent_head_ts(
            0x04,
            &frames,
            STREAM_TYPE_AAC_ADTS,
            adts_frame,
            FLOOD_PAST_CRITERION,
        );
        let seen = seen_events(&late);
        assert_eq!(
            added(&seen),
            vec![(0x0101, 1), (0x0100, 2)],
            "silent past the criterion: stepped over, announced when it arrives: {seen:?}"
        );
    }

    /// A head that has delivered ANY payload keeps blocking past the parked-bytes
    /// criterion, exactly as in 0.26.0: an AVC head that sent three PES of
    /// garbage (never any parameter sets) before a flood of 25 000 audio packets
    /// is not a silent head, so only the byte cap can release the audio.
    #[test]
    fn present_but_unresolved_video_head_still_blocks_past_the_silent_bound() {
        let head = Pid::from_const(0x0100);
        let flood = Pid::from_const(0x0101);
        let mut ts = psi_section_packets(PAT_PID_UNDER_TEST, 0, 0x00, &pat_body());
        ts.extend(psi_section_packets(
            PMT_PID_UNDER_TEST,
            0,
            0x02,
            &pmt_body_multi(&[(head, STREAM_TYPE_AVC), (flood, STREAM_TYPE_AAC_ADTS)]),
        ));
        let mut cc = 0u8;
        for i in 0..3 {
            let pes = pes_packet(
                ES_STREAM_ID_MPEG_AUDIO,
                CARRY_BASE_PTS_90K + i as i64 * 2160,
                None,
                &[0xBB; 3],
            );
            let packets = pes_packets(head, cc, &pes);
            cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
            ts.extend_from_slice(&packets);
        }
        let mut fcc = 0u8;
        for n in 0..FLOOD_PAST_CRITERION / 2 {
            let pes = pes_packet(
                ES_STREAM_ID_MPEG_AUDIO,
                CARRY_BASE_PTS_90K + n as i64 * 1920,
                None,
                &adts_frame(n),
            );
            let packets = pes_packets(flood, fcc, &pes);
            fcc = fcc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
            ts.extend_from_slice(&packets);
        }
        let mut demux = StreamingTsDemux::new(test_limits());
        let mut parked = 0usize;
        for chunk in ts.chunks(TS_PACKET_SIZE) {
            demux.feed(chunk).expect("valid timing");
            parked = parked.max(demux.streams.get(&flood).map_or(0, |s| s.backlog_bytes));
        }
        assert!(
            parked >= SILENT_HEAD_PARKED_BYTES,
            "the audio parked past the criterion ({parked})"
        );
        assert!(
            live_track_added_pids(&ts).is_empty(),
            "a head that has sent data is not a silent head"
        );
    }

    /// Round-4 audit 3: `finish()` abandoning a stepped-over head must remove
    /// it from `skipped` (the two sets are summed by `TracksResolved`).
    #[test]
    fn finish_abandoning_a_skipped_head_keeps_resolved_and_skipped_disjoint() {
        let garbage: Vec<Vec<u8>> = (0..4).map(|_| alloc::vec![0xBBu8; 3]).collect();
        let ts = silent_head_ts(
            STREAM_TYPE_AVC,
            &garbage,
            STREAM_TYPE_AAC_ADTS,
            adts_frame,
            FLOOD_PAST_CRITERION,
        );
        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&ts).expect("valid timing");
        assert!(
            demux.skipped.contains(&Pid::from_const(0x0100)),
            "the silent head was stepped over"
        );
        demux.finish().expect("valid timing");
        assert!(
            demux.resolved.contains(&Pid::from_const(0x0100)),
            "finish abandoned the head"
        );
        assert!(
            demux.resolved.is_disjoint(&demux.skipped),
            "resolved {:?} and skipped {:?} double-count",
            demux.resolved,
            demux.skipped
        );
    }

    /// Round-3 audit C: a PMT-version removal of an E-AC-3 track that is
    /// holding back its final access unit (dependent-substream hold-back,
    /// #1186) must emit that whole access unit before `TrackRemoved`.
    #[test]
    fn removing_an_eac3_track_flushes_the_held_final_access_unit() {
        let au = test_harness::ac3::seven_one_eac3_es();
        let k = 6usize;
        let mut ts = eac3_pes_ts(&vec![au; k]);
        // PMT version 1 declaring nothing: the track is removed. The first PMT
        // took one packet, so its counter continues at 1.
        let mut empty_pmt = Vec::new();
        empty_pmt.extend_from_slice(&0xE000u16.to_be_bytes());
        empty_pmt.extend_from_slice(&0xF000u16.to_be_bytes());
        ts.extend(psi_section_packets_versioned(
            PMT_PID_UNDER_TEST,
            1,
            0x02,
            PROGRAM_NUMBER_UNDER_TEST,
            1,
            &empty_pmt,
        ));
        let seen = seen_events(&ts);
        let removed = seen
            .iter()
            .position(|e| matches!(e, Seen::Removed(_)))
            .expect("TrackRemoved");
        let before = seen[..removed]
            .iter()
            .filter(|e| matches!(e, Seen::Sample(_)))
            .count();
        assert_eq!(
            before, k,
            "every whole PES, including the held final AU, is emitted before removal: {seen:?}"
        );
    }

    /// A CRC-valid PMT whose body does not parse must not consume its
    /// `version_number`: the intact repeat of that same version still applies.
    #[test]
    fn unparseable_pmt_version_is_retried_when_its_intact_repeat_arrives() {
        let mut input = Vec::new();
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
            input.extend_from_slice(&null_packet());
        }
        input.extend_from_slice(&psi_section_packets(
            PAT_PID_UNDER_TEST,
            0,
            TABLE_ID_PAT,
            &pat_body(),
        ));
        let no_program_info = [0xE0u8, 0x00];
        input.extend_from_slice(&psi_section_packets_versioned(
            PMT_PID_UNDER_TEST,
            0,
            TABLE_ID_PMT,
            PROGRAM_NUMBER_UNDER_TEST,
            1,
            &no_program_info,
        ));
        input.extend_from_slice(&psi_section_packets_versioned(
            PMT_PID_UNDER_TEST,
            1,
            TABLE_ID_PMT,
            PROGRAM_NUMBER_UNDER_TEST,
            1,
            &pmt_body(ES_PID_UNDER_TEST, STREAM_TYPE_PES_PRIVATE),
        ));
        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&input).expect("valid timing");
        assert!(
            demux.es_seen.contains(&ES_PID_UNDER_TEST),
            "the intact repeat of the unparseable version must be applied"
        );
    }

    /// Round-3 audit F: a track promoted from an unverified, broken-chain first
    /// frame announces no dependent substream (`dec3` 5.1), but once a
    /// dependent frame is SEEN the hold-back is on, so a dependent frame that
    /// begins a later PES joins its access unit instead of being orphaned.
    #[test]
    fn observed_dependent_substream_enables_the_hold_back() {
        let au = test_harness::ac3::seven_one_eac3_es();
        let ind_len = {
            let f = Ec3SyncframeInfo::from_es_all(&au);
            (f[0].frmsiz() as usize + 1) * 2
        };
        let (ind, dep) = (au[..ind_len].to_vec(), au[ind_len..].to_vec());
        let mut lossy = ind.clone();
        lossy.extend_from_slice(&[0x43, 0x8B, 0x88, 0xBC, 0xA9, 0xB4, 0x00, 0x15]);
        let payloads = alloc::vec![
            lossy,
            [au.clone(), au.clone()].concat(),
            ind.clone(),
            [dep, au.clone()].concat(),
            au.clone(),
            au.clone(),
            au.clone(),
        ];
        let ts = single_es_pes_ts(STREAM_TYPE_EAC3, &payloads);
        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&ts).expect("valid timing");
        demux.finish().expect("valid timing");
        let mut samples: Vec<Vec<u8>> = Vec::new();
        while let Some(ev) = demux.poll_event() {
            match ev {
                DemuxEvent::TrackAdded(spec) => {
                    let CodecConfig::Eac3 { config, .. } = spec.config else {
                        panic!("E-AC-3");
                    };
                    assert!(
                        config.substreams[0].chan_loc.is_none(),
                        "precondition: promoted without a dependent substream"
                    );
                }
                DemuxEvent::Sample { sample, .. } => samples.push(sample.data.to_vec()),
                _ => {}
            }
        }
        assert_eq!(samples[0], ind, "the broken-chain first frame");
        assert!(samples.len() >= 6, "{}", samples.len());
        for (n, s) in samples.iter().enumerate().skip(1) {
            assert_eq!(
                s, &au,
                "sample {n} must be a whole independent+dependent AU"
            );
        }
    }

    /// Round-3 audit D: an E-AC-3 probe fed one byte per PES (large frames, so
    /// the held window grows to tens of KiB) re-walked the whole window per PES.
    /// The walk is gated after `EAC3_PROBE_FULL_WALKS`, bounding the work: an
    /// independent frame followed by a chain of dependents that never completes
    /// an access unit costs a bounded number of walks (ungated: one per byte,
    /// ~30 000), and a stream that DOES complete (the next independent frame
    /// arrives) still resolves under the gate.
    #[test]
    fn eac3_probe_rewalk_is_bounded_for_tiny_pes() {
        let real = {
            let path = test_fixtures::path("ts/dolby/eac3.ts");
            let ts = std::fs::read(path).expect("committed Dolby E-AC-3 capture");
            let media = crate::collect::media_from_ts(&ts).expect("demux real E-AC-3");
            media.tracks[0].samples[0].data.to_vec()
        };
        let run = |es: &[u8]| {
            let payloads: Vec<Vec<u8>> = es.chunks(1).map(<[u8]>::to_vec).collect();
            let ts = single_es_pes_ts(STREAM_TYPE_EAC3, &payloads);
            let mut demux = StreamingTsDemux::new(test_limits());
            demux.feed(&ts).expect("valid timing");
            let walks = demux.streams[&ES_PID_UNDER_TEST].probe_walks;
            let mut tracks = 0;
            while let Some(ev) = demux.poll_event() {
                tracks += usize::from(matches!(ev, DemuxEvent::TrackAdded(_)));
            }
            (walks, tracks)
        };
        // Never completes: one independent frame, then dependents forever.
        let mut endless = real.clone();
        for n in 0..40 {
            endless.extend(eac3_dependent_frame_sized(n, 2048));
        }
        let (walks, _) = run(&endless);
        assert!(
            walks < 4096 + 256,
            "{walks} full window walks for {} one-byte PES",
            endless.len()
        );
        // Completes: the next access unit's independent frame arrives. The
        // window passes the gate (> 4096 bytes) and the track still resolves.
        let mut complete = real.clone();
        for n in 0..8 {
            complete.extend(eac3_dependent_frame_sized(n, 2048));
        }
        complete.extend_from_slice(&real);
        complete.extend(eac3_dependent_frame_sized(9, 2048));
        let (walks, tracks) = run(&complete);
        assert!(walks > 4096, "the gate was exercised: {walks}");
        assert_eq!(tracks, 1, "the track resolves under the gate");
    }

    /// Round-4 audit 2: `probe_walked_len` describes the held window, so it must
    /// never exceed the held tail (a stale length above ~58 KiB made the gate
    /// demand growth past the 64 KiB tail cap, so the window was never
    /// re-walked in full). One-byte PES, past `EAC3_PROBE_FULL_WALKS`, checked
    /// after every TS packet.
    #[test]
    fn eac3_walked_len_follows_the_held_tail() {
        let real = {
            let path = test_fixtures::path("ts/dolby/eac3.ts");
            let ts = std::fs::read(path).expect("committed Dolby E-AC-3 capture");
            let media = crate::collect::media_from_ts(&ts).expect("demux real E-AC-3");
            media.tracks[0].samples[0].data.to_vec()
        };
        let mut es = real;
        for n in 0..40 {
            es.extend(eac3_dependent_frame_sized(n, 2048));
        }
        let payloads: Vec<Vec<u8>> = es.chunks(1).map(<[u8]>::to_vec).collect();
        let ts = single_es_pes_ts(STREAM_TYPE_EAC3, &payloads);
        let mut demux = StreamingTsDemux::new(test_limits());
        let mut gated_with_tail = false;
        for chunk in ts.chunks(TS_PACKET_SIZE) {
            demux.feed(chunk).expect("valid timing");
            let Some(stream) = demux.streams.get(&ES_PID_UNDER_TEST) else {
                continue;
            };
            assert!(
                stream.probe_walked_len <= stream.probe_tail.len(),
                "walked_len {} outlived the held tail ({})",
                stream.probe_walked_len,
                stream.probe_tail.len()
            );
            gated_with_tail |=
                stream.probe_walks >= EAC3_PROBE_FULL_WALKS && !stream.probe_tail.is_empty();
        }
        assert!(gated_with_tail, "the gated branch was exercised");
    }

    /// r04-W51 review: an AAC track must NOT report a config change merely
    /// because the ADTS *frame length* varies.
    ///
    /// The first attempt compared the raw 7-byte ADTS header as the
    /// "config header", but that header carries the 13-bit
    /// `aac_frame_length` — different on every single frame — so nearly every
    /// AAC access unit raised `TrackUpdated` and told a consumer to rebuild
    /// its init segment thousands of times a stream.
    ///
    /// Real AAC bitstream, twice over. First: `fixtures/ts/aac-5-1-640k.ts`
    /// is a real 5.1 AAC-LC capture whose ADTS frame lengths vary (ffprobe:
    /// 742, 792, 763, 764, 767, 759 ...) and which must yield **zero**
    /// `TrackUpdated`. Second: its elementary stream re-headered with a
    /// different `channel_configuration` (5 instead of 6) and appended to the
    /// same PID, which must yield **exactly one** event carrying the new
    /// Table 1.19 count.
    #[test]
    fn aac_frame_length_variation_is_not_a_config_change() {
        let mut path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        path.push("..");
        path.push("fixtures");
        path.push("ts");
        path.push("aac-5-1-640k.ts");
        let source =
            std::fs::read(&path).unwrap_or_else(|e| panic!("read fixture {}: {e}", path.display()));

        let count_updates = |bytes: &[u8]| -> (usize, Vec<u16>) {
            let mut demux = StreamingTsDemux::new(test_limits());
            demux.feed(bytes).expect("valid timing");
            demux.finish().expect("valid timing");
            let mut n = 0usize;
            let mut channels = Vec::new();
            while let Some(event) = demux.poll_event() {
                if let DemuxEvent::TrackUpdated(spec) = event {
                    n += 1;
                    if let CodecConfig::Aac { channel_count, .. } = spec.config {
                        channels.push(channel_count);
                    }
                }
            }
            (n, channels)
        };

        let (updates, _) = count_updates(&source);
        assert_eq!(
            updates, 0,
            "a varying ADTS frame_length must not read as a config change; got {updates} TrackUpdated events on a real AAC capture"
        );

        // The fixture's own config, read from its recovered ASC rather than
        // assumed.

        let media = crate::collect::media_from_ts(&source).expect("demux aac fixture");
        let audio = media
            .tracks
            .iter()
            .find(|t| matches!(t.config(), CodecConfig::Aac { .. }))
            .expect("the fixture has an AAC track");
        assert!(!audio.samples.is_empty(), "fixture must carry AAC frames");
        let (sfi, seeded_channels) = match audio.config() {
            CodecConfig::Aac {
                esds,
                channel_count,
                ..
            } => {
                let dsi = esds
                    .es_descriptor
                    .decoder_config
                    .as_ref()
                    .and_then(|dc| dc.decoder_specific_info.as_ref())
                    .expect("AAC esds carries a DecoderSpecificInfo");
                let asc = AudioSpecificConfig::parse(&dsi.data).expect("parse ASC");
                (asc.sampling_frequency_index().raw(), *channel_count)
            }
            _ => unreachable!(),
        };
        /// Table 1.19 configuration 6 is 5.1 (six channels) — what a real
        /// 5.1 capture must report (r04-W51).
        const SEEDED_CHANNELS: u16 = 6;
        assert_eq!(
            seeded_channels, SEEDED_CHANNELS,
            "the fixture is a real 5.1 capture, so its config is Table 1.19 configuration 6"
        );
        /// The rebuilt stream's `channel_configuration`: 5 = five channels,
        /// deliberately different from the fixture's own 5.1.
        const CONFIG_REBUILT: u8 = 5;

        const PES_PAYLOAD_BYTES: usize = 1800;
        let aac_pid = audio
            .spec
            .source_pid
            .expect("a TS-demuxed track carries its source PID");
        let mut input = source.clone();
        let mut cc = 0u8;
        let mut buf: Vec<u8> = Vec::new();
        let flush = |buf: &mut Vec<u8>, cc: &mut u8, input: &mut Vec<u8>| {
            if buf.is_empty() {
                return;
            }
            let pes = pes_packet(ES_STREAM_ID_AUDIO, 0, None, buf);
            let packets = pes_packets(aac_pid, *cc, &pes);
            *cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
            input.extend_from_slice(&packets);
            buf.clear();
        };
        // Whole frames per PES payload, as a real muxer packs them.
        for sample in &audio.samples {
            let frame_len = (ADTS_HEADER_SIZE + sample.data.len()) as u16;
            let hdr =
                broadcast_bitstream::aac_asc::build_adts_header(1, sfi, CONFIG_REBUILT, frame_len);
            if buf.len() + frame_len as usize > PES_PAYLOAD_BYTES {
                flush(&mut buf, &mut cc, &mut input);
            }
            buf.extend_from_slice(&hdr);
            buf.extend_from_slice(&sample.data);
        }
        flush(&mut buf, &mut cc, &mut input);

        let (updates, channels) = count_updates(&input);
        assert_eq!(
            updates, 1,
            "a real channel_configuration change must raise exactly one TrackUpdated, got {updates} (channels: {channels:?})"
        );
        assert_eq!(
            channels,
            vec![5],
            "the event must carry the new Table 1.19 count"
        );
    }

    /// r04-W47: the codec-config probes must scan only the *newest* access
    /// unit, so the byte-probe work a never-resolving PID costs stays
    /// proportional to the input length, not to its square.
    ///
    /// A PID whose config never resolves (here: an AAC PID whose ADTS frames
    /// claim `sampling_frequency_index` 13, which [`sfi_to_hz`] rejects, so
    /// [`finalize_probe`] never returns a config) accumulates every access
    /// unit into its backlog while probing. Before the fix each new access
    /// unit re-walked the whole backlog with [`find_adts_sync`], whose
    /// byte-by-byte sync scan is counted by the frame walk at each of its own
    /// scan site -- measured, not re-derived in the test. Each access unit
    /// here is one 1400-byte ADTS frame carrying no second syncword, so a
    /// scan of one access unit stops at its very first probe, while the
    /// pre-fix shape re-probed every earlier access unit on every push.
    #[test]
    fn probe_sync_scan_work_is_linear_in_the_input_not_quadratic() {
        use broadcast_bitstream::aac_asc::build_adts_header;

        /// `sampling_frequency_index` 13 (reserved) -- `sfi_to_hz` returns
        /// `None`, so the AAC probe can never finalize.
        const REJECTED_SFI: u8 = 13;
        /// Frame body bytes after the 7-byte ADTS header.
        const FRAME_BODY: usize = 1400;
        /// ADTS frames per PES access unit.
        const FRAMES_PER_AU: usize = 3;
        /// Access units fed -- chosen so the backlog stays under
        /// [`TsDemuxLimits::max_probe_backlog_bytes`] (500 × 3 × 1407 B ≈ 2.1 MiB) while the
        /// quadratic shape's total probe count still grows like
        /// `frames^2` (≈ 2.25 × 10^6), orders past the linear bound.
        const ACCESS_UNITS: usize = 500;

        let frame_len = (ADTS_HEADER_SIZE + FRAME_BODY) as u16;
        let mut frame = alloc::vec![0u8; frame_len as usize];
        frame[..ADTS_HEADER_SIZE].copy_from_slice(&build_adts_header(
            1,
            REJECTED_SFI,
            2,
            frame_len,
        ));
        let mut au = Vec::with_capacity(frame.len() * FRAMES_PER_AU);
        for _ in 0..FRAMES_PER_AU {
            au.extend_from_slice(&frame);
        }

        let mut input = Vec::new();
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
            input.extend_from_slice(&null_packet());
        }
        input.extend_from_slice(&psi_section_packets(
            PAT_PID_UNDER_TEST,
            0,
            TABLE_ID_PAT,
            &pat_body(),
        ));
        input.extend_from_slice(&psi_section_packets(
            PMT_PID_UNDER_TEST,
            0,
            TABLE_ID_PMT,
            &pmt_body(ES_PID_UNDER_TEST, STREAM_TYPE_AAC_ADTS),
        ));
        // One PES packet per access unit; CC runs continuously over the
        // whole elementary stream (each `pes_packets` call increments from
        // the value it is given).
        let mut cc = 0u8;
        for i in 0..ACCESS_UNITS {
            let pes = pes_packet(ES_STREAM_ID_AUDIO, i as i64 * 1024, None, &au);
            let packets = pes_packets(ES_PID_UNDER_TEST, cc, &pes);
            cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
            input.extend_from_slice(&packets);
        }

        let before = sync_probes();
        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&input).expect("valid timing");
        demux.finish().expect("valid timing");
        let probes = sync_probes() - before;

        // The PID must genuinely still be probing when the input ends, so this
        // measures a never-resolving probe rather than a resolved one.
        assert!(
            matches!(
                demux
                    .streams
                    .get(&ES_PID_UNDER_TEST)
                    .and_then(|s| s.track.as_ref()),
                Some(TrackState::Probing { .. })
            ),
            "the reserved-SFI AAC PID must never resolve its config, so it stays Probing"
        );
        // Bound: per access unit, exactly one probe pass and one sync scan —
        // and the scan returns at its very first probe, because the syncword is
        // at offset 0. The total is therefore exactly twice the number of access
        // units however long each one is. Re-derived from the fixture's own
        // shape, not from the demux's internals; a backlog rescan would instead
        // be ACCESS_UNITS^2/2 = 125 000.
        let expected = ACCESS_UNITS as u64 * 2;
        assert_eq!(
            probes, expected,
            "the AAC probe must scan only the newest access unit              ({ACCESS_UNITS} accesses => {expected} probes: one pass + one              sync scan each); {probes} recorded"
        );
    }

    /// The same linearity bound for the two probes that walk the access unit
    /// rather than scanning for a syncword — H.264 (a NAL walk) and MPEG audio
    /// (a header scan counted by the frame walk) — so all three probe
    /// families are covered, not just ADTS (r04-W47 review).
    ///
    /// A never-resolving PID of each kind is built from real elementary-stream
    /// bytes and flood-fed access units. The total *probe passes* must stay
    /// proportional to the number of access units, never their sum of lengths.
    #[test]
    fn video_and_mpeg_audio_probe_work_is_linear_in_the_input() {
        /// Access units fed; comfortably more than one, so a linear bound and a
        /// quadratic one differ by orders of magnitude.
        const ACCESS_UNITS: u32 = 400;
        /// Bytes per access unit — large enough that re-walking an accumulated
        /// backlog would be unmistakable.
        const AU_BYTES: usize = 1024;

        // Real H.264 parameter sets, but deliberately *not* a decodable SPS, so
        // the H.264 probe never finalizes: take a real SPS and truncate it.
        let (sps, pps, _) = real_avc_parameter_sets();
        let broken_sps = &sps[..sps.len().min(3)];

        for (stream_type, au) in [
            // H.264: SPS and PPS present but the SPS is unusable, so
            // `decode_avc_sps` never yields a geometry and the probe stays
            // unresolved forever.
            (
                STREAM_TYPE_AVC,
                annexb_au(&[broken_sps, &pps, &[0x41u8; 8]]),
            ),
            // MPEG-1 audio: bytes that never form a valid frame header (a
            // syncword followed by a reserved bit-rate index), so the probe
            // scans the whole access unit and still never resolves.
            (
                STREAM_TYPE_MPEG1_AUDIO,
                // No syncword anywhere in the access unit.
                alloc::vec![0xE0u8; AU_BYTES],
            ),
        ] {
            let mut au = au;
            au.resize(AU_BYTES, 0x33);

            let mut input = Vec::new();
            for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
                input.extend_from_slice(&null_packet());
            }
            input.extend_from_slice(&psi_section_packets(
                PAT_PID_UNDER_TEST,
                0,
                TABLE_ID_PAT,
                &pat_body(),
            ));
            input.extend_from_slice(&psi_section_packets(
                PMT_PID_UNDER_TEST,
                0,
                TABLE_ID_PMT,
                &pmt_body(ES_PID_UNDER_TEST, stream_type),
            ));
            let mut cc = 0u8;
            for i in 0..ACCESS_UNITS {
                let pes = pes_packet(ES_STREAM_ID_AUDIO, i as i64 * 1024, None, &au);
                let packets = pes_packets(ES_PID_UNDER_TEST, cc, &pes);
                cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
                input.extend_from_slice(&packets);
            }

            let before = sync_probes();
            let mut demux = StreamingTsDemux::new(test_limits());
            demux.feed(&input).expect("valid timing");
            demux.finish().expect("valid timing");
            let probes = sync_probes() - before;

            assert!(
                matches!(
                    demux
                        .streams
                        .get(&ES_PID_UNDER_TEST)
                        .and_then(|s| s.track.as_ref()),
                    Some(TrackState::Probing { .. }) | Some(TrackState::Abandoned)
                ),
                "stream_type {stream_type:#04X} must never resolve its config"
            );
            // Exactly one probe pass per access unit for the H.264 probe,
            // whose NAL walk has no byte-by-byte sync scanner of its own — an
            // exact equality, which is the strongest statement the counter can
            // make and cannot be satisfied by a rescan. The MPEG-audio probe
            // *does* scan, so it costs one pass plus up to one probe per byte
            // of the single access unit it examined; its bound stays an
            // inequality (ACCESS_UNITS² / 2 would be ~80 000).
            if stream_type == STREAM_TYPE_AVC {
                assert_eq!(
                    probes, ACCESS_UNITS as u64,
                    "the H.264 probe must make exactly one pass per access                      unit, never a backlog rescan: {probes} probes over                      {ACCESS_UNITS} access units"
                );
            } else {
                // An audio probe walks at most its own access unit plus the
                // bounded boundary tail, each byte at most twice: once in the
                // probe's own walk and (test builds) once more for the sync
                // the probe uses to re-read a frame's header. A backlog rescan
                // by contrast costs ~ACCESS_UNITS²/2.
                let bound = ACCESS_UNITS as u64
                    * 2
                    * (1 + AU_BYTES as u64 + AUDIO_PROBE_BOUNDARY_BYTES as u64);
                assert!(
                    probes <= bound,
                    "stream_type {stream_type:#04X}: {probes} probes over                      {ACCESS_UNITS} access units of {AU_BYTES} bytes — bound is                      {bound}; a quadratic rescan is ~{}",
                    (ACCESS_UNITS as u64).pow(2) / 2
                );
            }
        }
    }

    // ── r04-W51 review: parameter-set tracking, not a one-AU snapshot ───────

    /// Build a TS carrying one AVC PID whose access units are exactly the
    /// `aus` given, each in its own PES packet, preceded by a PAT/PMT and the
    /// resync bootstrap. Returns the bytes and the PID used.
    fn avc_ts_over(aus: &[Vec<u8>]) -> Vec<u8> {
        let mut cc = 0u8;
        let mut input = Vec::new();
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
            input.extend_from_slice(&null_packet());
        }
        input.extend_from_slice(&psi_section_packets(
            PAT_PID_UNDER_TEST,
            0,
            TABLE_ID_PAT,
            &pat_body(),
        ));
        input.extend_from_slice(&psi_section_packets(
            PMT_PID_UNDER_TEST,
            0,
            TABLE_ID_PMT,
            &pmt_body(ES_PID_UNDER_TEST, STREAM_TYPE_AVC),
        ));
        for (i, au) in aus.iter().enumerate() {
            let pes = pes_packet(
                ES_STREAM_ID_VIDEO,
                i as i64 * 3600,
                Some(i as i64 * 3600),
                au,
            );
            let packets = pes_packets(ES_PID_UNDER_TEST, cc, &pes);
            cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
            input.extend_from_slice(&packets);
        }
        input
    }

    /// The `TrackUpdated` width a TS produces, if any.
    fn updated_avc_width(bytes: &[u8]) -> Option<u16> {
        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(bytes).expect("valid timing");
        demux.finish().expect("valid timing");
        std::iter::from_fn(|| demux.poll_event()).find_map(|e| match e {
            DemuxEvent::TrackUpdated(spec) => match spec.config {
                CodecConfig::Avc { width, .. } => Some(width),
                _ => None,
            },
            _ => None,
        })
    }

    /// A two-program multiplex where **program A**'s PCR PID signals a
    /// time-base discontinuity. Program B's timeline must be completely
    /// untouched: §2.4.3.5 scopes the indicator to "the associated program"
    /// (the one whose PCR_PID carries it), so a rebase that reached every
    /// stream in the demux would corrupt an unrelated service (r04-W50
    /// review — the first attempt marked every stream across every program).
    #[test]
    fn signalled_discontinuity_is_scoped_to_the_signalling_program() {
        /// Program A: PMT PID, ES PIDs (the first is also its PCR PID),
        /// program_number.
        const A_PMT: Pid = Pid::from_const(0x1000);
        const A_ES: Pid = Pid::from_const(0x1100);
        /// Program A's second elementary stream (audio).
        const A_ES2: Pid = Pid::from_const(0x1101);
        /// Program B: likewise.
        const B_PMT: Pid = Pid::from_const(0x1001);
        const B_ES: Pid = Pid::from_const(0x1200);
        /// Program numbers for the two PAT entries.
        const A_PROGRAM: u16 = 1;
        const B_PROGRAM: u16 = 2;
        /// Frame period, 90 kHz ticks (25 fps).
        const FRAME_PERIOD: i64 = 3600;
        /// Frames per base, per program.
        const FRAMES: i64 = 8;
        /// Program A's second base — well *below* its first, so it needs a lift.
        const A_BASE_B: i64 = 40_000;
        /// Both programs' first base.
        const BASE_A: i64 = 900_000;

        let annexb = real_annexb_frames();

        let mut cc = 0u8;
        let mut input = Vec::new();
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
            input.extend_from_slice(&null_packet());
        }
        // One PAT listing both programs.
        let mut pat = Vec::new();
        for (program, pmt_pid) in [(A_PROGRAM, A_PMT), (B_PROGRAM, B_PMT)] {
            pat.extend_from_slice(&program.to_be_bytes());
            pat.extend_from_slice(&(0xE000 | pmt_pid.value()).to_be_bytes());
        }
        input.extend_from_slice(&psi_section_packets_for(
            PAT_PID_UNDER_TEST,
            0,
            TABLE_ID_PAT,
            0,
            &pat,
        ));
        // Program A carries *two* elementary streams (video + audio) and the
        // video PID is its PCR_PID: both must be rebased by A's discontinuity,
        // while program B's single stream is untouched (r04-W50 review).
        input.extend_from_slice(&psi_section_packets_for(
            A_PMT,
            0,
            TABLE_ID_PMT,
            A_PROGRAM,
            &pmt_body_two_es_with_pcr_pid(A_ES, STREAM_TYPE_AVC, A_ES2, STREAM_TYPE_AVC, A_ES),
        ));
        input.extend_from_slice(&psi_section_packets_for(
            B_PMT,
            0,
            TABLE_ID_PMT,
            B_PROGRAM,
            &pmt_body_with_pcr_pid(B_ES, STREAM_TYPE_AVC, B_ES),
        ));
        let push_au = |input: &mut Vec<u8>, cc: &mut u8, pid: Pid, au: &[u8], dts: i64| {
            let wire = dts.rem_euclid(1i64 << 33) as u64;
            let pes = pes_packet(ES_STREAM_ID_VIDEO, wire as i64, Some(wire as i64), au);
            let packets = pes_packets(pid, *cc, &pes);
            *cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
            input.extend_from_slice(&packets);
        };

        // Program A: base 1, then a signalled discontinuity on its PCR PID,
        // then base 2 (below base 1).
        for i in 0..FRAMES {
            let au = annexb[(i as usize) % annexb.len()].clone();
            push_au(&mut input, &mut cc, A_ES, &au, BASE_A + i * FRAME_PERIOD);
        }
        {
            let mut pkt = [0xFFu8; TS_PACKET_SIZE];
            pkt[0] = 0x47;
            pkt[1] = (A_ES.value() >> 8) as u8 & PID_HI_MASK;
            pkt[2] = (A_ES.value() & 0xFF) as u8;
            pkt[3] = 0x20 | (cc & 0x0F); // AFC=10: adaptation field only
            pkt[4] = 8;
            pkt[5] = 0x80; // discontinuity_indicator
            input.extend_from_slice(&pkt);
            cc = cc.wrapping_add(1);
        }
        for i in 0..FRAMES {
            let au = annexb[(i as usize) % annexb.len()].clone();
            push_au(&mut input, &mut cc, A_ES, &au, A_BASE_B + i * FRAME_PERIOD);
        }
        // Program A's *second* elementary stream: its own timeline with the
        // same base change, so the rebase must reach every stream of the
        // program, not just the PID that carried the indicator.
        for i in 0..FRAMES * 2 {
            let au = annexb[(i as usize) % annexb.len()].clone();
            let dts = if i < FRAMES {
                BASE_A + i * FRAME_PERIOD
            } else {
                A_BASE_B + (i - FRAMES) * FRAME_PERIOD
            };
            push_au(&mut input, &mut cc, A_ES2, &au, dts);
        }
        // Program B: one base, no discontinuity at all.
        for i in 0..FRAMES * 2 {
            let au = annexb[(i as usize) % annexb.len()].clone();
            push_au(&mut input, &mut cc, B_ES, &au, BASE_A + i * FRAME_PERIOD);
        }

        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&input).expect("valid timing");
        demux.finish().expect("valid timing");
        let events: Vec<DemuxEvent> = std::iter::from_fn(|| demux.poll_event()).collect();
        let ids: BTreeMap<TrackId, Pid> = events
            .iter()
            .filter_map(|e| match e {
                DemuxEvent::TrackAdded(spec) => spec.source_pid.map(|pid| (spec.track_id, pid)),
                _ => None,
            })
            .collect();
        let mut samples_by_pid: BTreeMap<Pid, Vec<i64>> = BTreeMap::new();
        for event in &events {
            if let DemuxEvent::Sample { track_id, sample } = event
                && let Some(pid) = ids.get(track_id)
                && let Some(dts) = sample.timing.and_then(|t| t.dts())
            {
                samples_by_pid
                    .entry(Pid::try_new((*pid).value()).expect("pid fits the 13-bit field"))
                    .or_default()
                    .push(dts);
            }
        }
        let a_dts = samples_by_pid
            .get(&A_ES)
            .cloned()
            .expect("program A's video PID must deliver samples");
        let b_dts = samples_by_pid
            .get(&B_ES)
            .cloned()
            .expect("program B must deliver samples");

        assert!(
            b_dts.len() >= FRAMES as usize,
            "program B must deliver its samples, got {}",
            b_dts.len()
        );
        // Program B's timeline must be exactly what it would be without any
        // discontinuity: the declared base, advancing by one frame period.
        let expected: Vec<i64> = (0..FRAMES * 2).map(|i| BASE_A + i * FRAME_PERIOD).collect();
        let got: Vec<i64> = b_dts.iter().copied().take(expected.len()).collect();
        assert_eq!(
            got, expected,
            "program B's dts must be untouched by program A's signalled              discontinuity"
        );
        // And program A did get rebased — on *both* of its elementary streams,
        // so the test is not vacuous and the scope is not accidentally
        // narrowed to the PID that happened to carry the indicator.
        let a_steps: Vec<i64> = a_dts.windows(2).map(|w| w[1] - w[0]).collect();
        assert!(
            !a_steps.is_empty() && a_steps.iter().all(|&d| d > 0),
            "program A's video timeline must be strictly increasing across its              discontinuity: {a_dts:?}"
        );
        let a2 = samples_by_pid
            .get(&A_ES2)
            .expect("program A's second elementary stream must deliver samples");
        let a2_steps: Vec<i64> = a2.windows(2).map(|w| w[1] - w[0]).collect();
        assert!(
            !a2_steps.is_empty() && a2_steps.iter().all(|&d| d > 0),
            "program A's *second* PID must be rebased by the discontinuity on              its PCR_PID too: {a2:?}"
        );
    }

    /// A signalled splice lifts every stream of the program by one common
    /// offset, so the new time base's own A/V skew survives it: lifting each PID
    /// independently to "last emitted + one period" erased whatever skew the new
    /// base carried and replaced it with the old base's.
    #[test]
    fn splice_lift_is_common_to_the_program_so_new_base_av_skew_survives() {
        const PMT: Pid = Pid::from_const(0x1000);
        const ES1: Pid = Pid::from_const(0x1100);
        const ES2: Pid = Pid::from_const(0x1101);
        const PROGRAM: u16 = 1;
        const FRAME_PERIOD: i64 = 3600;
        const FRAMES: i64 = 8;
        const BASE_A: i64 = 900_000;
        const BASE_B: i64 = 40_000;
        /// The second stream's offset from the first within the new base, and
        /// zero within the old one.
        const NEW_BASE_SKEW: i64 = 1800;

        let annexb = real_annexb_frames();
        let mut cc = 0u8;
        let mut input = Vec::new();
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
            input.extend_from_slice(&null_packet());
        }
        let mut pat = Vec::new();
        pat.extend_from_slice(&PROGRAM.to_be_bytes());
        pat.extend_from_slice(&(0xE000 | PMT.value()).to_be_bytes());
        input.extend_from_slice(&psi_section_packets_for(
            PAT_PID_UNDER_TEST,
            0,
            TABLE_ID_PAT,
            0,
            &pat,
        ));
        input.extend_from_slice(&psi_section_packets_for(
            PMT,
            0,
            TABLE_ID_PMT,
            PROGRAM,
            &pmt_body_two_es_with_pcr_pid(ES1, STREAM_TYPE_AVC, ES2, STREAM_TYPE_AVC, ES1),
        ));
        let push_au = |input: &mut Vec<u8>, cc: &mut u8, pid: Pid, au: &[u8], dts: i64| {
            let pes = pes_packet(ES_STREAM_ID_VIDEO, dts, Some(dts), au);
            let packets = pes_packets(pid, *cc, &pes);
            *cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
            input.extend_from_slice(&packets);
        };

        let mut cc2 = 0u8;
        for i in 0..FRAMES {
            let au = annexb[(i as usize) % annexb.len()].clone();
            push_au(&mut input, &mut cc, ES1, &au, BASE_A + i * FRAME_PERIOD);
            push_au(&mut input, &mut cc2, ES2, &au, BASE_A + i * FRAME_PERIOD);
        }
        let mut pkt = [0xFFu8; TS_PACKET_SIZE];
        pkt[0] = 0x47;
        pkt[1] = (ES1.value() >> 8) as u8 & PID_HI_MASK;
        pkt[2] = (ES1.value() & 0xFF) as u8;
        pkt[3] = 0x20 | (cc & 0x0F);
        pkt[4] = 8;
        pkt[5] = 0x80;
        input.extend_from_slice(&pkt);
        cc = cc.wrapping_add(1);
        for i in 0..FRAMES {
            let au = annexb[(i as usize) % annexb.len()].clone();
            push_au(&mut input, &mut cc, ES1, &au, BASE_B + i * FRAME_PERIOD);
        }
        for i in 0..FRAMES {
            let au = annexb[(i as usize) % annexb.len()].clone();
            push_au(
                &mut input,
                &mut cc2,
                ES2,
                &au,
                BASE_B + NEW_BASE_SKEW + i * FRAME_PERIOD,
            );
        }

        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&input).expect("valid timing");
        demux.finish().expect("valid timing");
        let events: Vec<DemuxEvent> = std::iter::from_fn(|| demux.poll_event()).collect();
        let ids: BTreeMap<TrackId, Pid> = events
            .iter()
            .filter_map(|e| match e {
                DemuxEvent::TrackAdded(spec) => spec.source_pid.map(|pid| (spec.track_id, pid)),
                _ => None,
            })
            .collect();
        let mut by_pid: BTreeMap<Pid, Vec<i64>> = BTreeMap::new();
        for event in &events {
            if let DemuxEvent::Sample { track_id, sample } = event
                && let Some(pid) = ids.get(track_id)
                && let Some(dts) = sample.timing.and_then(|t| t.dts())
            {
                by_pid.entry(*pid).or_default().push(dts);
            }
        }
        let first = by_pid.get(&ES1).expect("ES1 samples");
        let second = by_pid.get(&ES2).expect("ES2 samples");
        let n = FRAMES as usize;
        assert!(first.len() > n && second.len() > n, "{first:?} {second:?}");
        assert!(second.windows(2).all(|w| w[1] > w[0]), "{second:?}");
        assert_eq!(
            second[n] - first[n],
            NEW_BASE_SKEW,
            "the new base's A/V skew must survive the splice: ES1 {first:?} ES2 {second:?}"
        );
    }

    /// The splice offset belongs to the programme's clock, so a stream whose
    /// first stamp arrives after the discontinuity takes it too: its skew to
    /// its siblings is the one the new base carries.
    #[test]
    fn a_stream_first_stamped_after_a_splice_takes_the_programmes_lift() {
        const PMT: Pid = Pid::from_const(0x1000);
        const ES1: Pid = Pid::from_const(0x1100);
        const ES2: Pid = Pid::from_const(0x1101);
        const PROGRAM: u16 = 1;
        const FRAME_PERIOD: i64 = 3600;
        const FRAMES: i64 = 8;
        const BASE_A: i64 = 900_000;
        const BASE_B: i64 = 40_000;
        const NEW_BASE_SKEW: i64 = 1800;

        let annexb = real_annexb_frames();
        let mut cc = 0u8;
        let mut input = Vec::new();
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
            input.extend_from_slice(&null_packet());
        }
        let mut pat = Vec::new();
        pat.extend_from_slice(&PROGRAM.to_be_bytes());
        pat.extend_from_slice(&(0xE000 | PMT.value()).to_be_bytes());
        input.extend_from_slice(&psi_section_packets_for(
            PAT_PID_UNDER_TEST,
            0,
            TABLE_ID_PAT,
            0,
            &pat,
        ));
        input.extend_from_slice(&psi_section_packets_for(
            PMT,
            0,
            TABLE_ID_PMT,
            PROGRAM,
            &pmt_body_two_es_with_pcr_pid(ES1, STREAM_TYPE_AVC, ES2, STREAM_TYPE_AVC, ES1),
        ));
        let push_au = |input: &mut Vec<u8>, cc: &mut u8, pid: Pid, au: &[u8], dts: i64| {
            let pes = pes_packet(ES_STREAM_ID_VIDEO, dts, Some(dts), au);
            let packets = pes_packets(pid, *cc, &pes);
            *cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
            input.extend_from_slice(&packets);
        };
        for i in 0..FRAMES {
            let au = annexb[(i as usize) % annexb.len()].clone();
            push_au(&mut input, &mut cc, ES1, &au, BASE_A + i * FRAME_PERIOD);
        }
        let mut pkt = [0xFFu8; TS_PACKET_SIZE];
        pkt[0] = 0x47;
        pkt[1] = (ES1.value() >> 8) as u8 & PID_HI_MASK;
        pkt[2] = (ES1.value() & 0xFF) as u8;
        pkt[3] = 0x20 | (cc & 0x0F);
        pkt[4] = 8;
        pkt[5] = 0x80;
        input.extend_from_slice(&pkt);
        cc = cc.wrapping_add(1);
        for i in 0..FRAMES {
            let au = annexb[(i as usize) % annexb.len()].clone();
            push_au(&mut input, &mut cc, ES1, &au, BASE_B + i * FRAME_PERIOD);
        }
        let mut cc2 = 0u8;
        for i in 0..FRAMES {
            let au = annexb[(i as usize) % annexb.len()].clone();
            push_au(
                &mut input,
                &mut cc2,
                ES2,
                &au,
                BASE_B + NEW_BASE_SKEW + i * FRAME_PERIOD,
            );
        }

        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&input).expect("valid timing");
        demux.finish().expect("valid timing");
        let events: Vec<DemuxEvent> = std::iter::from_fn(|| demux.poll_event()).collect();
        let ids: BTreeMap<TrackId, Pid> = events
            .iter()
            .filter_map(|e| match e {
                DemuxEvent::TrackAdded(spec) => spec.source_pid.map(|pid| (spec.track_id, pid)),
                _ => None,
            })
            .collect();
        let mut by_pid: BTreeMap<Pid, Vec<i64>> = BTreeMap::new();
        for event in &events {
            if let DemuxEvent::Sample { track_id, sample } = event
                && let Some(pid) = ids.get(track_id)
                && let Some(dts) = sample.timing.and_then(|t| t.dts())
            {
                by_pid.entry(*pid).or_default().push(dts);
            }
        }
        let first = by_pid.get(&ES1).expect("ES1 samples");
        let late = by_pid.get(&ES2).expect("ES2 samples");
        let n = FRAMES as usize;
        assert!(first.len() > n && !late.is_empty(), "{first:?} {late:?}");
        assert_eq!(
            late[0] - first[n],
            NEW_BASE_SKEW,
            "a stream stamped after the splice keeps the new base's skew: ES1 {first:?} ES2 {late:?}"
        );
    }

    /// Real Annex-B H.264 access units from the committed `h264-aac.ts`
    /// capture: the first sample carries the SPS/PPS, so a track resolves on
    /// the first one fed. Reused by every test that needs a decodable video
    /// elementary stream without hand-rolling one.
    fn real_annexb_frames() -> Vec<Vec<u8>> {
        let mut path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        path.push("..");
        path.push("fixtures");
        path.push("ts");
        path.push("h264-aac.ts");
        let source =
            std::fs::read(&path).unwrap_or_else(|e| panic!("read fixture {}: {e}", path.display()));
        let media = crate::collect::media_from_ts(&source).expect("demux h264-aac.ts");
        let video = media
            .tracks
            .iter()
            .find(|t| matches!(t.config(), CodecConfig::Avc { .. }))
            .expect("h264-aac.ts has an AVC track");
        video
            .samples
            .iter()
            .map(|sample| {
                let mut au = Vec::new();
                for nal in broadcast_bitstream::annexb::iter_length_prefixed_nals(&sample.data)
                    .expect("TsMuxStage writes valid NAL prefixes")
                {
                    au.extend_from_slice(&[0x00, 0x00, 0x00, 0x01]);
                    au.extend_from_slice(nal);
                }
                au
            })
            .collect()
    }

    /// A backward discontinuity with a **jittered** cadence. The earlier
    /// attempt decided "old base vs new base" by exact equality
    /// (`shortfall == 0`), which cadence jitter breaks: at 23.976 fps the frame
    /// period alternates 3754/3753 ticks (90000/23.976 = 3753.75), so the old
    /// base's last access unit lands a tick early or late and consumes the
    /// `pending_rebase` flag — leaving the real new-base unit unrebase
    /// (r04-W50 review). A backward move is the signal instead, because the old
    /// base cannot produce one.
    ///
    /// The timeline fed in is the *real* alternating cadence, not a synthetic
    /// constant: that is the whole point, since a constant cadence cannot
    /// reproduce the defect.
    #[test]
    fn jittered_cadence_backward_discontinuity_rebases() {
        /// 23.976 fps at 90 kHz: 3753.75 ticks, emitted as 3754/3753 —
        /// exactly what a real encoder hands out.
        const PERIODS: [i64; 2] = [3754, 3753];
        /// First time base.
        const BASE_A: i64 = 900_000;
        /// Second base: **below** the first, the ordinary splice shape.
        const BASE_B: i64 = 120_000;
        /// Access units per base — enough for the jitter to bite.
        const FRAMES: i64 = 30;

        let annexb = real_annexb_frames();
        let mut cc = 0u8;
        let mut input = Vec::new();
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
            input.extend_from_slice(&null_packet());
        }
        input.extend_from_slice(&psi_section_packets(
            PAT_PID_UNDER_TEST,
            0,
            TABLE_ID_PAT,
            &pat_body(),
        ));
        input.extend_from_slice(&psi_section_packets(
            PMT_PID_UNDER_TEST,
            0,
            TABLE_ID_PMT,
            // The ES PID is the program's PCR_PID, so the indicator is carried
            // where §2.4.3.5 requires.
            &pmt_body_with_pcr_pid(ES_PID_UNDER_TEST, STREAM_TYPE_AVC, ES_PID_UNDER_TEST),
        ));

        let push = |input: &mut Vec<u8>, cc: &mut u8, au: &[u8], dts: i64| {
            let wire = dts.rem_euclid(1i64 << 33);
            let pes = pes_packet(ES_STREAM_ID_VIDEO, wire, Some(wire), au);
            let packets = pes_packets(ES_PID_UNDER_TEST, *cc, &pes);
            *cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
            input.extend_from_slice(&packets);
        };

        let mut dts = BASE_A;
        for i in 0..FRAMES * 2 {
            if i == FRAMES {
                let mut pkt = [0xFFu8; TS_PACKET_SIZE];
                pkt[0] = 0x47;
                pkt[1] = (ES_PID_UNDER_TEST.value() >> 8) as u8 & PID_HI_MASK;
                pkt[2] = (ES_PID_UNDER_TEST.value() & 0xFF) as u8;
                pkt[3] = 0x20 | (cc & 0x0F);
                pkt[4] = 8;
                pkt[5] = 0x80; // discontinuity_indicator
                input.extend_from_slice(&pkt);
                cc = cc.wrapping_add(1);
                dts = BASE_B;
            }
            let au = annexb[(i as usize) % annexb.len()].clone();
            push(&mut input, &mut cc, &au, dts);
            dts += PERIODS[(i as usize) % PERIODS.len()];
        }

        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&input).expect("valid timing");
        demux.finish().expect("valid timing");
        let events: Vec<DemuxEvent> = std::iter::from_fn(|| demux.poll_event()).collect();
        let got: Vec<i64> = events
            .iter()
            .filter_map(|e| match e {
                DemuxEvent::Sample { sample, .. } => sample.timing.and_then(|t| t.dts()),
                _ => None,
            })
            .collect();
        assert!(
            got.len() >= FRAMES as usize,
            "expected the access units of both bases, got {}",
            got.len()
        );
        let steps: Vec<i64> = got.windows(2).map(|w| w[1] - w[0]).collect();
        assert!(
            steps.iter().all(|&d| d > 0),
            "dts must be strictly increasing across a jittered discontinuity;              dts={got:?}"
        );
        // The seam continues the cadence: one nominal period, within the
        // jitter the input itself carries.
        let seam = steps
            .iter()
            .copied()
            .filter(|&d| d > PERIODS[1])
            .max()
            .unwrap_or(0);
        assert!(
            seam <= PERIODS[0] + 1,
            "the seam must continue the cadence (one period), not jump:              largest step {seam}, steps={steps:?}"
        );
        let repair: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                DemuxEvent::Damage(d) if d.kind() == DamageKind::TimelineRepaired => {
                    d.location().media_time()
                }
                _ => None,
            })
            .collect();
        assert_eq!(repair.len(), 1, "one lifted seam, one report: {repair:?}");
        let applied = repair[0].end() - repair[0].start();
        assert!(
            applied > 0 && applied <= PERIODS[0] + 1,
            "the report states the step from the last emitted dts to the seam's first, \
             one period forward, not the lift ({}): {applied}",
            BASE_A - BASE_B
        );
    }

    /// An 8-second forward splice must **not** become the frame period. The
    /// first estimator accepted any step up to ten seconds, so a splice sat
    /// inside the window and was then used as the constant period for every
    /// unstamped access unit after it — stretching them all out by 8 seconds
    /// (r04-W48/W50 review). The window is now a median of the last few steps
    /// and its ceiling is one second.
    #[test]
    fn an_eight_second_splice_does_not_become_the_frame_period() {
        /// Frame period, 90 kHz ticks (25 fps).
        const FRAME_PERIOD: i64 = 3600;
        /// A splice far longer than any real frame period, and longer than the
        /// one-second ceiling.
        const SPLICE: i64 = 8 * 90_000;
        /// Stamped frames before the splice.
        const STAMPED: i64 = 8;
        /// Forced frame-rate PES packets after the splice — the frames whose
        /// duration the interpolator would stretch if the splice were adopted.
        const UNSTAMPED: usize = 4;

        let annexb = real_annexb_frames();
        let mut cc = 0u8;
        let mut input = Vec::new();
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
            input.extend_from_slice(&null_packet());
        }
        input.extend_from_slice(&psi_section_packets(
            PAT_PID_UNDER_TEST,
            0,
            TABLE_ID_PAT,
            &pat_body(),
        ));
        input.extend_from_slice(&psi_section_packets(
            PMT_PID_UNDER_TEST,
            0,
            TABLE_ID_PMT,
            &pmt_body(ES_PID_UNDER_TEST, STREAM_TYPE_AVC),
        ));

        let push = |input: &mut Vec<u8>, cc: &mut u8, au: &[u8], dts: Option<i64>| {
            let pes = match dts {
                Some(d) => {
                    let wire = d.rem_euclid(1i64 << 33);
                    pes_packet(ES_STREAM_ID_VIDEO, wire, Some(wire), au)
                }
                None => pes_packet_untimed(ES_STREAM_ID_VIDEO, au),
            };
            let packets = pes_packets(ES_PID_UNDER_TEST, *cc, &pes);
            *cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
            input.extend_from_slice(&packets);
        };

        // A regular cadence, then a *run* of 8-second steps — enough of them
        // that even a median of the window is dominated by the splice, which is
        // exactly what the one-second ceiling exists to reject.
        for i in 0..STAMPED {
            let au = annexb[(i as usize) % annexb.len()].clone();
            push(&mut input, &mut cc, &au, Some(90_000 + i * FRAME_PERIOD));
        }
        let mut at = 90_000 + (STAMPED - 1) * FRAME_PERIOD + SPLICE;
        for i in 0..6usize {
            let au = annexb[i % annexb.len()].clone();
            push(&mut input, &mut cc, &au, Some(at));
            at += SPLICE;
        }
        let after_splice = at - SPLICE;
        for i in 1..=UNSTAMPED {
            let au = annexb[i % annexb.len()].clone();
            push(&mut input, &mut cc, &au, None);
        }

        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&input).expect("valid timing");
        demux.finish().expect("valid timing");
        let dts: Vec<i64> = std::iter::from_fn(|| demux.poll_event())
            .filter_map(|e| match e {
                DemuxEvent::Sample { sample, .. } => sample.timing.and_then(|t| t.dts()),
                _ => None,
            })
            .collect();
        // The unstamped frames must be spaced by the *measured* frame period,
        // not by the splice.
        let tail: Vec<i64> = dts.iter().copied().filter(|&d| d > after_splice).collect();
        assert!(
            tail.len() >= UNSTAMPED - 1,
            "expected the unstamped frames to be delivered, got {dts:?}"
        );
        let steps: Vec<i64> = tail.windows(2).map(|w| w[1] - w[0]).collect();
        assert!(
            steps.iter().all(|&d| d == FRAME_PERIOD),
            "the splice must not become the frame period: steps={steps:?}              (an adopted 8-second period would give {SPLICE})"
        );
    }

    /// A **bounded** PES that stops short of its declared length is dropped at
    /// `finish()` too, not just mid-stream: end of input is not evidence that
    /// the missing bytes were never needed (r04-W49 review).
    #[test]
    fn truncated_final_bounded_pes_is_dropped_at_flush() {
        /// A payload long enough to need two TS packets, so the declared
        /// length can be left unmet.
        const BODY: usize = 300;
        let au: Vec<u8> = (0..BODY).map(|i| (i & 0xFF) as u8).collect();
        let pes = untimed_pes(ES_STREAM_ID_PRIVATE_DATA, &au);

        let mut input = Vec::new();
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
            input.extend_from_slice(&null_packet());
        }
        input.extend_from_slice(&psi_section_packets(
            PAT_PID_UNDER_TEST,
            0,
            TABLE_ID_PAT,
            &pat_body(),
        ));
        input.extend_from_slice(&psi_section_packets(
            PMT_PID_UNDER_TEST,
            0,
            TABLE_ID_PMT,
            &pmt_body(ES_PID_UNDER_TEST, STREAM_TYPE_PES_PRIVATE),
        ));
        // Only the first of the unit's two packets: the declared length is
        // never reached, and nothing follows to complete it.
        let packets = pes_packets(ES_PID_UNDER_TEST, 0, &pes);
        assert_eq!(
            packets.len(),
            2 * TS_PACKET_SIZE,
            "the unit spans two packets"
        );
        input.extend_from_slice(&packets[..TS_PACKET_SIZE]);

        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&input).expect("valid timing");
        demux.finish().expect("valid timing");
        let samples = std::iter::from_fn(|| demux.poll_event())
            .filter(|e| matches!(e, DemuxEvent::Sample { .. }))
            .count();
        assert_eq!(
            samples, 0,
            "a bounded PES that never reached its declared length must not be              delivered by finish()"
        );
    }

    /// A discontinuity that coincides with the 33-bit wrap. Base A ends at raw
    /// `2^33 - 3*3600`; the indicator signals a new base whose first raw stamp
    /// is `1000` — just past the wrap, and *continuing* the old base once the
    /// 33-bit unroll is applied. Reading the raw number instead of the unrolled
    /// one makes that look like a jump backwards by nearly the whole modulus,
    /// so the lift is inflated by ~2³³ and the timeline runs away
    /// (r04-W50 review; the earlier round claimed this was untestable).
    ///
    /// The assertion is exact: every step stays one frame period — across the
    /// wrap and across the signalled seam alike.
    #[test]
    fn wrap_coincident_discontinuity_keeps_one_frame_period_steps() {
        /// Frame period, 90 kHz ticks.
        const FRAME_PERIOD: i64 = 3600;
        /// Frames in base A.
        const FRAMES_A: i64 = 3;
        /// The 33-bit clock modulus.
        const WRAP: i64 = 1i64 << 33;
        /// Base A's anchor: its last stamp is exactly one period short of the
        /// wrap.
        const BASE_A: i64 = WRAP - (FRAMES_A + 1) * FRAME_PERIOD;
        /// Base A's last raw (= unrolled) stamp.
        const A_LAST: i64 = BASE_A + (FRAMES_A - 1) * FRAME_PERIOD;
        /// Base B's first raw stamp. On the wire it is a small number just
        /// past zero; unrolled, `BASE_B + WRAP` is exactly one frame period
        /// after base A's last stamp, so the honest timeline is a perfectly
        /// regular cadence across the wrap.
        const BASE_B: i64 = BASE_A + FRAMES_A * FRAME_PERIOD - WRAP;

        let annexb = real_annexb_frames();
        let mut cc = 0u8;
        let mut input = Vec::new();
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
            input.extend_from_slice(&null_packet());
        }
        input.extend_from_slice(&psi_section_packets(
            PAT_PID_UNDER_TEST,
            0,
            TABLE_ID_PAT,
            &pat_body(),
        ));
        input.extend_from_slice(&psi_section_packets(
            PMT_PID_UNDER_TEST,
            0,
            TABLE_ID_PMT,
            &pmt_body_with_pcr_pid(ES_PID_UNDER_TEST, STREAM_TYPE_AVC, ES_PID_UNDER_TEST),
        ));

        let push = |input: &mut Vec<u8>, cc: &mut u8, au: &[u8], raw: i64| {
            let wire = raw.rem_euclid(WRAP);
            let pes = pes_packet(ES_STREAM_ID_VIDEO, wire, Some(wire), au);
            let packets = pes_packets(ES_PID_UNDER_TEST, *cc, &pes);
            *cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
            input.extend_from_slice(&packets);
        };

        // Base A, ending one frame period short of the wrap.
        for i in 0..FRAMES_A {
            let au = annexb[(i as usize) % annexb.len()].clone();
            push(&mut input, &mut cc, &au, BASE_A + i * FRAME_PERIOD);
        }
        // The signalled discontinuity, at the wrap.
        {
            let mut pkt = [0xFFu8; TS_PACKET_SIZE];
            pkt[0] = 0x47;
            pkt[1] = (ES_PID_UNDER_TEST.value() >> 8) as u8 & PID_HI_MASK;
            pkt[2] = (ES_PID_UNDER_TEST.value() & 0xFF) as u8;
            pkt[3] = 0x20 | (cc & 0x0F);
            pkt[4] = 8;
            pkt[5] = 0x80; // discontinuity_indicator
            input.extend_from_slice(&pkt);
            cc = cc.wrapping_add(1);
        }
        // Base B: raw stamps just past zero, i.e. unrolled one frame past base
        // A's last stamp.
        for i in 0..FRAMES_A + 2 {
            let au = annexb[((FRAMES_A + i) as usize) % annexb.len()].clone();
            push(&mut input, &mut cc, &au, BASE_B + i * FRAME_PERIOD);
        }

        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&input).expect("valid timing");
        demux.finish().expect("valid timing");
        let dts: Vec<i64> = std::iter::from_fn(|| demux.poll_event())
            .filter_map(|e| match e {
                DemuxEvent::Sample { sample, .. } => sample.timing.and_then(|t| t.dts()),
                _ => None,
            })
            .collect();
        assert!(
            dts.len() >= (FRAMES_A + 2) as usize,
            "expected the access units of both bases, got {}",
            dts.len()
        );
        let steps: Vec<i64> = dts.windows(2).map(|w| w[1] - w[0]).collect();
        assert!(
            steps.iter().all(|&d| d == FRAME_PERIOD),
            "every step must stay exactly one frame period across the wrap and              the seam; dts={dts:?} steps={steps:?}"
        );
        // The absolute values also pin the *unroll*: base B's raw stamps are
        // near zero, so a demux that did not unroll across the wrap would place
        // them ~2^33 below base A instead of continuing it.
        let first_of_b = dts[dts.len() - (FRAMES_A as usize + 2)];
        assert!(
            first_of_b > A_LAST && first_of_b - A_LAST < 2 * FRAME_PERIOD,
            "base B must continue base A across the wrap, not restart near zero:              first_of_b={first_of_b} last_of_a={A_LAST}"
        );
    }

    /// A **forward** jump at a signalled discontinuity must not be collapsed.
    /// Round 2 computed `wanted - next` and added it even when negative, so a
    /// legitimate forward splice — the new base starting well *ahead* — was
    /// pulled back to a single frame period, destroying the real gap
    /// (r04-W50 review).
    #[test]
    fn forward_jump_at_a_signalled_discontinuity_is_not_collapsed() {
        /// Frame period.
        const FRAME_PERIOD: i64 = 3600;
        /// Frames in the first base.
        const FRAMES: i64 = 6;
        /// The first base.
        const BASE_A: i64 = 900_000;
        /// The new base: a full 8 seconds **ahead** of the first's last stamp.
        const FORWARD_JUMP: i64 = 8 * 90_000;

        let annexb = real_annexb_frames();
        let mut cc = 0u8;
        let mut input = Vec::new();
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
            input.extend_from_slice(&null_packet());
        }
        input.extend_from_slice(&psi_section_packets(
            PAT_PID_UNDER_TEST,
            0,
            TABLE_ID_PAT,
            &pat_body(),
        ));
        input.extend_from_slice(&psi_section_packets(
            PMT_PID_UNDER_TEST,
            0,
            TABLE_ID_PMT,
            &pmt_body_with_pcr_pid(ES_PID_UNDER_TEST, STREAM_TYPE_AVC, ES_PID_UNDER_TEST),
        ));

        let push = |input: &mut Vec<u8>, cc: &mut u8, au: &[u8], dts: i64| {
            let wire = dts.rem_euclid(1i64 << 33);
            let pes = pes_packet(ES_STREAM_ID_VIDEO, wire, Some(wire), au);
            let packets = pes_packets(ES_PID_UNDER_TEST, *cc, &pes);
            *cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
            input.extend_from_slice(&packets);
        };
        for i in 0..FRAMES {
            let au = annexb[(i as usize) % annexb.len()].clone();
            push(&mut input, &mut cc, &au, BASE_A + i * FRAME_PERIOD);
        }
        let base_b = BASE_A + (FRAMES - 1) * FRAME_PERIOD + FORWARD_JUMP;
        {
            let mut pkt = [0xFFu8; TS_PACKET_SIZE];
            pkt[0] = 0x47;
            pkt[1] = (ES_PID_UNDER_TEST.value() >> 8) as u8 & PID_HI_MASK;
            pkt[2] = (ES_PID_UNDER_TEST.value() & 0xFF) as u8;
            pkt[3] = 0x20 | (cc & 0x0F);
            pkt[4] = 8;
            pkt[5] = 0x80;
            input.extend_from_slice(&pkt);
            cc = cc.wrapping_add(1);
        }
        for i in 0..FRAMES {
            let au = annexb[(i as usize) % annexb.len()].clone();
            push(&mut input, &mut cc, &au, base_b + i * FRAME_PERIOD);
        }

        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&input).expect("valid timing");
        demux.finish().expect("valid timing");
        let dts: Vec<i64> = std::iter::from_fn(|| demux.poll_event())
            .filter_map(|e| match e {
                DemuxEvent::Sample { sample, .. } => sample.timing.and_then(|t| t.dts()),
                _ => None,
            })
            .collect();
        assert!(dts.len() >= 2, "expected samples from both bases");
        let steps: Vec<i64> = dts.windows(2).map(|w| w[1] - w[0]).collect();
        let seam = steps
            .iter()
            .copied()
            .find(|&d| d > FRAME_PERIOD)
            .unwrap_or_else(|| {
                panic!("the forward jump must survive as a large step, got {steps:?}")
            });
        assert!(
            seam >= FORWARD_JUMP,
            "a forward jump of {FORWARD_JUMP} ticks must not be collapsed to              {seam}; the offset must never be reduced"
        );
        assert!(
            steps.iter().all(|&d| d > 0),
            "and the timeline must still be strictly increasing: {steps:?}"
        );
    }

    /// Real SPS/PPS bytes from a committed capture: the fixture's own first
    /// access unit carries them, and they decode to a known geometry used as
    /// the oracle below.
    fn real_avc_parameter_sets() -> (Vec<u8>, Vec<u8>, u16) {
        let mut path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        path.push("..");
        path.push("fixtures");
        path.push("ts");
        path.push("h264-aac.ts");
        let source =
            std::fs::read(&path).unwrap_or_else(|e| panic!("read fixture {}: {e}", path.display()));
        let media = crate::collect::media_from_ts(&source).expect("demux h264-aac.ts");
        let video = media
            .tracks
            .iter()
            .find(|t| matches!(t.config(), CodecConfig::Avc { .. }))
            .expect("h264-aac.ts has an AVC track");
        let width = match video.config() {
            CodecConfig::Avc { width, .. } => *width,
            _ => unreachable!(),
        };
        let first = &video.samples[0].data;
        let nals = broadcast_bitstream::annexb::iter_length_prefixed_nals(first)
            .expect("TsMuxStage writes valid NAL prefixes");
        let sps = nals
            .iter()
            .find(|n| (n[0] & NAL_TYPE_MASK) == AVC_NAL_SPS)
            .expect("the first access unit carries an SPS");
        let pps = nals
            .iter()
            .find(|n| (n[0] & NAL_TYPE_MASK) == AVC_NAL_PPS)
            .expect("the first access unit carries a PPS");
        (sps.to_vec(), pps.to_vec(), width)
    }

    /// Annex-B access unit from the given NALs.
    fn annexb_au(nals: &[&[u8]]) -> Vec<u8> {
        let mut au = Vec::new();
        for nal in nals {
            au.extend_from_slice(&[0x00, 0x00, 0x00, 0x01]);
            au.extend_from_slice(nal);
        }
        au
    }

    /// An access unit carrying **only** a slice NAL: no parameter sets at all,
    /// which is how the tail of a real stream looks between keyframes.
    fn slice_only_au(tag: u8) -> Vec<u8> {
        annexb_au(&[&[0x65, 0x88, 0x84, tag]])
    }

    /// The anti-spam half of item 5, first case: an encoder that repeats the
    /// identical SPS+PPS in its first access unit and then sends slice-only
    /// access units must produce exactly one `TrackUpdated` set — none.
    ///
    /// The first attempt compared the parameter sets of a *single* access unit
    /// against a snapshot seeded from the backlog's last one, so the very next
    /// slice-only access unit (no parameter sets at all) compared unequal and
    /// raised a spurious event.
    #[test]
    fn parameter_sets_in_one_access_unit_then_slices_emit_no_update() {
        let (sps, pps, width) = real_avc_parameter_sets();
        let mut aus = vec![annexb_au(&[&sps, &pps, &[0x65, 0x88, 0x84, 0x01]])];
        for i in 0..4u8 {
            aus.push(slice_only_au(i));
        }
        let bytes = avc_ts_over(&aus);

        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&bytes).expect("valid timing");
        demux.finish().expect("valid timing");
        let added_width = std::iter::from_fn(|| demux.poll_event()).find_map(|e| match e {
            DemuxEvent::TrackAdded(spec) => match spec.config {
                CodecConfig::Avc { width, .. } => Some(width),
                _ => None,
            },
            _ => None,
        });
        assert_eq!(
            added_width,
            Some(width),
            "the track must resolve from the parameter sets in the first access unit"
        );
        assert_eq!(
            updated_avc_width(&bytes),
            None,
            "slice-only access units carry no parameter sets, so nothing changed; a per-access-unit comparison raised a spurious TrackUpdated here"
        );
    }

    /// Second case: SPS and PPS arriving in *separate* access units (which real
    /// encoders do) must not read as a change either — the sets are tracked
    /// separately and each is only "new" once.
    #[test]
    fn parameter_sets_split_across_access_units_emit_no_update() {
        let (sps, pps, width) = real_avc_parameter_sets();
        let aus = vec![
            annexb_au(&[&sps, &[0x65, 0x88, 0x84, 0x01]]),
            annexb_au(&[&pps, &[0x65, 0x88, 0x84, 0x02]]),
            slice_only_au(0x03),
        ];
        let bytes = avc_ts_over(&aus);
        assert_eq!(
            updated_avc_width(&bytes),
            None,
            "the PPS arriving one access unit after the SPS is not a change; a one-access-unit comparison reported one (and would have reported the SPS's access unit too). Track added at width {width}"
        );
    }

    /// And the real change: a *different* SPS mid-stream must raise exactly one
    /// `TrackUpdated`, carrying the new geometry.
    #[test]
    fn a_changed_sps_raises_exactly_one_update() {
        let (sps, pps, _) = real_avc_parameter_sets();
        // A second, genuinely different SPS: the same bytes with the level_idc
        // byte altered is enough to be a different parameter set, but it must
        // still decode, so take a real SPS from another committed capture.
        let path = test_fixtures::path("ts/h264-two-resolutions.ts");
        let other =
            std::fs::read(&path).unwrap_or_else(|e| panic!("read fixture {}: {e}", path.display()));
        let media = crate::collect::media_from_ts(&other).expect("demux two-resolution fixture");
        let second_sps = media
            .tracks
            .iter()
            .filter(|t| matches!(t.config(), CodecConfig::Avc { .. }))
            .flat_map(|t| t.samples.iter())
            .flat_map(|s| {
                broadcast_bitstream::annexb::iter_length_prefixed_nals(&s.data)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|n| (n[0] & NAL_TYPE_MASK) == AVC_NAL_SPS)
                    .map(|n| n.to_vec())
                    .collect::<Vec<_>>()
            })
            .find(|s| s.as_slice() != sps.as_slice())
            .expect("the two-resolution fixture carries a second, different SPS");
        assert_ne!(second_sps, sps, "the two SPS really differ");

        let aus = vec![
            annexb_au(&[&sps, &pps, &[0x65, 0x88, 0x84, 0x01]]),
            slice_only_au(0x02),
            annexb_au(&[&second_sps, &pps, &[0x65, 0x88, 0x84, 0x03]]),
            slice_only_au(0x04),
        ];
        let bytes = avc_ts_over(&aus);

        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&bytes).expect("valid timing");
        demux.finish().expect("valid timing");
        let updates: Vec<(u16, u16)> = std::iter::from_fn(|| demux.poll_event())
            .filter_map(|e| match e {
                DemuxEvent::TrackUpdated(spec) => match spec.config {
                    CodecConfig::Avc { width, height, .. } => Some((width, height)),
                    _ => None,
                },
                _ => None,
            })
            .collect();
        assert_eq!(
            updates.len(),
            1,
            "exactly one SPS change, so exactly one TrackUpdated: {updates:?}"
        );
        assert_ne!(
            updates[0],
            (0, 0),
            "the event must carry the newly-decoded geometry, not zeros"
        );
    }

    /// The discriminating case for the one-access-unit mistake: the SPS and the
    /// PPS arrive in **separate** access units, and the per-access-unit
    /// comparison treats the first of them (which carries no PPS at all) as a
    /// change against the empty snapshot, then the second again. Tracking each
    /// set on its own fires only on the real changes.
    #[test]
    fn parameter_sets_split_across_access_units_raise_exactly_one_update() {
        let (sps, pps, _) = real_avc_parameter_sets();
        // AU0: SPS only (carries the parameter set a decoder config needs, but
        // not the PPS yet). AU1: PPS only. AU2: a slice. AU3: a *different*
        // slice-only access unit.
        let aus = vec![
            annexb_au(&[&sps, &[0x65, 0x88, 0x84, 0x01]]),
            annexb_au(&[&[0x65, 0x88, 0x84, 0x02]]),
            annexb_au(&[&pps, &[0x65, 0x88, 0x84, 0x03]]),
            slice_only_au(0x04),
            slice_only_au(0x05),
        ];
        let bytes = avc_ts_over(&aus);

        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&bytes).expect("valid timing");
        demux.finish().expect("valid timing");
        let updates = std::iter::from_fn(|| demux.poll_event())
            .filter(|e| matches!(e, DemuxEvent::TrackUpdated(_)))
            .count();
        assert_eq!(
            updates, 0,
            "no parameter set ever changes value here — the SPS and the PPS just arrive in different access units — so nothing may be reported"
        );
    }

    /// The spurious-event case, precisely: a stream that alternates
    /// "SPS+PPS" and "PPS only" access units (some encoders resend only the PPS
    /// on a non-IDR keyframe). A per-access-unit snapshot loses the SPS during
    /// the PPS-only units, so the next SPS+PPS unit *looks* like a change even
    /// though the configuration is byte-for-byte the same — and because that
    /// access unit does carry a complete set, the re-probe succeeds and the
    /// spurious `TrackUpdated` is really emitted.
    #[test]
    fn alternating_parameter_set_carriage_emits_no_update() {
        let (sps, pps, _) = real_avc_parameter_sets();
        let mut aus = vec![annexb_au(&[&sps, &pps, &[0x65, 0x88, 0x84, 0x01]])];
        for i in 0..4u8 {
            // PPS-only…
            aus.push(annexb_au(&[&pps, &[0x65, 0x88, 0x84, i + 2]]));
            // …then the full set again, unchanged.
            aus.push(annexb_au(&[&sps, &pps, &[0x65, 0x88, 0x84, i + 10]]));
        }
        let bytes = avc_ts_over(&aus);
        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&bytes).expect("valid timing");
        demux.finish().expect("valid timing");
        let updates = std::iter::from_fn(|| demux.poll_event())
            .filter(|e| matches!(e, DemuxEvent::TrackUpdated(_)))
            .count();
        assert_eq!(
            updates, 0,
            "the configuration never changes, so no TrackUpdated may be raised; a per-access-unit snapshot loses the SPS during the PPS-only units and reports each following full set as a change"
        );
    }

    /// Rewrite a real H.264 PPS NAL so its `pic_parameter_set_id` (the first
    /// `ue(v)` of the RBSP, H.264 §7.3.2.2) is `id`, keeping every later field
    /// bit-for-bit: unescape, swap the leading `ue(v)`, drop the old
    /// alignment, re-pad after the stop bit, re-escape (§7.4.1.1).
    fn pps_with_id(pps: &[u8], id: u64) -> Vec<u8> {
        let rbsp = broadcast_bitstream::rbsp::unescape(&pps[1..]);
        let bits: Vec<bool> = rbsp
            .iter()
            .flat_map(|b| (0..8).rev().map(move |i| (b >> i) & 1 == 1))
            .collect();
        let zeros = bits.iter().take_while(|b| !**b).count();
        let rest = &bits[2 * zeros + 1..];
        let stop = rest.iter().rposition(|b| *b).expect("stop bit");
        let v = id + 1;
        let width = 64 - v.leading_zeros() as usize;
        let mut out_bits: Vec<bool> = vec![false; width - 1];
        out_bits.extend((0..width).rev().map(|i| (v >> i) & 1 == 1));
        out_bits.extend_from_slice(&rest[..=stop]);
        while !out_bits.len().is_multiple_of(8) {
            out_bits.push(false);
        }
        let mut out = vec![pps[0]];
        let mut zero_run = 0;
        for chunk in out_bits.chunks(8) {
            let byte = chunk.iter().fold(0u8, |a, b| (a << 1) | u8::from(*b));
            if zero_run >= 2 && byte <= 3 {
                out.push(3);
                zero_run = 0;
            }
            zero_run = if byte == 0 { zero_run + 1 } else { 0 };
            out.push(byte);
        }
        out
    }

    /// Three PPS NALs with DIFFERENT `pic_parameter_set_id`s 0, 1, 2 and
    /// otherwise the real PPS's content (issue #1166: an encoder cycling
    /// several PPS ids). `pps` must carry id 0 (the real capture's does).
    fn rotating_pps_set(pps: &[u8]) -> Vec<Vec<u8>> {
        assert_eq!(pps_id(Codec::H264, pps), 0, "the real PPS is id 0");
        (0u64..3).map(|i| pps_with_id(pps, i)).collect()
    }

    #[test]
    fn pps_with_id_helper_changes_only_the_id() {
        let (_, pps, _) = real_avc_parameter_sets();
        assert_eq!(pps_with_id(&pps, 0), pps, "id 0 reproduces the real PPS");
        for id in [1u64, 2, 3, 17, 255] {
            let v = pps_with_id(&pps, id);
            assert_eq!(pps_id(Codec::H264, &v), id);
            assert!(parameter_set_is_valid(NalCodec::Avc, &v));
        }
    }

    /// Updates + the whole event log (Debug lines) for `bytes` fed in `chunk`s.
    fn events_chunked(bytes: &[u8], chunk: usize) -> (usize, Vec<String>) {
        let mut demux = StreamingTsDemux::new(test_limits());
        let mut log = Vec::new();
        let mut updates = 0;
        for c in bytes.chunks(chunk) {
            demux.feed(c).expect("valid timing");
            while let Some(e) = demux.poll_event() {
                if matches!(e, DemuxEvent::TrackUpdated(_)) {
                    updates += 1;
                }
                log.push(format!("{e:?}"));
            }
        }
        demux.finish().expect("valid timing");
        while let Some(e) = demux.poll_event() {
            if matches!(e, DemuxEvent::TrackUpdated(_)) {
                updates += 1;
            }
            log.push(format!("{e:?}"));
        }
        (updates, log)
    }

    /// Issue #1166: an encoder carrying several PPS ids and re-sending them in a
    /// rotating order (orf1 cycles three, one per access unit) must not raise a
    /// `TrackUpdated` per rotation step. The old single "last seen PPS" slot
    /// read every step as a change.
    #[test]
    fn rotating_pps_ids_emit_no_update_and_are_chunk_invariant() {
        let (sps, pps, _) = real_avc_parameter_sets();
        let set = rotating_pps_set(&pps);
        let mut aus = vec![annexb_au(&[&sps, &set[0], &[0x65, 0x88, 0x84, 0x01]])];
        for i in 0..12usize {
            aus.push(annexb_au(&[
                &set[(i + 1) % 3],
                &[0x65, 0x88, 0x84, 0x10 + i as u8],
            ]));
        }
        let bytes = avc_ts_over(&aus);
        let (baseline, base_log) = events_chunked(&bytes, bytes.len());
        // First sight of PPS 1 and PPS 2 is two updates (their bytes are new);
        // the 12 rotation steps after that add none (the old code gave ~13).
        assert!(
            baseline == 2,
            "rotation must not flap: got {baseline} updates"
        );
        let all_in_first_unit: Vec<Vec<u8>> = vec![annexb_au(&[
            &sps,
            &set[0],
            &set[1],
            &set[2],
            &[0x65, 0x88, 0x84, 0x01],
        ])]
        .into_iter()
        .chain(
            (0..12usize)
                .map(|i| annexb_au(&[&set[(i + 1) % 3], &[0x65, 0x88, 0x84, 0x10 + i as u8]])),
        )
        .collect();
        let bytes2 = avc_ts_over(&all_in_first_unit);
        for chunk in [1usize, 7, 187, 188, 189, 1000] {
            let (u, log) = events_chunked(&bytes2, chunk);
            assert_eq!(u, 0, "chunk {chunk}: all ids announced up front, so none");
            let (_, ref_log) = events_chunked(&bytes2, bytes2.len());
            assert_eq!(log, ref_log, "chunk {chunk}: event sequence differs");
            let (ub, lb) = events_chunked(&bytes, chunk);
            assert_eq!(ub, baseline, "chunk {chunk}: update count differs");
            assert_eq!(lb, base_log, "chunk {chunk}: event sequence differs");
        }
    }

    /// A genuinely new PPS (same length, different bytes) after a rotation has
    /// settled is still exactly one `TrackUpdated`.
    #[test]
    fn same_length_pps_change_after_rotation_raises_exactly_one_update() {
        let (sps, pps, _) = real_avc_parameter_sets();
        let set = rotating_pps_set(&pps);
        // A genuinely new PPS: a fourth id, announced after the rotation settled.
        let changed = pps_with_id(&pps, 3);
        assert!(!set.contains(&changed));
        let mut aus = vec![annexb_au(&[
            &sps,
            &set[0],
            &set[1],
            &set[2],
            &[0x65, 0x88, 0x84, 0x01],
        ])];
        for i in 0..6usize {
            aus.push(annexb_au(&[
                &set[i % 3],
                &[0x65, 0x88, 0x84, 0x10 + i as u8],
            ]));
        }
        aus.push(annexb_au(&[&changed, &[0x65, 0x88, 0x84, 0x40]]));
        for i in 0..6usize {
            aus.push(annexb_au(&[
                &set[i % 3],
                &[0x65, 0x88, 0x84, 0x50 + i as u8],
            ]));
            aus.push(annexb_au(&[&changed, &[0x65, 0x88, 0x84, 0x60 + i as u8]]));
        }
        let bytes = avc_ts_over(&aus);
        let (updates, base) = events_chunked(&bytes, bytes.len());
        assert_eq!(updates, 1, "exactly one update for the one real change");
        for chunk in [1usize, 188, 1000] {
            assert_eq!(events_chunked(&bytes, chunk).1, base, "chunk {chunk}");
        }
    }

    /// Issue #1186 (follow-up of #1166): one PPS id whose content switches
    /// A -> B -> A (an encoder changing settings and back) is re-reported at
    /// EVERY switch. The old "never seen before" test reported A -> B but
    /// missed B -> A because A had been seen.
    #[test]
    fn pps_a_b_a_on_one_id_is_reported_at_every_switch() {
        let (sps, pps, _) = real_avc_parameter_sets();
        let a = pps.clone();
        // Same id (0), different content: flip a bit inside the body.
        let mut b = pps.clone();
        let mid = b.len() - 2;
        b[mid] ^= 0x04;
        assert!(parameter_set_is_valid(NalCodec::Avc, &b));
        assert_eq!(pps_id(Codec::H264, &a), pps_id(Codec::H264, &b));
        assert_ne!(a, b);
        let idr = [0x65u8, 0x88, 0x84, 0x01];
        // A, then B (x3 repeats), then A again (x3), then B, then A.
        let mut aus = vec![annexb_au(&[&sps, &a, &idr])];
        let mut seq: Vec<&Vec<u8>> = Vec::new();
        for _ in 0..3 {
            seq.push(&b);
        }
        for _ in 0..3 {
            seq.push(&a);
        }
        seq.push(&b);
        seq.push(&a);
        for (i, p) in seq.iter().enumerate() {
            aus.push(annexb_au(&[p, &[0x65, 0x88, 0x84, 0x10 + i as u8]]));
        }
        let bytes = avc_ts_over(&aus);
        let (updates, base) = events_chunked(&bytes, bytes.len());
        // A->B, B->A, A->B, B->A: four real switches (repeats are silent).
        assert_eq!(updates, 4, "every A<->B switch on one id is a change");
        for chunk in [1usize, 188, 1000] {
            assert_eq!(events_chunked(&bytes, chunk).1, base, "chunk {chunk}");
        }
    }

    /// The same switching on a *different id* per set is rotation, not change:
    /// ids 0 and 1 coexist, so A, B, A, B is silent after B's first sight.
    #[test]
    fn pps_alternating_between_two_ids_is_rotation_not_change() {
        let (sps, pps, _) = real_avc_parameter_sets();
        let a = pps_with_id(&pps, 0);
        let b = pps_with_id(&pps, 1);
        let idr = [0x65u8, 0x88, 0x84, 0x01];
        let mut aus = vec![annexb_au(&[&sps, &a, &idr])];
        for i in 0..8usize {
            let p = if i % 2 == 0 { &b } else { &a };
            aus.push(annexb_au(&[p, &[0x65, 0x88, 0x84, 0x10 + i as u8]]));
        }
        let bytes = avc_ts_over(&aus);
        let (updates, _) = events_chunked(&bytes, bytes.len());
        assert_eq!(updates, 1, "only the first sight of id 1");
    }

    /// Issue #1171: parameter sets that are over the `avcC` u16 length limit,
    /// or whose body does not parse, are ignored — no `TrackUpdated` is
    /// raised, the track's config stays serializable, each rejection is an
    /// `InputDegraded::InvalidParameterSet`, and the event sequence is
    /// identical at every chunk size.
    #[test]
    fn invalid_parameter_sets_are_ignored_and_counted() {
        let (sps, pps, _) = real_avc_parameter_sets();
        // The 85 704-byte "SPS" of the report: real header, garbage body.
        let mut huge_sps = sps.clone();
        huge_sps.resize(85_704, 0xA5);
        // Right type, truncated: cannot parse to a geometry.
        let stub_sps = vec![0x67u8, 0x42, 0x00, 0x1E, 0xAB, 0x40];
        let idr = [0x65u8, 0x88, 0x84, 0x01];
        let aus = vec![
            annexb_au(&[&sps, &pps, &idr]),
            annexb_au(&[&huge_sps, &pps, &idr]),
            annexb_au(&[&stub_sps, &idr]),
            annexb_au(&[&sps, &pps, &idr]),
        ];
        let bytes = avc_ts_over(&aus);
        let (updates, base) = events_chunked(&bytes, bytes.len());
        assert_eq!(updates, 0, "invalid sets must not raise TrackUpdated");
        let added = base.iter().filter(|l| l.starts_with("TrackAdded")).count();
        assert_eq!(added, 1, "one track, from the valid set only");
        let rejected = base
            .iter()
            .filter(|l| l.contains("InvalidParameterSet"))
            .count();
        assert_eq!(rejected, 2, "the huge and the stub SPS: {base:?}");
        // Every config the demuxer emitted serializes.
        let media = crate::collect::media_from_ts(&bytes).expect("demux");
        for t in &media.tracks {
            let CodecConfig::Avc { config, .. } = t.config() else {
                continue;
            };
            assert!(config.try_to_bytes().is_ok());
        }
        for chunk in [1usize, 7, 187, 188, 189, 1000] {
            assert_eq!(events_chunked(&bytes, chunk).1, base, "chunk {chunk}");
        }
    }

    /// The same PPS remembering applies to HEVC; VPS/SPS still compare to the current set.
    #[test]
    fn hevc_rotating_parameter_sets_are_not_changes() {
        let hdr = |t: u8| [t << 1, 0x01];
        let nal = |t: u8, tag: u8| {
            let mut n = hdr(t).to_vec();
            n.push(tag);
            n
        };
        // The SPS must be a real, parseable one (invalid sets are ignored,
        // #1171): a verbatim 320x240 Main SPS from a committed capture.
        let real_sps: Vec<u8> = test_fixtures::vectors::HEVC_MAIN_SPS_320X240.to_vec();
        let mut real_sps_b = real_sps.clone();
        *real_sps_b.last_mut().unwrap() ^= 0x01;
        let (v, s) = (nal(H265_NAL_VPS, 1), real_sps);
        // PPS bodies whose first byte is `ue(pps_pic_parameter_set_id)` followed
        // by the stop bit (H.265 §7.3.2.3.1): id 1 = `010`, id 2 = `011`, id 3 =
        // `00100`, each then `1` and zero padding. Distinct ids = rotation.
        let ppss = [
            nal(H265_NAL_PPS, 0b0101_0000),
            nal(H265_NAL_PPS, 0b0111_0000),
        ];
        let mut sets = ParameterSets::default();
        let au = |p: &Vec<u8>| annexb_au(&[&v, &s, p]);
        assert!(sets.observe(Codec::Hevc, &au(&ppss[0])));
        assert!(
            sets.observe(Codec::Hevc, &au(&ppss[1])),
            "first sight of PPS 2"
        );
        for i in 0..8 {
            assert!(
                !sets.observe(Codec::Hevc, &au(&ppss[i % 2])),
                "rotation step {i} is a repeat"
            );
        }
        assert!(sets.observe(Codec::Hevc, &au(&nal(H265_NAL_PPS, 0b0010_0100))));
        // Issue #1186: id 1 re-announced with different bytes, then back to the
        // original — a change at BOTH switches (the second is an already-seen
        // set, which a "never seen before" test would have missed).
        let id1_other = nal(H265_NAL_PPS, 0b0101_1000);
        assert!(sets.observe(Codec::Hevc, &au(&id1_other)), "id 1 content B");
        assert!(sets.observe(Codec::Hevc, &au(&ppss[0])), "id 1 back to A");
        let sps2 = real_sps_b;
        assert!(sets.observe(Codec::Hevc, &annexb_au(&[&sps2])), "SPS B");
        assert!(
            sets.observe(Codec::Hevc, &annexb_au(&[&s])),
            "SPS back to A"
        );
    }

    /// The (SPS, PPS, width) of the fixture's first and second resolution.
    fn two_resolution_sets() -> [(Vec<u8>, Vec<u8>, u16); 2] {
        let path = test_fixtures::path("ts/h264-two-resolutions.ts");
        let bytes = std::fs::read(&path).unwrap();
        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&bytes).expect("valid timing");
        demux.finish().expect("valid timing");
        let mut out = Vec::new();
        while let Some(e) = demux.poll_event() {
            let spec = match e {
                DemuxEvent::TrackAdded(s) | DemuxEvent::TrackUpdated(s) => s,
                _ => continue,
            };
            if let CodecConfig::Avc { config, width, .. } = spec.config {
                let r = &config.config;
                out.push((r.sps[0].get().to_vec(), r.pps[0].get().to_vec(), width));
            }
        }
        assert!(out.len() >= 2 && out[0].2 != out[1].2, "two resolutions");
        [out[0].clone(), out[1].clone()]
    }

    /// SPS A -> B -> A (a resolution change and back) is a real config change
    /// at EVERY switch, even though A was seen before; PPS rotation tolerance
    /// must not leak into the SPS.
    #[test]
    fn sps_switch_a_b_a_raises_an_update_per_switch() {
        let [a, b] = two_resolution_sets();
        let au =
            |x: &(Vec<u8>, Vec<u8>, u16), t: u8| annexb_au(&[&x.0, &x.1, &[0x65, 0x88, 0x84, t]]);
        let aus = vec![au(&a, 1), au(&b, 2), slice_only_au(3), au(&a, 4), au(&b, 5)];
        let bytes = avc_ts_over(&aus);
        let (n, base) = events_chunked(&bytes, bytes.len());
        assert_eq!(n, 3, "one update for each of the three switches");
        for chunk in [1usize, 7, 187, 188, 189, 1000] {
            assert_eq!(events_chunked(&bytes, chunk).1, base, "chunk {chunk}");
        }
    }

    /// A same-length, different-bytes SPS is exactly one update.
    #[test]
    fn same_length_sps_change_raises_exactly_one_update() {
        let (sps, pps, _) = real_avc_parameter_sets();
        let mut other = sps.clone();
        let last = other.len() - 1;
        other[last] ^= 0x01;
        let aus = vec![
            annexb_au(&[&sps, &pps, &[0x65, 0x88, 0x84, 1]]),
            annexb_au(&[&other, &pps, &[0x65, 0x88, 0x84, 2]]),
            annexb_au(&[&other, &pps, &[0x65, 0x88, 0x84, 3]]),
        ];
        let bytes = avc_ts_over(&aus);
        let (n, base) = events_chunked(&bytes, bytes.len());
        assert_eq!(n, 1);
        for chunk in [1usize, 7, 187, 188, 189, 1000] {
            assert_eq!(events_chunked(&bytes, chunk).1, base, "chunk {chunk}");
        }
    }

    /// A PPS-only change is also a real config change and must raise one.
    #[test]
    fn a_changed_pps_raises_exactly_one_update() {
        let (sps, pps, _) = real_avc_parameter_sets();
        // Same SPS, different PPS: flip a byte in the PPS payload.
        let mut other_pps = pps.clone();
        let last = other_pps.len() - 1;
        other_pps[last] ^= 0x55;
        assert_ne!(other_pps, pps, "the two PPS really differ");

        let aus = vec![
            annexb_au(&[&sps, &pps, &[0x65, 0x88, 0x84, 0x01]]),
            annexb_au(&[&sps, &other_pps, &[0x65, 0x88, 0x84, 0x02]]),
            slice_only_au(0x03),
        ];
        let bytes = avc_ts_over(&aus);
        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&bytes).expect("valid timing");
        demux.finish().expect("valid timing");
        let updates = std::iter::from_fn(|| demux.poll_event())
            .filter(|e| matches!(e, DemuxEvent::TrackUpdated(_)))
            .count();
        assert_eq!(
            updates, 1,
            "a changed PPS is a config change, so exactly one TrackUpdated"
        );
    }

    /// r04-W51: a broadcast stream changes its parameter sets mid-flight
    /// routinely (an SD↔HD ad break, a re-encode, a multiplex reconfiguration).
    /// Codec config recovery used to be single-shot for the life of the stream,
    /// so the track kept the *first* `avcC` and the init segment described a
    /// stream that had stopped being sent; a decoder then fails from the change
    /// onwards. The fixture is a real two-resolution capture (see
    /// `../fixtures/ts/PROVENANCE.md`), demuxed through the streaming core so the
    /// `TrackUpdated` event is observable.
    ///
    /// The second half is the anti-spam half: the same fixture shows the
    /// encoder repeating its parameter sets on every keyframe, and an
    /// *unchanged* repeat must emit nothing.
    #[test]
    fn mid_stream_config_change_emits_track_updated_once_and_only_when_it_changes() {
        let path = test_fixtures::path("ts/h264-two-resolutions.ts");
        let bytes =
            std::fs::read(&path).unwrap_or_else(|e| panic!("read fixture {}: {e}", path.display()));

        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&bytes).expect("valid timing");
        demux.finish().expect("valid timing");

        let mut added: Option<(u32, u16, u16)> = None;
        let mut updates: Vec<(u32, u16, u16)> = Vec::new();
        while let Some(event) = demux.poll_event() {
            match event {
                DemuxEvent::TrackAdded(spec) => {
                    if let CodecConfig::Avc { width, height, .. } = spec.config {
                        added = Some((spec.track_id.value(), width, height));
                    }
                }
                DemuxEvent::TrackUpdated(spec) => {
                    if let CodecConfig::Avc { width, height, .. } = spec.config {
                        updates.push((spec.track_id.value(), width, height));
                    }
                }
                _ => {}
            }
        }

        let (track_id, w0, h0) = added.expect("the fixture has one AVC track");
        assert_eq!(
            (w0, h0),
            (320, 240),
            "the first half of the fixture is 320x240 (ffprobe oracle)"
        );
        assert_eq!(
            updates.len(),
            1,
            "the config changes exactly once in this fixture (320x240 -> 640x480); the encoder's repeated, unchanged SPS must not raise more. Got {updates:?}"
        );
        assert_eq!(
            updates[0],
            (track_id, 640, 480),
            "TrackUpdated must carry the *new* config, on the same track id"
        );
    }

    /// The AAC half of r04-W51: `channel_configuration` is a Table 1.19
    /// *index*, not a channel count. Configuration 7 is eight channels (7.1)
    /// and 0 means the mapping is in-band (a `program_config_element` in the
    /// raw data stream), which this crate does not decode — so no count is
    /// fabricated for it.
    ///
    /// Real ADTS headers, built by this crate's own spec-correct encoder
    /// (`aac_asc::build_adts_header`), fed through the demux as a real AAC
    /// PID.
    #[test]
    fn adts_channel_configuration_is_mapped_through_table_1_19() {
        /// `sampling_frequency_index` 3 = 48000 Hz (ISO/IEC 14496-3 Table 1.16).
        const SFI_48000: u8 = 3;
        /// AAC-LC: `profile = audio_object_type - 1`.
        const ADTS_PROFILE_AAC_LC: u8 = 1;
        /// Table 1.19 configuration 7 (7.1, eight channels).
        const CONFIG_7_1: u8 = 7;
        /// Configuration 0: the mapping is carried in-band by a PCE.
        const CONFIG_IN_BAND: u8 = 0;

        for (config, expected) in [(CONFIG_7_1, 8u16), (CONFIG_IN_BAND, 0u16)] {
            let frame_len = (ADTS_HEADER_SIZE + 64) as u16;
            let mut au = broadcast_bitstream::aac_asc::build_adts_header(
                ADTS_PROFILE_AAC_LC,
                SFI_48000,
                config,
                frame_len,
            )
            .to_vec();
            au.resize(frame_len as usize, 0x21);

            let mut input = Vec::new();
            for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
                input.extend_from_slice(&null_packet());
            }
            input.extend_from_slice(&psi_section_packets(
                PAT_PID_UNDER_TEST,
                0,
                TABLE_ID_PAT,
                &pat_body(),
            ));
            input.extend_from_slice(&psi_section_packets(
                PMT_PID_UNDER_TEST,
                0,
                TABLE_ID_PMT,
                &pmt_body(ES_PID_UNDER_TEST, STREAM_TYPE_AAC_ADTS),
            ));
            let mut cc = 0u8;
            for i in 0..4 {
                let pes = pes_packet(ES_STREAM_ID_AUDIO, i * 1024, None, &au);
                let packets = pes_packets(ES_PID_UNDER_TEST, cc, &pes);
                cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
                input.extend_from_slice(&packets);
            }

            let mut demux = StreamingTsDemux::new(test_limits());
            demux.feed(&input).expect("valid timing");
            demux.finish().expect("valid timing");
            let channel_count = std::iter::from_fn(|| demux.poll_event())
                .find_map(|e| match e {
                    DemuxEvent::TrackAdded(spec) => match spec.config {
                        CodecConfig::Aac { channel_count, .. } => Some(channel_count),
                        _ => None,
                    },
                    _ => None,
                })
                .expect("the AAC PID must resolve a track");
            assert_eq!(
                channel_count, expected,
                "ADTS channel_configuration {config} must map through Table 1.19"
            );
        }
    }

    // ── r04-W50: signalled discontinuity rebases the decode timeline ────────

    /// A TS adaptation-field `discontinuity_indicator` marks "a sample of a new
    /// system time clock" (ISO/IEC 13818-1 §2.4.3.5) — a splice, an encoder
    /// switch, or a remultiplex. The new time base routinely starts *below* the
    /// old one, and nothing in the 33-bit unroll can tell that from a genuine
    /// backward jump within the range: `dts` then goes non-monotonic, violating
    /// the IR's "samples in decode order with a non-decreasing absolute dts"
    /// invariant and making every downstream muxer write negative deltas.
    ///
    /// Real elementary-stream bytes from the committed `h264-aac.ts` fixture,
    /// re-stamped onto two time bases 2 s apart, with the discontinuity
    /// signalled exactly as a muxer does it: the bit set on an
    /// adaptation-field-only packet, then the new base's PES packets.
    #[test]
    fn signalled_discontinuity_keeps_dts_monotonic() {
        /// First time base's anchor, 90 kHz ticks.
        const BASE_A_DTS: i64 = 90_000;
        /// Second time base's anchor, *below* the first on the wire clock —
        /// the ordinary splice shape (new content whose first stamp is
        /// earlier). Both bases sit in the same 33-bit period, so the unroll
        /// reads the step as a small backward jump rather than a wrap.
        const BASE_B_DTS: i64 = 9_000;
        const FRAME_PERIOD: i64 = 3600;
        /// Frames per time base.
        const FRAMES: usize = 12;
        /// Unwrapped clock modulus — the wire stamps below stay inside one
        /// period, so the values are unambiguous.
        const WRAP: i64 = 1i64 << 33;

        let mut path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        path.push("..");
        path.push("fixtures");
        path.push("ts");
        path.push("h264-aac.ts");
        let source =
            std::fs::read(&path).unwrap_or_else(|e| panic!("read fixture {}: {e}", path.display()));
        let media = crate::collect::media_from_ts(&source).expect("demux h264-aac.ts");
        let video = media
            .tracks
            .iter()
            .find(|t| matches!(t.config(), CodecConfig::Avc { .. }))
            .expect("h264-aac.ts has an AVC track");
        assert!(
            video.samples.len() >= FRAMES * 2,
            "fixture too small for two time bases"
        );

        // Annex-B access units, and a first access unit that still carries the
        // parameter sets (the fixture's real ES has no SPS outside those).
        let annexb: Vec<Vec<u8>> = video
            .samples
            .iter()
            .map(|sample| {
                let mut au = Vec::new();
                for nal in broadcast_bitstream::annexb::iter_length_prefixed_nals(&sample.data)
                    .expect("TsMuxStage writes valid NAL prefixes")
                {
                    au.extend_from_slice(&[0x00, 0x00, 0x00, 0x01]);
                    au.extend_from_slice(nal);
                }
                au
            })
            .collect();

        let mut cc = 0u8;
        let mut input = Vec::new();
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
            input.extend_from_slice(&null_packet());
        }
        input.extend_from_slice(&psi_section_packets(
            PAT_PID_UNDER_TEST,
            0,
            TABLE_ID_PAT,
            &pat_body(),
        ));
        input.extend_from_slice(&psi_section_packets(
            PMT_PID_UNDER_TEST,
            0,
            TABLE_ID_PMT,
            // The ES PID is the program's PCR_PID, so the indicator is
            // carried where §2.4.3.5 requires and scopes to this program.
            &pmt_body_with_pcr_pid(ES_PID_UNDER_TEST, STREAM_TYPE_AVC, ES_PID_UNDER_TEST),
        ));

        let push_au = |input: &mut Vec<u8>, cc: &mut u8, au: &[u8], dts: i64| {
            let wire = (dts.rem_euclid(WRAP)) as u64;
            let pes = pes_packet(ES_STREAM_ID_VIDEO, wire as i64, Some(wire as i64), au);
            let packets = pes_packets(ES_PID_UNDER_TEST, *cc, &pes);
            *cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
            input.extend_from_slice(&packets);
        };

        // Time base A.
        for i in 0..FRAMES {
            let au = annexb[i % annexb.len()].clone();
            push_au(
                &mut input,
                &mut cc,
                &au,
                BASE_A_DTS + i as i64 * FRAME_PERIOD,
            );
        }

        // The signalled discontinuity: an adaptation-field-only packet with
        // `discontinuity_indicator` set (§2.4.3.4 Table 2-6, bit 7 of the
        // flags byte) and no payload.
        {
            let af = [
                0x80u8, // discontinuity_indicator=1, nothing else
                0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, // stuffing
            ];
            let mut pkt = [0xFFu8; TS_PACKET_SIZE];
            pkt[0] = 0x47;
            pkt[1] = (ES_PID_UNDER_TEST.value() >> 8) as u8 & PID_HI_MASK;
            pkt[2] = (ES_PID_UNDER_TEST.value() & 0xFF) as u8;
            pkt[3] = 0x20 | (cc & 0x0F); // AFC=10: adaptation only, no payload
            pkt[4] = af.len() as u8;
            pkt[5..5 + af.len()].copy_from_slice(&af);
            input.extend_from_slice(&pkt);
            cc = cc.wrapping_add(1);
        }

        // Time base B, starting 2 s lower on the wire clock.
        for i in 0..FRAMES {
            let au = annexb[i % annexb.len()].clone();
            push_au(
                &mut input,
                &mut cc,
                &au,
                BASE_B_DTS + i as i64 * FRAME_PERIOD,
            );
        }

        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&input).expect("valid timing");
        demux.finish().expect("valid timing");
        let mut saw_signalled = false;
        let samples: Vec<Sample> = std::iter::from_fn(|| demux.poll_event())
            .filter_map(|e| match e {
                DemuxEvent::Discontinuity {
                    kind: DiscontinuityKind::Signalled,
                    ..
                } => {
                    saw_signalled = true;
                    None
                }
                DemuxEvent::Sample { sample, .. } => Some(sample),
                _ => None,
            })
            .collect();
        assert!(
            saw_signalled,
            "the adaptation-field discontinuity_indicator must surface as a Signalled Discontinuity"
        );
        let dts: Vec<i64> = samples
            .iter()
            .map(|s| s.timing.and_then(|t| t.dts()).expect("stamped dts"))
            .collect();
        assert!(
            dts.len() >= FRAMES,
            "expected one sample per access unit, got {}",
            dts.len()
        );
        assert!(
            dts.windows(2).all(|w| w[1] >= w[0]),
            "dts must stay monotonic across a signalled discontinuity; got {dts:?}"
        );
        // The rebase is *only* a lift: the second base's own intervals are
        // untouched, so the steps stay one frame period apart throughout.
        let steps: Vec<i64> = dts.windows(2).map(|w| w[1] - w[0]).collect();
        assert!(
            steps.iter().all(|&d| d == FRAME_PERIOD),
            "every decode step must remain one frame period; got {steps:?}"
        );
    }

    /// Three signalled discontinuities in a row: each new time base starts
    /// *below* the previous one, so every lift compounds. The second attempt at
    /// this fix compared an offset-free "previous" value against an
    /// offset-bearing "next" one, so from the second discontinuity on the lift
    /// was too small and `dts` stepped backwards again.
    #[test]
    fn three_signalled_discontinuities_keep_dts_monotonic() {
        /// Frame period, 90 kHz ticks.
        const FRAME_PERIOD: i64 = 3600;
        /// Frames per time base.
        const FRAMES: i64 = 6;
        /// The bases, each starting *below* the one before.
        const BASES: [i64; 3] = [90_000, 30_000, 5_000];

        let mut path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        path.push("..");
        path.push("fixtures");
        path.push("ts");
        path.push("h264-aac.ts");
        let source =
            std::fs::read(&path).unwrap_or_else(|e| panic!("read fixture {}: {e}", path.display()));
        let media = crate::collect::media_from_ts(&source).expect("demux h264-aac.ts");
        let video = media
            .tracks
            .iter()
            .find(|t| matches!(t.config(), CodecConfig::Avc { .. }))
            .expect("h264-aac.ts has an AVC track");
        let annexb: Vec<Vec<u8>> = video
            .samples
            .iter()
            .map(|sample| {
                let mut au = Vec::new();
                for nal in broadcast_bitstream::annexb::iter_length_prefixed_nals(&sample.data)
                    .expect("TsMuxStage writes valid NAL prefixes")
                {
                    au.extend_from_slice(&[0x00, 0x00, 0x00, 0x01]);
                    au.extend_from_slice(nal);
                }
                au
            })
            .collect();

        let mut cc = 0u8;
        let mut input = Vec::new();
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
            input.extend_from_slice(&null_packet());
        }
        input.extend_from_slice(&psi_section_packets(
            PAT_PID_UNDER_TEST,
            0,
            TABLE_ID_PAT,
            &pat_body(),
        ));
        input.extend_from_slice(&psi_section_packets(
            PMT_PID_UNDER_TEST,
            0,
            TABLE_ID_PMT,
            // The ES PID is the program's PCR_PID, so a
            // `discontinuity_indicator` on it rebases this program's streams
            // (§2.4.3.5).
            &pmt_body_with_pcr_pid(ES_PID_UNDER_TEST, STREAM_TYPE_AVC, ES_PID_UNDER_TEST),
        ));

        let push_au = |input: &mut Vec<u8>, cc: &mut u8, au: &[u8], dts: i64| {
            let wire = dts.rem_euclid(1i64 << 33) as u64;
            let pes = pes_packet(ES_STREAM_ID_VIDEO, wire as i64, Some(wire as i64), au);
            let packets = pes_packets(ES_PID_UNDER_TEST, *cc, &pes);
            *cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
            input.extend_from_slice(&packets);
        };

        for base in BASES {
            for i in 0..FRAMES {
                let au = annexb[(i as usize) % annexb.len()].clone();
                push_au(&mut input, &mut cc, &au, base + i * FRAME_PERIOD);
            }
            // The signalled discontinuity packet (§2.4.3.4 Table 2-6: an
            // adaptation field, no payload, flags bit 7 set).
            let mut pkt = [0xFFu8; TS_PACKET_SIZE];
            pkt[0] = 0x47;
            pkt[1] = (ES_PID_UNDER_TEST.value() >> 8) as u8 & PID_HI_MASK;
            pkt[2] = (ES_PID_UNDER_TEST.value() & 0xFF) as u8;
            pkt[3] = 0x20 | (cc & 0x0F); // AFC=10, adaptation only
            pkt[4] = 8;
            pkt[5] = 0x80; // discontinuity_indicator
            input.extend_from_slice(&pkt);
            cc = cc.wrapping_add(1);
        }

        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&input).expect("valid timing");
        demux.finish().expect("valid timing");
        let dts: Vec<i64> = std::iter::from_fn(|| demux.poll_event())
            .filter_map(|e| match e {
                DemuxEvent::Sample { sample, .. } => sample.timing.and_then(|t| t.dts()),
                _ => None,
            })
            .collect();
        assert!(
            dts.len() >= (BASES.len() as i64 * FRAMES) as usize - 3,
            "expected the access units of all three time bases, got {} (first few: {:?})",
            dts.len(),
            &dts[..dts.len().min(6)]
        );
        let steps: Vec<i64> = dts.windows(2).map(|w| w[1] - w[0]).collect();
        assert!(
            steps.iter().all(|&d| d > 0),
            "dts must be strictly increasing across every discontinuity; dts={dts:?} steps={steps:?}"
        );
    }

    /// A CC gap on a **continuation** packet misses 184 bytes of the access
    /// unit being assembled, so that unit must be dropped and its neighbours
    /// delivered unharmed. (The first W49 attempt set `current_pes_intact`
    /// back to `true` unconditionally after every packet, so a gap followed by
    /// any further continuation packet of the same unit was forgotten and the
    /// truncated unit was delivered anyway.)
    ///
    /// Units here are four TS packets long and the gap is placed in the
    /// *middle*, so there really are continuation packets after it — which is
    /// exactly what the old rule let clear the damage mark.
    #[test]
    fn cc_gap_on_a_continuation_drops_only_that_access_unit() {
        /// Each access unit spans four TS packets (a 9-byte PES header plus
        /// the body).
        const PACKETS_PER_AU: usize = 4;
        /// TS payload per packet.
        const PER_PACKET: usize = TS_PACKET_SIZE - 4;
        /// Bytes of PES header [`untimed_pes`] writes before the body.
        const PES_HEADER_BYTES: usize = 9;
        // Exactly `PACKETS_PER_AU` TS packets per PES: the header plus a body
        // sized to fill the rest precisely, so no stuffing is involved.
        let body_len = PACKETS_PER_AU * PER_PACKET - PES_HEADER_BYTES;
        let aus: Vec<Vec<u8>> = (0..3)
            .map(|i| (0..body_len).map(|b| ((b + i * 53) & 0xFF) as u8).collect())
            .collect();

        let mut input = Vec::new();
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
            input.extend_from_slice(&null_packet());
        }
        input.extend_from_slice(&psi_section_packets(
            PAT_PID_UNDER_TEST,
            0,
            TABLE_ID_PAT,
            &pat_body(),
        ));
        input.extend_from_slice(&psi_section_packets(
            PMT_PID_UNDER_TEST,
            0,
            TABLE_ID_PMT,
            &pmt_body(ES_PID_UNDER_TEST, STREAM_TYPE_PES_PRIVATE),
        ));

        let mut cc = 0u8;
        let mut expected = Vec::new();
        for (i, au) in aus.iter().enumerate() {
            let pes = untimed_pes(ES_STREAM_ID_PRIVATE_DATA, au);
            let packets = pes_packets(ES_PID_UNDER_TEST, cc, &pes);
            let n = packets.len() / TS_PACKET_SIZE;
            assert_eq!(
                n, PACKETS_PER_AU,
                "AU {i} must span {PACKETS_PER_AU} packets"
            );
            if i == 1 {
                // Drop only packet 1 of this unit: packet 0 starts it and
                // packets 2.. follow the gap, so the old "clear the mark after
                // every packet" rule would forget the damage.
                input.extend_from_slice(&packets[..TS_PACKET_SIZE]);
                input.extend_from_slice(&packets[2 * TS_PACKET_SIZE..]);
            } else {
                input.extend_from_slice(&packets);
                expected.push(au.clone());
            }
            cc = cc.wrapping_add(n as u8);
        }

        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&input).expect("valid timing");
        demux.finish().expect("valid timing");
        let got: Vec<Vec<u8>> = std::iter::from_fn(|| demux.poll_event())
            .filter_map(|e| match e {
                DemuxEvent::Sample { sample, .. } => Some(sample.data.to_vec()),
                _ => None,
            })
            .collect();
        assert_eq!(
            got, expected,
            "only the unit whose middle packet was lost may be dropped"
        );
    }

    /// A CC jump exactly at a `payload_unit_start` does NOT damage the unit
    /// that just completed, when that unit's own declared length was fully
    /// received. This is the segment-concatenation case: every segment is
    /// muxed independently, so the counter jumps at the seam while the last
    /// unit of the previous segment is complete. Treating every such jump as
    /// truncation dropped one access unit per boundary.
    #[test]
    fn cc_jump_at_a_pes_start_keeps_the_previous_complete_access_unit() {
        // A *bounded* PES (PES_packet_length != 0), which is what a private
        // data stream uses — the length is what proves completeness.
        let au1 = data_au(0x00);
        let au2 = data_au(0x80);

        let mut input = Vec::new();
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
            input.extend_from_slice(&null_packet());
        }
        input.extend_from_slice(&psi_section_packets(
            PAT_PID_UNDER_TEST,
            0,
            TABLE_ID_PAT,
            &pat_body(),
        ));
        input.extend_from_slice(&psi_section_packets(
            PMT_PID_UNDER_TEST,
            0,
            TABLE_ID_PMT,
            &pmt_body(ES_PID_UNDER_TEST, STREAM_TYPE_PES_PRIVATE),
        ));

        let pes1 = untimed_pes(ES_STREAM_ID_PRIVATE_DATA, &au1);
        let pes2 = untimed_pes(ES_STREAM_ID_PRIVATE_DATA, &au2);
        let pkt1 = pes_packets(ES_PID_UNDER_TEST, 0, &pes1);
        assert_eq!(pkt1.len(), 2 * TS_PACKET_SIZE, "unit 1 spans two packets");
        // Unit 1 used counters 0 and 1; unit 2 restarts at 0 (a freshly muxed
        // segment always does), so the counter *jumps backwards* at exactly
        // the second unit's `payload_unit_start`.
        let pkt2 = pes_packets(ES_PID_UNDER_TEST, 0, &pes2);
        input.extend_from_slice(&pkt1);
        input.extend_from_slice(&pkt2);

        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&input).expect("valid timing");
        demux.finish().expect("valid timing");
        let got: Vec<Vec<u8>> = std::iter::from_fn(|| demux.poll_event())
            .filter_map(|e| match e {
                DemuxEvent::Sample { sample, .. } => Some(sample.data.to_vec()),
                _ => None,
            })
            .collect();
        assert_eq!(
            got,
            vec![au1.clone(), au2.clone()],
            "a counter jump at a `payload_unit_start` must not drop the previous unit when its declared length was fully received"
        );
    }

    /// An **unbounded** unit (`PES_packet_length == 0`, what every video PES
    /// uses) whose own packets are all present survives a counter restart at
    /// the next `payload_unit_start`. This is the segment-concatenation and
    /// doubled-file seam: each piece is muxed independently, so its counter
    /// begins wherever its own muxer started, and nothing inside the
    /// completing unit was lost — a `payload_unit_start` *ends* that unit.
    #[test]
    fn cc_restart_at_a_pes_start_keeps_an_unbounded_unit() {
        let au1 = data_au(0x10);
        let au2 = data_au(0x90);

        let mut input = Vec::new();
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
            input.extend_from_slice(&null_packet());
        }
        input.extend_from_slice(&psi_section_packets(
            PAT_PID_UNDER_TEST,
            0,
            TABLE_ID_PAT,
            &pat_body(),
        ));
        input.extend_from_slice(&psi_section_packets(
            PMT_PID_UNDER_TEST,
            0,
            TABLE_ID_PMT,
            &pmt_body(ES_PID_UNDER_TEST, STREAM_TYPE_PES_PRIVATE),
        ));

        let pes1 = unbounded_pes(ES_STREAM_ID_PRIVATE_DATA, &au1);
        let pes2 = unbounded_pes(ES_STREAM_ID_PRIVATE_DATA, &au2);
        let pkt1 = pes_packets_af_stuffed(ES_PID_UNDER_TEST, 0, &pes1);
        assert_eq!(pkt1.len(), 2 * TS_PACKET_SIZE, "unit 1 spans two packets");
        // Unit 2's counter restarts at 0, as an independently muxed segment's
        // does.
        let pkt2 = pes_packets(ES_PID_UNDER_TEST, 0, &pes2);
        input.extend_from_slice(&pkt1);
        input.extend_from_slice(&pkt2);

        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&input).expect("valid timing");
        demux.finish().expect("valid timing");
        let got: Vec<Vec<u8>> = std::iter::from_fn(|| demux.poll_event())
            .filter_map(|e| match e {
                DemuxEvent::Sample { sample, .. } => Some(sample.data.to_vec()),
                _ => None,
            })
            .collect();
        assert_eq!(
            got.len(),
            2,
            "both units are whole on the wire, so a counter restart between them must drop neither: {got:?}"
        );
        assert!(got[0].starts_with(&au1), "first unit preserved");
        assert!(got[1].starts_with(&au2), "second unit preserved");
    }

    /// The seam case for a **bounded** unit, checked through the real segmenter:
    /// concatenating independently muxed segments must keep every access unit
    /// of both. A counter restart at a `payload_unit_start` is not truncation.
    #[test]
    fn concatenated_segments_seam_keeps_every_access_unit() {
        use crate::collect::{Collected as Media, CollectedTrack as Track};
        use crate::pipeline::{CodecConfig, Sample, TrackSpec};
        use crate::rtp_sdp::avc_config_from_sprop;

        let frame_dur = VIDEO_TIMESCALE.get() / 25;
        let avc = avc_config_from_sprop("Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA==").unwrap();
        let spec = TrackSpec::new(
            TrackId::new(1),
            VIDEO_TIMESCALE,
            CodecConfig::Avc {
                config: avc,
                width: 0,
                height: 0,
            },
        );
        let samples: Vec<Sample> = (0..6u32)
            .map(|i| {
                let nal = [0x65u8, 0xAA, i as u8];
                let mut data = (nal.len() as u32).to_be_bytes().to_vec();
                data.extend_from_slice(&nal);
                let dts = i64::from(i) * i64::from(frame_dur);
                Sample::new(data, Some(dts), Some(dts), Some(frame_dur), true)
            })
            .collect::<Result<Vec<_>>>()
            .expect("valid timing");
        let media = Media::new(vec![Track::new(spec, samples)], VIDEO_TIMESCALE);

        // Two separately muxed copies of the same track, concatenated as a
        // segmenter would emit (and as `transmux/tests/it/ts_hls.rs` does): each
        // begins with its own PAT/PMT and its own counter sequence.
        let segment = crate::ts_mux::mux_media_with(&media, Some(crate::DEFAULT_PSI_INTERVAL))
            .expect("mux to TS");
        let mut concatenated = segment.clone();
        concatenated.extend_from_slice(&segment);

        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&concatenated).expect("valid timing");
        demux.finish().expect("valid timing");
        let video_samples = std::iter::from_fn(|| demux.poll_event())
            .filter(|e| matches!(e, DemuxEvent::Sample { .. }))
            .count();
        assert_eq!(
            video_samples, 12,
            "a segment seam restarts the counter but loses nothing, so all 12 access units must survive"
        );
    }

    /// A gap *inside* an unbounded unit — on one of its own continuation
    /// packets — still drops it: that packet's bytes provably belong to the
    /// unit, and there is no declared length to show otherwise.
    #[test]
    fn cc_gap_inside_an_unbounded_unit_drops_it() {
        /// Bytes per TS payload.
        const PER_PACKET: usize = TS_PACKET_SIZE - 4;
        /// Four-packet unit, so a middle packet can be dropped.
        const PACKETS: usize = 4;
        /// Bytes of PES header [`unbounded_pes`] writes.
        const PES_HEADER_BYTES: usize = 9;

        let au: Vec<u8> = (0..PACKETS * PER_PACKET - PES_HEADER_BYTES)
            .map(|i| (i & 0xFF) as u8)
            .collect();
        let pes = unbounded_pes(ES_STREAM_ID_PRIVATE_DATA, &au);
        let packets = pes_packets(ES_PID_UNDER_TEST, 0, &pes);
        assert_eq!(packets.len(), PACKETS * TS_PACKET_SIZE);

        let mut input = Vec::new();
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
            input.extend_from_slice(&null_packet());
        }
        input.extend_from_slice(&psi_section_packets(
            PAT_PID_UNDER_TEST,
            0,
            TABLE_ID_PAT,
            &pat_body(),
        ));
        input.extend_from_slice(&psi_section_packets(
            PMT_PID_UNDER_TEST,
            0,
            TABLE_ID_PMT,
            &pmt_body(ES_PID_UNDER_TEST, STREAM_TYPE_PES_PRIVATE),
        ));
        // Packet 0 starts the unit; packet 1 is lost; packets 2.. arrive.
        input.extend_from_slice(&packets[..TS_PACKET_SIZE]);
        input.extend_from_slice(&packets[2 * TS_PACKET_SIZE..]);

        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&input).expect("valid timing");
        demux.finish().expect("valid timing");
        let samples = std::iter::from_fn(|| demux.poll_event())
            .filter(|e| matches!(e, DemuxEvent::Sample { .. }))
            .count();
        assert_eq!(
            samples, 0,
            "a unit missing one of its own packets must not be delivered"
        );
    }

    /// A signalled discontinuity is **not** on its own a reason to drop a unit
    /// (r04-W49 review, round 3). The rule is stated in
    /// [`StreamingTsDemux::process_packet`]: a unit is damaged only by a
    /// continuity-counter gap on one of *its own* packets, or by a bounded PES
    /// arriving short of its declared length. The indicator only says the
    /// source's byte stream changes *here* — a normal HLS or splice seam has an
    /// intact last unit of the old segment immediately before it, and dropping
    /// that unit lost one access unit at every seam.
    ///
    /// The fixture is deliberately **unbounded** (`PES_packet_length == 0`, the
    /// ordinary video shape): a bounded PES carries its own completeness proof,
    /// so it cannot distinguish "the indicator dropped it" from "the length did
    /// not add up". Two whole units are followed by a third, with the indicator
    /// on the packet that ends unit 2 and starts unit 3.
    #[test]
    fn signalled_discontinuity_does_not_drop_the_unit_it_ends() {
        /// Continuity counter of the packet that carries the indicator: unit 2
        /// used counters 1 and 2, so the indicator continues at 3.
        const SIGNALLED_CC: u8 = 3;
        let au1 = data_au(0x20);
        let au2 = data_au(0xA0);
        let au3 = data_au(0xF0);

        let mut input = Vec::new();
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
            input.extend_from_slice(&null_packet());
        }
        input.extend_from_slice(&psi_section_packets(
            PAT_PID_UNDER_TEST,
            0,
            TABLE_ID_PAT,
            &pat_body(),
        ));
        input.extend_from_slice(&psi_section_packets(
            PMT_PID_UNDER_TEST,
            0,
            TABLE_ID_PMT,
            &pmt_body(ES_PID_UNDER_TEST, STREAM_TYPE_PES_PRIVATE),
        ));

        // Unbounded units, two TS packets each, all present.
        let mut cc = 0u8;
        for au in [&au1, &au2] {
            let pes = unbounded_pes(ES_STREAM_ID_PRIVATE_DATA, au);
            let packets = pes_packets(ES_PID_UNDER_TEST, cc, &pes);
            assert_eq!(
                packets.len(),
                2 * TS_PACKET_SIZE,
                "each unit spans two packets"
            );
            input.extend_from_slice(&packets);
            cc = cc.wrapping_add(2);
        }
        // The packet that starts unit 3 carries the indicator
        // (§2.4.3.5): `afc` '11', an 8-byte adaptation field, flags bit 7.
        let pes3 = unbounded_pes(ES_STREAM_ID_PRIVATE_DATA, &au3);
        input.extend_from_slice(&pes_packets_with_discontinuity(
            ES_PID_UNDER_TEST,
            SIGNALLED_CC,
            &pes3,
        ));

        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&input).expect("valid timing");
        demux.finish().expect("valid timing");
        let got: Vec<Vec<u8>> = std::iter::from_fn(|| demux.poll_event())
            .filter_map(|e| match e {
                DemuxEvent::Sample { sample, .. } => Some(sample.data.to_vec()),
                _ => None,
            })
            .collect();
        assert_eq!(
            got.len(),
            3,
            "every unit here is whole on the wire, so the indicator on the              packet starting unit 3 must not drop anything: {got:?}"
        );
        for (i, (got_au, want)) in got.iter().zip([&au1, &au2, &au3]).enumerate() {
            assert!(got_au.starts_with(want), "unit {i} must be delivered whole");
        }
    }

    /// An **unbounded** unit that lost its tail packet is not delivered
    /// truncated. H.222.0 gives an unbounded PES no length to prove the loss
    /// (§2.4.3.3/§2.4.3.7), but a counter gap at the next `payload_unit_start`
    /// after a packet that filled its whole payload is the signature of a lost
    /// tail: an ended PES stops on a stuffed packet (see
    /// [`cc_restart_at_a_pes_start_keeps_an_unbounded_unit`]). A **bounded**
    /// PES is settled by its declared length instead
    /// ([`cc_jump_at_a_pes_start_keeps_the_previous_complete_access_unit`]).
    #[test]
    fn unbounded_unit_missing_its_tail_packet_is_dropped_not_delivered_truncated() {
        let au1 = data_au(0x20);
        let au2 = data_au(0xA0);

        let mut input = Vec::new();
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
            input.extend_from_slice(&null_packet());
        }
        input.extend_from_slice(&psi_section_packets(
            PAT_PID_UNDER_TEST,
            0,
            TABLE_ID_PAT,
            &pat_body(),
        ));
        input.extend_from_slice(&psi_section_packets(
            PMT_PID_UNDER_TEST,
            0,
            TABLE_ID_PMT,
            &pmt_body(ES_PID_UNDER_TEST, STREAM_TYPE_PES_PRIVATE),
        ));

        // Unit 1's packet 1 is lost; unit 2 starts on a counter that therefore
        // jumps. Unit 1 stopped on a full packet.
        let pes1 = unbounded_pes(ES_STREAM_ID_PRIVATE_DATA, &au1);
        let pkt1 = pes_packets(ES_PID_UNDER_TEST, 0, &pes1);
        input.extend_from_slice(&pkt1[..TS_PACKET_SIZE]);
        let pes2 = unbounded_pes(ES_STREAM_ID_PRIVATE_DATA, &au2);
        input.extend_from_slice(&pes_packets(ES_PID_UNDER_TEST, 2, &pes2));

        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&input).expect("valid timing");
        demux.finish().expect("valid timing");
        let got: Vec<Vec<u8>> = std::iter::from_fn(|| demux.poll_event())
            .filter_map(|e| match e {
                DemuxEvent::Sample { sample, .. } => Some(sample.data.to_vec()),
                _ => None,
            })
            .collect();
        assert_eq!(got.len(), 1, "only the whole unit is delivered");
        assert!(got[0].starts_with(&au2), "the surviving unit is unit 2");
    }

    // ── r04-W48: a PES with no PTS/DTS is interpolated, not re-stamped ─────

    /// `PTS_DTS_flags == '00'` is legal (ISO/IEC 13818-1 §2.4.3.7) and the
    /// 2.7.4 interval constraint only requires the stamps periodically, so a
    /// video PID's access units routinely alternate stamped / unstamped. The
    /// demux used to hand an unstamped access unit the *previous* one's
    /// stamps verbatim, so every consecutive pair carried an identical `dts`:
    /// the one-behind duration rule then gave the earlier of the pair
    /// `duration = 0` and made the next stamped access unit absorb the whole
    /// gap, producing zero-duration samples plus one long one.
    ///
    /// Real elementary-stream bytes: the H.264 access units are the real
    /// `Media` samples recovered from `fixtures/ts/h264-aac.ts` and re-emitted
    /// through the crate's own `TsMuxStage` PES packetiser, with the timing flags
    /// of every second PES cleared. The frame period is a real one (the
    /// fixture's own 25 fps cadence, 3600 ticks of 90 kHz).
    #[test]
    fn unstamped_pes_access_unit_is_interpolated_not_restamped() {
        // Real H.264 access units from a committed capture.
        let mut path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        path.push("..");
        path.push("fixtures");
        path.push("ts");
        path.push("h264-aac.ts");
        let source =
            std::fs::read(&path).unwrap_or_else(|e| panic!("read fixture {}: {e}", path.display()));
        let media = crate::collect::media_from_ts(&source).expect("demux h264-aac.ts");

        /// Frame period of the fixture's video track, in 90 kHz ticks — the
        /// real cadence `TsMuxStage` stamps its PES headers from.
        const FRAME_PERIOD: i64 = 3600;
        const UNSTAMPED_EVERY: usize = 2;

        let mut cc = 0u8;
        let mut input = Vec::new();
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
            input.extend_from_slice(&null_packet());
        }
        input.extend_from_slice(&psi_section_packets(
            PAT_PID_UNDER_TEST,
            0,
            TABLE_ID_PAT,
            &pat_body(),
        ));
        input.extend_from_slice(&psi_section_packets(
            PMT_PID_UNDER_TEST,
            0,
            TABLE_ID_PMT,
            &pmt_body(ES_PID_UNDER_TEST, STREAM_TYPE_AVC),
        ));

        let video = media
            .tracks
            .iter()
            .find(|t| matches!(t.config(), CodecConfig::Avc { .. }))
            .expect("h264-aac.ts has an AVC track");
        let source_dts0 = video.samples[0]
            .timing
            .and_then(|t| t.dts())
            .expect("the fixture's AVC track is stamped");
        let mut headers = 0usize;
        for (i, sample) in video.samples.iter().enumerate() {
            // The demux wants Annex B in each access unit; `TsMuxStage` writes
            // length-prefixed samples, so rebuild the Annex B form from the
            // sample's own NALs.
            let mut au = Vec::new();
            let nals = broadcast_bitstream::annexb::iter_length_prefixed_nals(&sample.data)
                .expect("TsMuxStage writes valid 4-byte-length NAL prefixes");
            for nal in nals {
                au.extend_from_slice(&[0x00, 0x00, 0x00, 0x01]);
                au.extend_from_slice(nal);
            }
            // A constant, decode-ordered 90 kHz clock: the fixture's real
            // cadence (3600 ticks per access unit), anchored at its own first
            // dts. Both stamps are present on a stamped PES and neither is on
            // an unstamped one — the exact `PTS_DTS_flags` '11' / '00'
            // alternation §2.4.3.7 permits.
            // The first two access units must be stamped: the period is only
            // measurable from a stamped pair, and an unstamped access unit
            // arriving before then has nothing to interpolate from (the
            // documented fallback, exercised separately below).
            let stamped = i < UNSTAMPED_EVERY || i % UNSTAMPED_EVERY == 0;
            let dts = source_dts0 + i as i64 * FRAME_PERIOD;
            let pes = if stamped {
                pes_packet(ES_STREAM_ID_VIDEO, dts, Some(dts), &au)
            } else {
                pes_packet_untimed(ES_STREAM_ID_VIDEO, &au)
            };
            headers += 1;
            let packets = pes_packets(ES_PID_UNDER_TEST, cc, &pes);
            cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
            input.extend_from_slice(&packets);
        }
        assert!(
            video.samples.len() >= 20,
            "fixture too small for a meaningful interpolation test"
        );

        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&input).expect("valid timing");
        demux.finish().expect("valid timing");
        let samples: Vec<Sample> = std::iter::from_fn(|| demux.poll_event())
            .filter_map(|e| match e {
                DemuxEvent::Sample { sample, .. } => Some(sample),
                _ => None,
            })
            .collect();
        assert_eq!(
            samples.len(),
            headers,
            "one sample per fed access unit (video is one AU per PES here)"
        );

        // The dts series must advance by exactly one frame period per access
        // unit. The pre-fix behaviour gave every unstamped access unit the
        // previous one's dts, so the series alternated 0 / 3600 steps.
        let dts: Vec<i64> = samples
            .iter()
            .map(|s| s.timing.and_then(|t| t.dts()).expect("video dts"))
            .collect();
        let steps: Vec<i64> = dts.windows(2).map(|w| w[1] - w[0]).collect();
        assert!(
            steps.iter().all(|&d| d == FRAME_PERIOD),
            "every decode step must be one frame period ({FRAME_PERIOD} ticks); got {steps:?}"
        );
        assert!(
            samples
                .iter()
                .all(|s| s.timing.and_then(|t| t.duration()) == Some(FRAME_PERIOD as u32)),
            "no zero-duration sample may survive interpolation; durations: {:?}",
            samples
                .iter()
                .map(|s| s.timing.and_then(|t| t.duration()))
                .collect::<Vec<_>>()
        );
    }

    // ── Audio re-anchor threshold (issue B5) ───────────────────────────────

    /// One 44.1 kHz stereo AAC-LC access unit: a real ADTS header (built by
    /// this crate's own `aac_asc::build_adts_header`, ISO/IEC 13818-7 §6.2,
    /// `sampling_frequency_index = 4` = 44100 Hz) plus filler payload. Content
    /// is irrelevant here — this test is about the timestamp anchor, and
    /// `emit_audio_au` only needs `split_adts_frames` to find the frame.
    fn aac_44100_access_unit() -> Vec<u8> {
        /// AAC-LC: `profile = audio_object_type - 1 = 1`.
        const ADTS_PROFILE_AAC_LC: u8 = 1;
        /// `sampling_frequency_index` for 44100 Hz (ISO/IEC 14496-3 Table 1.16).
        const SFI_44100: u8 = 4;
        /// `channel_configuration` = 2 (stereo).
        const CHANNELS_STEREO: u8 = 2;
        const PAYLOAD_BYTES: usize = 128;

        let frame_len = (ADTS_HEADER_SIZE + PAYLOAD_BYTES) as u16;
        let header = broadcast_bitstream::aac_asc::build_adts_header(
            ADTS_PROFILE_AAC_LC,
            SFI_44100,
            CHANNELS_STEREO,
            frame_len,
        );
        let mut au = header.to_vec();
        au.resize(ADTS_HEADER_SIZE + PAYLOAD_BYTES, 0x21);
        au
    }

    /// PROVENANCE: synthesised, deliberately. The case under test is a
    /// **constant integer PES increment** at 44.1 kHz, and no committed
    /// capture here carries one — `fixtures/ts/h264-aac.ts` is 48 kHz, where
    /// 1024 samples is exactly 1920 ticks of 90 kHz and this class of drift
    /// cannot occur at all. The ADTS frames come from the crate's own
    /// spec-correct header builder, not hand-written bytes.
    ///
    /// The bug (issue B5 follow-up): the threshold was one intrinsic sample
    /// period — 3 ticks at 44.1 kHz — while `1024/44100 s` is `2089.795…`
    /// ticks, so a muxer stamping the rounded constant `2090` drifts `+0.204…`
    /// ticks per frame *on a perfectly continuous stream* and crossed the
    /// threshold roughly every 15 frames. `TimelineReanchored` was pure noise
    /// and the anchor was effectively inert.
    #[test]
    fn constant_increment_44100_aac_emits_no_timeline_reanchor() {
        /// What a muxer that rounds `1024 * 90000 / 44100` to an integer emits.
        const PES_INCREMENT_TICKS: i128 = 2090;
        const SAMPLE_RATE: Timescale = broadcast_core::timescale!(44_100);
        /// ~11.6 s of audio. Accumulated drift here is ~102 ticks: far past
        /// the old 3-tick threshold (which would have fired ~34 times), far
        /// short of the 1800-tick (20 ms) bound the fix derives.
        const FRAMES: i128 = 500;

        let au = aac_44100_access_unit();
        let mut anchor = AudioAnchor::default();
        let mut events: VecDeque<DemuxEvent> = VecDeque::new();
        for n in 0..FRAMES {
            let ts = n * PES_INCREMENT_TICKS;
            emit_audio_au(
                &AudioKind::Aac,
                SAMPLE_RATE,
                &mut anchor,
                &bytes::Bytes::copy_from_slice(&au),
                ts,
                ts,
                TrackId::new(1),
                EventProvenance::default(),
                &mut events,
            )
            .expect("valid timing");
        }

        assert!(
            events
                .iter()
                .any(|e| matches!(e, DemuxEvent::Sample { .. })),
            "sanity: the synthesised ADTS frames must actually split into samples"
        );
        let reanchors = events
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    DemuxEvent::Discontinuity {
                        kind: DiscontinuityKind::TimelineReanchored { .. },
                        ..
                    }
                )
            })
            .count();
        assert_eq!(
            reanchors, 0,
            "a constant-increment 44.1 kHz stream is continuous — the \
             rounding drift a real muxer accrues by construction must never be \
             reported as a discontinuity"
        );
    }

    /// The other half of the threshold contract: a **genuine** timeline gap
    /// (an encoder restart / splice) must still be reported, exactly once.
    #[test]
    fn a_real_timeline_gap_emits_exactly_one_reanchor() {
        const PES_INCREMENT_TICKS: i128 = 2090;
        const SAMPLE_RATE: Timescale = broadcast_core::timescale!(44_100);
        const FRAMES_BEFORE: i128 = 50;
        const FRAMES_AFTER: i128 = 50;
        /// Two seconds of 90 kHz — orders of magnitude past any muxer drift.
        const GAP_TICKS: i128 = 180_000;

        let au = aac_44100_access_unit();
        let mut anchor = AudioAnchor::default();
        let mut events: VecDeque<DemuxEvent> = VecDeque::new();
        let emit = |ts: i128, anchor: &mut AudioAnchor, events: &mut VecDeque<DemuxEvent>| {
            emit_audio_au(
                &AudioKind::Aac,
                SAMPLE_RATE,
                anchor,
                &bytes::Bytes::copy_from_slice(&au),
                ts,
                ts,
                TrackId::new(1),
                EventProvenance::default(),
                events,
            )
            .expect("valid timing");
        };
        for n in 0..FRAMES_BEFORE {
            emit(n * PES_INCREMENT_TICKS, &mut anchor, &mut events);
        }
        let resume = FRAMES_BEFORE * PES_INCREMENT_TICKS + GAP_TICKS;
        for n in 0..FRAMES_AFTER {
            emit(resume + n * PES_INCREMENT_TICKS, &mut anchor, &mut events);
        }

        let reanchors = events
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    DemuxEvent::Discontinuity {
                        kind: DiscontinuityKind::TimelineReanchored { .. },
                        ..
                    }
                )
            })
            .count();
        assert_eq!(
            reanchors, 1,
            "one genuine gap must produce exactly one TimelineReanchored — not \
             zero (the anchor silently absorbing a real splice) and not one \
             per following access unit"
        );
        let step = events
            .iter()
            .find_map(|e| match e {
                DemuxEvent::Discontinuity {
                    kind: DiscontinuityKind::TimelineReanchored { step },
                    ..
                } => Some(*step),
                _ => None,
            })
            .expect("the gap is reported");
        assert_eq!(step.timescale(), VIDEO_TIMESCALE);
        assert!(
            (step.ticks() - GAP_TICKS as i64).abs() <= PES_INCREMENT_TICKS as i64,
            "a forward gap reports the signed distance it moved: {step}"
        );
    }

    /// `split_adts_frames` must resync across PES payloads that don't start
    /// on a frame sync (issue #638 — the same defect reported for MP2, see
    /// `mpeg_legacy.rs`'s `mpeg_audio_resyncs_across_pes_boundaries`, applies
    /// identically to ADTS). Builds a real ADTS elementary stream from the
    /// real captured AAC frames in `fixtures/ts/h264-aac.ts` (re-synthesizing
    /// each frame's ADTS header from the track's real recovered config, the
    /// same way [`build_es_payload`] does for muxing), then re-chunks it at a
    /// fixed size that does not align to any real AAC frame length.
    #[test]
    fn adts_resyncs_across_pes_boundaries() {
        let mut path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        path.push("..");
        path.push("fixtures");
        path.push("ts");
        path.push("h264-aac.ts");
        let ts_bytes =
            std::fs::read(&path).unwrap_or_else(|e| panic!("read fixture {}: {e}", path.display()));

        let media = crate::collect::media_from_ts(&ts_bytes).expect("demux h264-aac.ts");
        let audio = media
            .tracks
            .iter()
            .find(|t| matches!(t.config(), CodecConfig::Aac { .. }))
            .expect("h264-aac.ts has an AAC track");
        let esds = match audio.config() {
            CodecConfig::Aac { esds, .. } => esds,
            _ => unreachable!(),
        };
        let dsi = esds
            .es_descriptor
            .decoder_config
            .as_ref()
            .and_then(|dc| dc.decoder_specific_info.as_ref())
            .expect("AAC esds carries a DecoderSpecificInfo");
        let asc = AudioSpecificConfig::parse(&dsi.data).expect("parse real AudioSpecificConfig");

        // Real ADTS ES: real captured AAC frame bytes, each with a freshly
        // synthesized (but spec-correct, config-derived) ADTS header.
        let mut es: Vec<u8> = Vec::new();
        for s in &audio.samples {
            let frame_len = (ADTS_HEADER_SIZE + s.data.len()) as u16;
            let hdr = asc
                .to_adts_header(frame_len)
                .expect("build real ADTS header");
            es.extend_from_slice(&hdr);
            es.extend_from_slice(&s.data);
        }
        assert!(
            audio.samples.len() >= 10,
            "fixture too small to be a meaningful resync test"
        );

        // Re-chunk at a fixed size (a realistic broadcast audio PES payload
        // size, several frames' worth) with no relation to any real AAC
        // frame length (~292 bytes average here), so PES payload boundaries
        // land mid-frame (issue #638).
        const CHUNK: usize = 2000;
        let mut recovered = 0usize;
        let mut off = 0usize;
        while off < es.len() {
            let end = (off + CHUNK).min(es.len());
            recovered += split_frames_with_tail::<AdtsSync>(
                &es[off..end],
                &mut broadcast_bitstream::Findings::new(),
            )
            .frames()
            .len();
            off = end;
        }

        // Before the #638-style fix, `split_adts_frames` bails at the first
        // byte that isn't a syncword and never resyncs, so only the chunks
        // that happen to start exactly on a frame boundary by chance yield
        // anything -- effectively none, for a chunk size unrelated to frame
        // length. Resync must recover the large majority of the real frames.
        assert!(
            recovered * 2 >= audio.samples.len(),
            "resync must recover most real AAC frames across misaligned \
             chunks (got {recovered} of {} real frames)",
            audio.samples.len()
        );
    }

    /// Loads the real AudioSpecificConfig recovered from `fixtures/ts/h264-aac.ts`
    /// plus its real per-frame AAC payloads, for building real (but
    /// re-headered) ADTS test frames — same real source `adts_resyncs_across_pes_boundaries`
    /// uses.
    fn real_aac_asc_and_samples() -> (AudioSpecificConfig, Vec<Vec<u8>>) {
        let mut path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        path.push("..");
        path.push("fixtures");
        path.push("ts");
        path.push("h264-aac.ts");
        let ts_bytes =
            std::fs::read(&path).unwrap_or_else(|e| panic!("read fixture {}: {e}", path.display()));

        let media = crate::collect::media_from_ts(&ts_bytes).expect("demux h264-aac.ts");
        let audio = media
            .tracks
            .into_iter()
            .find(|t| matches!(t.config(), CodecConfig::Aac { .. }))
            .expect("h264-aac.ts has an AAC track");
        let esds = match audio.config() {
            CodecConfig::Aac { esds, .. } => esds.clone(),
            _ => unreachable!(),
        };
        let dsi = esds
            .es_descriptor
            .decoder_config
            .as_ref()
            .and_then(|dc| dc.decoder_specific_info.as_ref())
            .expect("AAC esds carries a DecoderSpecificInfo")
            .clone();
        let asc = AudioSpecificConfig::parse(&dsi.data).expect("parse real AudioSpecificConfig");
        let samples: Vec<Vec<u8>> = audio.samples.iter().map(|s| s.data.to_vec()).collect();
        (asc, samples)
    }

    /// C11 (#1012): a CRC-protected ADTS frame (`protection_absent == 0`) is
    /// 9 bytes of header (fixed+variable header, 7, plus `adts_error_check()`'s
    /// 16-bit `crc_check`, 2 — ISO/IEC 13818-7 §6.2) before the raw data
    /// block. No local tool can generate a real CRC-protected ADTS stream:
    /// ffmpeg's `adts` muxer has no CRC-write option (`ffmpeg -h muxer=adts`
    /// lists none) and always emits `protection_absent = 1`; TSDuck doesn't
    /// encode audio at all. Per the fixture-first rule, this is hand-built
    /// directly from that spec clause's field layout, using the crate's own
    /// spec-cited `build_adts_header`/`parse_adts_header` for every OTHER
    /// field (profile/sfi/channels/frame_length) and only overriding
    /// `protection_absent` — the real payload bytes are the genuine captured
    /// AAC frames from `fixtures/ts/h264-aac.ts`.
    ///
    /// Before the fix, `emit_audio_au` always stripped a fixed 7 bytes, so
    /// the emitted sample began with the 2 CRC bytes glued in front of the
    /// real payload — this test's oracle is the exact real payload bytes
    /// before they were wrapped, so that leak is directly visible as a
    /// length/content mismatch.
    #[test]
    fn adts_crc_protected_frame_strips_crc_not_sample_data() {
        let (asc, samples) = real_aac_asc_and_samples();
        assert!(samples.len() >= 2, "fixture must carry several AAC frames");

        let mut events: VecDeque<DemuxEvent> = VecDeque::new();
        let mut anchor = AudioAnchor::default();
        let mut dts_uw: i128 = 0;
        for payload in samples.iter().take(5) {
            // ADTS_CRC_SIZE(2) accounted in frame_length, per §6.2's
            // frame_length = "length of this ADTS frame including headers
            // and error_check in bytes".
            let frame_len = (ADTS_HEADER_SIZE + ADTS_CRC_SIZE + payload.len()) as u16;
            let mut header = asc.to_adts_header(frame_len).expect("build ADTS header");
            header[1] &= !0x01; // protection_absent = 0 (CRC present)
            let mut au = header.to_vec();
            au.extend_from_slice(&[0x00, 0x00]); // crc_check (value irrelevant here)
            au.extend_from_slice(payload);

            emit_audio_au(
                &AudioKind::Aac,
                timescale(44_100),
                &mut anchor,
                &bytes::Bytes::copy_from_slice(&au),
                dts_uw as u64 as i128,
                dts_uw,
                TrackId::new(1),
                EventProvenance::default(),
                &mut events,
            )
            .expect("valid timing");
            dts_uw += AAC_SAMPLES_PER_FRAME as i128;
        }

        let emitted: Vec<Vec<u8>> = events
            .iter()
            .filter_map(|e| match e {
                DemuxEvent::Sample { sample, .. } => Some(sample.data.to_vec()),
                _ => None,
            })
            .collect();
        assert_eq!(emitted.len(), 5, "one sample per CRC-protected ADTS frame");
        for (i, (got, want)) in emitted.iter().zip(samples.iter().take(5)).enumerate() {
            assert_eq!(
                got, want,
                "sample {i}: CRC bytes must not leak into (or truncate) the real payload"
            );
        }
    }

    /// C11 (#1012): `number_of_raw_data_blocks_in_frame > 0` (a legal,
    /// if rare, ADTS encoding — several AAC frames packed into one ADTS
    /// frame) must scale the emitted sample's duration by the number of
    /// raw data blocks, not always assume one. Same real-data provenance
    /// and same "no local tool" note as the CRC test above (ffmpeg's own
    /// AAC encoders never emit `number_of_raw_data_blocks_in_frame > 0`
    /// either); two real captured AAC frames are concatenated into a single
    /// ADTS frame's raw-data area to build a real (if hand-assembled at the
    /// framing level) 2-block frame.
    #[test]
    fn adts_multi_raw_data_block_duration_is_multiplied() {
        let (asc, samples) = real_aac_asc_and_samples();
        assert!(samples.len() >= 2, "fixture must carry several AAC frames");

        let mut combined = samples[0].clone();
        combined.extend_from_slice(&samples[1]);
        let frame_len = (ADTS_HEADER_SIZE + combined.len()) as u16;
        let mut header = asc.to_adts_header(frame_len).expect("build ADTS header");
        header[6] |= 0x01; // number_of_raw_data_blocks_in_frame = 1 (2 blocks)
        let mut au = header.to_vec();
        au.extend_from_slice(&combined);

        let mut events: VecDeque<DemuxEvent> = VecDeque::new();
        let mut anchor = AudioAnchor::default();
        emit_audio_au(
            &AudioKind::Aac,
            timescale(44_100),
            &mut anchor,
            &bytes::Bytes::copy_from_slice(&au),
            0,
            0,
            TrackId::new(1),
            EventProvenance::default(),
            &mut events,
        )
        .expect("valid timing");

        let emitted: Vec<(Vec<u8>, Option<u32>)> = events
            .iter()
            .filter_map(|e| match e {
                DemuxEvent::Sample { sample, .. } => Some((
                    sample.data.to_vec(),
                    sample.timing.and_then(|t| t.duration()),
                )),
                _ => None,
            })
            .collect();
        assert_eq!(
            emitted.len(),
            1,
            "the whole 2-raw-data-block frame is one emitted sample"
        );
        assert_eq!(
            emitted[0].0, combined,
            "both raw data blocks' real bytes must be present, undamaged"
        );
        assert_eq!(
            emitted[0].1,
            Some(AAC_SAMPLES_PER_FRAME * 2),
            "duration must be (num_raw_data_blocks + 1) * AAC_SAMPLES_PER_FRAME, not just 1024"
        );
    }

    /// Build an ADTS frame per ISO/IEC 13818-7 Tables 5-9 from `blocks`
    /// (`blocks.len() - 1` = `number_of_raw_data_blocks_in_frame`), laying the
    /// bytes out independently of the demuxer (`adts_frame_payload`): header,
    /// then with `crc` the position table + header CRC + a per-block CRC word
    /// after every block. CRC words are non-zero junk so any leak shows.
    fn build_adts_frame(base: &[u8; 7], blocks: &[&[u8]], crc: bool) -> Vec<u8> {
        let n = blocks.len() - 1;
        let mut body = Vec::new();
        let mut positions = Vec::new();
        for (i, b) in blocks.iter().enumerate() {
            if i > 0 {
                positions.push(body.len() as u16); // offset from first block
            }
            body.extend_from_slice(b);
            if crc && n > 0 {
                body.extend_from_slice(&[0xC0 | i as u8, 0xDE]); // crc_check
            }
        }
        let mut tail = Vec::new();
        if crc {
            if n > 0 {
                for p in &positions {
                    tail.extend_from_slice(&p.to_be_bytes());
                }
            }
            tail.extend_from_slice(&[0xBE, 0xEF]); // header-level crc_check
        }
        tail.extend_from_slice(&body);
        let frame_length = 7 + tail.len();
        assert!(frame_length < (1 << 13));
        let mut h = *base;
        if crc {
            h[1] &= !0x01; // protection_absent = 0
        } else {
            h[1] |= 0x01;
        }
        // frame_length: bits 30..43 of the header = h[3][1:0], h[4], h[5][7:5].
        h[3] = (h[3] & !0x03) | ((frame_length >> 11) & 0x03) as u8;
        h[4] = ((frame_length >> 3) & 0xFF) as u8;
        h[5] = (h[5] & 0x1F) | (((frame_length & 0x07) as u8) << 5);
        h[6] = (h[6] & !0x03) | n as u8;
        let mut out = h.to_vec();
        out.extend_from_slice(&tail);
        out
    }

    fn demux_one_adts_frame(au: &[u8]) -> Vec<(Vec<u8>, Option<u32>)> {
        let mut events: VecDeque<DemuxEvent> = VecDeque::new();
        let mut anchor = AudioAnchor::default();
        emit_audio_au(
            &AudioKind::Aac,
            timescale(44_100),
            &mut anchor,
            &bytes::Bytes::copy_from_slice(au),
            0,
            0,
            TrackId::new(1),
            EventProvenance::default(),
            &mut events,
        )
        .expect("valid timing");
        events
            .iter()
            .filter_map(|e| match e {
                DemuxEvent::Sample { sample, .. } => Some((
                    sample.data.to_vec(),
                    sample.timing.and_then(|t| t.duration()),
                )),
                _ => None,
            })
            .collect()
    }

    /// #1012: multi-raw-data-block ADTS frames, with and without CRC
    /// (ISO/IEC 13818-7 §6.2 Tables 5-7), spec-laid-out synthetic blocks of
    /// different lengths: the position table and every CRC word must be
    /// stripped, leaving only the concatenated raw_data_block payloads.
    #[test]
    fn adts_multi_block_with_crc_strips_positions_and_crcs() {
        let (asc, _) = real_aac_asc_and_samples();
        let base = asc.to_adts_header(7).expect("base header");
        let all: [&[u8]; 4] = [
            &[0x11; 5],
            &[0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28],
            &[0x33; 3],
            &[0x44; 9],
        ];
        for n_blocks in 1..=4usize {
            for crc in [false, true] {
                let blocks = &all[..n_blocks];
                let au = build_adts_frame(&base, blocks, crc);
                let got = demux_one_adts_frame(&au);
                assert_eq!(got.len(), 1, "n_blocks={n_blocks} crc={crc}");
                let want: Vec<u8> = blocks.concat();
                assert_eq!(got[0].0, want, "n_blocks={n_blocks} crc={crc}");
                assert_eq!(
                    got[0].1,
                    Some(AAC_SAMPLES_PER_FRAME * n_blocks as u32),
                    "n_blocks={n_blocks} crc={crc}"
                );
            }
        }
    }

    /// #1012: real AAC frames from `h264-aac.ts` re-framed as multi-block
    /// CRC-protected ADTS frames must demux to exactly the same bytes as the
    /// original single-block frames, concatenated.
    #[test]
    fn adts_multi_block_crc_reframed_real_aac_is_byte_identical() {
        let (asc, samples) = real_aac_asc_and_samples();
        let base = asc.to_adts_header(7).expect("base header");
        for n_blocks in 2..=4usize {
            let mut checked = 0;
            for chunk in samples.chunks_exact(n_blocks).take(20) {
                let blocks: Vec<&[u8]> = chunk.iter().map(|v| v.as_slice()).collect();
                let au = build_adts_frame(&base, &blocks, true);
                let got = demux_one_adts_frame(&au);
                assert_eq!(got.len(), 1);
                assert_eq!(got[0].0, chunk.concat(), "n_blocks={n_blocks}");
                checked += 1;
            }
            assert!(checked >= 5, "fixture too small ({checked} groups)");
        }
    }

    /// #1012: a malformed position table never rejects the frame; it degrades
    /// to stripping only the header-level CRC and position table.
    #[test]
    fn adts_multi_block_crc_bad_position_table_degrades_not_rejects() {
        let (asc, _) = real_aac_asc_and_samples();
        let base = asc.to_adts_header(7).expect("base header");
        let mut au = build_adts_frame(&base, &[&[0x11; 6], &[0x22; 6]], true);
        // position[1] (bytes 7..9) -> out of range
        au[7] = 0x7F;
        au[8] = 0xFF;
        let got = demux_one_adts_frame(&au);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].0.len(), au.len() - (7 + 2 + 2));
    }

    /// Every DVB descriptor-disambiguated `stream_type` (`0x06`/`0x15`) with
    /// a recognised Dolby/DTS descriptor reclassifies from opaque data to the
    /// matching audio codec (issue #641). The end-to-end E-AC-3 case (real
    /// captured syncframes, full PMT-parse-through-sample-recovery path) is
    /// covered by `transmux/tests/it/dolby.rs`'s
    /// `dvb_0x06_enhanced_ac3_descriptor_classifies_as_eac3`; this covers the
    /// other two descriptor tags at the classification-function level.
    #[test]
    fn refine_with_descriptors_recognises_every_dolby_dts_tag() {
        let ac3_desc = [DESC_TAG_AC3, 1, 0x40];
        assert_eq!(
            Codec::Data(STREAM_TYPE_PES_PRIVATE)
                .refine_with_descriptors(STREAM_TYPE_PES_PRIVATE, &ac3_desc),
            Codec::Ac3
        );

        let dts_desc = [DESC_TAG_DTS, 1, 0x00];
        assert_eq!(
            Codec::Data(STREAM_TYPE_METADATA_PES)
                .refine_with_descriptors(STREAM_TYPE_METADATA_PES, &dts_desc),
            Codec::Dts,
            "0x15 (metadata in PES) is also descriptor-disambiguated"
        );

        let eac3_desc = [DESC_TAG_ENHANCED_AC3, 1, 0x00];
        assert_eq!(
            Codec::Data(STREAM_TYPE_PES_PRIVATE)
                .refine_with_descriptors(STREAM_TYPE_PES_PRIVATE, &eac3_desc),
            Codec::Eac3
        );
    }

    /// A `0x06`/`0x15` stream with no Dolby/DTS descriptor (e.g. DVB
    /// subtitles, tag `0x59`) must stay opaque data, not be misclassified as
    /// audio.
    #[test]
    fn refine_with_descriptors_leaves_non_audio_0x06_as_data() {
        const DESC_TAG_SUBTITLING: u8 = 0x59;
        let subtitle_desc = [DESC_TAG_SUBTITLING, 3, 0x65, 0x6E, 0x67];
        assert_eq!(
            Codec::Data(STREAM_TYPE_PES_PRIVATE)
                .refine_with_descriptors(STREAM_TYPE_PES_PRIVATE, &subtitle_desc),
            Codec::Data(STREAM_TYPE_PES_PRIVATE)
        );
    }

    /// An ES_info loop ending in one stray Dolby/DTS tag byte (no length
    /// byte) carries no such descriptor: the stream stays private data
    /// (#4458).
    #[test]
    fn a_lone_trailing_audio_tag_byte_does_not_reclassify_the_stream() {
        for tag in [DESC_TAG_AC3, DESC_TAG_ENHANCED_AC3, DESC_TAG_DTS] {
            let es_info = [0x0A, 4, b'e', b'n', b'g', 0x00, tag];
            assert_eq!(
                Codec::Data(STREAM_TYPE_PES_PRIVATE)
                    .refine_with_descriptors(STREAM_TYPE_PES_PRIVATE, &es_info),
                Codec::Data(STREAM_TYPE_PES_PRIVATE),
                "tag 0x{tag:02X}"
            );
        }
    }

    fn dovi_es_info(profile_word: u16, flags: u16, dependency: Option<u16>) -> Vec<u8> {
        let mut es = vec![0x05, 4, b'D', b'O', b'V', b'I'];
        let mut body = vec![1u8, 0];
        body.extend_from_slice(&((profile_word << 9) | flags).to_be_bytes());
        if let Some(pid) = dependency {
            body.extend_from_slice(&(pid << 3).to_be_bytes());
        }
        body.push(0x10);
        es.push(dvb_si::descriptors::dovi_video_stream::TAG);
        es.push(body.len() as u8);
        es.extend_from_slice(&body);
        es
    }

    #[test]
    fn dovi_hevc_reclassification_needs_base_layer_and_hevc_profile() {
        let classify = |es: &[u8]| {
            Codec::Data(STREAM_TYPE_PES_PRIVATE)
                .refine_with_descriptors(STREAM_TYPE_PES_PRIVATE, es)
        };
        let bl_rpu = 0b101;
        assert_eq!(classify(&dovi_es_info(8, bl_rpu, None)), Codec::Hevc);
        assert_eq!(
            classify(&dovi_es_info(10, bl_rpu, None)),
            Codec::Data(STREAM_TYPE_PES_PRIVATE),
            "profile 10 is not HEVC"
        );
        let el_rpu_only = 0b110;
        assert_eq!(
            classify(&dovi_es_info(7, el_rpu_only, Some(0x101))),
            Codec::Data(STREAM_TYPE_PES_PRIVATE),
            "an EL-only PID is not a standalone HEVC track"
        );
    }

    /// A `stream_type` outside the descriptor-disambiguated set (`0x06`/
    /// `0x15`) must never be reclassified, even if its ES_info descriptor
    /// loop happens to contain a Dolby/DTS tag byte -- the descriptor scan
    /// only applies to the two `stream_type`s DVB actually disambiguates this
    /// way.
    #[test]
    fn refine_with_descriptors_ignores_other_stream_types() {
        let eac3_desc = [DESC_TAG_ENHANCED_AC3, 1, 0x00];
        assert_eq!(
            Codec::H264.refine_with_descriptors(STREAM_TYPE_AVC, &eac3_desc),
            Codec::H264
        );
    }

    /// F1: a PID declared by two PMTs (an ordinary shared audio/subtitle
    /// component across programs in a DVB multiplex) must not be torn down
    /// just because *one* declaring PMT reclassifies its codec while the
    /// other program's declaration is unchanged — `apply_pmt_diff`'s
    /// codec-changed branch must consult the same `es_declarers` refcount the
    /// "removed" branch already does. Must fail before the fix: without the
    /// check, `remove_track` ran unconditionally on a codec change,
    /// destroying the shared track (new `track_id`, spurious
    /// `TrackRemoved`/`TrackAdded`) even though the other program's
    /// `applied_es` still lists it.
    ///
    /// Also exercises the decided conflict policy for the two-programs/
    /// different-codecs case (documented on the fix): reclassification is
    /// refused while any other declarer remains, and only proceeds once this
    /// PMT is the *last* declarer.
    #[test]
    fn codec_change_on_shared_pid_does_not_tear_down_other_program_track() {
        const PMT_A: u16 = 0x1000;
        const PMT_B: u16 = 0x1001;
        const SHARED_PID: Pid = Pid::from_const(0x0050);
        const STREAM_TYPE: u8 = 0x7F; // opaque data, PES-carried (see `data_carriage`)

        let mut demux = StreamingTsDemux::new(test_limits());

        // PMT A declares the shared PID; PMT B declares it too (same codec).
        demux
            .apply_pmt_diff(
                Pid::from_const(PMT_A),
                &BTreeSet::new(),
                alloc::vec![(SHARED_PID, Codec::Data(STREAM_TYPE), Vec::new())],
            )
            .expect("valid timing");
        demux
            .apply_pmt_diff(
                Pid::from_const(PMT_B),
                &BTreeSet::new(),
                alloc::vec![(SHARED_PID, Codec::Data(STREAM_TYPE), Vec::new())],
            )
            .expect("valid timing");
        assert_eq!(
            demux.es_declarers.get(&SHARED_PID).map(|d| d.len()),
            Some(2),
            "both PMTs must be recorded as declarers of the shared PID"
        );

        // Promote it straight to `Live`, mirroring what real config recovery
        // would do: `ConfigProbe::Data` resolves on the very first access
        // unit (it needs no in-band header at all), so this is a faithful
        // shortcut, not a fabricated state.
        let carriage = data_carriage(STREAM_TYPE);
        assert_eq!(carriage, DataCarriage::Pes);
        demux.streams.get_mut(&SHARED_PID).unwrap().track =
            Some(TrackState::Parked(Box::new(ParkedTrack {
                config: CodecConfig::Data {
                    identity: crate::ir::DataIdentity::Ts {
                        stream_type: STREAM_TYPE,
                        descriptors: Vec::new(),
                        carriage,
                    },
                },
                timescale: VIDEO_TIMESCALE,
                kind: LiveKind::Data {
                    pending: None,
                    last_duration: 0,
                },
                backlog: Vec::new(),
            })));
        demux.try_promote_ready().expect("valid timing");
        let track_id_before = match demux.streams.get(&SHARED_PID).unwrap().track.as_ref() {
            Some(TrackState::Live(live)) => live.track_id,
            _ => panic!("expected the shared PID to be Live after promotion"),
        };
        while demux.poll_event().is_some() {} // drain TrackAdded — not under test here

        // PMT A reclassifies the PID's codec. PMT B's `applied_es` (the
        // diff baseline passed in on its own behalf) still lists the PID
        // unchanged — this call only ever represents PMT A's own view.
        let mut pmt_a_applied = BTreeSet::new();
        pmt_a_applied.insert(SHARED_PID);
        demux
            .apply_pmt_diff(
                Pid::from_const(PMT_A),
                &pmt_a_applied,
                alloc::vec![(SHARED_PID, Codec::Ac3, Vec::new())],
            )
            .expect("valid timing");

        // The shared track must survive, unchanged, with its original
        // track_id — PMT B still declares it, so PMT A's reclassification
        // alone must not tear it down.
        match demux
            .streams
            .get(&SHARED_PID)
            .and_then(|s| s.track.as_ref())
        {
            Some(TrackState::Live(live)) => assert_eq!(
                live.track_id, track_id_before,
                "shared track must keep its original track_id"
            ),
            _ => {
                panic!("expected the shared track to survive PMT A's reclassification, still Live")
            }
        }
        assert!(
            !demux
                .events
                .iter()
                .any(|ev| matches!(ev, DemuxEvent::TrackRemoved { .. })),
            "PMT A's reclassification must not remove a track PMT B still declares"
        );
        assert_eq!(
            demux.streams.get(&SHARED_PID).unwrap().codec,
            Codec::Data(STREAM_TYPE),
            "the existing classification wins while another declarer disagrees"
        );

        // Now PMT B drops its declaration entirely — PMT A becomes the sole
        // (last) declarer.
        let mut pmt_b_applied = BTreeSet::new();
        pmt_b_applied.insert(SHARED_PID);
        demux
            .apply_pmt_diff(Pid::from_const(PMT_B), &pmt_b_applied, Vec::new())
            .expect("valid timing");
        assert_eq!(
            demux.es_declarers.get(&SHARED_PID).map(|d| d.len()),
            Some(1),
            "PMT A must be the sole remaining declarer"
        );

        // PMT A reclassifies again: as the *last* declarer, the
        // teardown-and-rebuild now proceeds.
        demux
            .apply_pmt_diff(
                Pid::from_const(PMT_A),
                &pmt_a_applied,
                alloc::vec![(SHARED_PID, Codec::Aac, Vec::new())],
            )
            .expect("valid timing");
        assert!(
            demux
                .events
                .iter()
                .any(|ev| matches!(ev, DemuxEvent::TrackRemoved { .. })),
            "once PMT A is the last declarer, its reclassification must actually tear down \
             the old track"
        );
        assert_eq!(demux.streams.get(&SHARED_PID).unwrap().codec, Codec::Aac);
    }

    /// F3: re-registering a PID after a codec-changed teardown (issue F1's
    /// `remove_track` + `register_new_es_at` pair) must preserve its original
    /// PMT-declaration-order slot, not lose it to the back of `codec_order`/
    /// `data_order` — the order backs `TrackAdded` emission order and gates
    /// promotion (`try_promote_ready`), so losing the slot reorders both.
    /// Must fail before the fix (the old `register_new_es` always appended).
    #[test]
    fn codec_change_reregistration_preserves_declaration_order_slot() {
        const PMT: u16 = 0x1000;
        const PID_X: Pid = Pid::from_const(0x0050);
        const PID_Y: Pid = Pid::from_const(0x0051);

        let mut demux = StreamingTsDemux::new(test_limits());
        demux
            .apply_pmt_diff(
                Pid::from_const(PMT),
                &BTreeSet::new(),
                alloc::vec![
                    (PID_X, Codec::Data(0x06), Vec::new()),
                    (PID_Y, Codec::Data(0x07), Vec::new()),
                ],
            )
            .expect("valid timing");
        assert_eq!(demux.data_order, alloc::vec![PID_X, PID_Y]);

        // PID X's stream_type changes (still opaque `Codec::Data`, so the
        // codec-changed teardown path runs) while PID Y is untouched.
        let mut old_applied = BTreeSet::new();
        old_applied.insert(PID_X);
        old_applied.insert(PID_Y);
        demux
            .apply_pmt_diff(
                Pid::from_const(PMT),
                &old_applied,
                alloc::vec![
                    (PID_X, Codec::Data(0x08), Vec::new()),
                    (PID_Y, Codec::Data(0x07), Vec::new()),
                ],
            )
            .expect("valid timing");

        assert_eq!(
            demux.data_order,
            alloc::vec![PID_X, PID_Y],
            "PID X must keep its original (first) declaration-order slot, not move to the back"
        );
        assert_eq!(demux.streams.get(&PID_X).unwrap().codec, Codec::Data(0x08));
    }

    // ── InputDegradation tests (issue #778) ─────────────────────────────────

    /// A valid TS null packet (PID 0x1FFF, AFC=01, CC=0).
    pub(crate) fn null_packet() -> [u8; TS_PACKET_SIZE] {
        let mut p = [0xFFu8; TS_PACKET_SIZE];
        p[0] = 0x47;
        p[1] = 0x1F;
        p[2] = 0xFF;
        p[3] = 0x10;
        p
    }

    /// Helper: build a TS packet with explicit tei, pusi, pid, cc, adaptation
    /// field, and payload.
    fn ts_packet_degradation(
        tei: bool,
        pid: Pid,
        cc: u8,
        afc: u8,
        adaptation: Option<&[u8]>,
        payload: &[u8],
    ) -> [u8; TS_PACKET_SIZE] {
        let mut p = [0xFFu8; TS_PACKET_SIZE];
        p[0] = 0x47;
        p[1] = (if tei { 0x80 } else { 0x00 }) | ((pid.value() >> 8) as u8 & PID_HI_MASK);
        p[2] = (pid.value() & 0xFF) as u8;
        p[3] = afc | (cc & 0x0F);

        let mut off = 4usize;
        if let Some(af) = adaptation {
            let af_len = af.len() as u8;
            p[off] = af_len;
            off += 1;
            p[off..off + af.len()].copy_from_slice(af);
            off += af.len();
        }
        // Copy payload into remaining space.
        let payload_end = off + payload.len().min(TS_PACKET_SIZE - off);
        p[off..payload_end].copy_from_slice(&payload[..payload_end - off]);
        p
    }

    // ── TEI test ────────────────────────────────────────────────────────────

    #[test]
    fn tei_set_packet_emits_transport_error() {
        let mut demux = StreamingTsDemux::new(test_limits());
        // Bootstrap TsResync lock with enough null packets.
        let null = null_packet();
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
            demux.feed(&null).expect("valid timing");
        }
        let pkt = ts_packet_degradation(
            true, // tei
            Pid::from_const(0x0100),
            0,
            0x10, // AFC=01 (payload only)
            None,
            b"some payload",
        );
        demux.feed(&pkt).expect("valid timing");
        let events: Vec<_> = std::iter::from_fn(|| demux.poll_event()).collect();
        let degraded: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                DemuxEvent::InputDegraded {
                    kind, provenance, ..
                } => Some((*kind, *provenance)),
                _ => None,
            })
            .collect();
        assert_eq!(degraded.len(), 1, "expected exactly one InputDegraded");
        assert_eq!(degraded[0].0, InputDegradation::TransportError);
        assert_eq!(degraded[0].1.pid, Some(Pid::from_const(0x0100)));
        // packet_index includes the bootstrap null packets.
        assert_eq!(
            degraded[0].1.packet_index,
            Some(mpeg_ts::resync::LOCK_CONFIRMATIONS as u64 + 1)
        );
    }

    // ── Clean fixture: h264-aac.ts produces zero InputDegraded ───────────────

    #[test]
    fn h264_aac_clean_fixture_produces_zero_input_degraded() {
        let mut path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        path.push("..");
        path.push("fixtures");
        path.push("ts");
        path.push("h264-aac.ts");
        let data = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));

        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&data).expect("valid timing");
        demux.finish().expect("valid timing");
        let degraded: Vec<_> = std::iter::from_fn(|| demux.poll_event())
            .filter(|e| matches!(e, DemuxEvent::InputDegraded { .. }))
            .collect();
        assert!(
            degraded.is_empty(),
            "h264-aac.ts must produce zero InputDegraded events, got {degraded:?}"
        );
    }

    // ── m6-discontinuity.ts smoke ───────────────────────────────────────────

    /// The m6-discontinuity fixture is a real, lossy capture — it has genuine
    /// CC gaps AND signalled discontinuities. This test asserts the gap count
    /// matches media-doctor's CcAnomalyCheck (877) — the two must agree.
    #[test]
    fn m6_discontinuity_fixture_gap_count_matches_media_doctor() {
        let mut path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        path.push("..");
        path.push("fixtures");
        path.push("ts");
        path.push("m6-discontinuity.ts");
        let data = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));

        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&data).expect("valid timing");
        demux.finish().expect("valid timing");

        let gap_count = std::iter::from_fn(|| demux.poll_event())
            .filter(|e| {
                matches!(
                    e,
                    DemuxEvent::InputDegraded {
                        kind: InputDegradation::ContinuityGap { .. },
                        ..
                    }
                )
            })
            .count();
        assert_eq!(
            gap_count, 877,
            "m6-discontinuity.ts must produce exactly 877 ContinuityGap events \
             (matching media-doctor CcAnomalyCheck); any divergence means the \
             exclusion rules disagree with the two in-repo reference \
             implementations"
        );
    }

    /// The same fixture — CC gaps AND signalled discontinuities. This test
    /// just confirms the fixture plays through without panicking and that
    /// signalled discontinuities are still observed as `Discontinuity` events.
    #[test]
    fn m6_discontinuity_fixture_plays_through() {
        let mut path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        path.push("..");
        path.push("fixtures");
        path.push("ts");
        path.push("m6-discontinuity.ts");
        let data = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));

        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&data).expect("valid timing");
        demux.finish().expect("valid timing");

        let mut saw_discontinuity = false;
        while let Some(event) = demux.poll_event() {
            if matches!(event, DemuxEvent::Discontinuity { .. }) {
                saw_discontinuity = true;
            }
        }
        assert!(
            saw_discontinuity,
            "m6-discontinuity.ts must produce at least one Discontinuity event"
        );
    }

    // ── Legal duplicate: same CC + identical payload emits nothing ──────────

    #[test]
    fn legal_duplicate_same_cc_and_identical_payload_emits_nothing() {
        let mut demux = StreamingTsDemux::new(test_limits());
        // Bootstrap TsResync lock.
        let null = null_packet();
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
            demux.feed(&null).expect("valid timing");
        }
        let payload = b"duplicate payload bytes";
        let pkt = |cc: u8| -> [u8; TS_PACKET_SIZE] {
            let mut p = [0xFFu8; TS_PACKET_SIZE];
            p[0] = 0x47;
            p[1] = 0x00; // PID=0
            p[2] = 0x31; // PID=0x0031
            p[3] = 0x10 | (cc & 0x0F); // AFC=01
            let end = 4 + payload.len().min(TS_PACKET_SIZE - 4);
            p[4..end].copy_from_slice(&payload[..end - 4]);
            p
        };

        // First packet: CC=0.
        demux.feed(&pkt(0)).expect("valid timing");
        // Second packet: legal duplicate — same CC=0, identical payload.
        demux.feed(&pkt(0)).expect("valid timing");

        let degraded: Vec<_> = std::iter::from_fn(|| demux.poll_event())
            .filter(|e| matches!(e, DemuxEvent::InputDegraded { .. }))
            .collect();
        assert!(
            degraded.is_empty(),
            "legal duplicate must not emit InputDegraded, got {degraded:?}"
        );
    }

    // ── r04-W49: duplicates are not reassembled; gap AUs are dropped ────────

    /// ITU-T H.222.0 §2.4.3.3: "In transport streams, duplicate packets may be
    /// sent as two, and only two, consecutive transport stream packets of the
    /// same PID… In duplicate packets each byte of the original packet shall be
    /// duplicated, with the exception that in the program clock reference
    /// fields, if present, a valid value shall be encoded." The decoder shall
    /// discard the duplicate — the demux used to detect it for the CC check and
    /// then feed it to the reassembler anyway, so the PES contained those 184
    /// bytes twice and every access unit was corrupt.
    ///
    /// Real packet layout: a PES header + `PES_packet_length` spanning two TS
    /// packets on one PID, each sent twice (the second copy re-encoding its PCR
    /// so the pair is a legal duplicate only under the byte-compare-except-PCR
    /// rule the shared `ts_dup` helper implements). The delivered sample must be
    /// one whole PES payload, with no byte repeated.
    #[test]
    fn legal_duplicate_packets_are_not_reassembled_twice() {
        /// A private-PES data stream (`stream_type` 0x06) carried as one
        /// `Sample` per PES — the simplest carrier for a byte-exact check.
        const DATA_BYTES: usize = 1000;

        // Two TS payloads' worth of PES: 4-byte start code + length + flags +
        // `PES_header_data_length` 0, then the payload — long enough to span
        // two packets so a duplicated continuation really would append twice.
        let body: Vec<u8> = (0..DATA_BYTES).map(|i| (i & 0xFF) as u8).collect();
        let pes_len = (3 + body.len()) as u16;
        let mut pes = Vec::new();
        pes.extend_from_slice(&[0x00, 0x00, 0x01, 0xBD]);
        pes.extend_from_slice(&pes_len.to_be_bytes());
        pes.push(0x80); // '10' marker, not scrambled
        pes.push(0x00); // PTS_DTS_flags = '00'
        pes.push(0x00); // PES_header_data_length = 0
        pes.extend_from_slice(&body);
        assert!(
            pes.len() > TS_MAX_PAYLOAD_BYTES,
            "the PES must span more than one TS packet for this test to mean anything"
        );

        let mut input = Vec::new();
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
            input.extend_from_slice(&null_packet());
        }
        input.extend_from_slice(&psi_section_packets(
            PAT_PID_UNDER_TEST,
            0,
            TABLE_ID_PAT,
            &pat_body(),
        ));
        input.extend_from_slice(&psi_section_packets(
            PMT_PID_UNDER_TEST,
            0,
            TABLE_ID_PMT,
            &pmt_body(ES_PID_UNDER_TEST, STREAM_TYPE_PES_PRIVATE),
        ));

        // Every packet of the PES is followed by its legal §2.4.3.3 duplicate
        // (same CC, same bytes). The duplicate of the *first* packet is the
        // decisive one: it must not be appended to the access unit in
        // progress, or the payload gains 184 spurious bytes in the middle.
        let mut cc = 0u8;
        let mut sent = 0usize;
        let mut dups = 0usize;
        while sent < pes.len() {
            let take = (pes.len() - sent).min(TS_MAX_PAYLOAD_BYTES);
            let mut pkt = [0xFFu8; TS_PACKET_SIZE];
            pkt[0] = 0x47;
            pkt[1] = ((ES_PID_UNDER_TEST.value() >> 8) as u8 & PID_HI_MASK)
                | if sent == 0 { 0x40 } else { 0x00 };
            pkt[2] = (ES_PID_UNDER_TEST.value() & 0xFF) as u8;
            pkt[3] = 0x10 | (cc & 0x0F);
            pkt[4..4 + take].copy_from_slice(&pes[sent..sent + take]);
            input.extend_from_slice(&pkt);
            // The legal duplicate: same CC, byte-identical (a re-encoded PCR
            // would also be legal, but this PES carries no PCR).
            input.extend_from_slice(&pkt);
            dups += 1;
            sent += take;
            cc = cc.wrapping_add(1);
        }
        assert!(
            dups >= 3,
            "the PES must span several packets for a duplicate append to be observable ({dups} packets)"
        );

        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&input).expect("valid timing");
        demux.finish().expect("valid timing");
        let samples: Vec<Sample> = std::iter::from_fn(|| demux.poll_event())
            .filter_map(|e| match e {
                DemuxEvent::Sample { sample, .. } => Some(sample),
                _ => None,
            })
            .collect();
        assert!(
            dups >= 2,
            "the fixture must really contain duplicates ({dups} emitted)"
        );
        assert_eq!(samples.len(), 1, "one PES => one Data sample");
        assert_eq!(
            samples[0].data.as_ref(),
            body.as_slice(),
            "the delivered sample must be the PES *payload* exactly once — a reassembled duplicate appends its 184 bytes a second time"
        );
    }

    /// A continuity-counter gap loses at least one 184-byte payload, so the
    /// access unit being reassembled is missing bytes. The demux must drop it,
    /// not deliver it truncated — the IR cannot tell a complete PES from a
    /// truncated one, so every downstream muxer would write the corruption out.
    ///
    /// The *next* access unit, which begins with its own `payload_unit_start`,
    /// is intact from its first byte and must still be delivered.
    #[test]
    fn cc_gap_drops_the_access_unit_it_truncated_but_not_the_next_one() {
        let au1 = long_data_au();
        let au2 = long_data_au_alt();
        let pes1 = untimed_pes(ES_STREAM_ID_PRIVATE_DATA, &au1);
        let pes2 = untimed_pes(ES_STREAM_ID_PRIVATE_DATA, &au2);
        assert!(
            pes1.len() > TS_MAX_PAYLOAD_BYTES && pes2.len() > TS_MAX_PAYLOAD_BYTES,
            "both access units must span more than one TS packet"
        );

        let mut input = Vec::new();
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
            input.extend_from_slice(&null_packet());
        }
        input.extend_from_slice(&psi_section_packets(
            PAT_PID_UNDER_TEST,
            0,
            TABLE_ID_PAT,
            &pat_body(),
        ));
        input.extend_from_slice(&psi_section_packets(
            PMT_PID_UNDER_TEST,
            0,
            TABLE_ID_PMT,
            &pmt_body(ES_PID_UNDER_TEST, STREAM_TYPE_PES_PRIVATE),
        ));

        // AU 1: only its first packet survives; the continuation is lost, so
        // the next packet on the PID jumps the CC by two. AU 2 follows with
        // its own `payload_unit_start`, whole.
        let pkt1 = pes_packets(ES_PID_UNDER_TEST, 0, &pes1);
        assert_eq!(pkt1.len(), 2 * TS_PACKET_SIZE, "AU 1 must span two packets");
        input.extend_from_slice(&pkt1[..TS_PACKET_SIZE]);
        let pkt2 = pes_packets(ES_PID_UNDER_TEST, 2, &pes2);

        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&input).expect("valid timing");
        demux.feed(&pkt2).expect("valid timing");
        demux.finish().expect("valid timing");

        let degraded = std::iter::from_fn(|| demux.poll_event()).any(|e| {
            matches!(
                e,
                DemuxEvent::InputDegraded {
                    kind: InputDegradation::ContinuityGap { .. },
                    ..
                }
            )
        });
        assert!(
            degraded,
            "the lost continuation must be reported as a CC gap"
        );

        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&input).expect("valid timing");
        demux.feed(&pkt2).expect("valid timing");
        demux.finish().expect("valid timing");
        let samples: Vec<Sample> = std::iter::from_fn(|| demux.poll_event())
            .filter_map(|e| match e {
                DemuxEvent::Sample { sample, .. } => Some(sample),
                _ => None,
            })
            .collect();
        assert_eq!(
            samples.len(),
            1,
            "only the intact access unit may be delivered, got {} samples",
            samples.len()
        );
        assert_eq!(
            samples[0].data.as_ref(),
            au2.as_slice(),
            "the delivered sample must be the second, whole access unit"
        );
    }

    // ── CC gap (synthetic) ──────────────────────────────────────────────────

    #[test]
    fn cc_gap_emits_continuity_gap() {
        let mut demux = StreamingTsDemux::new(test_limits());
        // Bootstrap TsResync lock.
        let null = null_packet();
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
            demux.feed(&null).expect("valid timing");
        }
        let payload_a = b"first packet";
        let payload_b = b"second different";
        let pkt = |cc: u8, payload: &[u8]| -> [u8; TS_PACKET_SIZE] {
            let mut p = [0xFFu8; TS_PACKET_SIZE];
            p[0] = 0x47;
            p[1] = 0x00;
            p[2] = 0x42; // PID=0x0042
            p[3] = 0x10 | (cc & 0x0F); // AFC=01
            let end = 4 + payload.len().min(TS_PACKET_SIZE - 4);
            p[4..end].copy_from_slice(&payload[..end - 4]);
            p
        };

        // First packet: CC=0.
        demux.feed(&pkt(0, payload_a)).expect("valid timing");
        // Second packet: CC=5 (gap: expected=1, got=5), different payload.
        demux.feed(&pkt(5, payload_b)).expect("valid timing");

        let degraded: Vec<_> = std::iter::from_fn(|| demux.poll_event())
            .filter_map(|e| match e {
                DemuxEvent::InputDegraded {
                    kind, provenance, ..
                } => Some((kind, provenance)),
                _ => None,
            })
            .collect();
        assert_eq!(
            degraded.len(),
            1,
            "expected exactly one InputDegraded on CC gap"
        );
        assert_eq!(
            degraded[0].0,
            InputDegradation::ContinuityGap {
                expected: 1,
                got: 5
            }
        );
        assert_eq!(degraded[0].1.pid, Some(Pid::from_const(0x0042)));
        // packet_index of the second packet (the gap), offset by bootstrap nulls.
        assert_eq!(
            degraded[0].1.packet_index,
            Some(mpeg_ts::resync::LOCK_CONFIRMATIONS as u64 + 2)
        );
    }

    // ── Mutation proof: disabling duplicate check produces false positives ──

    /// Confirms that the duplicate-detection exclusion is load-bearing: if we
    /// craft a synthetic scenario where a legal duplicate would appear and
    /// assert that the *undecorated* CC gap fires, the test must PASS (the
    /// real implementation skips duplicates correctly, so this test documents
    /// that duplicates are NOT reported). The mutation proof is the inverse:
    /// if an engineer removes the duplicate check, the CC=0 duplicate packet
    /// WOULD fire a ContinuityGap — but since we're testing the actual code
    /// (not a mutated copy), we assert the gap is absent.
    #[test]
    fn mutation_proof_duplicate_exclusion_is_load_bearing() {
        // This test exercises the duplicate path: two packets on same PID,
        // same CC, identical payload. If duplicate detection were removed,
        // the second packet would trigger a ContinuityGap { expected: 1, got: 0 }.
        // Since the real code skips it, we expect zero InputDegraded.
        let mut demux = StreamingTsDemux::new(test_limits());
        // Bootstrap TsResync lock.
        let null = null_packet();
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
            demux.feed(&null).expect("valid timing");
        }
        let payload = b"identical";
        let pkt = |cc: u8| -> [u8; TS_PACKET_SIZE] {
            let mut p = [0xFFu8; TS_PACKET_SIZE];
            p[0] = 0x47;
            p[1] = 0x00;
            p[2] = 0x55;
            p[3] = 0x10 | (cc & 0x0F);
            let end = 4 + payload.len().min(TS_PACKET_SIZE - 4);
            p[4..end].copy_from_slice(&payload[..end - 4]);
            p
        };
        demux.feed(&pkt(0)).expect("valid timing");
        demux.feed(&pkt(0)).expect("valid timing"); // legal duplicate — same CC, same payload

        let degraded: Vec<_> = std::iter::from_fn(|| demux.poll_event())
            .filter(|e| matches!(e, DemuxEvent::InputDegraded { .. }))
            .collect();
        assert!(
            degraded.is_empty(),
            "legal duplicate must not fire InputDegraded; \
             would produce ContinuityGap {{ expected: 1, got: 0 }} if exclusion were removed"
        );
    }

    // ── Mutation proof: change duplicate payload, confirm gap fires ─────────

    /// If the payload changes but CC is the same, it is NOT a legal duplicate
    /// — it's a genuine gap (or at minimum, it's not the spec-blessed
    /// duplicate case). This test confirms the code does NOT treat it as a
    /// duplicate.
    #[test]
    fn mutation_proof_changed_payload_same_cc_is_not_a_duplicate() {
        let mut demux = StreamingTsDemux::new(test_limits());
        // Bootstrap TsResync lock.
        let null = null_packet();
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
            demux.feed(&null).expect("valid timing");
        }
        let pkt = |cc: u8, payload: &[u8]| -> [u8; TS_PACKET_SIZE] {
            let mut p = [0xFFu8; TS_PACKET_SIZE];
            p[0] = 0x47;
            p[1] = 0x00;
            p[2] = 0x66;
            p[3] = 0x10 | (cc & 0x0F);
            let end = 4 + payload.len().min(TS_PACKET_SIZE - 4);
            p[4..end].copy_from_slice(&payload[..end - 4]);
            p
        };
        demux.feed(&pkt(0, b"first")).expect("valid timing");
        demux.feed(&pkt(0, b"second")).expect("valid timing"); // same CC, DIFFERENT payload — NOT a duplicate

        let degraded: Vec<_> = std::iter::from_fn(|| demux.poll_event())
            .filter_map(|e| match e {
                DemuxEvent::InputDegraded { kind, .. } => Some(kind),
                _ => None,
            })
            .collect();
        assert_eq!(
            degraded.len(),
            1,
            "same CC + different payload must fire InputDegraded"
        );
        assert!(matches!(
            degraded[0],
            InputDegradation::ContinuityGap { .. }
        ));
    }

    // ── Mutation proof: signalled discontinuity skips CC gap ────────────────

    /// A packet whose adaptation field sets `discontinuity_indicator` must
    /// emit `Discontinuity`, not `InputDegraded::ContinuityGap`, even if its
    /// CC is a gap. This confirms the exclusion rule: if an engineer removes
    /// the `discontinuity_signalled` check, this test's assertion that no
    /// ContinuityGap appeared would fail.
    #[test]
    fn mutation_proof_signalled_discontinuity_suppresses_cc_gap() {
        let mut demux = StreamingTsDemux::new(test_limits());
        // Bootstrap TsResync lock.
        let null = null_packet();
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
            demux.feed(&null).expect("valid timing");
        }
        let payload = b"payload";

        // First packet: CC=0, no adaptation, PID=0x0077.
        demux
            .feed(&ts_packet_degradation(
                false,
                Pid::from_const(0x0077),
                0,
                0x10,
                None,
                payload,
            ))
            .expect("valid timing");
        // Second packet: CC=5 (gap), BUT adaptation field with
        // discontinuity_indicator=1. Should emit Discontinuity, NOT
        // InputDegraded::ContinuityGap.
        let af = [
            0x80u8, // discontinuity_indicator=1, no other flags
            0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, // stuffing
        ];
        demux
            .feed(&ts_packet_degradation(
                false,
                Pid::from_const(0x0077),
                5,
                0x30,
                Some(&af),
                payload, // AFC=11
            ))
            .expect("valid timing");

        let mut saw_discontinuity = false;
        let mut saw_cc_gap = false;
        while let Some(event) = demux.poll_event() {
            match event {
                DemuxEvent::Discontinuity { .. } => saw_discontinuity = true,
                DemuxEvent::InputDegraded {
                    kind: InputDegradation::ContinuityGap { .. },
                    ..
                } => saw_cc_gap = true,
                _ => {}
            }
        }
        assert!(
            saw_discontinuity,
            "packet with discontinuity_indicator must emit Discontinuity"
        );
        assert!(
            !saw_cc_gap,
            "packet with discontinuity_indicator must NOT emit ContinuityGap — \
             the exclusion rule was removed or broken"
        );
    }

    // ── Mutation proof: CC wraps correctly ──────────────────────────────────

    #[test]
    fn cc_wraps_at_15_to_0_without_false_gap() {
        let mut demux = StreamingTsDemux::new(test_limits());
        // Bootstrap TsResync lock.
        let null = null_packet();
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
            demux.feed(&null).expect("valid timing");
        }
        let pkt = |cc: u8| -> [u8; TS_PACKET_SIZE] {
            let mut p = [0xFFu8; TS_PACKET_SIZE];
            p[0] = 0x47;
            p[1] = 0x00;
            p[2] = 0x88;
            p[3] = 0x10 | (cc & 0x0F);
            p[4..11].copy_from_slice(b"payload");
            p
        };

        // CC 14, 15, 0 — no gap, normal wrap.
        demux.feed(&pkt(14)).expect("valid timing");
        demux.feed(&pkt(15)).expect("valid timing");
        demux.feed(&pkt(0)).expect("valid timing");

        let degraded: Vec<_> = std::iter::from_fn(|| demux.poll_event())
            .filter(|e| matches!(e, DemuxEvent::InputDegraded { .. }))
            .collect();
        assert!(
            degraded.is_empty(),
            "normal CC wrap 15→0 must not emit InputDegraded, got {degraded:?}"
        );
    }

    // ── Regression: post-discontinuity legal CC is not a false gap (defect 1) ─

    /// Regression test for the review-found false positive: a payload-bearing
    /// signalled discontinuity must NOT prevent `last_cc` from being updated.
    /// The next legal CC (discontinuity's CC + 1) must emit nothing.
    ///
    /// Derived from the real pid 0x0083 sequence in m6-discontinuity.ts:
    /// packet N carries discontinuity_indicator + CC=X; packet N+1 is the
    /// next legal payload-bearing packet with CC=(X+1) & 0x0F.
    #[test]
    fn post_discontinuity_legal_cc_emits_nothing() {
        let mut demux = StreamingTsDemux::new(test_limits());
        let null = null_packet();
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
            demux.feed(&null).expect("valid timing");
        }

        let payload = b"payload";
        // First: normal packet, CC=0, PID=0x0083.
        demux
            .feed(&ts_packet_degradation(
                false,
                Pid::from_const(0x0083),
                0,
                0x10,
                None,
                payload,
            ))
            .expect("valid timing");
        // Second: discontinuity_indicator=1, CC=5 (gap — suppressed event, but state updated).
        let af = [0x80u8, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF];
        demux
            .feed(&ts_packet_degradation(
                false,
                Pid::from_const(0x0083),
                5,
                0x30,
                Some(&af),
                payload,
            ))
            .expect("valid timing");
        // Third: legal follow-up, CC=6 ((5+1) & 0x0F). Must NOT fire ContinuityGap.
        demux
            .feed(&ts_packet_degradation(
                false,
                Pid::from_const(0x0083),
                6,
                0x10,
                None,
                payload,
            ))
            .expect("valid timing");

        let gaps: Vec<_> = std::iter::from_fn(|| demux.poll_event())
            .filter(|e| {
                matches!(
                    e,
                    DemuxEvent::InputDegraded {
                        kind: InputDegradation::ContinuityGap { .. },
                        ..
                    }
                )
            })
            .collect();
        assert!(
            gaps.is_empty(),
            "post-discontinuity legal CC must not fire ContinuityGap; \
             discontinuity_indicator suppresses the event but updates last_cc. \
             Got {gaps:?}"
        );
    }

    // ── Regression: PCR-only adaptation-field change is NOT a false duplicate mismatch (defect 2) ─

    /// Regression test for the review-found false positive: a legal duplicate
    /// whose only difference is a re-encoded PCR in the adaptation field must
    /// still be recognised as a duplicate. The duplicate check compares
    /// `pkt.payload`, not `raw[4..]` (which includes the adaptation field).
    ///
    /// Derived from the real PCR-bearing PID behaviour in broadcast streams.
    #[test]
    fn pcr_variation_in_adaptation_field_is_still_a_legal_duplicate() {
        let mut demux = StreamingTsDemux::new(test_limits());
        let null = null_packet();
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
            demux.feed(&null).expect("valid timing");
        }

        let payload = b"identical payload for duplicate test";

        // First: CC=0, PID=0x0100, adaptation field with PCR=100.
        let af_pcr_100 = [
            0x10u8, // PCR flag only
            0x00, 0x00, 0x00, 0x00, 0x7E, 0x64, // PCR = 100 (encoded as 6-byte PCR field)
        ];
        demux
            .feed(&ts_packet_degradation(
                false,
                Pid::from_const(0x0100),
                0,
                0x30, // AFC=11: adaptation + payload
                Some(&af_pcr_100),
                payload,
            ))
            .expect("valid timing");

        // Second: CC=0 (legal duplicate), same payload, adaptation field with
        // PCR=200 (different PCR encoding — NOT a different payload).
        let af_pcr_200 = [
            0x10u8, // PCR flag only
            0x00, 0x00, 0x00, 0x00, 0x7E, 0xC8, // PCR = 200
        ];
        demux
            .feed(&ts_packet_degradation(
                false,
                Pid::from_const(0x0100),
                0, // same CC
                0x30,
                Some(&af_pcr_200),
                payload, // same payload
            ))
            .expect("valid timing");

        let gaps: Vec<_> = std::iter::from_fn(|| demux.poll_event())
            .filter(|e| {
                matches!(
                    e,
                    DemuxEvent::InputDegraded {
                        kind: InputDegradation::ContinuityGap { .. },
                        ..
                    }
                )
            })
            .collect();
        assert!(
            gaps.is_empty(),
            "PCR-only adaptation-field change must not break duplicate detection; \
             duplicate check uses pkt.payload, not raw[4..]. Got {gaps:?}"
        );
    }

    // ── Cross-PES audio frame carry (issue #1160) ──────────────────────────
    //
    // PROVENANCE: synthetic, deliberately and necessarily. The defect needs a
    // muxer that does not align PES to audio frames at *known* offsets
    // (including a split inside the 4-byte header), so the byte positions are
    // the test input; no broadcast capture may be committed (licence rule).
    // Frames are spec-valid: MPEG-1 Layer II headers per ISO/IEC 11172-3
    // §2.4.1.3 (48 kHz, 192 kbit/s, with a padding bit on every third frame so
    // frame lengths vary 576/577), ADTS headers per ISO/IEC 13818-7 §6.2 built
    // by the crate's own `build_adts_header` (48 kHz AAC-LC stereo, variable
    // length). Bodies never contain `0xFF`, so there is no false syncword to
    // confuse the *test oracle* (the false-sync behaviour has its own tests).
    // The one real-capture run is `tests/it/mpeg_legacy.rs`'s
    // `mpeg_audio_resyncs_across_pes_boundaries` over the committed
    // `mpeg2-mp2-pes-misaligned.ts`.

    /// PES `stream_id` of the first MPEG audio stream (ISO/IEC 13818-1
    /// Table 2-22, `110x xxxx`).
    const ES_STREAM_ID_MPEG_AUDIO: u8 = 0xC0;
    /// Track timescale of the 48 kHz test streams.
    const CARRY_SAMPLE_RATE: i64 = 48_000;
    /// PTS (90 kHz) of the first frame.
    const CARRY_BASE_PTS_90K: i64 = 90_000;
    /// The same instant in 48 kHz track ticks.
    const CARRY_BASE_TRACK: i64 = CARRY_BASE_PTS_90K * CARRY_SAMPLE_RATE / 90_000;
    /// MP2 Layer II frame: 1152 samples (ISO/IEC 11172-3 §2.4.1.3) = 2160 ticks
    /// of 90 kHz at 48 kHz.
    const MP2_SAMPLES: i64 = 1152;
    /// AAC frame: 1024 samples = 1920 ticks of 90 kHz at 48 kHz.
    const AAC_SAMPLES: i64 = 1024;
    /// Frames per synthetic elementary stream.
    const CARRY_FRAMES: usize = 16;

    /// Deterministic filler, never `0xFF`.
    fn body_bytes(seed: usize, len: usize) -> Vec<u8> {
        let mut x = (seed as u32)
            .wrapping_mul(2_654_435_761)
            .wrapping_add(12_345);
        (0..len)
            .map(|_| {
                x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                ((x >> 24) as u8) % 0xFE
            })
            .collect()
    }

    /// MPEG-1 Layer II, 192 kbit/s, 48 kHz, stereo, no CRC; padded when
    /// `n % 3 == 0` (ISO/IEC 11172-3 §2.4.1.3: `144 * 192000 / 48000 + pad`).
    fn mp2_frame(n: usize) -> Vec<u8> {
        let pad = n.is_multiple_of(3);
        let len = 576 + usize::from(pad);
        // sync(8) | sync(3) id=1 layer=II protection_bit=1 | bitrate_idx 10,
        // sampling_frequency 48k, padding | mode=stereo.
        let mut f = alloc::vec![0xFF, 0xFD, 0xA4 | (u8::from(pad) << 1), 0x00];
        f.extend_from_slice(&body_bytes(n, len - 4));
        let hdr = MpegAudioFrameHeader::parse(&f).expect("valid MP2 header");
        assert_eq!(hdr.frame_length(), len);
        assert_eq!(hdr.samples_per_frame() as i64, MP2_SAMPLES);
        assert_eq!(hdr.sample_rate(), 48_000);
        f
    }

    /// 48 kHz AAC-LC stereo ADTS frame, 100..300 body bytes.
    fn adts_frame(n: usize) -> Vec<u8> {
        /// AAC-LC `profile` = audio_object_type - 1.
        const PROFILE_AAC_LC: u8 = 1;
        /// `sampling_frequency_index` of 48 kHz (ISO/IEC 14496-3 Table 1.16).
        const SFI_48000: u8 = 3;
        const CHANNELS_STEREO: u8 = 2;
        let body = 100 + (n * 37) % 200;
        let len = ADTS_HEADER_SIZE + body;
        let mut f = broadcast_bitstream::aac_asc::build_adts_header(
            PROFILE_AAC_LC,
            SFI_48000,
            CHANNELS_STEREO,
            len as u16,
        )
        .to_vec();
        f.extend_from_slice(&body_bytes(n, body));
        assert_eq!(
            parse_adts_header(&f).expect("ADTS").frame_length() as usize,
            len
        );
        f
    }

    /// A synthetic elementary stream: the frames, their concatenation and each
    /// frame's start offset in it.
    struct AudioEs {
        frames: Vec<Vec<u8>>,
        es: Vec<u8>,
        starts: Vec<usize>,
    }

    fn audio_es(frames: Vec<Vec<u8>>) -> AudioEs {
        let mut es = Vec::new();
        let mut starts = Vec::new();
        for f in &frames {
            starts.push(es.len());
            es.extend_from_slice(f);
        }
        AudioEs { frames, es, starts }
    }

    /// Packetise `es` into PES packets of the repeating `chunk_sizes` — cut
    /// wherever those land, ignoring frame boundaries — each PES stamped, per
    /// ISO/IEC 13818-1 §2.4.3.7, with the PTS of the first frame that
    /// *commences* in it (and unstamped when none does).
    fn audio_ts(
        stream_type: u8,
        es: &AudioEs,
        chunk_sizes: &[usize],
        frame_ticks_90k: i64,
    ) -> Vec<u8> {
        let mut out = Vec::new();
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
            out.extend_from_slice(&null_packet());
        }
        out.extend_from_slice(&psi_section_packets(
            PAT_PID_UNDER_TEST,
            0,
            TABLE_ID_PAT,
            &pat_body(),
        ));
        out.extend_from_slice(&psi_section_packets(
            PMT_PID_UNDER_TEST,
            0,
            TABLE_ID_PMT,
            &pmt_body(ES_PID_UNDER_TEST, stream_type),
        ));
        let (mut off, mut i, mut cc) = (0usize, 0usize, 0u8);
        while off < es.es.len() {
            let end = (off + chunk_sizes[i % chunk_sizes.len()]).min(es.es.len());
            i += 1;
            let first = es.starts.iter().position(|&s| s >= off && s < end);
            let pes = match first {
                Some(k) => pes_packet(
                    ES_STREAM_ID_MPEG_AUDIO,
                    CARRY_BASE_PTS_90K + k as i64 * frame_ticks_90k,
                    None,
                    &es.es[off..end],
                ),
                None => pes_packet_untimed(ES_STREAM_ID_MPEG_AUDIO, &es.es[off..end]),
            };
            let packets = pes_packets(ES_PID_UNDER_TEST, cc, &pes);
            cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
            out.extend_from_slice(&packets);
            off = end;
        }
        out
    }

    /// Does some PES boundary of `chunk_sizes` fall 1..`hdr_len` bytes after a
    /// frame start, i.e. inside a frame header?
    fn splits_inside_a_header(es: &AudioEs, chunk_sizes: &[usize], hdr_len: usize) -> bool {
        let (mut off, mut i) = (0usize, 0usize);
        while off < es.es.len() {
            off += chunk_sizes[i % chunk_sizes.len()];
            i += 1;
            if es.starts.iter().any(|&s| off > s && off < s + hdr_len) {
                return true;
            }
        }
        false
    }

    /// `(data, dts, pts, duration)` of every emitted sample plus the number of
    /// `Discontinuity` events, driving [`StreamingTsDemux`] in `chunk`-byte feeds.
    type Observed = (Vec<(Vec<u8>, Option<i64>, Option<i64>, Option<u32>)>, usize);

    fn observe(ts: &[u8], chunk: usize) -> Observed {
        let mut d = StreamingTsDemux::new(test_limits());
        let mut samples = Vec::new();
        let mut disc = 0usize;
        let mut drain = |d: &mut StreamingTsDemux| {
            while let Some(e) = d.poll_event() {
                match e {
                    DemuxEvent::Sample { sample, .. } => samples.push((
                        sample.data.to_vec(),
                        sample.timing.and_then(|t| t.dts()),
                        sample.timing.and_then(|t| t.pts()),
                        sample.timing.and_then(|t| t.duration()),
                    )),
                    DemuxEvent::Discontinuity { .. } => disc += 1,
                    _ => {}
                }
            }
        };
        for c in ts.chunks(chunk) {
            d.feed(c).expect("valid timing");
            drain(&mut d);
        }
        d.finish().expect("valid timing");
        drain(&mut d);
        (samples, disc)
    }

    /// The whole contract for one stream: every frame byte-exact, count equal,
    /// PTS == the frame-exact rule, no `Discontinuity`, identical through the
    /// batch demuxer and the streaming one fed in arbitrary chunk splits, and
    /// zero gaps after a `TsMuxStage` round trip.
    fn assert_carry_contract(
        label: &str,
        stream_type: u8,
        es: &AudioEs,
        strip: usize,
        samples_per_frame: i64,
        chunk_sizes: &[usize],
    ) {
        let frame_ticks_90k = samples_per_frame * 90_000 / CARRY_SAMPLE_RATE;
        let ts = audio_ts(stream_type, es, chunk_sizes, frame_ticks_90k);

        let (whole, disc) = observe(&ts, ts.len());
        assert_eq!(
            disc, 0,
            "{label}: a continuous stream raises no Discontinuity"
        );
        let missing: Vec<usize> = (0..es.frames.len())
            .filter(|&n| !whole.iter().any(|w| w.0 == es.frames[n][strip..]))
            .collect();
        assert_eq!(
            whole.len(),
            es.frames.len(),
            "{label}: every frame recovered, none dropped, none invented (missing {missing:?})"
        );
        for (n, (data, dts, pts, dur)) in whole.iter().enumerate() {
            assert_eq!(
                data,
                &es.frames[n][strip..],
                "{label}: frame {n} byte-exact"
            );
            // THE PTS RULE: a frame — a carried one included — sits at the
            // frame-exact cursor, i.e. the PTS of the PES in which its first
            // byte arrived plus the intrinsic durations of the frames before it.
            let want = CARRY_BASE_TRACK + n as i64 * samples_per_frame;
            assert_eq!(*dts, Some(want), "{label}: frame {n} dts");
            assert_eq!(*pts, Some(want), "{label}: frame {n} pts");
            assert_eq!(
                *dur,
                Some(samples_per_frame as u32),
                "{label}: frame {n} duration"
            );
        }

        // Batch entry point.
        let media = crate::collect::media_from_ts(&ts).expect("batch demux");
        let batch: Vec<_> = media.tracks[0]
            .samples
            .iter()
            .map(|s| {
                (
                    s.data.to_vec(),
                    s.timing.and_then(|t| t.dts()),
                    s.timing.and_then(|t| t.pts()),
                    s.timing.and_then(|t| t.duration()),
                )
            })
            .collect();
        assert_eq!(batch, whole, "{label}: batch == streaming");

        // Streaming, arbitrary feed splits: identical sample sequence.
        for chunk in [1usize, 7, 187, 188, 189, 1000] {
            let (got, d) = observe(&ts, chunk);
            assert_eq!((got, d), (whole.clone(), 0), "{label}: feed chunk {chunk}");
        }

        // TS muxer round trip: zero gaps.
        let ts2 = crate::ts_mux::mux_media_with(&media, Some(crate::DEFAULT_PSI_INTERVAL))
            .expect("remux to TS");
        let (again, disc2) = observe(&ts2, ts2.len());
        assert_eq!(disc2, 0, "{label}: remux has no Discontinuity");
        assert_eq!(again.len(), whole.len(), "{label}: remux frame count");
        for (n, (a, w)) in again.iter().zip(&whole).enumerate() {
            assert_eq!(a.0, w.0, "{label}: remux frame {n} bytes");
        }
        for pair in again.windows(2) {
            assert_eq!(
                pair[1].1.unwrap() - pair[0].1.unwrap(),
                samples_per_frame,
                "{label}: remux has no timeline gap"
            );
        }
    }

    #[test]
    fn mp2_frames_straddling_pes_boundaries_are_all_recovered() {
        let es = audio_es((0..CARRY_FRAMES).map(mp2_frame).collect());
        let patterns: &[&[usize]] = &[
            &[2000], // multi-frame PES, misaligned
            &[577],  // each cut 1, 2, 3 ... bytes into the next header
            &[575],  // each cut 1, 2, 3 ... bytes before the next header
            &[574],
            &[573],
            &[576],      // frame-aligned (regression: nothing to carry)
            &[1000, 13], // irregular
            &[3],        // every PES, the first included, shorter than a header
            &[1],        // one byte per PES
        ];
        assert!(
            splits_inside_a_header(&es, &[577], 4),
            "the matrix must cut inside the 4-byte header"
        );
        for p in patterns {
            assert_carry_contract(
                &alloc::format!("mp2 {p:?}"),
                STREAM_TYPE_MPEG1_AUDIO,
                &es,
                0,
                MP2_SAMPLES,
                p,
            );
        }
    }

    #[test]
    fn adts_frames_straddling_pes_boundaries_are_all_recovered() {
        let es = audio_es((0..CARRY_FRAMES).map(adts_frame).collect());
        let patterns: &[&[usize]] = &[
            &[2000],
            &[301],
            &[299],
            &[7],
            // PES shorter than a header, first PES included (config recovery
            // must join the header across PES boundaries):
            &[6],
            &[3],
            &[1],
            &[900, 17],
        ];
        assert!(
            splits_inside_a_header(&es, &[7], ADTS_HEADER_SIZE),
            "the matrix must cut inside the 7-byte header"
        );
        for p in patterns {
            assert_carry_contract(
                &alloc::format!("adts {p:?}"),
                STREAM_TYPE_AAC_ADTS,
                &es,
                ADTS_HEADER_SIZE,
                AAC_SAMPLES,
                p,
            );
        }
    }

    /// A hostile garbage payload costs one finding for the skipped run and
    /// the frame walk stays linear in the bytes supplied.
    #[test]
    fn a_garbage_audio_payload_costs_one_finding() {
        let garbage = alloc::vec![0u8; 1 << 20];
        let mut findings = broadcast_bitstream::Findings::new();
        let split = split_frames_with_tail::<AdtsSync>(&garbage, &mut findings);
        assert!(split.frames().is_empty());
        assert_eq!(findings.len(), 1, "one skipped run, one finding");
    }

    /// The tail reported for carry: a whole header whose frame overruns, or a
    /// 1..HEADER_LEN byte prefix of one; nothing when the buffer ends on a
    /// frame boundary or in non-sync bytes.
    #[test]
    fn split_reports_the_unfinished_tail() {
        let (f0, f1) = (mp2_frame(1), mp2_frame(2));
        let mut buf = f0.clone();
        buf.extend_from_slice(&f1[..100]);
        let s = split_frames_with_tail::<MpegAudioSync>(
            &buf,
            &mut broadcast_bitstream::Findings::new(),
        );
        assert_eq!(s.frames().len(), 1);
        assert_eq!(s.tail_start(), f0.len(), "valid header, frame overruns");

        for k in 1..4 {
            let mut buf = f0.clone();
            buf.extend_from_slice(&f1[..k]);
            let s = split_frames_with_tail::<MpegAudioSync>(
                &buf,
                &mut broadcast_bitstream::Findings::new(),
            );
            assert_eq!(s.frames().len(), 1);
            assert_eq!(s.tail_start(), f0.len(), "{k}-byte header prefix is held");
        }
        let s =
            split_frames_with_tail::<MpegAudioSync>(&f0, &mut broadcast_bitstream::Findings::new());
        assert_eq!(s.tail_start(), f0.len(), "exact end: nothing to carry");
        let mut buf = f0.clone();
        buf.extend_from_slice(&[0x12, 0x34, 0x56]);
        let s = split_frames_with_tail::<MpegAudioSync>(
            &buf,
            &mut broadcast_bitstream::Findings::new(),
        );
        assert_eq!(
            s.tail_start(),
            buf.len(),
            "non-sync trailing bytes are not held"
        );
    }

    /// A false sync at the end of a PES must not swallow the real frames of the
    /// next one: the carried "frame" is only accepted if a valid header follows
    /// it.
    #[test]
    fn false_sync_tail_does_not_swallow_the_next_pes() {
        let frames: Vec<Vec<u8>> = (0..6).map(mp2_frame).collect();
        // PES 1: F0 F1 then a *valid-looking* header (claims 576 bytes) that is
        // really junk; PES 2: F2..F5, frame-aligned.
        let mut p1 = frames[0].clone();
        p1.extend_from_slice(&frames[1]);
        let mut junk = alloc::vec![0xFF, 0xFD, 0xA4, 0x00];
        junk.extend_from_slice(&body_bytes(99, 100));
        p1.extend_from_slice(&junk);
        let p2: Vec<u8> = frames[2..].concat();

        let mut ts = Vec::new();
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
            ts.extend_from_slice(&null_packet());
        }
        ts.extend_from_slice(&psi_section_packets(
            PAT_PID_UNDER_TEST,
            0,
            TABLE_ID_PAT,
            &pat_body(),
        ));
        ts.extend_from_slice(&psi_section_packets(
            PMT_PID_UNDER_TEST,
            0,
            TABLE_ID_PMT,
            &pmt_body(ES_PID_UNDER_TEST, STREAM_TYPE_MPEG1_AUDIO),
        ));
        let mut cc = 0u8;
        for (k, p) in [(0i64, &p1), (2, &p2)] {
            let pes = pes_packet(
                ES_STREAM_ID_MPEG_AUDIO,
                CARRY_BASE_PTS_90K + k * 2160,
                None,
                p,
            );
            let pk = pes_packets(ES_PID_UNDER_TEST, cc, &pes);
            cc = cc.wrapping_add((pk.len() / TS_PACKET_SIZE) as u8);
            ts.extend_from_slice(&pk);
        }
        let (got, _) = observe(&ts, ts.len());
        let want: Vec<&Vec<u8>> = frames.iter().collect();
        assert_eq!(got.len(), want.len(), "all six real frames, junk discarded");
        for (g, w) in got.iter().zip(&want) {
            assert_eq!(&g.0, *w);
        }
    }

    /// End of stream with a dangling partial frame: nothing is emitted for it.
    #[test]
    fn dangling_partial_frame_at_flush_emits_nothing() {
        let mut frames: Vec<Vec<u8>> = (0..5).map(mp2_frame).collect();
        let last = frames.pop().unwrap();
        let mut es = audio_es(frames.clone());
        es.es.extend_from_slice(&last[..300]); // truncated mid-frame
        let ts = audio_ts(STREAM_TYPE_MPEG1_AUDIO, &es, &[700], 2160);
        let (got, _) = observe(&ts, ts.len());
        assert_eq!(got.len(), 4, "the four complete frames only");
        for (g, w) in got.iter().zip(&frames) {
            assert_eq!(&g.0, w);
        }
    }

    /// Bytes lost to a continuity gap must not be welded onto the held tail:
    /// whatever is emitted is a genuine frame, and the loss is bounded to the
    /// damaged PES plus the one frame straddling into it.
    #[test]
    fn continuity_gap_drops_the_carry_and_emits_only_genuine_frames() {
        let es = audio_es((0..CARRY_FRAMES).map(mp2_frame).collect());
        let ts = audio_ts(STREAM_TYPE_MPEG1_AUDIO, &es, &[1000], 2160);
        // Remove one non-start ES packet from the middle of the stream.
        let mut kept = Vec::new();
        let mut removed = false;
        for (i, p) in ts.chunks_exact(TS_PACKET_SIZE).enumerate() {
            let pid = (u16::from(p[1] & 0x1F) << 8) | u16::from(p[2]);
            if !removed && i > 12 && pid == ES_PID_UNDER_TEST.value() && p[1] & 0x40 == 0 {
                removed = true;
                continue;
            }
            kept.extend_from_slice(p);
        }
        assert!(removed);
        let (got, _) = observe(&kept, kept.len());
        let genuine: std::collections::HashSet<&Vec<u8>> = es.frames.iter().collect();
        for (i, g) in got.iter().enumerate() {
            assert!(genuine.contains(&g.0), "sample {i} is not a genuine frame");
        }
        assert!(
            got.len() < es.frames.len() && got.len() + 5 >= es.frames.len(),
            "loss bounded to the damaged PES (got {} of {})",
            got.len(),
            es.frames.len()
        );
    }

    /// Append `value` as `bits` bits MSB-first (ETSI TS 102 114 / 366 syntax
    /// tables are all MSB-first bit fields).
    fn put_bits(out: &mut Vec<u8>, nbits: &mut usize, value: u64, bits: usize) {
        for i in (0..bits).rev() {
            if (*nbits).is_multiple_of(8) {
                out.push(0);
            }
            let bit = ((value >> i) & 1) as u8;
            *out.last_mut().unwrap() |= bit << (7 - (*nbits % 8));
            *nbits += 1;
        }
    }

    /// AC-3 syncframe header + `body` filler bytes (ETSI TS 102 366 §4.3):
    /// `syncword | crc1 | fscod(2) frmsizecod(6) | bsid=8 bsmod=0 acmod=2
    /// dsurmod lfeon`. `fscod_frmsizecod` is the combined byte.
    fn ac3_header(fscod_frmsizecod: u8, body: usize) -> Vec<u8> {
        let mut h = alloc::vec![0x0B, 0x77, 0x00, 0x00, fscod_frmsizecod];
        let mut n = h.len() * 8;
        put_bits(&mut h, &mut n, 8, 5); // bsid
        put_bits(&mut h, &mut n, 0, 3); // bsmod
        put_bits(&mut h, &mut n, 2, 3); // acmod = 2/0
        put_bits(&mut h, &mut n, 0, 2); // dsurmod
        put_bits(&mut h, &mut n, 0, 1); // lfeon
        h.extend_from_slice(&body_bytes(3, body));
        h
    }

    /// A whole AC-3 syncframe: `fscod 0` (48 kHz), `frmsizecod 0` (32 kbit/s,
    /// 64 words = 128 bytes, Table 4.13), body made distinct by `n`.
    fn ac3_frame(n: usize) -> Vec<u8> {
        let mut f = ac3_header(0x00, 0);
        let hdr = f.len();
        f.extend_from_slice(&body_bytes(n, 128 - hdr));
        assert_eq!(f.len(), 128);
        assert_eq!(
            Ac3SyncframeInfo::parse_at(&f, 0).unwrap().frame_len_bytes(),
            Some(128)
        );
        f
    }

    /// E-AC-3 independent-substream header (ETSI TS 102 366 Annex E §E.1.2.2):
    /// `syncword | strmtyp=0 substreamid=0 frmsiz | fscod=0 numblkscod=3
    /// acmod=2 lfeon=0 | bsid=16`, then `body` filler. Frame = `(frmsiz+1)*2` B.
    fn eac3_header(frmsiz: u16, body: usize) -> Vec<u8> {
        let mut h = alloc::vec![0x0B, 0x77];
        let mut n = 16;
        put_bits(&mut h, &mut n, 0, 2); // strmtyp
        put_bits(&mut h, &mut n, 0, 3); // substreamid
        put_bits(&mut h, &mut n, frmsiz as u64, 11);
        put_bits(&mut h, &mut n, 0, 2); // fscod = 48 kHz
        put_bits(&mut h, &mut n, 3, 2); // numblkscod = 6 blocks
        put_bits(&mut h, &mut n, 2, 3); // acmod = 2/0
        put_bits(&mut h, &mut n, 0, 1); // lfeon
        put_bits(&mut h, &mut n, 16, 5); // bsid
        h.extend_from_slice(&body_bytes(4, body));
        h
    }

    /// A whole E-AC-3 syncframe of 128 bytes (`frmsiz = 63`), body varies by `n`.
    fn eac3_frame(n: usize) -> Vec<u8> {
        let mut f = eac3_header(63, 0);
        let hdr = f.len();
        f.extend_from_slice(&body_bytes(n, 128 - hdr));
        assert_eq!(f.len(), 128);
        let info = Ec3SyncframeInfo::parse_at(&f, 0).unwrap();
        assert_eq!((info.frmsiz() as usize + 1) * 2, 128);
        assert_eq!(info.samples_per_frame(), 1536);
        f
    }

    /// DTS core frame header (ETSI TS 102 114 Table 5-1; private/specs-verified/mpeg/transmux/codec/
    /// dts-core-frame.md): `SYNC | FTYPE=1 SHORT=31 CPF=0 NBLKS=15 FSIZE |
    /// AMODE=2 SFREQ=13 RATE=15 | FixedBit..HFLAG=0`, then `body` filler.
    /// A frame is `FSIZE + 1` bytes and decodes `32 * (NBLKS + 1)` = 512 samples.
    fn dts_header(fsize: u16, body: usize) -> Vec<u8> {
        let mut h = DTS_CORE_SYNC_WORD.to_be_bytes().to_vec();
        let mut n = 32;
        put_bits(&mut h, &mut n, 1, 1); // FTYPE: normal frame
        put_bits(&mut h, &mut n, 31, 5); // SHORT
        put_bits(&mut h, &mut n, 0, 1); // CPF
        put_bits(&mut h, &mut n, 15, 7); // NBLKS
        put_bits(&mut h, &mut n, fsize as u64, 14);
        put_bits(&mut h, &mut n, 2, 6); // AMODE: 2 channels (A + B)
        put_bits(&mut h, &mut n, 13, 4); // SFREQ: 48 kHz
        put_bits(&mut h, &mut n, 15, 5); // RATE
        put_bits(&mut h, &mut n, 0, 1); // FixedBit
        put_bits(&mut h, &mut n, 0, 1); // DYNF
        put_bits(&mut h, &mut n, 0, 1); // TIMEF
        put_bits(&mut h, &mut n, 0, 1); // AUXF
        put_bits(&mut h, &mut n, 0, 1); // HDCD
        put_bits(&mut h, &mut n, 0, 3); // EXT_AUDIO_ID
        put_bits(&mut h, &mut n, 0, 1); // EXT_AUDIO
        put_bits(&mut h, &mut n, 0, 1); // ASPF
        put_bits(&mut h, &mut n, 0, 2); // LFF: no LFE
        put_bits(&mut h, &mut n, 0, 1); // HFLAG
        h.extend_from_slice(&body_bytes(5, body));
        h
    }

    /// A whole DTS core frame of 512 bytes (`FSIZE = 511`).
    fn dts_frame(n: usize) -> Vec<u8> {
        let mut f = dts_header(511, 0);
        let hdr = f.len();
        f.extend_from_slice(&body_bytes(n, 512 - hdr));
        assert_eq!(f.len(), 512);
        let info = DtsCoreFrameInfo::parse_at(&f, 0).unwrap();
        assert_eq!(
            (
                info.frame_size(),
                info.samples_per_frame(),
                info.sample_rate()
            ),
            (512, 512, 48_000)
        );
        f
    }

    #[test]
    fn ac3_frames_straddling_pes_boundaries_are_all_recovered() {
        let es = audio_es((0..CARRY_FRAMES).map(ac3_frame).collect());
        for p in [
            &[2000][..],
            &[129],
            &[127],
            &[7],
            &[4],
            &[3],
            &[1],
            &[300, 13],
        ] {
            assert_carry_contract(
                &alloc::format!("ac3 {p:?}"),
                STREAM_TYPE_AC3,
                &es,
                0,
                1536,
                p,
            );
        }
    }

    #[test]
    fn eac3_frames_straddling_pes_boundaries_are_all_recovered() {
        let es = audio_es((0..CARRY_FRAMES).map(eac3_frame).collect());
        for p in [
            &[2000][..],
            &[129],
            &[127],
            &[7],
            &[4],
            &[3],
            &[1],
            &[300, 13],
        ] {
            assert_carry_contract(
                &alloc::format!("eac3 {p:?}"),
                STREAM_TYPE_EAC3,
                &es,
                0,
                1536,
                p,
            );
        }
    }

    // ── E-AC-3 dependent substreams across PES boundaries (issue #1186) ────
    //
    // PROVENANCE: no real E-AC-3 capture with dependent substreams exists on
    // this machine or in the repo (`ac3.rs::seven_one_eac3_es` documents that
    // the bundled Dolby captures are 5.1 and ffmpeg's `eac3` encoder cannot
    // emit above 5.1). The independent frames below are therefore REAL (the
    // committed `fixtures/ts/dolby/eac3.ts` capture's own frames) where
    // marked; the dependent frame is built from the ETSI TS 102 366 §E.1.2.2
    // `bsi()` syntax (strmtyp 1, `chanmap` Lrs/Rrs + Cs per Table E.1.4), and
    // §E.1.3.1.2 ("Dependent substreams shall immediately follow the
    // independent substream with which they are associated") is the rule
    // under test.

    /// Dependent-substream syncframe of 64 bytes (`frmsiz = 31`): `syncword |
    /// strmtyp=1 substreamid=0 frmsiz | fscod=0 numblkscod=3 acmod=2 lfeon=0 |
    /// bsid=16 | dialnorm compre chanmape=1 chanmap | mixmdate=0 infomdate=0`
    /// (§E.1.2.2), filler body varying by `n`.
    fn eac3_dependent_frame(n: usize) -> Vec<u8> {
        eac3_dependent_frame_sized(n, 64)
    }

    /// [`eac3_dependent_frame`] of `len` bytes (`frmsiz = len / 2 - 1`).
    fn eac3_dependent_frame_sized(n: usize, len: usize) -> Vec<u8> {
        let mut h = alloc::vec![0x0B, 0x77];
        let mut nb = 16;
        put_bits(&mut h, &mut nb, 1, 2); // strmtyp = dependent
        put_bits(&mut h, &mut nb, 0, 3); // substreamid (dependent substreams are numbered from 0)
        put_bits(&mut h, &mut nb, (len / 2 - 1) as u64, 11); // frmsiz
        put_bits(&mut h, &mut nb, 0, 2); // fscod
        put_bits(&mut h, &mut nb, 3, 2); // numblkscod
        put_bits(&mut h, &mut nb, 2, 3); // acmod
        put_bits(&mut h, &mut nb, 0, 1); // lfeon
        put_bits(&mut h, &mut nb, 16, 5); // bsid
        put_bits(&mut h, &mut nb, 31, 5); // dialnorm
        put_bits(&mut h, &mut nb, 0, 1); // compre
        put_bits(&mut h, &mut nb, 1, 1); // chanmape
        // Table E.1.4 bits 6 (Lrs/Rrs) and 7 (Cs), bit 0 = MSB.
        put_bits(&mut h, &mut nb, (1 << 9) | (1 << 8), 16); // chanmap
        put_bits(&mut h, &mut nb, 0, 1); // mixmdate
        put_bits(&mut h, &mut nb, 0, 1); // infomdate
        let hdr = h.len();
        h.extend_from_slice(&body_bytes(n + 1000, len - hdr));
        assert_eq!(h.len(), len);
        // Every real frame carries a valid `crc2` (§E.2.2), and the probe
        // chooses frames by it.
        test_harness::ac3::stamp_crc2(&mut h);
        let info = Ec3SyncframeInfo::parse_at(&h, 0).unwrap();
        assert_eq!(info.strmtyp(), EAC3_STRMTYP_DEPENDENT);
        h
    }

    /// `n` access units of `independent(i) ++ eac3_dependent_frame(i)`.
    fn eac3_aus(independent: impl Fn(usize) -> Vec<u8>, n: usize) -> AudioEs {
        audio_es(
            (0..n)
                .map(|i| [independent(i), eac3_dependent_frame(i)].concat())
                .collect(),
        )
    }

    /// The real independent frames of the committed Dolby E-AC-3 capture.
    fn real_eac3_independent_frames() -> Vec<Vec<u8>> {
        let path = test_fixtures::path("ts/dolby/eac3.ts");
        let ts = std::fs::read(path).expect("committed Dolby E-AC-3 capture");
        let media = crate::collect::media_from_ts(&ts).expect("demux real E-AC-3");
        media.tracks[0]
            .samples
            .iter()
            .map(|s| s.data.to_vec())
            .collect()
    }

    /// PES sizes that put a boundary at every `split` bytes into an access unit
    /// of `au_len`: first PES = `split` bytes, then whole-AU strides.
    fn boundary_sizes(split: usize, au_len: usize) -> Vec<usize> {
        let mut v = alloc::vec![split];
        v.extend(core::iter::repeat_n(au_len, 64));
        v
    }

    /// Config of the first track of `ts`.
    fn first_track_config(ts: &[u8]) -> CodecConfig {
        let media = crate::collect::media_from_ts(ts).expect("demux");
        media.tracks[0].spec.config.clone()
    }

    #[test]
    fn eac3_dependent_substream_starting_a_pes_joins_its_access_unit() {
        let es = eac3_aus(eac3_frame, 12);
        let au_len = es.frames[0].len();
        // 128 = the boundary falls exactly between the independent frame and
        // its dependent frame, so the dependent frame STARTS a PES — the
        // reported defect. The others cut inside the dependent frame's header
        // and body, or at the access-unit boundary itself.
        for split in [128usize, 129, 131, 133, 140, 190, 192, 100, 5, au_len] {
            assert_carry_contract(
                &alloc::format!("eac3+dep split {split}"),
                STREAM_TYPE_EAC3,
                &es,
                0,
                1536,
                &boundary_sizes(split, au_len),
            );
        }
        // Boundaries everywhere, not aligned to anything.
        for p in [&[1usize][..], &[7], &[300, 13], &[1000]] {
            assert_carry_contract(
                &alloc::format!("eac3+dep {p:?}"),
                STREAM_TYPE_EAC3,
                &es,
                0,
                1536,
                p,
            );
        }
    }

    /// A dependent substream whose independent frame never arrived (the
    /// stream, or the PES after a gap, starts on it) is dropped instead of
    /// being emitted as a sample of its own with an independent frame's
    /// duration - which also shifted every following timestamp by one frame.
    #[test]
    fn eac3_orphan_dependent_at_stream_start_is_dropped() {
        let real = real_eac3_independent_frames();
        const REAL_RATE: i64 = 44_100;
        let aus = eac3_aus(|i| real[i % real.len()].clone(), 8);
        // The ES starts with a dependent frame (its independent frame is lost).
        let mut frames = alloc::vec![eac3_dependent_frame(99)];
        frames.extend(aus.frames.iter().cloned());
        let es = audio_es(frames);
        let ts = audio_ts(
            STREAM_TYPE_EAC3,
            &es,
            &[usize::MAX],
            1536 * 90_000 / REAL_RATE,
        );
        let (samples, disc) = observe(&ts, ts.len());
        assert_eq!(disc, 0);
        assert_eq!(
            samples.len(),
            aus.frames.len(),
            "the orphan must not be a sample of its own"
        );
        for (n, (data, dts, _, dur)) in samples.iter().enumerate() {
            assert_eq!(data, &aus.frames[n], "AU {n} byte-exact");
            assert_eq!(*dur, Some(1536));
            assert_eq!(*dts, Some(samples[0].1.unwrap() + n as i64 * 1536));
        }
    }

    #[test]
    fn eac3_real_independent_frames_with_dependents_join_across_pes() {
        let real = real_eac3_independent_frames();
        assert!(real.len() >= 12, "the real capture carries many frames");
        // The capture is 44.1 kHz (fscod 1), 1536 samples per frame.
        const REAL_RATE: i64 = 44_100;
        let es = eac3_aus(|i| real[i % real.len()].clone(), 12);
        let ind_len = real[0].len();
        for split in [ind_len, ind_len + 3, ind_len + 40] {
            let ts = audio_ts(
                STREAM_TYPE_EAC3,
                &es,
                &boundary_sizes(split, es.frames[0].len()),
                1536 * 90_000 / REAL_RATE,
            );
            let (samples, disc) = observe(&ts, ts.len());
            assert_eq!(disc, 0, "split {split}: no Discontinuity");
            assert_eq!(
                samples.len(),
                es.frames.len(),
                "split {split}: one sample per access unit — the dependent frame that starts a PES is NOT its own sample"
            );
            for (n, (data, dts, _, dur)) in samples.iter().enumerate() {
                assert_eq!(data, &es.frames[n], "split {split}: AU {n} byte-exact");
                assert_eq!(*dur, Some(1536));
                assert_eq!(*dts, Some(samples[0].1.unwrap() + n as i64 * 1536));
            }
            let CodecConfig::Eac3 { config, .. } = first_track_config(&ts) else {
                panic!("E-AC-3 track expected");
            };
            assert!(
                config.substreams[0].chan_loc.is_some(),
                "dec3 carries the dependent substream"
            );
        }
    }

    /// Config recovery needs the WHOLE first access unit: a PES that ends right
    /// after the independent frame must not yield a `dec3` without the
    /// dependent substream (it signalled 5.1 for a 7.1 stream).
    #[test]
    fn eac3_config_recovery_waits_for_the_dependent_substream() {
        let es = eac3_aus(eac3_frame, 8);
        let au_len = es.frames[0].len();
        for split in [128usize, 131, 190] {
            let ts = audio_ts(
                STREAM_TYPE_EAC3,
                &es,
                &boundary_sizes(split, au_len),
                1536 * 90_000 / CARRY_SAMPLE_RATE,
            );
            let CodecConfig::Eac3 { config, .. } = first_track_config(&ts) else {
                panic!("E-AC-3 track expected");
            };
            let s0 = &config.substreams[0];
            assert!(
                s0.chan_loc.is_some() && s0.num_dep_sub == 1,
                "split {split}: dec3 must describe the dependent substream, got {config:?}"
            );
            assert_eq!(s0.chan_loc, Some(0b110), "Lrs/Rrs + Cs");
        }
    }

    /// End of input is the only thing that completes a one-access-unit stream:
    /// it must still resolve (with its dependent substream) and its sample must
    /// be emitted (it is held back for a dependent that never comes).
    #[test]
    fn eac3_single_access_unit_stream_resolves_at_end_of_input() {
        let es = eac3_aus(eac3_frame, 1);
        let au_len = es.frames[0].len();
        let ts = audio_ts(
            STREAM_TYPE_EAC3,
            &es,
            &boundary_sizes(128, au_len),
            1536 * 90_000 / CARRY_SAMPLE_RATE,
        );
        let media = crate::collect::media_from_ts(&ts).expect("demux");
        let CodecConfig::Eac3 { config, .. } = &media.tracks[0].spec.config else {
            panic!("E-AC-3 track expected");
        };
        assert!(config.substreams[0].chan_loc.is_some());
        assert_eq!(media.tracks[0].samples.len(), 1);
        assert_eq!(&media.tracks[0].samples[0].data[..], &es.frames[0][..]);
    }

    /// Streams with NO dependent substreams are untouched: nothing is held
    /// back, so every sample is emitted as the PES arrives (real capture).
    #[test]
    fn eac3_without_dependents_emits_each_access_unit_immediately() {
        let real = real_eac3_independent_frames();
        let ts = std::fs::read(test_fixtures::path("ts/dolby/eac3.ts")).unwrap();
        let mut d = StreamingTsDemux::new(test_limits());
        let mut got = 0usize;
        for c in ts.chunks(188) {
            d.feed(c).expect("valid timing");
            while let Some(e) = d.poll_event() {
                got += usize::from(matches!(e, DemuxEvent::Sample { .. }));
            }
        }
        // Before finish(): all but the last PES's frames are out already, and
        // the count is within one PES of the total (no frame withheld).
        assert!(
            got + 8 >= real.len(),
            "no per-PES hold-back without dependents: {got} of {}",
            real.len()
        );
    }

    #[test]
    fn dts_frames_straddling_pes_boundaries_are_all_recovered() {
        let es = audio_es((0..CARRY_FRAMES).map(dts_frame).collect());
        for p in [
            &[3000][..],
            &[513],
            &[511],
            &[11],
            &[7],
            &[4],
            &[3],
            &[1],
            &[600, 13],
        ] {
            assert_carry_contract(
                &alloc::format!("dts {p:?}"),
                STREAM_TYPE_DTS_82,
                &es,
                0,
                512,
                p,
            );
        }
    }

    /// Current carry length of the audio PID, if it is a live audio track.
    fn carry_len(d: &StreamingTsDemux) -> Option<usize> {
        match d.streams.get(&ES_PID_UNDER_TEST)?.track.as_ref()? {
            TrackState::Live(live) => match &live.kind {
                LiveKind::Audio { anchor, .. } => Some(anchor.carry.len()),
                _ => None,
            },
            _ => None,
        }
    }

    /// Hostile input must not grow the carry: a header claiming the largest
    /// frame, then PES after PES of junk that never completes it, keeps the
    /// held bytes under one frame's worth ([`AUDIO_CARRY_MAX_BYTES`]) at every
    /// step — while proving the carry was genuinely exercised.
    #[test]
    fn carry_is_bounded_under_hostile_input() {
        // (label, stream type, valid warm-up frames, header claiming the
        // maximum frame, claimed length)
        let adts_max = {
            let mut h = broadcast_bitstream::aac_asc::build_adts_header(1, 3, 2, 8191).to_vec();
            h.extend_from_slice(&body_bytes(7, 40));
            h
        };
        // Layer II 384 kbit/s @ 32 kHz: the largest MPEG audio frame, 1728 B.
        let mp2_max = {
            let mut h = alloc::vec![0xFF, 0xFD, 0xE8, 0x00];
            h.extend_from_slice(&body_bytes(8, 40));
            h
        };
        type HostileCase<'a> = (&'a str, u8, Vec<Vec<u8>>, Vec<u8>, usize);
        let cases: [HostileCase; 5] = [
            (
                "ac3",
                STREAM_TYPE_AC3,
                (0..4).map(ac3_frame).collect(),
                ac3_header(0xA5, 40),
                3840,
            ),
            (
                "eac3",
                STREAM_TYPE_EAC3,
                (0..4).map(eac3_frame).collect(),
                eac3_header(2047, 40),
                4096,
            ),
            (
                "dts",
                STREAM_TYPE_DTS_82,
                (0..4).map(dts_frame).collect(),
                dts_header(16_383, 40),
                16_384,
            ),
            (
                "adts",
                STREAM_TYPE_AAC_ADTS,
                (0..4).map(adts_frame).collect(),
                adts_max,
                8191,
            ),
            (
                "mp2",
                STREAM_TYPE_MPEG1_AUDIO,
                (0..4).map(mp2_frame).collect(),
                mp2_max,
                1728,
            ),
        ];
        for (label, stream_type, warm, header, claimed) in cases {
            assert!(claimed <= AUDIO_CARRY_MAX_BYTES);
            let mut ts = Vec::new();
            for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
                ts.extend_from_slice(&null_packet());
            }
            ts.extend_from_slice(&psi_section_packets(
                PAT_PID_UNDER_TEST,
                0,
                TABLE_ID_PAT,
                &pat_body(),
            ));
            ts.extend_from_slice(&psi_section_packets(
                PMT_PID_UNDER_TEST,
                0,
                TABLE_ID_PMT,
                &pmt_body(ES_PID_UNDER_TEST, stream_type),
            ));
            let mut cc = 0u8;
            let mut push = |ts: &mut Vec<u8>, payload: &[u8]| {
                let pes = pes_packet_untimed(ES_STREAM_ID_MPEG_AUDIO, payload);
                let pk = pes_packets(ES_PID_UNDER_TEST, cc, &pes);
                cc = cc.wrapping_add((pk.len() / TS_PACKET_SIZE) as u8);
                ts.extend_from_slice(&pk);
            };
            push(&mut ts, &warm.concat());
            push(&mut ts, &header);
            for i in 0..4000 {
                push(&mut ts, &body_bytes(1000 + i, 60));
            }

            let mut d = StreamingTsDemux::new(test_limits());
            let mut max_carry = 0usize;
            for c in ts.chunks(TS_PACKET_SIZE) {
                d.feed(c).expect("valid timing");
                let n = carry_len(&d).unwrap_or(0);
                assert!(
                    n <= AUDIO_CARRY_MAX_BYTES,
                    "{label}: carry {n} exceeds the one-frame bound"
                );
                assert!(
                    n < claimed.max(4),
                    "{label}: carry {n} >= claimed frame {claimed}"
                );
                max_carry = max_carry.max(n);
            }
            d.finish().expect("valid timing");
            assert!(
                max_carry > 40,
                "{label}: the hostile tail must have actually been carried (max {max_carry})"
            );
        }
    }

    /// Audit #2459: `feed_pes_bounded` kept its own `pes_bytes` counter next
    /// to `PesAssembler`'s buffer, and the two drifted on the `unattributed`
    /// replay path — whole TS packets are replayed there, so the assembler can
    /// start a unit from a continuation the counter never saw begin, and the
    /// caller's PES unit cap stops the buffer the same way for every caller.
    /// The reassembler's length is the one answer, and it is what the cap
    /// reads.
    #[test]
    fn the_pre_pmt_replay_caps_a_pes_with_the_assembler_floor() {
        const PMT_PID: Pid = Pid::from_const(0x1000);
        const ES_PID: Pid = Pid::from_const(0x1100);
        let mut demux = StreamingTsDemux::new(TsDemuxLimits {
            max_pes_unit_bytes: TEST_PES_CAP_NZ,
            ..test_limits()
        });
        let pmt = psi_section_packets(PMT_PID, 0, 0x02, &pmt_body(ES_PID, 0x1B));
        // No PAT yet: these payloads land in `unattributed`, and the lead is a
        // continuation so the unit really starts mid-stream.
        let mut frames = Vec::new();
        frames.push((false, alloc::vec![0xBB; TS_PACKET_SIZE - 4]));
        frames.push((true, unbounded_pes(ES_STREAM_ID_AUDIO, &[0xAA; 16])));
        const HEADROOM: usize = 8;
        let fill = (TEST_PES_CAP + MAX_UNATTRIBUTED_BYTES) / (TS_PACKET_SIZE - 4) + HEADROOM;
        for _ in 0..fill {
            frames.push((false, alloc::vec![0xBB; TS_PACKET_SIZE - 4]));
        }
        let mut cc: u8 = 0;
        for (pusi, payload) in &frames {
            let mut pkt = [0xFFu8; TS_PACKET_SIZE];
            pkt[0] = 0x47;
            pkt[1] = ((ES_PID.value() >> 8) as u8 & PID_HI_MASK) | if *pusi { 0x40 } else { 0 };
            pkt[2] = (ES_PID.value() & 0xFF) as u8;
            pkt[3] = 0x10 | cc;
            cc = cc.wrapping_add(1);
            pkt[4..4 + payload.len()].copy_from_slice(payload);
            demux.feed(&pkt).expect("valid timing");
        }
        demux
            .feed(&psi_section_packets(
                Pid::from_const(0),
                0,
                0x00,
                &pat_body(),
            ))
            .expect("valid timing");
        demux.feed(&pmt).expect("valid timing"); // the replay runs now
        let held = match demux.streams.get(&ES_PID).map(|s| &s.carrier) {
            Some(Carrier::Pes(a)) => a.len(),
            _ => 0,
        };
        assert!(
            held <= TEST_PES_CAP,
            "the replayed PES must not be held past the cap (held {held})"
        );
    }

    /// Issue #2719: every clock observation must reach the consumer and the
    /// batch IR with its own wire PCR parts, an off-clock extension included.
    ///
    /// A PCR is a 33-bit base plus a 9-bit extension (§2.4.3.5); an extension
    /// in `300..=511` is off the 27 MHz clock, so an event's `ticks` view
    /// cannot name it. The batch fold used to match one queued wire PCR
    /// against each event's `ticks` and fall back to `Pcr::from_27mhz`, so
    /// every observation after the first lost that extension and a failed
    /// rebuild dropped the sample silently.
    #[test]
    fn every_clock_reference_keeps_its_own_wire_pcr_parts() {
        use mpeg_ts::ts::Pcr;

        /// `PCR_base` of the on-clock observation (90 kHz units).
        const BASE: u64 = 1_000_000;
        /// One `PCR_base` step; on the 27 MHz clock this is 300 ticks, which
        /// carries an extension of exactly [`OFF_CLOCK_EXT`].
        const BASE_STEP: u64 = 1;
        /// A `PCR_ext` past the 27 MHz clock's own modulus (300), inside the
        /// 9-bit field: only a lossless parse keeps it.
        const OFF_CLOCK_EXT: u16 = 511;
        /// An on-clock extension, for the first observation.
        const ON_CLOCK_EXT: u16 = 0;
        /// Encoded PCR/OPCR field width (§2.4.3.5).
        const PCR_FIELD_LEN: usize = 6;
        /// `adaptation_field_length` sits right after the 4-byte TS header.
        const AF_LENGTH_AT: usize = 4;
        /// The 9-bit extension's top bit within the first extension byte (bit
        /// 0; bits 6-1 are the reserved bits, bit 7 the base's last bit).
        const OFF_CLOCK_EXT_HIGH_BIT: u8 = 0x01;
        /// `stream_id` of the PES the access units travel in (Table 2-22).
        const PES_STREAM_ID: u8 = 0xE0;
        /// A length-prefixed H.264 SPS NAL unit
        /// (`sequence_parameter_set_rbsp()`, ISO/IEC 14496-10 §7.3.2.1.1):
        /// what recovers the program's codec config.
        const SPS_NAL: [u8; 2] = [0x67, 0x42];
        /// One access unit, ample for probe-head resolution.
        const AU_COUNT: usize = 8;
        /// Continuity counter of the access-unit packets.
        const AU_CC: u8 = 0;
        /// The stream's `PCR_base` per observation, in arrival order.
        const BASES: [u64; 2] = [BASE, BASE + BASE_STEP];
        /// The stream's `PCR_ext` per observation, in arrival order.
        const EXTS: [u16; 2] = [ON_CLOCK_EXT, OFF_CLOCK_EXT];

        /// One PCR-only packet (§2.4.3.4: adaptation field present, no
        /// payload), and the continuity counter it carries.
        fn pcr_packet(pcr: Pcr, cc: u8) -> [u8; TS_PACKET_SIZE] {
            let mut adaptation = mpeg_ts::ts::AdaptationField::new();
            adaptation.pcr = Some(pcr);
            let body_len = adaptation.serialized_len();
            let mut packet = null_packet();
            let header = mpeg_ts::ts::TsHeader {
                tei: false,
                pusi: false,
                pid: ES_PID_UNDER_TEST,
                scrambling: mpeg_ts::ts::ScramblingControl::NotScrambled,
                adaptation_field_control: mpeg_ts::ts::AdaptationFieldControl::AdaptationOnly,
                continuity_counter: mpeg_ts::ts::ContinuityCounter::from_wire_masked(cc),
            };
            header
                .serialize_into(&mut packet[..4])
                .expect("a 4-byte TS header fits");
            packet[AF_LENGTH_AT] =
                u8::try_from(body_len).expect("an adaptation field is one length byte");
            adaptation
                .serialize_into(&mut packet[AF_LENGTH_AT + 1..AF_LENGTH_AT + 1 + body_len])
                .expect("the adaptation field fits the rest of the packet");
            assert_eq!(packet.len(), TS_PACKET_SIZE);
            packet
        }

        let mut input = Vec::new();
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
            input.extend_from_slice(&null_packet());
        }
        input.extend_from_slice(&psi_section_packets(
            PAT_PID_UNDER_TEST,
            0,
            TABLE_ID_PAT,
            &pat_body(),
        ));
        input.extend_from_slice(&psi_section_packets(
            PMT_PID_UNDER_TEST,
            0,
            TABLE_ID_PMT,
            &pmt_body_with_pcr_pid(ES_PID_UNDER_TEST, STREAM_TYPE_AVC, ES_PID_UNDER_TEST),
        ));
        // An on-clock packet is built through the crate's own serializer; the
        // off-clock one needs a 27 MHz value that has no `Pcr`, so its field
        // bytes are patched afterwards.
        let on_clock = Pcr::from_parts(BASES[0], EXTS[0]).expect("ext 0 is on the clock");
        let second = Pcr::from_parts(BASES[1], EXTS[0]).expect("ext 0 is on the clock");
        let mut off_clock = pcr_packet(second, 0);
        let mut field = second.to_field_bytes();
        field[PCR_FIELD_LEN - 2] =
            (field[PCR_FIELD_LEN - 2] & !OFF_CLOCK_EXT_HIGH_BIT) | ((EXTS[1] >> 8) as u8);
        field[PCR_FIELD_LEN - 1] = EXTS[1] as u8;
        off_clock[AF_LENGTH_AT + 2..AF_LENGTH_AT + 2 + PCR_FIELD_LEN].copy_from_slice(&field);
        input.extend_from_slice(&pcr_packet(on_clock, 0));
        input.extend_from_slice(&off_clock);
        // Abandonment re-runs resolution, which drops the queued clock events,
        // so the PID must resolve: access units carrying a codec config do.
        let mut au = Vec::new();
        au.extend_from_slice(&SPS_NAL);
        let pes = pes_packet(PES_STREAM_ID, BASE as i64, None, &au);
        let packets = pes_packets(ES_PID_UNDER_TEST, AU_CC, &pes);
        for _ in 0..AU_COUNT {
            input.extend_from_slice(&packets);
        }

        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&input).expect("valid timing");
        let observed: Vec<Pcr> = std::iter::from_fn(|| demux.poll_event())
            .filter_map(|event| match event {
                DemuxEvent::ClockReference { pcr: Some(pcr), .. } => Some(pcr),
                _ => None,
            })
            .collect();
        assert_eq!(
            observed
                .iter()
                .map(|pcr| (pcr.base(), pcr.extension()))
                .collect::<Vec<_>>(),
            BASES.into_iter().zip(EXTS).collect::<Vec<_>>(),
            "every observation reaches the consumer with its own wire parts"
        );

        let media = crate::collect::media_from_ts(&input).expect("a PMT-declared PCR PID demuxes");
        assert_eq!(
            media
                .pcr
                .iter()
                .map(|sample| (sample.pcr.base(), sample.pcr.extension()))
                .collect::<Vec<_>>(),
            alloc::vec![(BASE, ON_CLOCK_EXT), (BASE + BASE_STEP, OFF_CLOCK_EXT)],
            "the IR keeps every observation's own wire parts, not just the first"
        );
    }

    // === Audit 21 finding 57: MPEG-2 random-access detection, PSI CRC gate,
    // === and the two DoS caps, pinned at their boundaries.

    /// An E-AC-3 header whose `frmsiz` is 0 announces a two-byte "frame", below
    /// [`Eac3Sync`]'s eight-byte minimum: the split stops rather than emitting
    /// it as a sample (ETSI TS 102 366 §E.1.2.2 `frmsiz` is words minus one).
    #[test]
    fn split_stops_at_a_degenerate_frame_length() {
        let mut buf = alloc::vec![0x0B, 0x77, 0x00, 0x00, 0x00, 0x80];
        buf.extend_from_slice(&[0u8; 32]);
        assert!(
            matches!(Eac3Sync::parse(&buf), SyncParse::Frame(_, 2)),
            "the header parses and announces (frmsiz 0 + 1) * 2 bytes"
        );
        let split =
            split_frames_with_tail::<Eac3Sync>(&buf, &mut broadcast_bitstream::Findings::new());
        assert!(
            split.frames().is_empty(),
            "a frame shorter than the minimum is not emitted"
        );
        assert_eq!(
            split.tail_start(),
            buf.len(),
            "and it is not carried either"
        );
    }

    /// A frame of exactly [`Eac3Sync`]'s minimum length is a frame, not a
    /// degenerate header: `frmsiz` 3 is (3 + 1) * 2 = 8 bytes.
    #[test]
    fn a_frame_of_exactly_the_minimum_length_is_split() {
        let mut buf = alloc::vec![0x0B, 0x77, 0x00, 0x03, 0x00, 0x80];
        buf.extend_from_slice(&[0u8; 18]);
        let split =
            split_frames_with_tail::<Eac3Sync>(&buf, &mut broadcast_bitstream::Findings::new());
        assert_eq!(split.frames().len(), 1, "one whole frame");
        assert_eq!(split.frames()[0].1.len(), Eac3Sync::MIN_FRAME_LEN);
        assert_eq!(split.frames()[0].0, 0);
        assert_eq!(split.tail_start(), buf.len(), "nothing carried");
    }

    /// `picture_coding_type` and the audio re-anchor threshold are literal
    /// spec/latency numbers: the threshold is 20 ms of 90 kHz (1 800 ticks)
    /// unless twice a sample period is wider.
    #[test]
    fn audio_reanchor_threshold_is_twenty_ms_or_two_sample_periods() {
        assert_eq!(AUDIO_REANCHOR_THRESHOLD_MS, 20);
        // 48 kHz: one sample period is ceil(90 000 / 48 000) = 2 ticks, so the
        // 20 ms bound stands.
        assert_eq!(audio_discontinuity_threshold_90k(timescale(48_000)), 1_800);
        // A 50 Hz frame rate has a 1 800-tick period: twice that is wider.
        assert_eq!(audio_discontinuity_threshold_90k(timescale(50)), 3_600);
    }

    /// ADTS frames of the committed `fixtures/audio/aac.adts` fixture (48 kHz,
    /// the frame length taken from each frame's own header).
    fn adts_frames() -> Vec<Vec<u8>> {
        let mut path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        path.push("../fixtures/audio/aac.adts");
        let es = std::fs::read(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
        let mut frames = Vec::new();
        let mut at = 0usize;
        while at + 7 <= es.len() {
            assert_eq!((es[at], es[at + 1] & 0xF0), (0xFF, 0xF0), "ADTS syncword");
            let len = (usize::from(es[at + 3] & 0x03) << 11)
                | (usize::from(es[at + 4]) << 3)
                | (usize::from(es[at + 5]) >> 5);
            assert!(len >= 7 && at + len <= es.len());
            frames.push(es[at..at + len].to_vec());
            at += len;
        }
        frames
    }

    /// The audio re-anchor boundary: a wire stamp exactly one threshold away
    /// from the predicted position is still the same timeline (the cursor
    /// continues), one tick past it is a new one (the stamp wins).
    #[test]
    fn audio_reanchor_needs_more_than_a_threshold_step() {
        const SAMPLE_RATE: u32 = 48_000;
        /// One 1024-sample AAC frame on the 90 kHz PES clock.
        const FRAME_TICKS: i64 = 1_920;
        let frames = adts_frames();
        assert!(
            frames.len() >= 5,
            "the fixture carries at least five frames"
        );

        let mut input = psi_section_packets(PAT_PID_UNDER_TEST, 0, 0x00, &pat_body());
        input.extend_from_slice(&psi_section_packets(
            PMT_PID_UNDER_TEST,
            0,
            0x02,
            &pmt_body_with_pcr_pid(ES_PID_UNDER_TEST, STREAM_TYPE_AAC_ADTS, ES_PID_UNDER_TEST),
        ));
        let mut cc = 0u8;
        let push = |input: &mut Vec<u8>, cc: &mut u8, dts: i64, frame: &[u8]| {
            let pes = pes_packet(0xC0, dts, None, frame);
            let packets = pes_packets(ES_PID_UNDER_TEST, *cc, &pes);
            *cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
            input.extend_from_slice(&packets);
        };
        let base = 90_000i64;
        push(&mut input, &mut cc, base, &frames[0]);
        push(&mut input, &mut cc, base + FRAME_TICKS, &frames[1]);
        push(&mut input, &mut cc, base + 2 * FRAME_TICKS, &frames[2]);
        // Exactly one threshold (20 ms = 1 800 ticks) ahead of the predicted
        // position: still the same timeline, so the cursor continues and the
        // wire stamp is not adopted.
        let threshold = audio_discontinuity_threshold_90k(timescale(SAMPLE_RATE));
        assert_eq!(threshold, 1_800);
        let expected = base + 3 * FRAME_TICKS;
        push(&mut input, &mut cc, expected + 1_800, &frames[3]);
        // One tick further is a new time base: the wire stamp is adopted.
        push(
            &mut input,
            &mut cc,
            expected + FRAME_TICKS + 1_801,
            &frames[4],
        );

        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&input).expect("valid timing");
        demux.finish().expect("valid timing");
        let dts: Vec<i64> = std::iter::from_fn(|| demux.poll_event())
            .filter_map(|e| match e {
                DemuxEvent::Sample { sample, .. } => sample.timing.and_then(|t| t.dts()),
                _ => None,
            })
            .collect();
        // The track clock is the 48 kHz sample rate, so a 90 kHz frame period
        // of 1 920 ticks is 1 024 samples. The fourth stamp (one threshold
        // ahead of the predicted position) leaves the cursor where it was; the
        // fifth, one tick further, re-anchors on the wire stamp (52 032
        // samples) and continues one frame from there.
        assert_eq!(
            dts,
            alloc::vec![48_000, 49_024, 50_048, 51_072, 53_056],
            "within the threshold the cursor continues; past it the wire stamp wins"
        );
    }

    /// A restart drops an audio track's frame anchor: the first access unit of
    /// the new timeline is stamped from the wire, not continued from the old
    /// cursor.
    #[test]
    fn restart_timeline_drops_the_audio_anchor_seed() {
        const FRAME_TICKS: i64 = 1_920;
        let frames = adts_frames();
        let base = 90_000i64;

        // The same three access units, demuxed with and without a restart
        // between the second and the third. The third stamp is 1 000 ticks
        // (533 samples) past the cursor: within the re-anchor threshold, so
        // only a dropped seed makes the demuxer adopt it.
        let run = |restart: bool| -> Vec<i64> {
            let mut input = psi_section_packets(PAT_PID_UNDER_TEST, 0, 0x00, &pat_body());
            input.extend_from_slice(&psi_section_packets(
                PMT_PID_UNDER_TEST,
                0,
                0x02,
                &pmt_body_with_pcr_pid(ES_PID_UNDER_TEST, STREAM_TYPE_AAC_ADTS, ES_PID_UNDER_TEST),
            ));
            let mut cc = 0u8;
            let push = |input: &mut Vec<u8>, cc: &mut u8, dts: i64, frame: &[u8]| {
                let pes = pes_packet(ES_STREAM_ID_MPEG_AUDIO, dts, None, frame);
                let packets = pes_packets(ES_PID_UNDER_TEST, *cc, &pes);
                *cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
                input.extend_from_slice(&packets);
            };
            let mut demux = StreamingTsDemux::new(test_limits());
            let mut dts = Vec::new();
            let drain = |demux: &mut StreamingTsDemux, dts: &mut Vec<i64>| {
                while let Some(e) = demux.poll_event() {
                    if let DemuxEvent::Sample { sample, .. } = e
                        && let Some(d) = sample.timing.and_then(|t| t.dts())
                    {
                        dts.push(d);
                    }
                }
            };
            push(&mut input, &mut cc, base, &frames[0]);
            push(&mut input, &mut cc, base + FRAME_TICKS, &frames[1]);
            demux.feed(&input).expect("valid timing");
            drain(&mut demux, &mut dts);
            if restart {
                demux.restart_timeline().expect("restart");
            }
            let mut after = Vec::new();
            let mut cc2 = 0u8;
            push(
                &mut after,
                &mut cc2,
                base + 2 * FRAME_TICKS + 1_000,
                &frames[2],
            );
            demux.feed(&after).expect("valid timing");
            demux.finish().expect("valid timing");
            drain(&mut demux, &mut dts);
            dts
        };

        assert_eq!(
            run(false),
            alloc::vec![48_000, 49_024, 50_048],
            "without a restart the cursor continues, one frame later"
        );
        assert_eq!(
            run(true),
            alloc::vec![48_000, 49_024, 50_581],
            "with a restart the new timeline's stamp comes from the wire"
        );
    }

    /// Every parameter-set kind counts: a truncated PPS and an undecodable
    /// HEVC SPS must each register, not be skipped by their match arm.
    #[test]
    fn invalid_parameter_sets_are_counted_per_nal_type() {
        let (sps, pps, _width) = real_avc_parameter_sets();
        let annexb = |nals: &[&[u8]]| {
            let mut out = Vec::new();
            for nal in nals {
                out.extend_from_slice(&[0, 0, 0, 1]);
                out.extend_from_slice(nal);
            }
            out
        };
        assert_eq!(
            count_invalid_parameter_sets(Codec::H264, &annexb(&[&sps, &pps])),
            0,
            "the fixture's real SPS + PPS are valid"
        );
        // A PPS with the forbidden_zero_bit set (§7.3.1) is not a valid one.
        let broken_pps = [0xE8u8, 0xCE, 0x3C, 0x80];
        assert_eq!(
            count_invalid_parameter_sets(Codec::H264, &annexb(&[&sps, &broken_pps])),
            1,
            "an invalid PPS is counted"
        );
        // HEVC: SPS (33) with nuh_temporal_id_plus1 = 0 is invalid.
        let broken_hevc_sps = [0x42u8, 0x00, 0x01, 0x01];
        assert_eq!(
            count_invalid_parameter_sets(Codec::Hevc, &annexb(&[&broken_hevc_sps])),
            1,
            "an invalid HEVC SPS is counted"
        );
        assert_eq!(
            count_invalid_parameter_sets(Codec::Data(0x06), &annexb(&[&pps])),
            0,
            "an opaque codec has no parameter sets to judge"
        );
    }

    /// A re-anchoring payload that finishes a carried frame records the anchor
    /// `lead` *before* the wire stamp, so the following access unit is still
    /// predicted at the media cadence and continues the cursor.
    #[test]
    fn a_reanchor_past_a_carried_frame_keeps_the_prediction_on_cadence() {
        const FRAME_TICKS: i64 = 1_920;
        let frames = adts_frames();
        let mut input = psi_section_packets(PAT_PID_UNDER_TEST, 0, 0x00, &pat_body());
        input.extend_from_slice(&psi_section_packets(
            PMT_PID_UNDER_TEST,
            0,
            0x02,
            &pmt_body_with_pcr_pid(ES_PID_UNDER_TEST, STREAM_TYPE_AAC_ADTS, ES_PID_UNDER_TEST),
        ));
        let mut cc = 0u8;
        let push = |input: &mut Vec<u8>, cc: &mut u8, dts: i64, payload: &[u8]| {
            let pes = pes_packet(ES_STREAM_ID_MPEG_AUDIO, dts, None, payload);
            let packets = pes_packets(ES_PID_UNDER_TEST, *cc, &pes);
            *cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
            input.extend_from_slice(&packets);
        };
        let base = 90_000i64;
        // A whole frame, a partial one (carried), then the carried frame's rest
        // plus another whole frame — stamped a full second later, so it
        // re-anchors with `lead` = one carried frame.
        push(&mut input, &mut cc, base, &frames[0]);
        push(&mut input, &mut cc, base + FRAME_TICKS, &frames[1][..10]);
        let far = base + 1_000_000;
        let mut rest = frames[1][10..].to_vec();
        rest.extend_from_slice(&frames[2]);
        push(&mut input, &mut cc, far, &rest);
        // The next access unit sits 1 000 ticks past the on-cadence prediction
        // (within the 1 800-tick threshold), so it must continue the cursor
        // rather than re-anchor.
        push(&mut input, &mut cc, far + FRAME_TICKS + 1_000, &frames[3]);

        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&input).expect("valid timing");
        demux.finish().expect("valid timing");
        let dts: Vec<i64> = std::iter::from_fn(|| demux.poll_event())
            .filter_map(|e| match e {
                DemuxEvent::Sample { sample, .. } => sample.timing.and_then(|t| t.dts()),
                _ => None,
            })
            .collect();
        assert_eq!(dts.len(), 4, "one sample per frame: {dts:?}");
        assert_eq!(
            dts[3] - dts[2],
            1_024,
            "the last access unit continues the cursor by one frame ({dts:?})"
        );
    }

    /// The payload that merely finishes a frame held in the carry is mid-frame:
    /// its bytes are not scanned for a new AudioSpecificConfig, even though a
    /// header-looking sequence sits inside the frame body.
    #[test]
    fn a_carried_frames_body_is_not_reprobed_as_a_new_config() {
        // A 44.1 kHz ADTS header to plant inside a body (ISO/IEC 14496-3
        // §1.6.2.2: AOT 2, sf index 4, 2 channels = 0x12 0x10).
        let asc44 = AudioSpecificConfig::parse(&[0x12, 0x10]).expect("a 44.1 kHz ASC");
        const FRAME_LEN: usize = 207;
        /// Bytes of the frame carried across the boundary (its header included).
        const CARRY: usize = 50;
        /// Where inside the body the header-looking sequence sits.
        const PLANT_AT: usize = 60;
        let planted_header = asc44.to_adts_header(17).expect("44.1 kHz ADTS header");
        let mut carried = asc44
            .to_adts_header(u16::try_from(FRAME_LEN).unwrap())
            .expect("48 kHz-sized ADTS header for the carried frame")
            .to_vec();
        carried.resize(FRAME_LEN, 0x5A);
        carried[PLANT_AT..PLANT_AT + ADTS_HEADER_SIZE].copy_from_slice(&planted_header);
        // The planted header must sit in the payload, not in the carry.
        const { assert!(PLANT_AT > CARRY) };
        let parsed = match AdtsSync::parse(&carried[PLANT_AT..]) {
            SyncParse::Frame(h, 17) => AudioSpecificConfig::from_adts_header(&h),
            _ => panic!("the planted header must parse as a 17-byte frame"),
        };
        assert_eq!(
            parsed.effective_sampling_frequency(),
            Some(44_100),
            "a probe that reached it would report a config change"
        );

        let frames = adts_frames();
        let mut input = psi_section_packets(PAT_PID_UNDER_TEST, 0, 0x00, &pat_body());
        input.extend_from_slice(&psi_section_packets(
            PMT_PID_UNDER_TEST,
            0,
            0x02,
            &pmt_body_with_pcr_pid(ES_PID_UNDER_TEST, STREAM_TYPE_AAC_ADTS, ES_PID_UNDER_TEST),
        ));
        let mut cc = 0u8;
        let push = |input: &mut Vec<u8>, cc: &mut u8, dts: i64, payload: &[u8]| {
            let pes = pes_packet(ES_STREAM_ID_MPEG_AUDIO, dts, None, payload);
            let packets = pes_packets(ES_PID_UNDER_TEST, *cc, &pes);
            *cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
            input.extend_from_slice(&packets);
        };
        // A whole 48 kHz frame resolves the track, then the carried frame
        // straddles: `CARRY` bytes in the first PES, the rest (with the planted
        // header) opening the second.
        let mut first = frames[0].clone();
        first.extend_from_slice(&carried[..CARRY]);
        push(&mut input, &mut cc, 90_000, &first);
        let mut rest = carried[CARRY..].to_vec();
        rest.extend_from_slice(&frames[1]);
        push(&mut input, &mut cc, 90_000 + 1_920, &rest);

        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&input).expect("valid timing");
        demux.finish().expect("valid timing");
        let mut rates: Vec<u32> = Vec::new();
        let mut samples = 0;
        while let Some(e) = demux.poll_event() {
            match e {
                DemuxEvent::Sample { .. } => samples += 1,
                DemuxEvent::TrackUpdated(spec) => {
                    if let CodecConfig::Aac { sample_rate: r, .. } = spec.config {
                        rates.push(r);
                    }
                }
                _ => {}
            }
        }
        assert!(samples >= 2, "both whole frames are emitted, got {samples}");
        assert!(
            rates.iter().all(|&r| r == 48_000),
            "the planted header is mid-frame, so it cannot re-label the track: {rates:?}"
        );
    }

    /// A mid-stream flush emits the carried access unit at the seed cursor and
    /// advances all three seed fields by that access unit's span, so the next
    /// access unit continues instead of repeating it.
    #[test]
    fn flush_audio_carry_emits_at_the_cursor_and_advances_the_seed() {
        let mut au = eac3_frame(0);
        au.extend_from_slice(&eac3_dependent_frame(0));
        let mut anchor = AudioAnchor {
            seed: Some(AudioAnchorSeed {
                next_dts: 1_000,
                next_pts: 2_000,
                anchor_dts_uw: 90_000,
                anchor_pts_uw: 90_000,
                ticks_since_anchor: 0,
            }),
            duration_scale: 0,
            carry: au.clone(),
            hold_final_au: true,
            carry_provenance: None,
        };
        let mut events = VecDeque::new();
        flush_audio_carry(&AudioKind::Eac3, &mut anchor, TrackId::new(1), &mut events)
            .expect("the held access unit flushes");
        assert_eq!(events.len(), 1, "one whole access unit is emitted");
        let sample = match events.pop_front() {
            Some(DemuxEvent::Sample { sample, .. }) => sample,
            other => panic!("expected a Sample, got {other:?}"),
        };
        let timing = sample.timing.expect("stamped");
        assert_eq!((timing.dts(), timing.pts()), (Some(1_000), Some(2_000)));
        assert_eq!(timing.duration(), Some(1_536));
        let seed = anchor.seed.expect("the seed stays set");
        assert_eq!(
            (seed.next_dts, seed.next_pts, seed.ticks_since_anchor),
            (1_000 + 1_536, 2_000 + 1_536, 1_536),
            "every cursor advances by the flushed access unit's span"
        );
        assert_eq!(
            (seed.anchor_dts_uw, seed.anchor_pts_uw),
            (90_000, 90_000),
            "the drift-prediction anchor is left where it was established"
        );
        assert!(anchor.carry.is_empty(), "the carry is consumed");
    }

    /// Each flushed E-AC-3 access unit advances the seed cursor by its own
    /// duration, so the next flush continues one frame later on both clocks.
    #[test]
    fn a_flushed_access_unit_advances_the_seed_cursor() {
        /// 1 536 samples per E-AC-3 syncframe at 48 kHz, and its 90 kHz span.
        const FRAME_SAMPLES: i64 = 1_536;
        const FRAME_TICKS: i64 = 2_880;
        let mut au = eac3_frame(0);
        au.extend_from_slice(&eac3_dependent_frame(0));
        let mut input = psi_section_packets(PAT_PID_UNDER_TEST, 0, 0x00, &pat_body());
        input.extend_from_slice(&psi_section_packets(
            PMT_PID_UNDER_TEST,
            0,
            0x02,
            &pmt_body_with_pcr_pid(ES_PID_UNDER_TEST, STREAM_TYPE_EAC3, ES_PID_UNDER_TEST),
        ));
        let mut cc = 0u8;
        let push = |input: &mut Vec<u8>, cc: &mut u8, dts: i64, au: &[u8]| {
            let pes = pes_packet(ES_STREAM_ID_MPEG_AUDIO, dts, None, au);
            let packets = pes_packets(ES_PID_UNDER_TEST, *cc, &pes);
            *cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
            input.extend_from_slice(&packets);
        };
        let base = 90_000i64;
        // A whole access unit first, so the track resolves and the dependent
        // substream turns the hold-back on; then three held ones, each split
        // from the next by a continuity gap (which flushes the held one).
        push(&mut input, &mut cc, base, &au);
        push(&mut input, &mut cc, base + FRAME_TICKS, &au);
        for k in 2..=3i64 {
            // Skip a continuity counter: the gap flushes what was held.
            cc = cc.wrapping_add(2);
            push(&mut input, &mut cc, base + k * FRAME_TICKS, &au);
        }

        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&input).expect("valid timing");
        demux.finish().expect("valid timing");
        let mut dts = Vec::new();
        let mut pts = Vec::new();
        while let Some(e) = demux.poll_event() {
            if let DemuxEvent::Sample { sample, .. } = e
                && let Some(t) = sample.timing
            {
                dts.push(t.dts());
                pts.push(t.pts());
            }
        }
        let start = 48_000i64;
        let want: Vec<Option<i64>> = (0..dts.len() as i64)
            .map(|k| Some(start + k * FRAME_SAMPLES))
            .collect();
        assert_eq!(dts, want, "every flush continues one frame later");
        assert_eq!(pts, want, "and so does the presentation cursor");
    }

    /// A held-back E-AC-3 access unit flushed by a continuity gap advances the
    /// frame cursor by its own duration, so the next access unit continues one
    /// frame later instead of repeating it.
    #[test]
    fn a_flushed_held_access_unit_advances_the_cursor() {
        const FRAME_TICKS: i64 = 2_880;
        let mut au = eac3_frame(0);
        au.extend_from_slice(&eac3_dependent_frame(0));
        let mut input = psi_section_packets(PAT_PID_UNDER_TEST, 0, 0x00, &pat_body());
        input.extend_from_slice(&psi_section_packets(
            PMT_PID_UNDER_TEST,
            0,
            0x02,
            &pmt_body_with_pcr_pid(ES_PID_UNDER_TEST, STREAM_TYPE_EAC3, ES_PID_UNDER_TEST),
        ));
        let mut cc = 0u8;
        let push = |input: &mut Vec<u8>, cc: u8, dts: i64, au: &[u8]| {
            let pes = pes_packet(ES_STREAM_ID_MPEG_AUDIO, dts, None, au);
            input.extend_from_slice(&pes_packets(ES_PID_UNDER_TEST, cc, &pes));
        };
        let base = 90_000i64;
        push(&mut input, cc, base, &au);
        let packets = {
            let pes = pes_packet(ES_STREAM_ID_MPEG_AUDIO, base + FRAME_TICKS, None, &au);
            pes_packets(ES_PID_UNDER_TEST, cc, &pes)
        };
        cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
        input.extend_from_slice(&packets);
        // A continuity gap: the held access unit is flushed at the cursor and
        // the carry is dropped.
        push(&mut input, cc.wrapping_add(2), base + 2 * FRAME_TICKS, &au);
        // A further access unit on the same timeline continues from the cursor.
        push(&mut input, cc.wrapping_add(3), base + 3 * FRAME_TICKS, &au);

        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&input).expect("valid timing");
        demux.finish().expect("valid timing");
        let dts: Vec<i64> = std::iter::from_fn(|| demux.poll_event())
            .filter_map(|e| match e {
                DemuxEvent::Sample { sample, .. } => sample.timing.and_then(|t| t.dts()),
                _ => None,
            })
            .collect();
        assert_eq!(
            dts,
            alloc::vec![48_000, 49_536, 51_072, 52_608],
            "each one-frame access unit advances the 48 kHz cursor by 1 536"
        );
    }

    /// An E-AC-3 access unit held back for a possible dependent substream is
    /// flushed at the old cursor when the next PES re-anchors, and the cursor
    /// then moves past it by exactly what was flushed.
    #[test]
    fn a_held_access_unit_is_flushed_at_the_old_cursor_on_a_reanchor() {
        /// 1 536 samples per E-AC-3 syncframe at 48 kHz.
        const FRAME_TICKS: i64 = 2_880;
        let mut au = eac3_frame(0);
        au.extend_from_slice(&eac3_dependent_frame(0));
        let mut input = psi_section_packets(PAT_PID_UNDER_TEST, 0, 0x00, &pat_body());
        input.extend_from_slice(&psi_section_packets(
            PMT_PID_UNDER_TEST,
            0,
            0x02,
            &pmt_body_with_pcr_pid(ES_PID_UNDER_TEST, STREAM_TYPE_EAC3, ES_PID_UNDER_TEST),
        ));
        let mut cc = 0u8;
        let push = |input: &mut Vec<u8>, cc: &mut u8, dts: i64, au: &[u8]| {
            let pes = pes_packet(ES_STREAM_ID_MPEG_AUDIO, dts, None, au);
            let packets = pes_packets(ES_PID_UNDER_TEST, *cc, &pes);
            *cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
            input.extend_from_slice(&packets);
        };
        let base = 90_000i64;
        push(&mut input, &mut cc, base, &au);
        push(&mut input, &mut cc, base + FRAME_TICKS, &au);
        // One second later: a new time base, so the held AU is flushed first.
        push(&mut input, &mut cc, base + 2 * FRAME_TICKS + 90_000, &au);

        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&input).expect("valid timing");
        demux.finish().expect("valid timing");
        let dts: Vec<i64> = std::iter::from_fn(|| demux.poll_event())
            .filter_map(|e| match e {
                DemuxEvent::Sample { sample, .. } => sample.timing.and_then(|t| t.dts()),
                _ => None,
            })
            .collect();
        assert_eq!(
            dts,
            alloc::vec![48_000, 49_536, 99_072],
            "the held AU continues the old cursor; the re-anchored one follows it"
        );
    }

    /// `advance_one_behind` takes a sample's span from the DTS delta to the
    /// next access unit, never from their sum.
    #[test]
    fn one_behind_duration_is_the_delta_not_the_sum() {
        let mut events = VecDeque::new();
        let mut pending = None;
        let mut last_duration = 0u32;
        // Three access units 3 000 ticks apart, starting at 9 000 (a non-zero
        // base: `dts + prev` would read 21 000 rather than 3 000).
        for dts in [9_000i128, 12_000, 15_000] {
            advance_one_behind(
                &mut pending,
                &mut last_duration,
                OneBehindAu {
                    data: alloc::vec![0u8; 4].into(),
                    is_sync: false,
                    damaged: false,
                    pts_uw: dts,
                    dts_uw: dts,
                    dts_source: DtsSource::Wire,
                    display: None,
                    pending_events: PendingDisplayEvents::default(),
                },
                false,
                TrackId::new(1),
                EventProvenance::default(),
                &mut events,
            );
        }
        let durations: Vec<Option<u32>> = events
            .iter()
            .filter_map(|e| match e {
                DemuxEvent::Sample { sample, .. } => Some(sample.timing.and_then(|t| t.duration())),
                _ => None,
            })
            .collect();
        assert_eq!(durations, alloc::vec![Some(3_000), Some(3_000)]);

        // A data track takes its span from the PTS delta instead.
        let mut events = VecDeque::new();
        let mut pending = None;
        let mut last_duration = 0u32;
        for pts in [9_000i128, 12_000, 15_000] {
            advance_one_behind(
                &mut pending,
                &mut last_duration,
                OneBehindAu {
                    data: alloc::vec![0u8; 4].into(),
                    is_sync: false,
                    damaged: false,
                    pts_uw: pts,
                    dts_uw: pts,
                    dts_source: DtsSource::Wire,
                    display: None,
                    pending_events: PendingDisplayEvents::default(),
                },
                true,
                TrackId::new(2),
                EventProvenance::default(),
                &mut events,
            );
        }
        let durations: Vec<Option<u32>> = events
            .iter()
            .filter_map(|e| match e {
                DemuxEvent::Sample { sample, .. } => Some(sample.timing.and_then(|t| t.duration())),
                _ => None,
            })
            .collect();
        assert_eq!(durations, alloc::vec![Some(3_000), Some(3_000)]);

        // A restart forgets the old timeline: a `Probing` PID drops the
        // backlog it accumulated and a `Live` audio track drops its anchor
        // seed, so the first access unit of the new timeline is stamped from
        // the wire exactly as a fresh demuxer would.
        let mut demux = StreamingTsDemux::new(test_limits());
        let mut input = psi_section_packets(PAT_PID_UNDER_TEST, 0, 0x00, &pat_body());
        input.extend_from_slice(&psi_section_packets(
            PMT_PID_UNDER_TEST,
            0,
            0x02,
            &pmt_body_with_pcr_pid(ES_PID_UNDER_TEST, STREAM_TYPE_AVC, ES_PID_UNDER_TEST),
        ));
        // Two access units that carry no SPS/PPS: the PID stays `Probing` and
        // buffers both in its backlog.
        let mut cc = 0u8;
        for i in 0..2i64 {
            let au = alloc::vec![0x00, 0x00, 0x00, 0x01, 0x41, 0x9A, i as u8];
            let pes = pes_packet(
                ES_STREAM_ID_VIDEO,
                9_000 + i * 3_600,
                Some(9_000 + i * 3_600),
                &au,
            );
            let packets = pes_packets(ES_PID_UNDER_TEST, cc, &pes);
            cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
            input.extend_from_slice(&packets);
        }
        demux.feed(&input).expect("valid timing");
        demux.restart_timeline().expect("restart");
        // The resolving access unit carries an SPS (a real one from the
        // fixture) plus a slice; only it and the following slice may surface.
        let (sps, slice, _width) = real_avc_parameter_sets();
        let mut after = Vec::new();
        let mut cc2 = 0u8;
        for (i, nal) in [sps, slice.clone(), slice].into_iter().enumerate() {
            let mut au = alloc::vec![0x00, 0x00, 0x00, 0x01];
            au.extend_from_slice(&nal);
            let dts = 90_000 + i as i64 * 3_600;
            let pes = pes_packet(ES_STREAM_ID_VIDEO, dts, Some(dts), &au);
            let packets = pes_packets(ES_PID_UNDER_TEST, cc2, &pes);
            cc2 = cc2.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
            after.extend_from_slice(&packets);
        }
        demux.feed(&after).expect("valid timing");
        demux.finish().expect("valid timing");
        let samples = std::iter::from_fn(|| demux.poll_event())
            .filter(|e| matches!(e, DemuxEvent::Sample { .. }))
            .count();
        assert_eq!(
            samples, 3,
            "the pre-restart backlog must not be replayed after the restart"
        );
    }

    /// A first PTS/DTS pair straddling 2^33 keeps its composition offset, and
    /// so does a later pair whose PTS wraps one access unit before its DTS.
    #[test]
    fn a_stamp_pair_straddling_the_wrap_stays_on_one_timeline() {
        const WRAP: u64 = broadcast_common::clock33::WRAP_33BIT;
        let wrap = i128::from(WRAP);
        let mut epoch = ProgramEpoch::default();
        let mut state = WrapState::default();
        assert_eq!(
            state.push(3_600, WRAP - 3_600, &mut epoch),
            (wrap + 3_600, wrap - 3_600)
        );
        assert_eq!(
            state.push(7_200, WRAP - 1, &mut epoch),
            (wrap + 7_200, wrap - 1)
        );
        assert_eq!(
            state.push(10_800, 3_599, &mut epoch),
            (wrap + 10_800, wrap + 3_599)
        );
    }

    /// A signalled discontinuity lifts the offset so the new time base
    /// continues past the last stamp emitted, and a program-wide shared offset
    /// is adopted only when it lands **strictly** after that stamp.
    #[test]
    fn discontinuity_rebase_lifts_and_only_adopts_a_strictly_later_shared_offset() {
        let mut epoch = ProgramEpoch::default();
        let mut state = WrapState::default();
        // Seed at 90 000 ticks (one second of the 90 kHz clock).
        assert_eq!(state.push(0, 0, &mut epoch), (0, 0));
        assert_eq!(state.push(90_000, 90_000, &mut epoch), (90_000, 90_000));
        // The other streams of the programme are already stamped in the old
        // base when the splice is signalled.
        let mut other = WrapState::default();
        assert_eq!(other.push(0, 0, &mut epoch), (0, 0));
        assert_eq!(other.push(90_000, 90_000, &mut epoch), (90_000, 90_000));
        let mut third = WrapState::default();
        assert_eq!(third.push(0, 0, &mut epoch), (0, 0));
        assert_eq!(third.push(90_000, 90_000, &mut epoch), (90_000, 90_000));

        // A stamp exactly one nominal period (step) behind the last emitted one
        // is the new time base, not the old one's cadence: it is lifted to one
        // period past the last stamp (90 000 - 81 000 + 9 000 = 18 000).
        assert_eq!(
            state.rebase_at_discontinuity(81_000, 9_000, &mut epoch),
            DiscontinuityVerdict::Lifted
        );
        assert_eq!(state.discontinuity_offset, 18_000);

        // A move back by less than a period is the old base's own cadence.
        assert_eq!(
            state.rebase_at_discontinuity(99_000, 9_000, &mut epoch),
            DiscontinuityVerdict::Forward
        );

        // A second stream reaches the same new base. Its own lift would put the
        // first stamp at 99 000; a shared offset that lands exactly on the last
        // stamp emitted (90 000, a zero-length step) is refused in favour of
        // that own lift.
        epoch.splice_offset = Some(90_000);
        assert_eq!(
            other.rebase_at_discontinuity(0, 9_000, &mut epoch),
            DiscontinuityVerdict::Lifted
        );
        assert_eq!(
            other.discontinuity_offset, 99_000,
            "the own lift (90 000 - 0 + 9 000) is used, not the level shared offset"
        );

        // A shared offset landing exactly half the 33-bit range past the last
        // stamp is ambiguous (the unroll cannot tell it from a wrap), so it is
        // refused too: the own lift stands.
        epoch.splice_offset = Some(90_000 + broadcast_common::clock33::WRAP_33BIT_HALF as i128);
        assert_eq!(
            third.rebase_at_discontinuity(0, 9_000, &mut epoch),
            DiscontinuityVerdict::Lifted
        );
        assert_eq!(
            third.discontinuity_offset, 99_000,
            "half the range past the last stamp is not the same clock, so never shared"
        );
    }

    #[test]
    fn eac3_tail_starts_a_new_unit_only_for_an_independent_substream() {
        // `bsid` (byte 5, ETSI TS 102 366 §4.4.1.1) up to 8 marks an AC-3
        // syncframe standing as independent substream 0: it begins an access
        // unit even though its `crc1` looks dependent.
        // `bsid` 1: an AC-3 syncframe. Its `crc1` (byte 2) looks dependent,
        // but the `bsid` check decides before the `strmtyp` one.
        assert!(Eac3Sync::tail_starts_new_unit(&[
            0x0B, 0x77, 0x40, 0x00, 0x00, 0x08
        ]));
        assert!(Eac3Sync::tail_starts_new_unit(&[
            0x0B, 0x77, 0x40, 0x00, 0x00, 0x40
        ]));
        // With `bsid` out of AC-3 range the `strmtyp` in the second syncword
        // byte decides: 0 independent (new unit), 1 dependent (continuation).
        assert!(Eac3Sync::tail_starts_new_unit(&[
            0x0B, 0x77, 0x00, 0x00, 0x00, 0x50
        ]));
        assert!(!Eac3Sync::tail_starts_new_unit(&[
            0x0B, 0x77, 0x40, 0x00, 0x00, 0x50
        ]));
        // Too short to judge: not counted as a new unit (the conservative
        // reading that keeps a dependent frame from moving the anchor).
        assert!(!Eac3Sync::tail_starts_new_unit(&[0x0B, 0x77]));
    }

    /// The pre-PMT replay cap stays 4 MiB exactly (issue #663 P5.2): a
    /// `4 * 1024 * 1024` -> `4 + 1024 * 1024` slip would shrink it by 3 MiB
    /// silently. The PES unit cap is the caller's, and unlimited by default
    /// (#4146).
    #[test]
    fn dos_caps_are_pinned() {
        assert_eq!(MAX_UNATTRIBUTED_BYTES, 4_194_304);
        assert_eq!(
            StreamingTsDemux::new(test_limits()).max_pes_unit_bytes(),
            NonZeroUsize::MAX
        );
    }

    /// A long-form PSI section is trusted only when its CRC covers it exactly:
    /// a length that runs past the slice, one shorter than the header plus CRC,
    /// a short/`section_syntax_indicator = 0` section, and a single flipped CRC
    /// byte are all refused, and the correctly covered section is accepted.
    #[test]
    fn psi_crc_gate_accepts_only_an_exactly_covered_section() {
        // A minimal long-form section: table_id 0x00, syntax 1, reserved 11,
        // section_length 9 (program_number, version/current_next, section
        // numbers, then the 4-byte CRC) = 12 bytes total.
        let mut section = alloc::vec![0x00, 0xB0, 0x09, 0x00, 0x01, 0xC1, 0x00, 0x00];
        let crc = broadcast_common::crc32_mpeg2::compute(&section);
        section.extend_from_slice(&crc.to_be_bytes());
        assert_eq!(section.len(), 12);
        assert!(
            mpeg_ts::section::crc_ok(&section),
            "a correct section is accepted"
        );

        let mut flipped = section.clone();
        flipped[8] ^= 0xFF;
        assert!(
            !mpeg_ts::section::crc_ok(&flipped),
            "one flipped CRC byte is refused"
        );

        assert!(
            !mpeg_ts::section::crc_ok(&section[..11]),
            "one byte short is refused"
        );
        assert!(
            !mpeg_ts::section::crc_ok(&section[..7]),
            "shorter than the header + CRC is refused"
        );

        let mut no_syntax = section.clone();
        no_syntax[1] &= 0x7F;
        assert!(
            !mpeg_ts::section::crc_ok(&no_syntax),
            "section_syntax_indicator 0 has no CRC to check"
        );

        let mut long_declared = section.clone();
        long_declared[2] = 0x0A; // one byte more than the slice carries
        assert!(
            !mpeg_ts::section::crc_ok(&long_declared),
            "a declared length past the slice is refused"
        );

        let mut short_declared = section.clone();
        short_declared[1] = 0xB0;
        short_declared[2] = 0x04; // header + CRC minimum is 8
        assert!(
            !mpeg_ts::section::crc_ok(&short_declared),
            "a section shorter than the header + CRC is refused"
        );

        // section_length is 12 bits: 259 is 0x103, so byte 1 carries
        // syntax(1) + reserved(0x30) + length_hi(0x01) = 0xB1. Taking the high
        // nibble whole (or ORing it) would read a different length.
        let mut long = alloc::vec![0x00, 0xB1, 0x03, 0x00, 0x01, 0xC1, 0x00, 0x00];
        long.extend(core::iter::repeat_n(0x00u8, 250));
        let crc = broadcast_common::crc32_mpeg2::compute(&long);
        long.extend_from_slice(&crc.to_be_bytes());
        assert_eq!(long.len(), 262, "8-byte header + 250 bytes + CRC");
        assert_eq!(
            (((long[1] & SECTION_LENGTH_HI_MASK) as usize) << 8) | long[2] as usize,
            259
        );
        assert!(
            mpeg_ts::section::crc_ok(&long),
            "a 259-byte section is accepted"
        );

        // A section declaring only 5 bytes after the header (8 total, below the
        // 8-byte header + 4-byte CRC minimum) is refused even when the trailer
        // that length would cover happens to match.
        let mut tiny = alloc::vec![0x00, 0xB0, 0x05, 0x00];
        let crc = broadcast_common::crc32_mpeg2::compute(&tiny);
        tiny.extend_from_slice(&crc.to_be_bytes());
        assert_eq!(tiny.len(), 8);
        assert!(
            !mpeg_ts::section::crc_ok(&tiny),
            "a section shorter than header + CRC is refused, not CRC-checked"
        );

        // section_syntax_indicator 0 means there is no CRC at all: a matching
        // trailer must not make such a section acceptable.
        let mut no_syntax_with_crc = alloc::vec![0x00, 0x00, 0x09, 0x00, 0x01, 0xC1, 0x00, 0x00];
        let crc = broadcast_common::crc32_mpeg2::compute(&no_syntax_with_crc);
        no_syntax_with_crc.extend_from_slice(&crc.to_be_bytes());
        assert_eq!(no_syntax_with_crc.len(), 12);
        assert!(
            !mpeg_ts::section::crc_ok(&no_syntax_with_crc),
            "no section_syntax_indicator, no CRC to accept"
        );
    }

    // ── audit 22: live-track attribution and the PES cap boundary ───────────

    fn real_h264_ts() -> Vec<u8> {
        std::fs::read(test_fixtures::path("ts/h264-aac.ts")).expect("ts/h264-aac.ts")
    }

    fn video_pid_and_track(bytes: &[u8]) -> (u16, TrackId) {
        let media = crate::collect::media_from_ts(bytes).expect("demux");
        let track = media
            .tracks
            .iter()
            .find(|t| t.spec.config.is_video())
            .expect("video track");
        (
            track.spec.source_pid.expect("source pid").value(),
            track.spec.track_id,
        )
    }

    fn packets_of_pid(bytes: &[u8]) -> Vec<usize> {
        (0..bytes.len() / TS_PACKET_SIZE)
            .filter(|i| bytes[i * TS_PACKET_SIZE] == 0x47)
            .map(|i| i * TS_PACKET_SIZE)
            .collect()
    }

    fn pid_of(bytes: &[u8], off: usize) -> u16 {
        ((u16::from(bytes[off + 1]) & 0x1F) << 8) | u16::from(bytes[off + 2])
    }

    fn drain_events(demux: &mut StreamingTsDemux) -> Vec<DemuxEvent> {
        std::iter::from_fn(|| demux.poll_event()).collect()
    }

    #[test]
    fn a_continuity_gap_on_a_live_pid_names_its_track() {
        let bytes = real_h264_ts();
        let (pid, track_id) = video_pid_and_track(&bytes);
        let mut mutated = bytes.clone();
        let offsets: Vec<usize> = packets_of_pid(&bytes)
            .into_iter()
            .filter(|&off| pid_of(&bytes, off) == pid)
            .collect();
        let off = offsets[60];
        mutated[off + 3] = (bytes[off + 3] & 0xF0) | (bytes[off + 3].wrapping_add(7) & 0x0F);

        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&mutated).expect("feed");
        let _ = demux.finish();
        let gap = drain_events(&mut demux)
            .into_iter()
            .find_map(|ev| match ev {
                DemuxEvent::InputDegraded {
                    track,
                    kind: InputDegradation::ContinuityGap { .. },
                    provenance,
                } if provenance.pid.map(|p| p.value()) == Some(pid) => Some(track),
                _ => None,
            });
        assert_eq!(
            gap,
            Some(Some(track_id)),
            "a gap on a resolved PID names its live track, never None"
        );
    }

    #[test]
    fn a_scrambled_payload_on_a_live_pid_names_its_track() {
        let bytes = real_h264_ts();
        let (pid, track_id) = video_pid_and_track(&bytes);
        let mut mutated = bytes.clone();
        let offsets: Vec<usize> = packets_of_pid(&bytes)
            .into_iter()
            .filter(|&off| pid_of(&bytes, off) == pid)
            .collect();
        let off = offsets[60];
        // transport_scrambling_control = 2 (even key), bits [7:6].
        mutated[off + 3] = (bytes[off + 3] & 0x3F) | 0x80;

        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&mutated).expect("feed");
        let _ = demux.finish();
        let scrambled = drain_events(&mut demux)
            .into_iter()
            .find_map(|ev| match ev {
                DemuxEvent::InputDegraded {
                    track,
                    kind: InputDegradation::Scrambled,
                    provenance,
                } if provenance.pid.map(|p| p.value()) == Some(pid) => Some(track),
                _ => None,
            });
        assert_eq!(
            scrambled,
            Some(Some(track_id)),
            "scrambled payload on a resolved PID names its live track"
        );
    }

    #[test]
    fn the_pes_cap_is_exclusive_and_names_the_live_track() {
        use crate::collect::{Collected as IrMedia, CollectedTrack as IrTrack};
        use crate::pipeline::{CodecConfig, Sample, TrackSpec};
        use crate::rtp_sdp::avc_config_from_sprop;

        let avc = avc_config_from_sprop("Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA==").unwrap();
        let spec = TrackSpec::new(
            TrackId::new(1),
            VIDEO_TIMESCALE,
            CodecConfig::Avc {
                config: avc,
                width: 0,
                height: 0,
            },
        );
        let samples = (0..3u32)
            .map(|i| {
                Sample::new(
                    alloc::vec![0, 0, 0, 3, 0x65, 0xAA, i as u8],
                    Some(i64::from(i) * 3_000),
                    Some(i64::from(i) * 3_000),
                    Some(3_000),
                    i == 0,
                )
                .expect("valid timing")
            })
            .collect();
        let media = IrMedia::new(alloc::vec![IrTrack::new(spec, samples)], VIDEO_TIMESCALE);
        let ts_bytes = crate::ts_mux::mux_media_with(&media, Some(crate::DEFAULT_PSI_INTERVAL))
            .expect("mux to TS");

        let cap = TEST_PES_CAP_NZ;
        let mut demux = StreamingTsDemux::new(TsDemuxLimits {
            max_pes_unit_bytes: cap,
            ..test_limits()
        });
        demux.feed(&ts_bytes).expect("feed");
        demux.finish().expect("finish");
        while demux.poll_event().is_some() {}
        let pid = *demux
            .streams
            .keys()
            .find(|pid| matches!(demux.streams[pid].carrier, Carrier::Pes(_)))
            .expect("video ES");
        let stream = demux.streams.get_mut(&pid).expect("video ES");

        let mut events = VecDeque::new();
        let at_cap = alloc::vec![0u8; TEST_PES_CAP];
        feed_pes_bounded(stream, pid, true, &at_cap, cap, &mut events).expect("feed at cap");
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, DemuxEvent::Discontinuity { .. })),
            "exactly TEST_PES_CAP is accepted"
        );

        let over_cap = alloc::vec![0u8; TEST_PES_CAP + 1];
        feed_pes_bounded(stream, pid, true, &over_cap, cap, &mut events).expect("feed over cap");
        let track = events.iter().find_map(|e| match e {
            DemuxEvent::Discontinuity { track, .. } => Some(*track),
            _ => None,
        });
        assert_eq!(
            track,
            Some(Some(TrackId::new(1))),
            "one byte over the cap drops the PES and names the live track"
        );

        // The continuation path (`prev_len + payload`) has the same boundary.
        let mut events = VecDeque::new();
        let start = alloc::vec![0u8; 100];
        feed_pes_bounded(stream, pid, true, &start, cap, &mut events).expect("start");
        let rest = alloc::vec![0u8; TEST_PES_CAP - 100];
        feed_pes_bounded(stream, pid, false, &rest, cap, &mut events).expect("fill");
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, DemuxEvent::Discontinuity { .. })),
            "prev_len + payload == TEST_PES_CAP is accepted"
        );
        feed_pes_bounded(stream, pid, false, &[0u8], cap, &mut events).expect("one more");
        assert!(
            events
                .iter()
                .any(|e| matches!(e, DemuxEvent::Discontinuity { .. })),
            "prev_len + payload == MAX + 1 drops the PES"
        );

        // A unit that ended before its declared length on this now-live PID
        // names the track too.
        let mut events = VecDeque::new();
        let pes = alloc::vec![0u8, 0, 1, 0xE0, 0x00, 0x64, 0x80, 0x00, 0x00, 0xAA, 0xBB];
        let mut epoch = ProgramEpoch::default();
        on_completed_pes(
            stream,
            pid,
            None,
            &bytes::Bytes::from(pes),
            &mut epoch,
            &mut events,
        )
        .expect("truncated PES is reported, not fatal");
        let track = events.iter().find_map(|e| match e {
            DemuxEvent::InputDegraded {
                track,
                kind: InputDegradation::PesUnitTruncated { .. },
                ..
            } => Some(*track),
            _ => None,
        });
        assert_eq!(
            track,
            Some(Some(TrackId::new(1))),
            "a truncated unit on a live PID names its track"
        );
    }

    #[test]
    fn an_adaptation_field_length_of_zero_is_not_a_discontinuity_signal() {
        let mut demux = StreamingTsDemux::new(test_limits());
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
            demux.feed(&null_packet()).expect("bootstrap");
        }
        let pkt = |cc: u8, payload_first: u8| {
            let mut p = [0xFFu8; TS_PACKET_SIZE];
            p[0] = 0x47;
            p[1] = 0x00;
            p[2] = 0x44;
            p[3] = 0x30 | (cc & 0x0F); // adaptation + payload
            p[4] = 0x00; // adaptation_field_length = 0
            p[5] = payload_first;
            p
        };
        demux.feed(&pkt(0, 0x00)).expect("first");
        // The payload's first byte has bit 7 set: with `>=` on the length this
        // packet would be mistaken for a signalled discontinuity.
        demux.feed(&pkt(5, 0x80)).expect("gap");
        let gap = drain_events(&mut demux)
            .into_iter()
            .find_map(|ev| match ev {
                DemuxEvent::InputDegraded {
                    kind: InputDegradation::ContinuityGap { expected, got },
                    ..
                } => Some((expected, got)),
                _ => None,
            });
        assert_eq!(
            gap,
            Some((1, 5)),
            "an empty adaptation field signals nothing"
        );
    }

    #[test]
    fn the_degraded_budget_is_released_by_draining() {
        let mut demux = StreamingTsDemux::new(TsDemuxLimits {
            max_degraded_events: 2,
            ..test_limits()
        });
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
            demux.feed(&null_packet()).expect("bootstrap");
        }
        let gap_pair = |pid_hi: u8, pid_lo: u8| {
            let mut first = [0xFFu8; TS_PACKET_SIZE];
            first[0] = 0x47;
            first[1] = pid_hi & 0x1F;
            first[2] = pid_lo;
            first[3] = 0x10;
            first[4] = 0xAA;
            let mut second = first;
            second[3] = 0x15;
            second[4] = 0xBB;
            (first, second)
        };
        for wave in 0..3u8 {
            for k in 0..2u8 {
                let (a, b) = gap_pair(0x05, 0x10 + wave * 2 + k);
                demux.feed(&a).expect("first");
                demux.feed(&b).expect("gap");
            }
            let delivered = drain_events(&mut demux)
                .into_iter()
                .filter(|e| matches!(e, DemuxEvent::InputDegraded { .. }))
                .count();
            assert_eq!(delivered, 2, "wave {wave}: drained budget is reusable");
        }
        assert_eq!(
            demux.degraded_events_dropped(),
            0,
            "no phantom budget after draining"
        );
    }

    // ── audit 22 round 2: HEVC parameter-set gating and finalize_probe ─────

    fn real_hevc_parameter_sets() -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        let bytes = std::fs::read(test_fixtures::path("ts/hevc/main.ts")).expect("hevc fixture");
        let media = crate::collect::media_from_ts(&bytes).expect("demux");
        let track = media
            .tracks
            .iter()
            .find(|t| matches!(t.config(), CodecConfig::Hevc { .. }))
            .expect("HEVC track");
        let (mut vps, mut sps, mut pps) = (None, None, None);
        for nal in
            broadcast_bitstream::iter_length_prefixed_nals(&track.samples[0].data).expect("lp")
        {
            match nal_unit_type(NalCodec::Hevc, nal) {
                Some(H265_NAL_VPS) => vps = Some(nal.to_vec()),
                Some(H265_NAL_SPS) => sps = Some(nal.to_vec()),
                Some(H265_NAL_PPS) => pps = Some(nal.to_vec()),
                _ => {}
            }
        }
        (vps.expect("VPS"), sps.expect("SPS"), pps.expect("PPS"))
    }

    fn flipped_nal(nal: &[u8]) -> Vec<u8> {
        let mut out = nal.to_vec();
        let at = out.len() - 2;
        out[at] ^= 0x01;
        out
    }

    fn invalid_hevc_nal(nal: &[u8]) -> Vec<u8> {
        let mut out = nal.to_vec();
        out[1] &= 0xF8;
        out
    }

    fn hevc_sps_from(fixture: &str) -> Vec<u8> {
        let bytes = std::fs::read(test_fixtures::path(fixture)).expect("hevc fixture");
        let media = crate::collect::media_from_ts(&bytes).expect("demux");
        let track = media
            .tracks
            .iter()
            .find(|t| matches!(t.config(), CodecConfig::Hevc { .. }))
            .expect("HEVC track");
        broadcast_bitstream::iter_length_prefixed_nals(&track.samples[0].data)
            .expect("lp")
            .into_iter()
            .find(|n| nal_unit_type(NalCodec::Hevc, n) == Some(H265_NAL_SPS))
            .expect("SPS")
            .to_vec()
    }

    #[test]
    fn hevc_parameter_set_observe_rejects_garbage_and_reports_replacements() {
        let (vps, sps, pps) = real_hevc_parameter_sets();
        let mut sets = ParameterSets::default();
        assert!(sets.observe(Codec::Hevc, &annexb_au(&[&vps, &sps, &pps])));
        assert!(
            !sets.observe(Codec::Hevc, &annexb_au(&[&vps, &sps, &pps])),
            "an identical repeat is not a change"
        );
        assert!(
            sets.observe(Codec::Hevc, &annexb_au(&[&flipped_nal(&pps)])),
            "a replaced PPS is a change"
        );
        assert!(
            sets.observe(Codec::Hevc, &annexb_au(&[&flipped_nal(&vps)])),
            "a replaced VPS is a change"
        );
        assert_eq!(
            count_invalid_parameter_sets(
                Codec::Hevc,
                &annexb_au(&[
                    &invalid_hevc_nal(&vps),
                    &invalid_hevc_nal(&sps),
                    &invalid_hevc_nal(&pps),
                ]),
            ),
            3,
            "one event per garbage VPS/SPS/PPS"
        );

        let mut bad = ParameterSets::default();
        assert!(!bad.observe(
            Codec::Hevc,
            &annexb_au(&[
                &invalid_hevc_nal(&vps),
                &invalid_hevc_nal(&sps),
                &invalid_hevc_nal(&pps),
            ]),
        ));
        assert!(bad.vps.current.is_none(), "garbage VPS never recorded");
        assert!(bad.sps.current.is_none(), "garbage SPS never recorded");
        assert!(bad.pps.current.is_none(), "garbage PPS never recorded");

        let (sps, pps, _) = real_avc_parameter_sets();
        let mut bad_avc = ParameterSets::default();
        let mut garbage_pps = pps.clone();
        garbage_pps[0] |= 0x80;
        let mut garbage_sps = sps.clone();
        garbage_sps[0] |= 0x80;
        assert_eq!(
            count_invalid_parameter_sets(Codec::H264, &annexb_au(&[&garbage_sps, &garbage_pps])),
            2,
            "one event per garbage AVC SPS/PPS"
        );
        assert!(!bad_avc.observe(Codec::H264, &annexb_au(&[&garbage_pps])));
        assert!(
            bad_avc.pps.current.is_none(),
            "garbage AVC PPS never recorded"
        );
    }

    #[test]
    fn hevc_seed_probe_copies_all_three_parameter_sets() {
        let (vps, sps, pps) = real_hevc_parameter_sets();
        let mut sets = ParameterSets::default();
        sets.observe(Codec::Hevc, &annexb_au(&[&vps, &sps, &pps]));
        let mut probe = ConfigProbe::Hevc {
            vps: None,
            sps: None,
            pps: None,
            hdr_sei: Vec::new(),
        };
        seed_probe_parameter_sets(&mut probe, &sets);
        match probe {
            ConfigProbe::Hevc {
                vps: v,
                sps: s,
                pps: p,
                ..
            } => {
                assert_eq!(v.as_deref(), Some(vps.as_slice()));
                assert_eq!(s.as_deref(), Some(sps.as_slice()));
                assert_eq!(p.as_deref(), Some(pps.as_slice()));
            }
            _ => panic!("expected an HEVC probe"),
        }
    }

    #[test]
    fn hevc_finalize_probe_resolves_an_unseeded_probe_from_all_three_sets() {
        let (vps, sps, pps) = real_hevc_parameter_sets();
        let mut probe = ConfigProbe::Hevc {
            vps: None,
            sps: None,
            pps: None,
            hdr_sei: Vec::new(),
        };
        let data = annexb_au(&[&vps, &sps, &pps]);
        let (config, _, _) = finalize_probe(
            Codec::Hevc,
            &[],
            &mut probe,
            &data,
            &mut broadcast_bitstream::Findings::new(),
        )
        .expect("resolves");
        let CodecConfig::Hevc { config, .. } = config else {
            panic!("expected an HEVC config");
        };
        for nal_type in [H265_NAL_VPS, H265_NAL_SPS, H265_NAL_PPS] {
            assert!(
                config
                    .config
                    .arrays
                    .iter()
                    .any(|a| a.nal_unit_type == nal_type && !a.nalus.is_empty()),
                "array {nal_type} present"
            );
        }
    }

    #[test]
    fn hevc_finalize_probe_keeps_a_seeded_set_over_a_later_valid_one() {
        let (vps, sps, pps) = real_hevc_parameter_sets();
        let seed_vps = flipped_nal(&vps);
        let seed_pps = flipped_nal(&pps);
        let seed_sps = hevc_sps_from("ts/hevc/main10.ts");
        assert_ne!(seed_sps, sps, "the seed must differ from the later set");
        let mut probe = ConfigProbe::Hevc {
            vps: Some(seed_vps.clone()),
            sps: Some(seed_sps.clone()),
            pps: Some(seed_pps.clone()),
            hdr_sei: Vec::new(),
        };
        let data = annexb_au(&[&vps, &sps, &pps]);
        let (config, _, _) = finalize_probe(
            Codec::Hevc,
            &[],
            &mut probe,
            &data,
            &mut broadcast_bitstream::Findings::new(),
        )
        .expect("resolves with the seeds");
        let CodecConfig::Hevc { config, .. } = config else {
            panic!("expected an HEVC config");
        };
        let array = |nal_type: u8| {
            config
                .config
                .arrays
                .iter()
                .find(|a| a.nal_unit_type == nal_type)
                .and_then(|a| a.nalus.first())
                .map(|n| n.get())
                .expect("array present")
        };
        assert_eq!(array(H265_NAL_VPS), seed_vps, "seeded VPS wins");
        assert_eq!(array(H265_NAL_SPS), seed_sps, "seeded SPS wins");
        assert_eq!(array(H265_NAL_PPS), seed_pps, "seeded PPS wins");
    }

    #[test]
    fn h264_finalize_probe_keeps_a_seeded_set_over_a_later_valid_one() {
        let (seed_sps, seed_pps, _) = real_avc_parameter_sets();
        let avc = crate::rtp_sdp::avc_config_from_sprop("Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA==")
            .expect("sprop");
        let later_sps = avc.config.sps[0].get();
        let later_pps = avc.config.pps[0].get();
        assert_ne!(seed_sps, later_sps);
        let mut probe = ConfigProbe::H264 {
            sps: Some(seed_sps.clone()),
            pps: Some(seed_pps.clone()),
        };
        let data = annexb_au(&[later_sps, later_pps]);
        let (config, _, _) = finalize_probe(
            Codec::H264,
            &[],
            &mut probe,
            &data,
            &mut broadcast_bitstream::Findings::new(),
        )
        .expect("resolves");
        let CodecConfig::Avc { config, .. } = config else {
            panic!("expected AVC");
        };
        assert_eq!(config.config.sps[0].get(), seed_sps, "seeded SPS wins");
        assert_eq!(config.config.pps[0].get(), seed_pps, "seeded PPS wins");
    }

    #[test]
    fn h264_finalize_probe_minimum_parameter_set_size_is_four() {
        let (_, pps, _) = real_avc_parameter_sets();
        let probe_with = |sps: Vec<u8>| ConfigProbe::H264 {
            sps: Some(sps),
            pps: Some(pps.clone()),
        };
        assert!(
            finalize_probe(
                Codec::H264,
                &[],
                &mut probe_with(vec![0x67, 0x42, 0x00, 0x1E]),
                &[],
                &mut broadcast_bitstream::Findings::new(),
            )
            .is_some()
        );
        assert!(
            finalize_probe(
                Codec::H264,
                &[],
                &mut probe_with(vec![0x67, 0x42, 0x00, 0x1E, 0x00]),
                &[],
                &mut broadcast_bitstream::Findings::new(),
            )
            .is_some()
        );
        assert!(
            finalize_probe(
                Codec::H264,
                &[],
                &mut probe_with(vec![0x67, 0x42, 0x00]),
                &[],
                &mut broadcast_bitstream::Findings::new(),
            )
            .is_none()
        );
    }

    fn mhas_config_packet(payload: &[u8]) -> Vec<u8> {
        const TYPE_CFG: u64 = 1;
        let extra = payload.len() as u64 - 0x7FF;
        let header = (TYPE_CFG << 37) | (0x7FF << 24) | (extra & 0xFF_FFFF);
        let mut out = header.to_be_bytes()[3..].to_vec();
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn mpegh_config_at_the_16_bit_limit_is_accepted() {
        let payload = alloc::vec![0x0B; MPEGH_CONFIG_LEN_MAX];
        let data = mhas_config_packet(&payload);
        assert_eq!(
            find_mpegh3da_config(&data).map(<[u8]>::len),
            Some(MPEGH_CONFIG_LEN_MAX)
        );
        let mut probe = ConfigProbe::MpegH;
        assert!(
            finalize_probe(
                Codec::MpegH,
                &[],
                &mut probe,
                &data,
                &mut broadcast_bitstream::Findings::new()
            )
            .is_some(),
            "exactly 65 535 config bytes is representable"
        );
    }

    // ── audit 22 round 2: caps, eviction and timestamp boundaries ──────────

    #[test]
    fn eviction_happens_only_one_byte_past_the_unattributed_cap() {
        let mut demux = StreamingTsDemux::new(test_limits());
        let pid = Pid::from_const(0x0200);
        demux.unattributed.insert(
            pid,
            VecDeque::from([PendingPacket {
                pusi: true,
                scrambled: false,
                gap: false,
                index: 0,
                payload: alloc::vec![0u8; MAX_UNATTRIBUTED_BYTES - PendingPacket::cost_of(0)],
            }]),
        );
        demux.unattributed_order.push_back(pid.value());
        demux.unattributed_bytes = MAX_UNATTRIBUTED_BYTES;
        demux.evict_unattributed();
        assert_eq!(
            demux.unattributed_bytes, MAX_UNATTRIBUTED_BYTES,
            "exactly at the cap is accepted"
        );
        demux.unattributed_bytes = MAX_UNATTRIBUTED_BYTES + 1;
        demux.evict_unattributed();
        assert_eq!(
            demux.unattributed_bytes, 1,
            "one byte over evicts a payload"
        );
        assert!(
            !demux.unattributed.contains_key(&pid),
            "the evicted PID's buffer is gone"
        );
    }

    #[test]
    fn demand_saturates_one_packet_before_the_cap() {
        let mut demux = StreamingTsDemux::new(test_limits());
        demux.unattributed_bytes =
            MAX_UNATTRIBUTED_BYTES - PendingPacket::cost_of(TS_MAX_PAYLOAD_BYTES);
        assert!(!matches!(
            broadcast_core::stage::Stage::demand(&demux),
            broadcast_core::stage::Demand::Saturated
        ));
        demux.unattributed_bytes =
            MAX_UNATTRIBUTED_BYTES - PendingPacket::cost_of(TS_MAX_PAYLOAD_BYTES) + 1;
        assert!(matches!(
            broadcast_core::stage::Stage::demand(&demux),
            broadcast_core::stage::Demand::Saturated
        ));
    }

    #[test]
    fn reinserting_a_track_past_the_end_appends_instead_of_panicking() {
        let mut demux = StreamingTsDemux::new(test_limits());
        let pid = Pid::from_const(0x0300);
        demux
            .register_new_es_at(pid, Codec::H264, Vec::new(), Some(7))
            .expect("out-of-range insertion appends");
        assert_eq!(demux.codec_order, alloc::vec![pid]);
    }

    #[test]
    fn removing_a_track_keeps_its_siblings() {
        let mut demux = StreamingTsDemux::new(test_limits());
        let a = Pid::from_const(0x0300);
        let b = Pid::from_const(0x0301);
        demux
            .register_new_es(a, Codec::H264, Vec::new())
            .expect("a");
        demux
            .register_new_es(b, Codec::H264, Vec::new())
            .expect("b");
        demux.remove_track(a).expect("remove a");
        assert_eq!(demux.codec_order, alloc::vec![b], "b survives a's removal");
    }

    #[test]
    fn a_zero_span_is_not_an_observed_frame_period() {
        let (sps, pps, _) = real_avc_parameter_sets();
        let idr = [0x65u8, 0x88, 0x84, 0x01];
        let aus = alloc::vec![annexb_au(&[&sps, &pps, &idr]); 3];
        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&avc_ts_over(&aus)).expect("feed");
        while demux.poll_event().is_some() {}
        let stream = demux.streams.get_mut(&ES_PID_UNDER_TEST).expect("stream");
        stream.last_stamped_dts = Some(100);
        stream.units_since_stamped = 0;
        stream.pending_rebase = false;
        stream.recent_steps.clear();
        stream.frame_period = None;
        let pes = pes_packet(ES_STREAM_ID_VIDEO, 100, Some(100), &aus[0]);
        let mut events = VecDeque::new();
        let mut epoch = ProgramEpoch::default();
        on_completed_pes(
            stream,
            ES_PID_UNDER_TEST,
            None,
            &bytes::Bytes::copy_from_slice(&pes),
            &mut epoch,
            &mut events,
        )
        .expect("first");
        on_completed_pes(
            stream,
            ES_PID_UNDER_TEST,
            None,
            &bytes::Bytes::copy_from_slice(&pes),
            &mut epoch,
            &mut events,
        )
        .expect("second");
        assert!(
            !stream.recent_steps.contains(0),
            "a zero span is not evidence of cadence"
        );
        assert_eq!(stream.frame_period, None);
    }

    #[test]
    fn an_unstamped_pes_masks_the_fallback_back_onto_33_bits() {
        let (sps, pps, _) = real_avc_parameter_sets();
        let idr = [0x65u8, 0x88, 0x84, 0x02];
        let au = annexb_au(&[&sps, &pps, &idr]);
        let mut demux = StreamingTsDemux::new(test_limits());
        demux
            .feed(&avc_ts_over(&alloc::vec![au.clone(); 3]))
            .expect("feed");
        while demux.poll_event().is_some() {}
        let stream = demux.streams.get_mut(&ES_PID_UNDER_TEST).expect("stream");
        stream.fallback = (
            broadcast_common::clock33::WRAP_33BIT - 10,
            broadcast_common::clock33::WRAP_33BIT - 10,
        );
        stream.frame_period = Some(20);
        stream.has_any = true;
        stream.last_stamped_dts = None;
        stream.pending_rebase = false;
        let pes = pes_packet_untimed(ES_STREAM_ID_VIDEO, &au);
        let mut events = VecDeque::new();
        let mut epoch = ProgramEpoch::default();
        on_completed_pes(
            stream,
            ES_PID_UNDER_TEST,
            None,
            &bytes::Bytes::copy_from_slice(&pes),
            &mut epoch,
            &mut events,
        )
        .expect("unstamped");
        assert_eq!(stream.fallback.0, 10, "prev + step mod 2^33");
        assert!(stream.fallback.0 < broadcast_common::clock33::WRAP_33BIT);
    }

    // ── audit 22 round 2: probe limits and E-AC-3 probe helpers ────────────

    #[test]
    fn probe_limit_constants_are_the_documented_literals() {
        assert_eq!(MAX_PROBE_BACKLOG_BYTES, 4_194_304);
        assert_eq!(STUCK_HEAD_OWN_BYTES, 2_097_152);
        assert_eq!(
            StreamingTsDemux::new(test_limits()).stuck_head_input_packets(),
            22_310
        );
        assert_eq!(EAC3_PROBE_TAIL_MAX, 65_552);
    }

    #[test]
    fn audio_probe_window_gates_on_the_framing() {
        let tail = alloc::vec![0xAAu8; 4];
        let mpeg = mp2_frame(0);
        assert_eq!(
            audio_probe_window(Codec::MpegAudio(false), &tail, &mpeg),
            None,
            "a header in the latest payload alone cannot improve"
        );
        let no_sync = alloc::vec![0u8; 32];
        assert_eq!(
            audio_probe_window(Codec::MpegAudio(false), &tail, &no_sync),
            Some([tail.as_slice(), &no_sync[..AUDIO_PROBE_BOUNDARY_BYTES]].concat())
        );
        assert_eq!(
            audio_probe_window(Codec::Eac3, &tail, &[0x11, 0x22, 0x33]),
            Some([tail.as_slice(), &[0x11u8, 0x22, 0x33]].concat())
        );
    }

    #[test]
    fn eac3_probe_tail_starts_at_the_independent_frame_and_respects_its_cap() {
        let frame = eac3_frame(0);
        let mut junk = alloc::vec![0x11u8; 50_000];
        junk.extend_from_slice(&frame);
        assert_eq!(eac3_probe_tail(&junk), frame, "from the first frame");

        let mut oversize = frame.clone();
        oversize.resize(EAC3_PROBE_TAIL_MAX + 1, 0x00);
        let kept = eac3_probe_tail(&oversize);
        assert!(
            kept.is_empty(),
            "a window past the cap is dropped, got {} bytes",
            kept.len()
        );

        assert_eq!(
            audio_probe_next_tail(Codec::Eac3, &[], &frame),
            frame,
            "the E-AC-3 arm is not the generic 16-byte window"
        );
    }

    #[test]
    fn the_first_independent_eac3_frame_skips_dependent_and_bad_crc_frames() {
        let dep = eac3_dependent_frame(0);
        let ind = eac3_frame(0);
        let data = [dep.as_slice(), ind.as_slice()].concat();
        assert_eq!(
            first_eac3_independent_offset(&data, false),
            Some(dep.len()),
            "a dependent frame is not an independent start"
        );

        let mut good = eac3_frame(0);
        test_harness::ac3::stamp_crc2(&mut good);
        let mut bad = good.clone();
        let at = bad.len() - 10;
        bad[at] ^= 0xFF;
        let data = [bad.as_slice(), good.as_slice()].concat();
        assert_eq!(
            first_eac3_independent_offset(&data, true),
            Some(bad.len()),
            "the bad-crc frame is skipped when crc is required"
        );
        assert_eq!(
            first_eac3_independent_offset(&data, false),
            Some(0),
            "without crc the header alone is enough"
        );
        assert_eq!(
            first_eac3_independent_offset(&good, true),
            Some(0),
            "a good whole frame is accepted with crc"
        );
    }

    fn probing_stream(codec: Codec) -> (StreamingTsDemux, Pid) {
        let mut demux = StreamingTsDemux::new(test_limits());
        let pid = Pid::from_const(0x0500);
        demux
            .register_new_es(pid, codec, Vec::new())
            .expect("register");
        (demux, pid)
    }

    #[test]
    fn probe_backlog_abandons_only_one_byte_past_the_cap() {
        let data = alloc::vec![0x11u8; 100];
        let cost = held_cost(&bytes::Bytes::copy_from_slice(&data));
        let mut demux = probing_stream(Codec::Eac3).0;
        let pid = Pid::from_const(0x0500);
        {
            let stream = demux.streams.get_mut(&pid).expect("stream");
            stream.backlog_bytes = MAX_PROBE_BACKLOG_BYTES - cost;
            let mut events = VecDeque::new();
            advance_track(
                stream,
                pid,
                &bytes::Bytes::copy_from_slice(&data),
                0,
                0,
                DtsSource::Interpolated,
                &mut events,
            )
            .expect("at cap");
            assert!(
                matches!(stream.track, Some(TrackState::Probing { .. })),
                "exactly at the cap stays probing"
            );
            stream.backlog_bytes = MAX_PROBE_BACKLOG_BYTES - cost + 1;
            let mut events = VecDeque::new();
            advance_track(
                stream,
                pid,
                &bytes::Bytes::copy_from_slice(&data),
                0,
                0,
                DtsSource::Interpolated,
                &mut events,
            )
            .expect("over cap");
            assert!(
                matches!(stream.track, Some(TrackState::Abandoned)),
                "one byte over abandons"
            );
        }

        let mut demux = probing_stream(Codec::H264).0;
        let pid = Pid::from_const(0x0500);
        let stream = demux.streams.get_mut(&pid).expect("stream");
        stream.track = Some(TrackState::Parked(Box::new(ParkedTrack {
            config: CodecConfig::Data {
                identity: DataIdentity::Ts {
                    stream_type: 0x7F,
                    descriptors: Vec::new(),
                    carriage: crate::pipeline::DataCarriage::Pes,
                },
            },
            timescale: VIDEO_TIMESCALE,
            kind: LiveKind::Data {
                pending: None,
                last_duration: 0,
            },
            backlog: Vec::new(),
        })));
        stream.backlog_bytes = MAX_PROBE_BACKLOG_BYTES - cost;
        let mut events = VecDeque::new();
        advance_track(
            stream,
            pid,
            &bytes::Bytes::copy_from_slice(&data),
            0,
            0,
            DtsSource::Interpolated,
            &mut events,
        )
        .expect("parked at cap");
        assert!(
            !matches!(stream.track, Some(TrackState::Abandoned)),
            "a parked backlog exactly at the cap is not abandoned"
        );
    }

    #[test]
    fn the_eac3_probe_walk_gate_and_tail_cap_are_boundaries() {
        let mut demux = probing_stream(Codec::Eac3).0;
        let pid = Pid::from_const(0x0500);
        {
            let stream = demux.streams.get_mut(&pid).expect("stream");
            stream.probe_walks = EAC3_PROBE_FULL_WALKS;
            stream.probe_walked_len = EAC3_PROBE_TAIL_MAX;
            stream.probe_tail = alloc::vec![0x0Bu8; EAC3_PROBE_TAIL_MAX - 4];
            let latest = alloc::vec![0x11u8; 4];
            let mut events = VecDeque::new();
            advance_track(
                stream,
                pid,
                &bytes::Bytes::copy_from_slice(&latest),
                0,
                0,
                DtsSource::Interpolated,
                &mut events,
            )
            .expect("exact cap");
            assert_eq!(
                stream.probe_tail.len(),
                EAC3_PROBE_TAIL_MAX,
                "exactly at the tail cap is kept"
            );
        }

        let mut demux = probing_stream(Codec::Eac3).0;
        let pid = Pid::from_const(0x0500);
        {
            let stream = demux.streams.get_mut(&pid).expect("stream");
            stream.probe_walks = EAC3_PROBE_FULL_WALKS;
            stream.probe_walked_len = 8;
            stream.probe_tail = alloc::vec![0x0Bu8; 8];
            let latest = alloc::vec![0x11u8; 8];
            let mut events = VecDeque::new();
            advance_track(
                stream,
                pid,
                &bytes::Bytes::copy_from_slice(&latest),
                0,
                0,
                DtsSource::Interpolated,
                &mut events,
            )
            .expect("exact gate");
            assert_eq!(
                stream.probe_walks,
                EAC3_PROBE_FULL_WALKS + 1,
                "exactly at the growth threshold is not gated"
            );
        }

        let mut demux = probing_stream(Codec::Eac3).0;
        let pid = Pid::from_const(0x0500);
        {
            let stream = demux.streams.get_mut(&pid).expect("stream");
            stream.probe_walks = EAC3_PROBE_FULL_WALKS;
            stream.probe_walked_len = 1000;
            stream.probe_tail = alloc::vec![0x0Bu8; 100];
            let latest = alloc::vec![0x11u8; 100];
            let mut events = VecDeque::new();
            advance_track(
                stream,
                pid,
                &bytes::Bytes::copy_from_slice(&latest),
                0,
                0,
                DtsSource::Interpolated,
                &mut events,
            )
            .expect("gated");
            assert_eq!(
                stream.probe_walks, EAC3_PROBE_FULL_WALKS,
                "a small growth is appended without a re-walk"
            );
        }
    }

    #[test]
    fn a_payload_with_no_held_eac3_tail_is_probed_once() {
        let mut demux = probing_stream(Codec::Eac3).0;
        let pid = Pid::from_const(0x0500);
        let stream = demux.streams.get_mut(&pid).expect("stream");
        assert!(stream.probe_tail.is_empty());
        let latest = alloc::vec![0x11u8; 64];
        let mut events = VecDeque::new();
        let before = sync_probes();
        advance_track(
            stream,
            pid,
            &bytes::Bytes::copy_from_slice(&latest),
            0,
            0,
            DtsSource::Interpolated,
            &mut events,
        )
        .expect("probe");
        assert_eq!(
            sync_probes() - before,
            1,
            "an empty held tail is not probed twice in one payload"
        );
    }

    #[test]
    fn a_damaged_promotion_suppresses_only_an_afd_change() {
        let flag = |name: &str| {
            let mut c = crate::ir::DisplayChangeSet {
                initial: false,
                aspect_ratio: false,
                output_rect: false,
                default_display_rect: false,
                video_signal: false,
                overscan: false,
                afd: true,
                bar_data: false,
            };
            match name {
                "initial" => c.initial = true,
                "aspect_ratio" => c.aspect_ratio = true,
                "output_rect" => c.output_rect = true,
                "default_display_rect" => c.default_display_rect = true,
                "video_signal" => c.video_signal = true,
                "overscan" => c.overscan = true,
                "bar_data" => c.bar_data = true,
                "afd" => {}
                other => panic!("unknown flag {other}"),
            }
            c
        };
        let (sps, pps, _) = real_avc_parameter_sets();
        let idr = [0x65u8, 0x88, 0x84, 0x31];
        for name in [
            "afd",
            "initial",
            "aspect_ratio",
            "output_rect",
            "default_display_rect",
            "video_signal",
            "overscan",
            "bar_data",
        ] {
            let mut demux = StreamingTsDemux::new(test_limits());
            demux
                .feed(&avc_ts_over(
                    &alloc::vec![annexb_au(&[&sps, &pps, &idr]); 2],
                ))
                .expect("feed");
            while demux.poll_event().is_some() {}
            let stream = demux.streams.get_mut(&ES_PID_UNDER_TEST).expect("stream");
            let Some(TrackState::Live(live)) = stream.track.as_mut() else {
                panic!("expected a live track");
            };
            live.damaged_promotion = true;
            live.display = Some((
                alloc::sync::Arc::new(crate::ir::DisplayInfo::new(None)),
                flag(name),
            ));
            let mut events = VecDeque::new();
            advance_track(
                stream,
                ES_PID_UNDER_TEST,
                &bytes::Bytes::from(annexb_au(&[&[0x65, 0x88, 0x84, 0x32]])),
                0,
                0,
                DtsSource::Interpolated,
                &mut events,
            )
            .expect("advance");
            advance_track(
                stream,
                ES_PID_UNDER_TEST,
                &bytes::Bytes::from(annexb_au(&[&[0x65, 0x88, 0x84, 0x33]])),
                3_600,
                3_600,
                DtsSource::Interpolated,
                &mut events,
            )
            .expect("advance");
            let emitted = events
                .iter()
                .filter(|e| matches!(e, DemuxEvent::DisplayChanged { .. }))
                .count();
            assert_eq!(
                emitted,
                usize::from(name != "afd"),
                "an AFD-only change is suppressed and AFD plus {name} is kept"
            );
        }
    }

    #[test]
    fn a_stuck_head_is_stepped_over_but_a_probing_video_head_is_not() {
        let (mut demux, pid) = probing_stream(Codec::Aac);
        {
            let stream = demux.streams.get_mut(&pid).expect("stream");
            stream.probe_aus = 0;
            stream.payload_packets = (STUCK_HEAD_OWN_BYTES / TS_PACKET_SIZE) as u32 + 1;
        }
        demux.try_promote_ready().expect("promote");
        assert!(
            demux.skipped.contains(&pid),
            "a non-video head with no access unit is stepped over"
        );

        let (mut demux, pid) = probing_stream(Codec::H264);
        {
            let stream = demux.streams.get_mut(&pid).expect("stream");
            stream.probe_aus = 1;
            stream.payload_packets = (STUCK_HEAD_OWN_BYTES / TS_PACKET_SIZE) as u32 + 1;
            stream.declared_at_packet = 0;
        }
        demux.try_promote_ready().expect("promote");
        assert!(
            !demux.skipped.contains(&pid),
            "a video head that has produced an access unit is not stepped over"
        );

        let (mut demux, pid) = probing_stream(Codec::Aac);
        {
            let stream = demux.streams.get_mut(&pid).expect("stream");
            stream.probe_aus = 1;
            stream.payload_packets = 1;
            stream.declared_at_packet = 0;
        }
        demux.packet_index = demux.stuck_head_input_packets();
        demux.try_promote_ready().expect("promote");
        assert!(
            demux.skipped.contains(&pid),
            "a sparse non-video head is stepped over after the input bound"
        );
    }

    #[test]
    fn the_stuck_head_window_follows_the_callers_step_over_bound() {
        const PACKETS: usize = 10;
        let demux = StreamingTsDemux::new(TsDemuxLimits {
            max_step_over_bytes: PACKETS * TS_PACKET_SIZE,
            ..test_limits()
        });
        assert_eq!(demux.stuck_head_input_packets(), PACKETS as u64);
    }

    #[test]
    fn a_larger_backlog_does_not_lengthen_the_stuck_head_window() {
        let demux = StreamingTsDemux::new(TsDemuxLimits {
            max_probe_backlog_bytes: broadcast_core::units::UNIT_BYTES_4K,
            ..test_limits()
        });
        assert_eq!(
            demux.stuck_head_input_packets(),
            (STEP_OVER_HORIZON_BYTES / TS_PACKET_SIZE) as u64
        );
    }

    #[test]
    fn release_silent_heads_does_not_release_a_parked_pid() {
        let (mut demux, pid) = probing_stream(Codec::H264);
        {
            let stream = demux.streams.get_mut(&pid).expect("stream");
            stream.payload_packets = 0;
            stream.track = Some(TrackState::Parked(Box::new(ParkedTrack {
                config: CodecConfig::Data {
                    identity: DataIdentity::Ts {
                        stream_type: 0x7F,
                        descriptors: Vec::new(),
                        carriage: crate::pipeline::DataCarriage::Pes,
                    },
                },
                timescale: VIDEO_TIMESCALE,
                kind: LiveKind::Data {
                    pending: None,
                    last_duration: 0,
                },
                backlog: Vec::new(),
            })));
        }
        demux.release_silent_heads().expect("release");
        let stream = demux.streams.get(&pid).expect("stream");
        assert!(!stream.unit_released, "only a Probing head is released");

        let (mut demux, pid) = probing_stream(Codec::H264);
        {
            let stream = demux.streams.get_mut(&pid).expect("stream");
            stream.payload_packets = 1;
        }
        demux.release_silent_heads().expect("release");
        let stream = demux.streams.get(&pid).expect("stream");
        assert!(
            !stream.unit_released,
            "a Probing head that sent payload is not silent"
        );
    }

    #[test]
    fn a_strict_pmt_order_never_steps_over_a_stuck_head() {
        let mut demux = StreamingTsDemux::new(test_limits()).with_strict_pmt_order();
        let pid = Pid::from_const(0x0500);
        demux
            .register_new_es(pid, Codec::Aac, Vec::new())
            .expect("register");
        let stream = demux.streams.get_mut(&pid).expect("stream");
        stream.probe_aus = 0;
        stream.payload_packets = (STUCK_HEAD_OWN_BYTES / TS_PACKET_SIZE) as u32 + 1;
        demux.try_promote_ready().expect("promote");
        assert!(
            !demux.skipped.contains(&pid),
            "strict PMT order stops at the head instead of stepping over it"
        );
    }

    #[test]
    fn unresolved_backlog_counts_only_unresolved_other_pids() {
        let behind = Pid::from_const(0x0701);
        let (mut demux, head) = probing_stream(Codec::H264);
        demux
            .register_new_es(behind, Codec::H264, Vec::new())
            .expect("behind");
        let stream = demux.streams.get_mut(&head).expect("head");
        stream.payload_packets = 0;
        let behind_stream = demux.streams.get_mut(&behind).expect("behind");
        behind_stream.backlog_bytes = SILENT_HEAD_PARKED_BYTES;
        demux.resolved.insert(behind);
        assert_eq!(
            demux
                .unresolved_backlog()
                .saturating_sub(demux.streams.get(&head).map_or(0, |s| s.backlog_bytes)),
            0,
            "a resolved PID's stale backlog is not collateral"
        );
    }

    #[test]
    fn eac3_tail_resolution_ignores_non_eac3_probing_streams() {
        let frame = eac3_frame(0);
        let (mut demux, pid) = probing_stream(Codec::Aac);
        {
            let stream = demux.streams.get_mut(&pid).expect("stream");
            stream.probe_tail = frame.clone();
        }
        demux.resolve_eac3_probes_from_tail();
        let stream = demux.streams.get(&pid).expect("stream");
        assert_eq!(stream.probe_tail, frame, "a non-E-AC-3 tail is left");
        assert!(
            matches!(stream.track, Some(TrackState::Probing { .. })),
            "a non-E-AC-3 PID is never resolved as E-AC-3"
        );

        let (mut demux, pid) = probing_stream(Codec::Eac3);
        {
            let stream = demux.streams.get_mut(&pid).expect("stream");
            stream.probe_tail = frame.clone();
            stream.track = Some(TrackState::Parked(Box::new(ParkedTrack {
                config: CodecConfig::Data {
                    identity: DataIdentity::Ts {
                        stream_type: 0x7F,
                        descriptors: Vec::new(),
                        carriage: crate::pipeline::DataCarriage::Pes,
                    },
                },
                timescale: VIDEO_TIMESCALE,
                kind: LiveKind::Data {
                    pending: None,
                    last_duration: 0,
                },
                backlog: Vec::new(),
            })));
        }
        demux.resolve_eac3_probes_from_tail();
        let stream = demux.streams.get(&pid).expect("stream");
        assert!(
            matches!(stream.track, Some(TrackState::Parked(_))),
            "a resolved E-AC-3 track is neither re-probed nor dropped"
        );
    }

    // ── audit 22 round 2: cross-PES audio carry and hold-back ──────────────

    #[test]
    fn flushing_two_held_frames_advances_each_clock_by_its_own_duration() {
        let mut au = eac3_frame(0);
        au.extend_from_slice(&eac3_frame(1));
        let mut anchor = AudioAnchor {
            seed: Some(AudioAnchorSeed {
                next_dts: 1_000,
                next_pts: 2_000,
                anchor_dts_uw: 90_000,
                anchor_pts_uw: 90_000,
                ticks_since_anchor: 0,
            }),
            duration_scale: 0,
            carry: au,
            hold_final_au: true,
            carry_provenance: None,
        };
        let mut events = VecDeque::new();
        flush_audio_carry(&AudioKind::Eac3, &mut anchor, TrackId::new(1), &mut events)
            .expect("flush");
        let dts: Vec<i64> = events
            .iter()
            .filter_map(|e| match e {
                DemuxEvent::Sample { sample, .. } => sample.timing.and_then(|t| t.dts()),
                _ => None,
            })
            .collect();
        let pts: Vec<i64> = events
            .iter()
            .filter_map(|e| match e {
                DemuxEvent::Sample { sample, .. } => sample.timing.and_then(|t| t.pts()),
                _ => None,
            })
            .collect();
        assert_eq!(dts, alloc::vec![1_000, 2_536], "the second frame is +1 536");
        assert_eq!(pts, alloc::vec![2_000, 3_536], "pts advances in step");
        let seed = anchor.seed.expect("seed");
        assert_eq!(seed.next_dts, 4_072);
    }

    #[test]
    fn a_reanchor_emits_each_carried_frame_at_the_old_cursor() {
        let mut carry = Vec::new();
        for n in 0..3 {
            carry.extend_from_slice(&eac3_frame(n));
        }
        let mut anchor = AudioAnchor {
            seed: Some(AudioAnchorSeed {
                next_dts: 1_000,
                next_pts: 2_000,
                anchor_dts_uw: 0,
                anchor_pts_uw: 0,
                ticks_since_anchor: 0,
            }),
            duration_scale: 0,
            carry,
            hold_final_au: true,
            carry_provenance: None,
        };
        let mut events = VecDeque::new();
        emit_audio_au(
            &AudioKind::Eac3,
            timescale(48_000),
            &mut anchor,
            &bytes::Bytes::copy_from_slice(&eac3_frame(9)),
            90_000,
            90_000,
            TrackId::new(1),
            EventProvenance::default(),
            &mut events,
        )
        .expect("emit");
        let dts: Vec<i64> = events
            .iter()
            .filter_map(|e| match e {
                DemuxEvent::Sample { sample, .. } => sample.timing.and_then(|t| t.dts()),
                _ => None,
            })
            .collect();
        let pts: Vec<i64> = events
            .iter()
            .filter_map(|e| match e {
                DemuxEvent::Sample { sample, .. } => sample.timing.and_then(|t| t.pts()),
                _ => None,
            })
            .collect();
        assert_eq!(
            &dts[..3],
            &[1_000, 2_536, 4_072],
            "three held frames at +0, +d, +2d"
        );
        assert_eq!(
            &pts[..3],
            &[2_000, 3_536, 5_072],
            "the pts cursor advances with the dts cursor"
        );
    }

    #[test]
    fn a_zero_length_audio_payload_is_not_rewalked() {
        let mut anchor = AudioAnchor {
            seed: Some(AudioAnchorSeed {
                next_dts: 0,
                next_pts: 0,
                anchor_dts_uw: 0,
                anchor_pts_uw: 0,
                ticks_since_anchor: 0,
            }),
            duration_scale: 0,
            carry: Vec::new(),
            hold_final_au: false,
            carry_provenance: None,
        };
        let mut events = VecDeque::new();
        emit_audio_au(
            &AudioKind::Eac3,
            timescale(48_000),
            &mut anchor,
            &bytes::Bytes::copy_from_slice(&[]),
            0,
            0,
            TrackId::new(1),
            EventProvenance::default(),
            &mut events,
        )
        .expect("empty payload");
        assert!(events.is_empty());
    }

    #[test]
    fn an_invalid_header_completed_exactly_at_the_payload_end_is_not_mid_frame() {
        let ts = single_es_pes_ts(
            STREAM_TYPE_AAC_ADTS,
            &[adts_frame(0), adts_frame(1), adts_frame(2)],
        );
        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&ts).expect("feed");
        while demux.poll_event().is_some() {}
        let stream = demux.streams.get_mut(&ES_PID_UNDER_TEST).expect("stream");
        {
            let Some(TrackState::Live(live)) = stream.track.as_mut() else {
                panic!("expected a live AAC track");
            };
            let LiveKind::Audio {
                anchor,
                kind: AudioKind::Aac,
                ..
            } = &mut live.kind
            else {
                panic!("expected AAC audio");
            };
            anchor.carry = alloc::vec![0xFF, 0xF0];
        }
        let live = match stream.track.as_ref() {
            Some(TrackState::Live(live)) => live,
            _ => panic!("expected Live"),
        };

        // The payload completes the 7-byte header exactly (`need == 5`), and
        // the completed header is invalid (`sampling_frequency_index` 13 is
        // reserved): the five bytes are not mid-frame.
        let invalid = [0x74u8, 0x00, 0x00, 0x00, 0x00];
        assert_eq!(invalid.len(), ADTS_HEADER_SIZE - 2);
        assert_eq!(
            carried_frame_remainder(live, &invalid),
            0,
            "an invalid completed header does not skip the payload"
        );

        let frame = adts_frame(0);
        assert_eq!(
            carried_frame_remainder(live, &frame[2..]),
            frame.len() - 2,
            "a valid completed header skips exactly the bytes it completes"
        );
    }

    #[test]
    fn an_audio_reanchor_fires_only_past_the_discontinuity_threshold() {
        let rate = timescale(48_000);
        assert_eq!(
            audio_discontinuity_threshold_90k(rate),
            1_800,
            "20 ms at 90 kHz"
        );
        for (offset, expected) in [(1_800i128, false), (1_801, true)] {
            let mut anchor = AudioAnchor {
                seed: Some(AudioAnchorSeed {
                    next_dts: 1_000,
                    next_pts: 2_000,
                    anchor_dts_uw: 0,
                    anchor_pts_uw: 0,
                    ticks_since_anchor: 0,
                }),
                duration_scale: 0,
                carry: Vec::new(),
                hold_final_au: false,
                carry_provenance: None,
            };
            let mut events = VecDeque::new();
            emit_audio_au(
                &AudioKind::Eac3,
                rate,
                &mut anchor,
                &bytes::Bytes::copy_from_slice(&eac3_frame(0)),
                offset,
                offset,
                TrackId::new(1),
                EventProvenance::default(),
                &mut events,
            )
            .expect("emit");
            let reanchored = events.iter().any(|e| {
                matches!(
                    e,
                    DemuxEvent::Discontinuity {
                        kind: DiscontinuityKind::TimelineReanchored { .. },
                        ..
                    }
                )
            });
            assert_eq!(
                reanchored, expected,
                "a {offset}-tick offset re-anchors: {expected}"
            );
        }
    }

    #[test]
    fn duration_scaling_applies_only_above_unity() {
        let plan = || {
            Some(AudioPlan {
                frames: alloc::vec![PlannedFrame {
                    data: None,
                    duration: 1_536,
                    from_carry: false,
                    start: 0,
                    end: 7,
                }],
                tail: &[],
                commences: false,
                carry_ok: true,
            })
        };
        let mut doubled = plan();
        scale_plan_durations(&mut doubled, 2);
        assert_eq!(
            doubled.as_ref().expect("plan").frames[0].duration,
            3_072,
            "44.1 kHz output over a 22.05 kHz core"
        );
        let mut unchanged = plan();
        scale_plan_durations(&mut unchanged, 1);
        assert_eq!(
            unchanged.as_ref().expect("plan").frames[0].duration,
            1_536,
            "scaling by 1 is the identity"
        );
        let mut absent = None;
        scale_plan_durations(&mut absent, 2);
        assert!(absent.is_none());
    }

    // ── audit 22 round 2: PMT section numbers and resync-loss placement ────

    fn psi_section_packets_section_numbers(
        pid: Pid,
        cc0: u8,
        table_id: u8,
        section_number: u8,
        last_section_number: u8,
        body: &[u8],
    ) -> Vec<u8> {
        let mut section = Vec::new();
        let section_length = (SECTION_BODY_PREFIX_LEN + body.len() + CRC32_LEN) as u16;
        section.push(table_id);
        section.push(0xB0 | (section_length >> 8) as u8);
        section.push(section_length as u8);
        section.extend_from_slice(&1u16.to_be_bytes());
        section.push(0xC1);
        section.push(section_number);
        section.push(last_section_number);
        section.extend_from_slice(body);
        let crc = broadcast_common::crc32_mpeg2::compute(&section);
        section.extend_from_slice(&crc.to_be_bytes());
        let mut packetised = alloc::vec![0x00];
        packetised.extend_from_slice(&section);
        pes_packets(pid, cc0, &packetised)
    }

    fn avc_ts_with_pmt_sections(section: u8, last: u8) -> Vec<u8> {
        let (sps, pps, _) = real_avc_parameter_sets();
        let idr = [0x65u8, 0x88, 0x84, 0x21];
        let au = annexb_au(&[&sps, &pps, &idr]);
        let mut input = Vec::new();
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
            input.extend_from_slice(&null_packet());
        }
        input.extend_from_slice(&psi_section_packets(
            PAT_PID_UNDER_TEST,
            0,
            TABLE_ID_PAT,
            &pat_body(),
        ));
        input.extend_from_slice(&psi_section_packets_section_numbers(
            PMT_PID_UNDER_TEST,
            0,
            TABLE_ID_PMT,
            section,
            last,
            &pmt_body(ES_PID_UNDER_TEST, STREAM_TYPE_AVC),
        ));
        let pes = pes_packet(ES_STREAM_ID_VIDEO, 0, Some(0), &au);
        input.extend_from_slice(&pes_packets(ES_PID_UNDER_TEST, 0, &pes));
        input
    }

    #[test]
    fn a_multisection_pmt_is_ignored_but_a_single_section_is_accepted() {
        for (section, last, expected) in [(1u8, 0u8, false), (0, 1, false), (0, 0, true)] {
            let bytes = avc_ts_with_pmt_sections(section, last);
            let mut demux = StreamingTsDemux::new(test_limits());
            demux.feed(&bytes).expect("feed");
            demux.finish().expect("finish");
            let added = std::iter::from_fn(|| demux.poll_event())
                .any(|e| matches!(e, DemuxEvent::TrackAdded(_)));
            assert_eq!(
                added, expected,
                "PMT section {section} last {last} accepted={expected}"
            );
        }
    }

    fn payload_packet(pid: Pid, cc: u8, pusi: bool, payload: &[u8]) -> [u8; TS_PACKET_SIZE] {
        use mpeg_ts::ts::{AdaptationFieldControl, TsHeader};
        let mut packet = null_packet();
        TsHeader {
            tei: false,
            pusi,
            pid,
            scrambling: ScramblingControl::NotScrambled,
            adaptation_field_control: AdaptationFieldControl::PayloadOnly,
            continuity_counter: ContinuityCounter::from_wire_masked(cc),
        }
        .serialize_into(&mut packet[..4])
        .expect("header");
        packet[4..4 + payload.len()].copy_from_slice(payload);
        packet
    }

    fn empty_adaptation_packet(pid: Pid, cc: u8, payload: &[u8]) -> [u8; TS_PACKET_SIZE] {
        use mpeg_ts::ts::{AdaptationFieldControl, TsHeader};
        let mut packet = null_packet();
        TsHeader {
            tei: false,
            pusi: false,
            pid,
            scrambling: ScramblingControl::NotScrambled,
            adaptation_field_control: AdaptationFieldControl::AdaptationAndPayload,
            continuity_counter: ContinuityCounter::from_wire_masked(cc),
        }
        .serialize_into(&mut packet[..4])
        .expect("header");
        packet[4] = 0;
        packet[5..5 + payload.len()].copy_from_slice(payload);
        packet
    }

    #[test]
    fn a_zero_length_adaptation_field_is_not_a_signalled_discontinuity() {
        let pid = Pid::from_const(0x0411);
        let mut input = Vec::new();
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
            input.extend_from_slice(&null_packet());
        }
        input.extend_from_slice(&payload_packet(
            pid,
            0,
            true,
            &[0x00, 0x00, 0x01, 0xE0, 0x00, 0x00],
        ));
        let mut payload = alloc::vec![0x00u8; TS_MAX_PAYLOAD_BYTES - 1];
        payload[0] = 0x80;
        input.extend_from_slice(&empty_adaptation_packet(pid, 2, &payload));
        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&input).expect("feed");
        demux.finish().expect("finish");
        let events: Vec<DemuxEvent> = std::iter::from_fn(|| demux.poll_event()).collect();
        assert!(
            events.iter().any(|e| matches!(
                e,
                DemuxEvent::InputDegraded {
                    kind: InputDegradation::ContinuityGap {
                        expected: 1,
                        got: 2
                    },
                    ..
                }
            )),
            "a zero-length adaptation field carries no indicator: {events:?}"
        );
    }

    fn video_ts_with_unbounded_pes() -> Vec<u8> {
        let (sps, pps, _) = real_avc_parameter_sets();
        let idr = [0x65u8, 0x88, 0x84, 0x51];
        let au = annexb_au(&[&sps, &pps, &idr]);
        let mut pes = alloc::vec![0x00, 0x00, 0x01, 0xE0, 0x00, 0x00];
        pes.extend_from_slice(&[0x80, 0x80, 0x05, 0x21, 0x00, 0x01, 0x00, 0x01]);
        pes.extend_from_slice(&au);
        let mut input = Vec::new();
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
            input.extend_from_slice(&null_packet());
        }
        input.extend_from_slice(&psi_section_packets(
            PAT_PID_UNDER_TEST,
            0,
            TABLE_ID_PAT,
            &pat_body(),
        ));
        input.extend_from_slice(&psi_section_packets(
            PMT_PID_UNDER_TEST,
            0,
            TABLE_ID_PMT,
            &pmt_body(ES_PID_UNDER_TEST, STREAM_TYPE_AVC),
        ));
        input.extend_from_slice(&pes_packets(ES_PID_UNDER_TEST, 0, &pes));
        input
    }

    #[test]
    fn an_unbounded_video_pes_is_flushed_whole_at_end_of_input() {
        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&video_ts_with_unbounded_pes()).expect("feed");
        demux.finish().expect("finish");
        let events: Vec<DemuxEvent> = std::iter::from_fn(|| demux.poll_event()).collect();
        assert!(
            events
                .iter()
                .any(|e| matches!(e, DemuxEvent::TrackAdded(_))),
            "a declared-length-0 PES is flushed at end of input: {events:?}"
        );
    }

    #[test]
    fn a_bounded_pes_short_of_its_declared_length_is_not_flushed() {
        let es = adts_frame(0);
        let declared = (es.len() + 1_000) as u16;
        let mut pes = alloc::vec![0x00, 0x00, 0x01, 0xBD];
        pes.extend_from_slice(&declared.to_be_bytes());
        pes.extend_from_slice(&[0x80, 0x80, 0x05, 0x21, 0x00, 0x01, 0x00, 0x01]);
        pes.extend_from_slice(&es);
        let mut input = Vec::new();
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
            input.extend_from_slice(&null_packet());
        }
        input.extend_from_slice(&psi_section_packets(
            PAT_PID_UNDER_TEST,
            0,
            TABLE_ID_PAT,
            &pat_body(),
        ));
        input.extend_from_slice(&psi_section_packets(
            PMT_PID_UNDER_TEST,
            0,
            TABLE_ID_PMT,
            &pmt_body(ES_PID_UNDER_TEST, STREAM_TYPE_AAC_ADTS),
        ));
        input.extend_from_slice(&pes_packets(ES_PID_UNDER_TEST, 0, &pes));
        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&input).expect("feed");
        demux.finish().expect("finish");
        let events: Vec<DemuxEvent> = std::iter::from_fn(|| demux.poll_event()).collect();
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, DemuxEvent::TrackAdded(_))),
            "a truncated bounded PES is not flushed as complete: {events:?}"
        );
    }

    fn pcr_only_packet(pid: Pid, base: u64, cc: u8) -> [u8; TS_PACKET_SIZE] {
        use mpeg_ts::ts::{AdaptationField, AdaptationFieldControl, Pcr, TsHeader};
        let mut adaptation = AdaptationField::new();
        adaptation.pcr = Some(Pcr::from_parts(base, 0).expect("valid PCR"));
        let body_len = adaptation.serialized_len();
        let mut packet = null_packet();
        TsHeader {
            tei: false,
            pusi: false,
            pid,
            scrambling: ScramblingControl::NotScrambled,
            adaptation_field_control: AdaptationFieldControl::AdaptationOnly,
            continuity_counter: ContinuityCounter::from_wire_masked(cc),
        }
        .serialize_into(&mut packet[..4])
        .expect("header");
        packet[4] = u8::try_from(body_len).expect("adaptation length");
        adaptation
            .serialize_into(&mut packet[5..])
            .expect("adaptation field");
        packet
    }

    #[test]
    fn a_resync_loss_is_reported_before_the_packet_after_the_gap() {
        let mut input = Vec::new();
        for _ in 0..mpeg_ts::resync::LOCK_CONFIRMATIONS + 1 {
            input.extend_from_slice(&null_packet());
        }
        input.extend_from_slice(&psi_section_packets(
            PAT_PID_UNDER_TEST,
            0,
            TABLE_ID_PAT,
            &pat_body(),
        ));
        input.extend_from_slice(&psi_section_packets(
            PMT_PID_UNDER_TEST,
            0,
            TABLE_ID_PMT,
            &pmt_body_with_pcr_pid(ES_PID_UNDER_TEST, STREAM_TYPE_AVC, ES_PID_UNDER_TEST),
        ));
        input.extend_from_slice(&alloc::vec![0u8; 512]);
        input.extend_from_slice(&pcr_only_packet(ES_PID_UNDER_TEST, 90_000, 0));

        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&input).expect("feed");
        demux.finish().expect("finish");
        let events: Vec<DemuxEvent> = std::iter::from_fn(|| demux.poll_event()).collect();
        let loss = events.iter().position(|e| {
            matches!(
                e,
                DemuxEvent::InputDegraded {
                    kind: InputDegradation::SyncLoss { .. },
                    ..
                }
            )
        });
        let clock = events
            .iter()
            .position(|e| matches!(e, DemuxEvent::ClockReference { .. }));
        let (Some(loss), Some(clock)) = (loss, clock) else {
            panic!("expected both a SyncLoss and a ClockReference: {events:?}");
        };
        assert!(
            loss < clock,
            "the loss is reported before the first packet after the gap"
        );
    }

    // ── audit 22 round 2: damaged-promotion re-probe skip and carry clearing ─

    #[test]
    fn a_damaged_promotion_clears_the_skip_on_invalid_sets_alone() {
        let (sps, pps, _) = real_avc_parameter_sets();
        let idr = [0x65u8, 0x88, 0x84, 0x31];
        let mut demux = StreamingTsDemux::new(test_limits());
        demux
            .feed(&avc_ts_over(
                &alloc::vec![annexb_au(&[&sps, &pps, &idr]); 2],
            ))
            .expect("feed");
        while demux.poll_event().is_some() {}
        let stream = demux.streams.get_mut(&ES_PID_UNDER_TEST).expect("stream");
        if let Some(TrackState::Live(live)) = stream.track.as_mut() {
            live.skip_next_reprobe = true;
        }
        let mut bad_sps = sps.clone();
        bad_sps[0] |= 0x80;
        let invalid = annexb_au(&[&bad_sps, &idr]);
        let mut events = VecDeque::new();
        advance_track(
            stream,
            ES_PID_UNDER_TEST,
            &bytes::Bytes::copy_from_slice(&invalid),
            0,
            0,
            DtsSource::Interpolated,
            &mut events,
        )
        .expect("invalid-only AU");
        assert!(
            events.iter().any(|e| matches!(
                e,
                DemuxEvent::InputDegraded {
                    track: Some(_),
                    kind: InputDegradation::InvalidParameterSet,
                    ..
                }
            )),
            "damage on a live track names the track"
        );
        let live = match stream.track.as_ref() {
            Some(TrackState::Live(live)) => live,
            _ => panic!("expected Live"),
        };
        assert!(
            !live.skip_next_reprobe,
            "invalid sets alone clear the re-probe skip"
        );

        if let Some(TrackState::Live(live)) = stream.track.as_mut() {
            live.skip_next_reprobe = true;
        }
        let clean = annexb_au(&[&[0x65, 0x88, 0x84, 0x32]]);
        let mut events = VecDeque::new();
        advance_track(
            stream,
            ES_PID_UNDER_TEST,
            &bytes::Bytes::copy_from_slice(&clean),
            0,
            0,
            DtsSource::Interpolated,
            &mut events,
        )
        .expect("clean AU");
        let live = match stream.track.as_ref() {
            Some(TrackState::Live(live)) => live,
            _ => panic!("expected Live"),
        };
        assert!(
            live.skip_next_reprobe,
            "an AU with neither a change nor damage leaves the skip armed"
        );
    }

    #[test]
    fn clearing_a_carried_audio_tail_flushes_the_held_unit_and_drops_the_rest() {
        let bytes = std::fs::read(test_fixtures::path("ts/dolby/eac3.ts")).expect("eac3 fixture");
        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&bytes).expect("feed");
        while demux.poll_event().is_some() {}
        let pid = *demux
            .streams
            .iter()
            .find(|(_, s)| {
                matches!(
                    &s.track,
                    Some(TrackState::Live(live))
                        if matches!(live.kind, LiveKind::Audio { kind: AudioKind::Eac3, .. })
                )
            })
            .map(|(pid, _)| pid)
            .expect("a live E-AC-3 track");
        let stream = demux.streams.get_mut(&pid).expect("stream");
        let held = eac3_frame(3);
        if let Some(TrackState::Live(live)) = stream.track.as_mut()
            && let LiveKind::Audio { anchor, .. } = &mut live.kind
        {
            anchor.seed = Some(AudioAnchorSeed {
                next_dts: 500,
                next_pts: 600,
                anchor_dts_uw: 0,
                anchor_pts_uw: 0,
                ticks_since_anchor: 0,
            });
            anchor.carry = held.clone();
            anchor.hold_final_au = true;
        } else {
            panic!("expected a live audio track");
        }
        let mut events = VecDeque::new();
        clear_audio_carry(stream, &mut events).expect("clear");
        assert!(
            events
                .iter()
                .any(|e| matches!(e, DemuxEvent::Sample { .. }))
        );
        let live = match stream.track.as_ref() {
            Some(TrackState::Live(live)) => live,
            _ => panic!("expected Live"),
        };
        let LiveKind::Audio { anchor, .. } = &live.kind else {
            panic!("expected audio");
        };
        assert!(anchor.carry.is_empty(), "the stale tail is dropped");
    }

    #[test]
    fn a_split_eac3_header_resolves_from_the_joined_window() {
        let au = test_harness::ac3::seven_one_eac3_es();
        let mut demux = StreamingTsDemux::new(test_limits());
        demux
            .feed(&eac3_pes_ts(&[
                au[..6].to_vec(),
                au[6..].to_vec(),
                au.clone(),
                au.clone(),
            ]))
            .expect("feed");
        let added = std::iter::from_fn(|| demux.poll_event())
            .any(|e| matches!(e, DemuxEvent::TrackAdded(_)));
        assert!(
            added,
            "a header split across two PES resolves from the joined window"
        );
    }

    #[test]
    fn a_small_mpegh_config_is_below_the_limit() {
        let payload = alloc::vec![0x0B, 0xAA];
        let word: u32 = (1u32 << 13) | (payload.len() as u32 & 0x7FF);
        let mut data = alloc::vec![(word >> 8) as u8, word as u8];
        data.extend_from_slice(&payload);
        assert_eq!(find_mpegh3da_config(&data), Some(payload.as_slice()));
        let mut probe = ConfigProbe::MpegH;
        assert!(
            finalize_probe(
                Codec::MpegH,
                &[],
                &mut probe,
                &data,
                &mut broadcast_bitstream::Findings::new()
            )
            .is_some(),
            "a small config is not oversized"
        );
    }

    #[test]
    fn an_he_aac_probe_sets_the_output_to_core_duration_scale() {
        use broadcast_core::Serialize;
        use dvb_si::descriptors::aac::{AacDescriptor, AacExtension};
        let descriptor = AacDescriptor {
            profile_and_level: 0x58,
            extension: Some(AacExtension::new(false, Some(0x43), &[])),
        };
        let descriptors = descriptor.try_to_bytes().expect("descriptor");
        let body = alloc::vec![0x11u8; 100];
        let len = ADTS_HEADER_SIZE + body.len();
        let mut frame =
            broadcast_bitstream::aac_asc::build_adts_header(1, 7, 2, len as u16).to_vec();
        frame.extend_from_slice(&body);
        let mut probe = ConfigProbe::Aac;
        let (config, _, kind) = finalize_probe(
            Codec::Aac,
            &descriptors,
            &mut probe,
            &frame,
            &mut broadcast_bitstream::Findings::new(),
        )
        .expect("resolves");
        assert_eq!(config.audio_sample_rate(), Some(44_100));
        match kind {
            LiveKind::Audio { anchor, .. } => {
                assert_eq!(
                    anchor.duration_scale, 2,
                    "44.1 kHz output over 22.05 kHz core"
                );
            }
            _ => panic!("expected audio"),
        }
    }

    const HOSTILE_PROGRAMS_PER_PAT_SECTION: usize = 250;
    const HOSTILE_FIRST_PMT_PID: u16 = 0x0100;
    const HOSTILE_FIRST_ES_PID: u16 = 0x1000;
    const HOSTILE_VIDEO_PIDS_PER_PROGRAM_STREAM_TYPE: u8 = 0x1B;

    /// `programs` programmes, each with its own PMT PID and one H.264 PID that
    /// never sends a packet.
    fn silent_programmes_ts(programs: usize) -> Vec<u8> {
        let mut ts = Vec::new();
        let mut pat_cc = 0u8;
        for first in (0..programs).step_by(HOSTILE_PROGRAMS_PER_PAT_SECTION) {
            let last = (first + HOSTILE_PROGRAMS_PER_PAT_SECTION).min(programs);
            let mut body = Vec::new();
            for i in first..last {
                body.extend_from_slice(&((i + 1) as u16).to_be_bytes());
                body.extend_from_slice(
                    &(0xE000 | (HOSTILE_FIRST_PMT_PID + i as u16)).to_be_bytes(),
                );
            }
            let packets = psi_section_packets(PAT_PID_UNDER_TEST, pat_cc, TABLE_ID_PAT, &body);
            pat_cc = pat_cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
            ts.extend_from_slice(&packets);
        }
        for i in 0..programs {
            ts.extend(psi_section_packets_for(
                Pid::from_wire_masked(HOSTILE_FIRST_PMT_PID + i as u16),
                0,
                TABLE_ID_PMT,
                (i + 1) as u16,
                &pmt_body(
                    Pid::from_wire_masked(HOSTILE_FIRST_ES_PID + i as u16),
                    HOSTILE_VIDEO_PIDS_PER_PROGRAM_STREAM_TYPE,
                ),
            ));
        }
        ts
    }

    const HOSTILE_PROGRAMMES: usize = 1000;
    const REAL_PMT_PID: Pid = Pid::from_const(0x0E00);
    const REAL_AUDIO_PID: Pid = Pid::from_const(0x0E01);
    const REAL_PROGRAM_NUMBER: u16 = 0x0E00;
    const WARM_UP_FRAMES: usize = 40;
    const STEADY_FRAMES: usize = 100;
    const WALL_BOUND_SECS: u64 = 20;

    fn hostile_set_with_a_real_audio_programme() -> Vec<u8> {
        let mut ts = silent_programmes_ts(HOSTILE_PROGRAMMES);
        let mut body = Vec::new();
        body.extend_from_slice(&REAL_PROGRAM_NUMBER.to_be_bytes());
        body.extend_from_slice(&(0xE000 | REAL_PMT_PID.value()).to_be_bytes());
        ts.extend(psi_section_packets(
            PAT_PID_UNDER_TEST,
            15,
            TABLE_ID_PAT,
            &body,
        ));
        ts.extend(psi_section_packets_for(
            REAL_PMT_PID,
            0,
            TABLE_ID_PMT,
            REAL_PROGRAM_NUMBER,
            &pmt_body(REAL_AUDIO_PID, STREAM_TYPE_MPEG2_AUDIO),
        ));
        ts
    }

    fn audio_frames(first: usize, count: usize, cc: &mut u8) -> Vec<u8> {
        let mut out = Vec::new();
        for n in first..first + count {
            let pes = pes_packet(
                ES_STREAM_ID_MPEG_AUDIO,
                CARRY_BASE_PTS_90K + n as i64 * 2160,
                None,
                &mp2_frame(n),
            );
            let packets = pes_packets(REAL_AUDIO_PID, *cc, &pes);
            *cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
            out.extend_from_slice(&packets);
        }
        out
    }

    #[test]
    fn silent_programmes_cost_no_promotion_work_per_null_packet() {
        let mut demux = StreamingTsDemux::new(test_limits());
        demux
            .feed(&silent_programmes_ts(HOSTILE_PROGRAMMES))
            .expect("setup");
        let before = probe_counter::promote_visits();
        let started = std::time::Instant::now();
        let nulls: Vec<u8> = (0..HOSTILE_PROGRAMMES)
            .flat_map(|_| null_packet())
            .collect();
        demux.feed(&nulls).expect("nulls");
        assert_eq!(
            probe_counter::promote_visits() - before,
            0,
            "a null packet must not run a promotion pass"
        );
        assert!(started.elapsed().as_secs() < WALL_BOUND_SECS);
    }

    #[test]
    fn silent_programmes_cost_no_promotion_work_per_live_packet() {
        let mut demux = StreamingTsDemux::new(test_limits());
        demux
            .feed(&hostile_set_with_a_real_audio_programme())
            .expect("setup");
        let mut cc = 0u8;
        demux
            .feed(&audio_frames(0, WARM_UP_FRAMES, &mut cc))
            .expect("warm up");
        let mut live = false;
        while let Some(event) = demux.poll_event() {
            live |= matches!(event, DemuxEvent::TrackAdded(_));
        }
        assert!(live, "the real audio track resolved");
        let before = probe_counter::promote_visits();
        let started = std::time::Instant::now();
        demux
            .feed(&audio_frames(WARM_UP_FRAMES, STEADY_FRAMES, &mut cc))
            .expect("steady");
        assert_eq!(
            probe_counter::promote_visits() - before,
            0,
            "a packet on a Live track must not run a promotion pass"
        );
        assert!(started.elapsed().as_secs() < WALL_BOUND_SECS);
    }

    const LOCK_PADDING_PACKETS: usize = 8;

    fn limit_reports(demux: &mut StreamingTsDemux) -> usize {
        let mut reports = 0;
        while let Some(event) = demux.poll_event() {
            if let DemuxEvent::Damage(damage) = event
                && damage.kind() == DamageKind::LimitReached
            {
                reports += 1;
            }
        }
        reports
    }

    #[test]
    fn programmes_past_the_caller_limit_are_reported_once_and_not_tracked() {
        let limit = 10;
        let mut demux = StreamingTsDemux::new(TsDemuxLimits {
            max_programs: limit,
            ..test_limits()
        });
        let ts = silent_programmes_ts(50);
        demux.feed(&ts).expect("feed");
        demux.feed(&ts).expect("a repeated PAT");
        assert_eq!(demux.pmt_reasm.len(), limit);
        assert_eq!(limit_reports(&mut demux), 1);
    }

    #[test]
    fn elementary_pids_past_the_caller_limit_are_reported_once_and_not_tracked() {
        let limit = 3;
        let mut demux = StreamingTsDemux::new(TsDemuxLimits {
            max_es_pids: limit,
            ..test_limits()
        });
        let pids: Vec<(Pid, u8)> = (0..20)
            .map(|i| (Pid::from_wire_masked(0x0200 + i), STREAM_TYPE_MPEG2_AUDIO))
            .collect();
        let mut ts = psi_section_packets(PAT_PID_UNDER_TEST, 0, TABLE_ID_PAT, &pat_body());
        ts.extend(psi_section_packets(
            PMT_PID_UNDER_TEST,
            0,
            TABLE_ID_PMT,
            &pmt_body_multi(&pids),
        ));
        for _ in 0..LOCK_PADDING_PACKETS {
            ts.extend_from_slice(&null_packet());
        }
        demux.feed(&ts).expect("feed");
        assert_eq!(demux.streams.len(), limit);
        assert_eq!(demux.es_seen.len(), limit);
        assert_eq!(limit_reports(&mut demux), 1);
    }

    #[test]
    fn dropping_many_pids_in_one_pmt_version_scans_the_order_lists_once() {
        const DECLARED: usize = 150;
        let mut demux = StreamingTsDemux::new(test_limits());
        let pids: Vec<(Pid, u8)> = (0..DECLARED)
            .map(|i| {
                (
                    Pid::from_wire_masked(0x0200 + i as u16),
                    STREAM_TYPE_MPEG2_AUDIO,
                )
            })
            .collect();
        let mut ts = psi_section_packets(PAT_PID_UNDER_TEST, 0, TABLE_ID_PAT, &pat_body());
        let v0 = pmt_body_multi(&pids);
        ts.extend(psi_section_packets_versioned(
            PMT_PID_UNDER_TEST,
            0,
            TABLE_ID_PMT,
            PROGRAM_NUMBER_UNDER_TEST,
            0,
            &v0,
        ));
        for _ in 0..LOCK_PADDING_PACKETS {
            ts.extend_from_slice(&null_packet());
        }
        demux.feed(&ts).expect("v0");
        assert_eq!(demux.streams.len(), DECLARED);
        let survivor = [(Pid::from_wire_masked(0x0200), STREAM_TYPE_MPEG2_AUDIO)];
        let before = probe_counter::promote_visits();
        let mut v1 = psi_section_packets_versioned(
            PMT_PID_UNDER_TEST,
            1,
            TABLE_ID_PMT,
            PROGRAM_NUMBER_UNDER_TEST,
            1,
            &pmt_body_multi(&survivor),
        );
        for _ in 0..LOCK_PADDING_PACKETS {
            v1.extend_from_slice(&null_packet());
        }
        demux.feed(&v1).expect("v1");
        assert_eq!(demux.streams.len(), 1);
        let visits = probe_counter::promote_visits() - before;
        assert!(
            visits <= (DECLARED * 4) as u64,
            "{visits} visits to drop {DECLARED} PIDs"
        );
    }

    const AUDIO_PID_UNDER_TEST: Pid = Pid::from_const(0x0200);

    fn stuffed_ts_packet(pid: Pid, pusi: bool, cc: u8, payload: &[u8]) -> [u8; TS_PACKET_SIZE] {
        let mut p = [0xFFu8; TS_PACKET_SIZE];
        p[0] = 0x47;
        p[1] = ((pid.value() >> 8) as u8 & PID_HI_MASK) | if pusi { 0x40 } else { 0 };
        p[2] = (pid.value() & 0xFF) as u8;
        let room = TS_PACKET_SIZE - 4;
        if payload.len() >= room {
            p[3] = 0x10 | (cc & 0x0F);
            p[4..].copy_from_slice(&payload[..room]);
        } else {
            p[3] = 0x30 | (cc & 0x0F);
            let af_len = room - 1 - payload.len();
            p[4] = af_len as u8;
            if af_len > 0 {
                p[5] = 0;
            }
            p[TS_PACKET_SIZE - payload.len()..].copy_from_slice(payload);
        }
        p
    }

    fn audio_tables_ts() -> Vec<u8> {
        let mut ts = psi_section_packets(PAT_PID_UNDER_TEST, 0, TABLE_ID_PAT, &pat_body());
        ts.extend(psi_section_packets(
            PMT_PID_UNDER_TEST,
            0,
            TABLE_ID_PMT,
            &pmt_body(AUDIO_PID_UNDER_TEST, STREAM_TYPE_MPEG2_AUDIO),
        ));
        for _ in 0..LOCK_PADDING_PACKETS {
            ts.extend_from_slice(&null_packet());
        }
        ts
    }

    #[test]
    fn a_pes_header_split_across_packets_keeps_its_declared_length() {
        const DECLARED: u16 = 1000;
        const HEADER_HALF: usize = 3;
        let header = [
            0x00,
            0x00,
            0x01,
            0xC0,
            (DECLARED >> 8) as u8,
            DECLARED as u8,
        ];
        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&audio_tables_ts()).expect("tables");
        demux
            .feed(&stuffed_ts_packet(
                AUDIO_PID_UNDER_TEST,
                true,
                0,
                &header[..HEADER_HALF],
            ))
            .expect("first half");
        demux
            .feed(&stuffed_ts_packet(
                AUDIO_PID_UNDER_TEST,
                false,
                1,
                &header[HEADER_HALF..],
            ))
            .expect("second half");
        let stream = demux.streams.get(&AUDIO_PID_UNDER_TEST).expect("stream");
        assert_eq!(stream.pes_declared_len, DECLARED);
    }

    #[test]
    fn a_pre_pmt_buffer_charges_its_entries_and_forgets_replayed_pids() {
        const PIDS: u16 = 100;
        const BUDGET: usize = 10_000;
        let mut demux = StreamingTsDemux::new(TsDemuxLimits {
            max_unattributed_bytes: BUDGET,
            ..test_limits()
        });
        let mut ts = Vec::new();
        for _ in 0..LOCK_PADDING_PACKETS {
            ts.extend_from_slice(&null_packet());
        }
        for pid in 0..PIDS {
            ts.extend_from_slice(&stuffed_ts_packet(
                Pid::from_wire_masked(0x0300 + pid),
                true,
                0,
                &[0xAA],
            ));
        }
        demux.feed(&ts).expect("unclaimed payloads");
        let held: usize = demux.unattributed.values().map(VecDeque::len).sum();
        assert!(held > 0);
        assert!(
            held * PendingPacket::cost_of(1) <= BUDGET,
            "{held} one-byte entries held under a {BUDGET}-byte bound"
        );

        let claimed: Vec<(Pid, u8)> = (0..PIDS)
            .map(|pid| (Pid::from_wire_masked(0x0300 + pid), STREAM_TYPE_MPEG2_AUDIO))
            .collect();
        let mut tables = psi_section_packets(PAT_PID_UNDER_TEST, 0, TABLE_ID_PAT, &pat_body());
        tables.extend(psi_section_packets(
            PMT_PID_UNDER_TEST,
            0,
            TABLE_ID_PMT,
            &pmt_body_multi(&claimed),
        ));
        for _ in 0..LOCK_PADDING_PACKETS {
            tables.extend_from_slice(&null_packet());
        }
        demux.feed(&tables).expect("tables");
        assert!(demux.unattributed.is_empty());
        assert_eq!(demux.unattributed_bytes, 0);
        assert_eq!(demux.unattributed_order.len(), 0);
    }

    const SECTION_PID_UNDER_TEST: Pid = Pid::from_const(0x0210);
    const DSMCC_SECTIONS: u8 = 0x0B;
    const PRIVATE_SECTION_TABLE_ID: u8 = 0xFC;
    const SECTION_BODY_LEN: usize = 300;

    fn section_tables_ts() -> Vec<u8> {
        let mut ts = psi_section_packets(PAT_PID_UNDER_TEST, 0, TABLE_ID_PAT, &pat_body());
        ts.extend(psi_section_packets(
            PMT_PID_UNDER_TEST,
            0,
            TABLE_ID_PMT,
            &pmt_body(SECTION_PID_UNDER_TEST, DSMCC_SECTIONS),
        ));
        for _ in 0..LOCK_PADDING_PACKETS {
            ts.extend_from_slice(&null_packet());
        }
        ts
    }

    fn two_packet_section(second_cc: u8, scrambled: bool) -> Vec<u8> {
        let mut section = alloc::vec![
            PRIVATE_SECTION_TABLE_ID,
            0x30 | (SECTION_BODY_LEN >> 8) as u8,
            SECTION_BODY_LEN as u8,
        ];
        section.extend(core::iter::repeat_n(0x5A, SECTION_BODY_LEN));
        let mut payload = alloc::vec![0u8];
        payload.extend_from_slice(&section);
        let room = TS_PACKET_SIZE - 4;
        let mut first = stuffed_ts_packet(SECTION_PID_UNDER_TEST, true, 0, &payload[..room]);
        let mut second =
            stuffed_ts_packet(SECTION_PID_UNDER_TEST, false, second_cc, &payload[room..]);
        if scrambled {
            first[3] |= 0x80;
            second[3] |= 0x80;
        }
        let mut out = first.to_vec();
        out.extend_from_slice(&second);
        for _ in 0..LOCK_PADDING_PACKETS {
            out.extend_from_slice(&null_packet());
        }
        out
    }

    fn samples_after(extra: &[u8]) -> usize {
        let mut demux = StreamingTsDemux::new(test_limits());
        demux.feed(&section_tables_ts()).expect("tables");
        demux.feed(extra).expect("section");
        demux.finish().expect("finish");
        let mut samples = 0;
        while let Some(event) = demux.poll_event() {
            samples += usize::from(matches!(event, DemuxEvent::Sample { .. }));
        }
        samples
    }

    #[test]
    fn a_section_split_across_a_continuity_gap_is_not_delivered_as_one_unit() {
        assert_eq!(samples_after(&two_packet_section(1, false)), 1, "control");
        assert_eq!(samples_after(&two_packet_section(2, false)), 0);
    }

    #[test]
    fn scrambled_section_packets_are_not_delivered_as_clear_data() {
        assert_eq!(samples_after(&two_packet_section(1, true)), 0);
    }

    #[test]
    fn a_duration_past_the_sample_field_saturates_and_is_reported() {
        const OVER_U32: i128 = u32::MAX as i128 + 1;
        for (gap, expect, reports) in [
            (OVER_U32, u32::MAX, 1usize),
            (OVER_U32 + 4, u32::MAX, 1),
            (u32::MAX as i128, u32::MAX, 0),
        ] {
            for from_pts in [false, true] {
                let mut events = VecDeque::new();
                let mut pending = None;
                let mut last_duration = 0u32;
                for stamp in [0i128, gap] {
                    advance_one_behind(
                        &mut pending,
                        &mut last_duration,
                        OneBehindAu {
                            data: alloc::vec![0u8; 4].into(),
                            is_sync: false,
                            damaged: false,
                            pts_uw: stamp,
                            dts_uw: stamp,
                            dts_source: DtsSource::Wire,
                            display: None,
                            pending_events: PendingDisplayEvents::default(),
                        },
                        from_pts,
                        TrackId::new(1),
                        EventProvenance::default(),
                        &mut events,
                    );
                }
                let durations: Vec<Option<u32>> = events
                    .iter()
                    .filter_map(|e| match e {
                        DemuxEvent::Sample { sample, .. } => {
                            Some(sample.timing.and_then(|t| t.duration()))
                        }
                        _ => None,
                    })
                    .collect();
                assert_eq!(durations, alloc::vec![Some(expect)], "gap {gap}");
                let damage = events
                    .iter()
                    .filter(|e| matches!(e, DemuxEvent::Damage(_)))
                    .count();
                assert_eq!(damage, reports, "gap {gap}");
            }
        }
    }

    #[test]
    fn only_ac4_carries_more_than_the_other_framings_largest_frame() {
        assert!(audio_carry_limit(&AudioKind::Ac4 { sample_delta: 1 }) > AUDIO_CARRY_MAX_BYTES);
        assert_eq!(audio_carry_limit(&AudioKind::Eac3), AUDIO_CARRY_MAX_BYTES);
        assert_eq!(audio_carry_limit(&AudioKind::Dts), AUDIO_CARRY_MAX_BYTES);
    }

    const FIRST_PROGRAMME_PMT: Pid = Pid::from_const(0x1000);
    const SECOND_PROGRAMME_PMT: Pid = Pid::from_const(0x1001);
    const THIRD_PROGRAMME_PMT: Pid = Pid::from_const(0x1002);
    const AUDIO_FRAMES_PER_PHASE: usize = 30;

    fn pat_version(version: u8, entries: &[(u16, Pid)]) -> Vec<u8> {
        let mut body = Vec::new();
        for (program, pid) in entries {
            body.extend_from_slice(&program.to_be_bytes());
            body.extend_from_slice(&(0xE000 | pid.value()).to_be_bytes());
        }
        psi_section_packets_versioned(
            PAT_PID_UNDER_TEST,
            version,
            TABLE_ID_PAT,
            PROGRAM_NUMBER_UNDER_TEST,
            version,
            &body,
        )
    }

    fn pmt_version(pmt_pid: Pid, program: u16, version: u8, audio: Pid) -> Vec<u8> {
        psi_section_packets_versioned(
            pmt_pid,
            version,
            TABLE_ID_PMT,
            program,
            version,
            &pmt_body(audio, STREAM_TYPE_MPEG2_AUDIO),
        )
    }

    fn audio_run(pid: Pid, first_cc: u8, first_frame: usize) -> Vec<u8> {
        let mut cc = first_cc;
        let mut out = Vec::new();
        for n in first_frame..first_frame + AUDIO_FRAMES_PER_PHASE {
            let pes = pes_packet(
                ES_STREAM_ID_MPEG_AUDIO,
                CARRY_BASE_PTS_90K + n as i64 * 2160,
                None,
                &mp2_frame(n),
            );
            let packets = pes_packets(pid, cc, &pes);
            cc = cc.wrapping_add((packets.len() / TS_PACKET_SIZE) as u8);
            out.extend_from_slice(&packets);
        }
        out
    }

    #[derive(Debug, PartialEq, Eq)]
    enum Roster {
        Added(u16, u32),
        Removed(u32),
        Sample(u32),
    }

    fn roster(demux: &mut StreamingTsDemux) -> Vec<Roster> {
        let mut out = Vec::new();
        while let Some(event) = demux.poll_event() {
            match event {
                DemuxEvent::TrackAdded(spec) => out.push(Roster::Added(
                    spec.source_pid.map_or(0, |p| p.value()),
                    spec.track_id.value(),
                )),
                DemuxEvent::TrackRemoved { track_id, .. } => {
                    out.push(Roster::Removed(track_id.value()));
                }
                DemuxEvent::Sample { track_id, .. } => out.push(Roster::Sample(track_id.value())),
                _ => {}
            }
        }
        out
    }

    fn padded(mut ts: Vec<u8>) -> Vec<u8> {
        for _ in 0..LOCK_PADDING_PACKETS {
            ts.extend_from_slice(&null_packet());
        }
        ts
    }

    #[test]
    fn a_programme_dropped_from_the_pat_loses_its_tracks_and_frees_its_pids() {
        let mut demux = StreamingTsDemux::new(test_limits());
        let mut ts = pat_version(0, &[(1, FIRST_PROGRAMME_PMT)]);
        ts.extend(pmt_version(FIRST_PROGRAMME_PMT, 1, 0, AUDIO_PID_UNDER_TEST));
        ts.extend(audio_run(AUDIO_PID_UNDER_TEST, 0, 0));
        demux.feed(&padded(ts)).expect("first programme");
        let first = roster(&mut demux);
        assert!(first.contains(&Roster::Added(AUDIO_PID_UNDER_TEST.value(), 1)));
        assert!(first.contains(&Roster::Sample(1)));

        let mut ts = pat_version(1, &[(2, SECOND_PROGRAMME_PMT)]);
        ts.extend(pmt_version(SECOND_PROGRAMME_PMT, 2, 1, FIRST_PROGRAMME_PMT));
        ts.extend(audio_run(FIRST_PROGRAMME_PMT, 1, 0));
        demux.feed(&padded(ts)).expect("second programme");
        let second = roster(&mut demux);
        assert!(
            second.contains(&Roster::Removed(1)),
            "the dropped programme's track is removed: {second:?}"
        );
        assert!(
            second.contains(&Roster::Added(FIRST_PROGRAMME_PMT.value(), 2)),
            "the old PMT PID now carries an elementary stream: {second:?}"
        );
        assert!(second.contains(&Roster::Sample(2)));

        let mut ts = pat_version(2, &[(3, THIRD_PROGRAMME_PMT)]);
        ts.extend(pmt_version(THIRD_PROGRAMME_PMT, 3, 2, AUDIO_PID_UNDER_TEST));
        ts.extend(audio_run(AUDIO_PID_UNDER_TEST, 8, AUDIO_FRAMES_PER_PHASE));
        demux.feed(&padded(ts)).expect("third programme");
        let third = roster(&mut demux);
        assert!(third.contains(&Roster::Removed(2)), "{third:?}");
        assert!(
            third.contains(&Roster::Added(AUDIO_PID_UNDER_TEST.value(), 3)),
            "a programme returning on its old PID is announced again: {third:?}"
        );
        assert!(third.contains(&Roster::Sample(3)));
    }

    const PRE_PMT_LEAD_NULLS: usize = 8;
    const FRAMES_PER_PES: usize = 3;
    const PES_PER_CAPTURE: usize = 3;

    fn audio_frame_packets(first_frame: usize, cc: &mut u8) -> Vec<[u8; TS_PACKET_SIZE]> {
        let frames: Vec<u8> = (first_frame..first_frame + FRAMES_PER_PES)
            .flat_map(mp2_frame)
            .collect();
        let pes = pes_packet(
            ES_STREAM_ID_MPEG_AUDIO,
            CARRY_BASE_PTS_90K + first_frame as i64 * 2160,
            None,
            &frames,
        );
        let bytes = pes_packets(AUDIO_PID_UNDER_TEST, *cc, &pes);
        *cc = cc.wrapping_add((bytes.len() / TS_PACKET_SIZE) as u8);
        bytes
            .chunks_exact(TS_PACKET_SIZE)
            .map(|c| <[u8; TS_PACKET_SIZE]>::try_from(c).expect("one packet"))
            .collect()
    }

    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    enum Arrival {
        BeforePmt,
        AfterPmt,
    }

    fn capture(
        arrival: Arrival,
        policy: UnitLossPolicy,
        mutate: impl Fn(usize, &mut [u8; TS_PACKET_SIZE]) -> bool,
    ) -> Vec<DemuxEvent> {
        let mut ts = Vec::new();
        if arrival == Arrival::AfterPmt {
            ts.extend(audio_tables_ts());
        }
        for _ in 0..PRE_PMT_LEAD_NULLS {
            ts.extend_from_slice(&null_packet());
        }
        let mut cc = 0u8;
        let mut index = 0usize;
        for unit in 0..PES_PER_CAPTURE {
            for mut packet in audio_frame_packets(unit * FRAMES_PER_PES, &mut cc) {
                if mutate(index, &mut packet) {
                    ts.extend_from_slice(&packet);
                }
                index += 1;
            }
        }
        if arrival == Arrival::BeforePmt {
            ts.extend(audio_tables_ts());
        }
        let mut demux = StreamingTsDemux::new(test_limits().with_damaged_units(policy));
        demux.feed(&ts).expect("capture");
        demux.finish().expect("finish");
        std::iter::from_fn(|| demux.poll_event()).collect()
    }

    fn samples(events: &[DemuxEvent]) -> usize {
        events
            .iter()
            .filter(|e| matches!(e, DemuxEvent::Sample { .. }))
            .count()
    }

    fn flagged(events: &[DemuxEvent]) -> usize {
        events
            .iter()
            .filter(|e| matches!(e, DemuxEvent::Sample { sample, .. } if sample.flags.damaged))
            .count()
    }

    fn reports(events: &[DemuxEvent], kind: DamageKind) -> usize {
        events
            .iter()
            .filter(|e| matches!(e, DemuxEvent::Damage(d) if d.kind() == kind))
            .count()
    }

    const SECOND_PACKET_OF_FIRST_FRAME: usize = 1;
    const ARRIVALS: [Arrival; 2] = [Arrival::BeforePmt, Arrival::AfterPmt];

    #[test]
    fn drop_policy_treats_a_damaged_unit_the_same_before_and_after_the_pmt() {
        let outcome = |arrival| {
            let events = capture(arrival, UnitLossPolicy::Drop, |i, _| {
                i != SECOND_PACKET_OF_FIRST_FRAME
            });
            (
                samples(&events),
                flagged(&events),
                reports(&events, DamageKind::MediaUnitDropped),
                reports(&events, DamageKind::MediaUnitDamaged),
            )
        };
        let live = outcome(Arrival::AfterPmt);
        assert_eq!(outcome(Arrival::BeforePmt), live);
        let clean = capture(Arrival::AfterPmt, UnitLossPolicy::Drop, |_, _| true);
        assert!(live.0 < samples(&clean), "the damaged unit is dropped");
        assert_eq!(live.1, 0);
        assert!(live.2 >= 1, "the drop is reported");
        assert_eq!(live.3, 0);
    }

    #[test]
    fn deliver_flagged_delivers_a_damaged_unit_the_same_before_and_after_the_pmt() {
        let outcome = |arrival| {
            let events = capture(arrival, UnitLossPolicy::DeliverFlagged, |i, _| {
                i != SECOND_PACKET_OF_FIRST_FRAME
            });
            (
                samples(&events),
                flagged(&events),
                reports(&events, DamageKind::MediaUnitDropped),
                reports(&events, DamageKind::MediaUnitDamaged),
            )
        };
        let live = outcome(Arrival::AfterPmt);
        assert_eq!(outcome(Arrival::BeforePmt), live);
        assert!(live.1 >= 1, "a delivered damaged unit is flagged: {live:?}");
        assert!(live.3 >= 1, "and reported as damaged: {live:?}");
        let dropped = capture(Arrival::AfterPmt, UnitLossPolicy::Drop, |i, _| {
            i != SECOND_PACKET_OF_FIRST_FRAME
        });
        assert!(
            live.0 > samples(&dropped),
            "more frames survive than under Drop: {live:?}"
        );
    }

    #[test]
    fn an_intact_unit_is_never_flagged_under_either_policy() {
        for policy in [UnitLossPolicy::Drop, UnitLossPolicy::DeliverFlagged] {
            for arrival in ARRIVALS {
                let events = capture(arrival, policy, |_, _| true);
                assert!(samples(&events) >= 1);
                assert_eq!(flagged(&events), 0, "{policy} {arrival:?}");
                assert_eq!(reports(&events, DamageKind::MediaUnitDamaged), 0);
                assert_eq!(reports(&events, DamageKind::MediaUnitDropped), 0);
            }
        }
    }

    fn never_intact(events: &[DemuxEvent]) -> Vec<(u16, Option<u8>, u64)> {
        events
            .iter()
            .filter_map(|event| match event {
                DemuxEvent::InputDegraded {
                    kind:
                        InputDegradation::StreamNeverIntact {
                            stream_type,
                            units_dropped,
                        },
                    provenance,
                    ..
                } => Some((
                    provenance.pid.map_or(0, |pid| pid.value()),
                    *stream_type,
                    *units_dropped,
                )),
                _ => None,
            })
            .collect()
    }

    const EVERY_FIFTH_PACKET: usize = 5;

    #[test]
    fn a_stream_whose_every_unit_is_damaged_is_reported_once_at_the_end() {
        for arrival in ARRIVALS {
            let events = capture(arrival, UnitLossPolicy::Drop, |i, _| {
                i % EVERY_FIFTH_PACKET != 1
            });
            assert_eq!(samples(&events), 0, "{arrival:?}");
            assert_eq!(
                never_intact(&events),
                vec![(
                    AUDIO_PID_UNDER_TEST.value(),
                    Some(STREAM_TYPE_MPEG2_AUDIO),
                    PES_PER_CAPTURE as u64
                )],
                "{arrival:?}"
            );
        }
    }

    #[test]
    fn a_stream_that_later_configures_is_not_reported() {
        for arrival in ARRIVALS {
            let events = capture(arrival, UnitLossPolicy::Drop, |i, _| {
                i != SECOND_PACKET_OF_FIRST_FRAME
            });
            assert!(samples(&events) > 0, "{arrival:?}");
            assert_eq!(never_intact(&events), vec![], "{arrival:?}");
        }
    }

    #[test]
    fn delivering_damaged_units_reports_no_stream_as_never_intact() {
        let events = capture(Arrival::AfterPmt, UnitLossPolicy::DeliverFlagged, |i, _| {
            i % EVERY_FIFTH_PACKET != 1
        });
        assert_eq!(never_intact(&events), vec![]);
    }

    #[test]
    fn a_stream_dropped_by_the_pmt_is_reported_when_it_goes() {
        let mut demux = StreamingTsDemux::new(test_limits());
        let mut ts = pat_version(0, &[(1, FIRST_PROGRAMME_PMT)]);
        ts.extend(pmt_version(FIRST_PROGRAMME_PMT, 1, 0, AUDIO_PID_UNDER_TEST));
        let run = audio_run(AUDIO_PID_UNDER_TEST, 0, 0);
        for (i, packet) in run.chunks_exact(TS_PACKET_SIZE).enumerate() {
            if i % EVERY_FIFTH_PACKET != 1 {
                ts.extend_from_slice(packet);
            }
        }
        demux.feed(&padded(ts)).expect("first programme");
        let before: Vec<DemuxEvent> = std::iter::from_fn(|| demux.poll_event()).collect();
        assert_eq!(
            never_intact(&before),
            vec![],
            "nothing before the PMT drops it"
        );
        let mut ts = pat_version(1, &[(2, SECOND_PROGRAMME_PMT)]);
        ts.extend(pmt_version(SECOND_PROGRAMME_PMT, 2, 1, FIRST_PROGRAMME_PMT));
        demux.feed(&padded(ts)).expect("second programme");
        let after: Vec<DemuxEvent> = std::iter::from_fn(|| demux.poll_event()).collect();
        let reports = never_intact(&after);
        assert_eq!(reports.len(), 1, "{reports:?}");
        assert_eq!(reports[0].0, AUDIO_PID_UNDER_TEST.value());
        assert!(reports[0].2 >= 1);
    }

    #[test]
    fn scrambled_packets_are_reported_and_dropped_under_either_policy_and_arrival() {
        const SCRAMBLED_FRAME_PACKETS: usize = 4;
        for policy in [UnitLossPolicy::Drop, UnitLossPolicy::DeliverFlagged] {
            for arrival in ARRIVALS {
                let events = capture(arrival, policy, |i, packet| {
                    if i < SCRAMBLED_FRAME_PACKETS {
                        packet[3] |= 0x80;
                    }
                    true
                });
                let scrambled = events
                    .iter()
                    .filter(|e| {
                        matches!(
                            e,
                            DemuxEvent::InputDegraded {
                                kind: InputDegradation::Scrambled,
                                ..
                            }
                        )
                    })
                    .count();
                assert!(scrambled >= 1, "{policy} {arrival:?}: reported");
                let clean = capture(arrival, policy, |_, _| true);
                assert!(
                    samples(&events) < samples(&clean),
                    "{policy} {arrival:?}: dropped"
                );
                assert_eq!(flagged(&events), 0, "{policy} {arrival:?}");
            }
        }
    }
}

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
