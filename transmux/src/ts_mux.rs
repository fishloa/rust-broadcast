//! MPEG-2 Transport Stream muxer (the output TS spoke): [`TsMuxStage`].
//!
//! [`TsMuxStage`] is the **output** side of the any-to-any container hub. It
//! speaks the muxer stage vocabulary ([`MuxInput`]/[`MuxOutput`]): feed it the
//! tracks to carry (announced, or updated mid-stream) and their coded samples
//! in decode order, and it emits whole 188-byte TS packets as
//! [`MuxOutput::Bytes`]. A caller that still holds collected tracks feeds
//! it through the same decode-order interleave. It is the byte-level inverse
//! of [`StreamingTsDemux`](crate::StreamingTsDemux): a `TsMuxStage → StreamingTsDemux` round-trip recovers
//! an equivalent IR (same tracks, codec configs, coded NAL payloads, frame
//! counts, and per-sample timing).
//!
//! Pipeline: announce the tracks → assign a PID per elementary stream and a
//! `stream_type` per codec → emit a PAT (PID 0) + one PMT → for each sample,
//! build a PES packet (PTS always; DTS when it differs) whose payload is the
//! access unit (video: length-prefixed NAL → Annex B, prepending in-band
//! SPS/PPS/AUD only when the sample lacks them; audio: the raw frame re-wrapped
//! in ADTS) → packetise the PES into 188-byte TS packets, carrying the PCR on
//! the video (first) PID via the adaptation field. Packets are interleaved by
//! DTS across streams.
//!
//! # Spec
//!
//! - **TS packet + adaptation field**: ITU-T H.222.0 (= ISO/IEC 13818-1) §2.4.3
//!   (`private/specs-verified/mpeg/transmux/codec/ts-demux-13818-1.md`) — 4-byte header, `adaptation_field()`
//!   carrying `PCR` (§2.4.3.5) and stuffing (§2.4.3.4).
//! - **PES header**: ISO/IEC 13818-1 §2.4.3.6 / §2.4.3.7 — `packet_start_code`
//!   `00 00 01`, `stream_id`, `PES_packet_length`, PTS/DTS (33-bit @ 90 kHz).
//! - **PAT / PMT program-specific information**: ISO/IEC 13818-1 §2.4.4.4 /
//!   §2.4.4.9 — long-form sections with a trailing `CRC_32`
//!   ([`broadcast_common::crc32_mpeg2`]).
//! - **stream_type → codec**: ISO/IEC 13818-1 Table 2-34 + ETSI TS 101 154 §G
//!   (AC-3 / E-AC-3 / DTS user-private assignments) — mirrors [`StreamingTsDemux`](crate::StreamingTsDemux).
//! - **Timeline discontinuity** ([`MuxInput::Discontinuity`]): the adaptation
//!   field's `discontinuity_indicator` (§2.4.3.5, flags-byte bit 7 read on the
//!   rendered page in
//!   `private/specs-verified/dvb/dvb-si/tables/iso_13818_1/adaptation-field-semantics.md`)
//!   rides the next packet of each affected elementary PID — the packet
//!   carrying the new time base's first `PCR` on the PCR PID — and is added by
//!   giving that packet an adaptation field when it has none. PSI packets are
//!   never marked, and the continuity counters keep counting (§2.4.3.3): the
//!   indicator is what tells a decoder the break is intended.
//!
//! # ES_info descriptor passthrough policy (issue #775)
//!
//! Every track's inherited PMT `ES_info` descriptor-loop bytes
//! ([`TrackSpec::es_info_descriptors`]; a [`CodecConfig::Data`] track's come
//! from its [`DataIdentity::Ts`] identity, so a mapped identity's descriptors
//! reach the PMT)
//! are carried into the re-muxed PMT, not only an opaque
//! [`CodecConfig::Data`] track's — a track loses no information just because
//! this crate understood its codec. The policy is a **deny-list, not an
//! allow-list**: an allow-list would silently drop an unknown-but-valid
//! descriptor (a broadcaster's private or newly-registered tag), which is
//! exactly the bug this fixes.
//!
//! - **Denied: `CA_descriptor`** (ISO/IEC 13818-1 §2.6.16, tag `0x09`).
//!   `CA_descriptor` signals that the elementary stream is scrambled and
//!   names the `CA_PID`/`CA_system_ID` carrying its ECMs. This muxer never
//!   encrypts its output; copying an inherited `CA_descriptor` forward would
//!   falsely advertise the cleartext re-mux as scrambled, pointing at a
//!   `CA_PID` that does not exist in the new PMT — a decoder or DVB
//!   conformance probe reading it would wrongly conclude the stream needs a
//!   CA module to decrypt.
//! - **Everything else passes through**, preserving the inherited
//!   descriptors' source order.
//! - **De-duplicated against this muxer's own synthesised descriptors** (e.g.
//!   the `MPEG-H_3dAudio_descriptor` built from the typed
//!   `mpegh3daProfileLevelIndication`, issue #579): if an inherited
//!   descriptor's tag matches one this muxer already synthesises, the
//!   inherited copy is dropped and the synthesised one (grounded in the
//!   current [`CodecConfig`]) is kept — emitting both would yield a
//!   malformed `ES_info` loop with contradictory signalling under one tag.
//! - The merged loop is rejected with a typed error
//!   ([`Error::BufferCapExceeded`]) rather than silently truncated if it
//!   would exceed the 10-bit `ES_info_length` field's 1023-byte maximum
//!   (§2.4.4.9) — a truncated descriptor loop is a malformed PMT.

use alloc::collections::VecDeque;
use alloc::vec::Vec;
use broadcast_core::error::InvalidValue;
use core::time::Duration;
use mpeg_ts::pid::Pid;

use broadcast_common::clock33::Clock33;
#[cfg(test)]
use broadcast_common::crc32_mpeg2;
use broadcast_core::Serialize;
use broadcast_core::damage::{Damage, DamageKind, DamageLocation, Severity};
use broadcast_core::range::ByteRange;
use broadcast_core::stage::{Instant, Stage};
use broadcast_core::timescale::{Rounding, Timescale, rescale_i64, rescale_u64};
use mpeg_pes::{Dts, PesHeader, PesPacket, Pts, StreamId};
use mpeg_ts::mux::SectionPacketiser;
use mpeg_ts::ts::{
    AdaptationField, AdaptationFieldControl, CC_MASK, ContinuityCounter, Pcr, ScramblingControl,
    TS_PACKET_SIZE, TsHeader,
};

#[cfg(test)]
use crate::collect::Collected as Media;
use crate::error::{Error, Result};
use crate::ir::DeclaredComponent;
use crate::mux_stage::{MuxInput, MuxOutput};
use crate::pipeline::{CodecConfig, DataCarriage, DataIdentity, Sample, TrackSpec};
use broadcast_bitstream::aac_asc::{ADTS_HEADER_SIZE, AudioSpecificConfig};
use broadcast_bitstream::annexb::{
    NAL_LENGTH_SIZE, iter_length_prefixed_nals, length_prefixed_to_annexb,
};
use broadcast_bitstream::codec_config_ext::EsdsBoxCodecInfo;
use broadcast_bitstream::nal::{AVC_NAL_SPS, NAL_TYPE_MASK, NalCodec, nal_unit_type};
use broadcast_core::ids::TrackId;
use isobmff::mp4esds::{EsdsBox, OTI_MPEG1_AUDIO, OTI_MPEG2_AUDIO};
use isobmff::nalu_types::HEVC_SPS_NUT;
use mpeg_ts::descriptor_loop::RawDescriptorLoop;

// ── PID / PSI constants (ISO/IEC 13818-1 §2.4.4) ────────────────────────────

/// PID carrying the Program Association Table (§2.4.4.4).
const PAT_PID: Pid = Pid::from_const(0x0000);
/// Lowest PID outside the reserved system range `0x0000..=0x000F`
/// (ISO/IEC 13818-1 §2.4.4.9 Table 2-31: elementary PIDs start at `0x0010`).
const RESERVED_PID_MAX: u16 = 0x000F;
/// PID chosen for the single Program Map Table this muxer emits.
const PMT_PID: Pid = Pid::from_const(0x1000);
/// Null-packet padding PID (ISO/IEC 13818-1 §2.4.3.3): never an ES PID.
const NULL_PID: Pid = Pid::from_const(0x1FFF);
/// First elementary-stream PID; each subsequent ES gets the next value.
const ES_PID_BASE: Pid = Pid::from_const(0x0100);
/// `program_number` assigned to the single program.
const PROGRAM_NUMBER: u16 = 1;
/// `table_id` of a PAT section (§2.4.4.4, Table 2-31).
#[cfg(test)]
const TABLE_ID_PAT: u8 = 0x00;
/// `table_id` of a PMT section (§2.4.4.9, Table 2-31).
#[cfg(test)]
const TABLE_ID_PMT: u8 = 0x02;
/// Mask for the low 4 bits of the 12-bit `section_length` high byte.
#[cfg(test)]
const SECTION_LENGTH_HI_MASK: u8 = 0x0F;
/// `version_number` is a 5-bit field (§2.4.4.9), so it increments modulo 32.
const SECTION_VERSION_MODULUS: u8 = 32;

/// How [`TsMuxStage`] and [`StreamingTsHlsSegmenter`](crate::ts_hls::StreamingTsHlsSegmenter)
/// choose the elementary PID of a track.
///
/// The default is [`PidPolicy::Allocate`], the muxer's original numbering;
/// choose [`PidPolicy::Preserve`] with `with_pid_policy` to keep a TS source's
/// PIDs (issue #5105).
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PidPolicy {
    /// Number the elementary PIDs from `ES_PID_BASE` in announce order.
    Allocate,
    /// Use `TrackSpec::source_pid` when it is usable; allocate otherwise.
    ///
    /// Sound when the source PIDs are distinct per live track, as a faithful
    /// TS source's are. Two live tracks naming one `source_pid` is handled —
    /// the second is allocated a PID and reported through `take_damage` — but
    /// this policy does weaken one guarantee [`PidPolicy::Allocate`] keeps:
    /// under `Allocate` a retired track's PID is never given to another
    /// stream, because a receiver keys its decoder on the PID and the PID's
    /// `continuity_counter` belongs to one stream (ISO/IEC 13818-1 §2.4.3.3).
    /// Under `Preserve` a track that names a retired track's `source_pid`
    /// takes that PID, so tracks built by cloning one demuxed `TrackSpec`
    /// (same `source_pid`, different `TrackId`) can hand one PID to
    /// successive streams. A remux of a real source does not hit this: there
    /// the PID reuse is the source's own, and reproducing it is the point.
    Preserve,
}

impl PidPolicy {
    /// The short label.
    pub fn name(&self) -> &'static str {
        match self {
            PidPolicy::Allocate => "allocate",
            PidPolicy::Preserve => "preserve",
        }
    }
}

broadcast_core::impl_spec_display!(PidPolicy);
// ── stream_type → codec (ISO/IEC 13818-1 Table 2-34 + ETSI TS 101 154) ──────

/// MPEG-2 video (ITU-T H.262 / ISO/IEC 13818-2) — ISO/IEC 13818-1 Table 2-34
/// (issue #627).
const STREAM_TYPE_MPEG2_VIDEO: u8 = 0x02;
/// MPEG-1 audio (ISO/IEC 11172-3) — ISO/IEC 13818-1 Table 2-34 (issue #627).
const STREAM_TYPE_MPEG1_AUDIO: u8 = 0x03;
/// MPEG-2 audio (ISO/IEC 13818-3, LSF) — ISO/IEC 13818-1 Table 2-34 (issue
/// #627).
const STREAM_TYPE_MPEG2_AUDIO: u8 = 0x04;
/// PES packets containing private data — ISO/IEC 13818-1 Table 2-34; the
/// recommended `stream_type` of AC-4 in DVB (ETSI TS 101 154 V2.10.1 §4.1.6.1,
/// `private/specs-md/etsi_ts_101_154_v02.10.01_av_coding_in_dvb.md`).
const STREAM_TYPE_PES_PRIVATE: u8 = 0x06;
/// ISO/IEC 13818-7 AAC in ADTS — ISO/IEC 13818-1 Table 2-34.
const STREAM_TYPE_AAC_ADTS: u8 = 0x0F;
/// AVC (H.264) video — ISO/IEC 13818-1 Table 2-34.
const STREAM_TYPE_AVC: u8 = 0x1B;
/// HEVC (H.265) video — ISO/IEC 13818-1 Table 2-34 (issue #627).
const STREAM_TYPE_HEVC: u8 = 0x24;
/// MPEG-H 3D Audio main stream (MHAS) — ISO/IEC 13818-1 Table 2-34 / ETSI
/// TS 101 154 §6.8 (issue #579).
const STREAM_TYPE_MPEGH: u8 = 0x2D;
/// VVC video stream or VVC temporal video sub-bitstream — ISO/IEC 13818-1
/// Table 2-34, clause 2.23.1 (`private/specs-md/itu_t_h222_0_202308_mpeg2_systems.md`).
const STREAM_TYPE_VVC: u8 = 0x33;
/// AC-3 (ATSC/DVB user-private) — ETSI TS 101 154 §G.
const STREAM_TYPE_AC3: u8 = 0x81;
/// DTS (canonical DVB assignment, user-private) — ETSI TS 101 154 §G.
const STREAM_TYPE_DTS: u8 = 0x82;
/// E-AC-3 (user-private) — ETSI TS 101 154 §G.
const STREAM_TYPE_EAC3: u8 = 0x87;

/// `CA_descriptor` tag (ISO/IEC 13818-1 §2.6.16) — denied from ES_info
/// passthrough (issue #775, see the module doc's policy section): it names a
/// `CA_PID` scrambling the elementary stream, which this cleartext-output
/// muxer never has, so copying it forward would falsely signal the re-muxed
/// stream as scrambled.
const DESCRIPTOR_TAG_CA: u8 = 0x09;

// ── MPEG-H_3dAudio_descriptor (ISO/IEC 13818-1 §2.6.106, Table 2-121) ───────
//
// Syntax transcribed (verified on the rendered page, H.222.0 08/2023 PDF p.156)
// in `private/specs-verified/mpeg/transmux/codec/mpegh-3daudio-descriptor-h222.md`. The wire form is
// built by `dvb-si`'s typed `MpegH3dAudio` inside an `Mpeg2ExtensionDescriptor`
// (tag 0x3F, `extension_descriptor_tag` 0x08), not by hand-assembled bytes.

/// `extension_descriptor` tag (ISO/IEC 13818-1 Table 2-45) — the umbrella
/// descriptor under which post-2013 additions, including MPEG-H signalling,
/// register a second-level `extension_descriptor_tag`.
const DESCRIPTOR_TAG_EXTENSION: u8 = 0x3F;

/// Widest value of the 6-bit `referenceChannelLayout` field (Table 2-121).
const MPEGH_REFERENCE_CHANNEL_LAYOUT_MAX: u8 = 0x3F;
/// `referenceChannelLayout` written when the `mhaC` value does not fit the
/// 6-bit field: `0`, the "unspecified/not derived" marker (also what
/// `ts_demux` records for a TS-sourced track).
const MPEGH_REFERENCE_CHANNEL_LAYOUT_FALLBACK: u8 = 0;

/// Build the `MPEG-H_3dAudio_descriptor` ES_info entry (issue #579) from the
/// `mhaC` fields transmux holds: `mpegh3daProfileLevelIndication` and
/// `referenceChannelLayout` (6 bits in Table 2-121). An `mhaC` value above
/// `0x3F` cannot be represented and is written as `0` (unspecified) rather than
/// failing the mux or dropping the descriptor, which H.222.0 §2.6.106 requires
/// for `stream_type` 0x2D.
///
/// `interactivityEnabled` is written `0` and `compatibleProfileSetsPresent` is
/// written `1` (no `CompatibleSetIndication` list): the IR carries neither, and
/// the spec defines `0` as "no user interactivity of any kind is available".
/// The `reserved` runs are all-ones (`MpegH3dAudio::new`).
fn mpegh_3daudio_descriptor(
    profile_level_indication: u8,
    reference_channel_layout: u8,
) -> Result<Vec<u8>> {
    use broadcast_core::Serialize as _;
    use dvb_si::descriptors::mpeg2_extension::{Mpeg2ExtensionBody, Mpeg2ExtensionDescriptor};
    use dvb_si::descriptors::mpegh_3d_audio::MpegH3dAudio;

    // The `mhaC` byte is 8 bits but Table 2-121 carries 6: a wider value is
    // not a valid ISO/IEC 23001-8 ChannelConfiguration code point. The
    // descriptor SHALL be present for stream_type 0x2D (H.222.0 §2.6.106), so
    // neither omitting it nor failing the whole mux is acceptable; fall back
    // to the "unspecified" marker 0 (the same one the demuxer writes) instead.
    let reference_channel_layout = if reference_channel_layout > MPEGH_REFERENCE_CHANNEL_LAYOUT_MAX
    {
        MPEGH_REFERENCE_CHANNEL_LAYOUT_FALLBACK
    } else {
        reference_channel_layout
    };
    let body = MpegH3dAudio::new(
        profile_level_indication,
        false,
        None,
        reference_channel_layout,
    );
    Mpeg2ExtensionDescriptor::new(Mpeg2ExtensionBody::MpegH3dAudio(body))
        .try_to_bytes()
        .map_err(|_| Error::InvalidInput("MPEG-H_3dAudio_descriptor does not encode"))
}

// ── VVC_video_descriptor (H.222.0 §2.6.129–2.6.130, Table 2-133) ───────────

/// `vui_*_source_flag` value that §2.6.130 reads as "unknown, unspecified or
/// external" (the H.274 inferred value when the SPS carries no VUI payload).
const VVC_SOURCE_FLAG_UNKNOWN: bool = false;
/// `HDR_WCG_idc` "no indication" (Table 2-134 value 3).
const VVC_HDR_WCG_NONE: dvb_si::descriptors::hdr_wcg_idc::HdrWcgIdc =
    dvb_si::descriptors::hdr_wcg_idc::HdrWcgIdc::NoIndication;
/// `video_properties_tag` "not specified or unknown" (Tables 2-135…2-138 row 0).
const VVC_VIDEO_PROPERTIES_UNKNOWN: u8 = 0;
/// `video_properties_tag` "BT709_YCC" — HDR_WCG_idc 0 (SDR), Table 2-135 row 1.
const VVC_VPT_SDR_BT709_YCC: u8 = 1;
/// `video_properties_tag` "BT709_RGB" — Table 2-135 row 2 (`matrix 0`).
const VVC_VPT_SDR_BT709_RGB: u8 = 2;
/// `video_properties_tag` "BT2020_YCC_NCL" — WCG, Table 2-136 row 1.
const VVC_VPT_WCG_BT2020_YCC: u8 = 1;
/// `video_properties_tag` "BT2100_PQ_YCC" — HDR/WCG, Table 2-137 row 1.
const VVC_VPT_HDR_PQ_YCC: u8 = 1;
/// `video_properties_tag` "BT2100_HLG_YCC" — HDR/WCG, Table 2-137 row 2.
const VVC_VPT_HDR_HLG_YCC: u8 = 2;
/// `video_properties_tag` "BT2100_PQ_ICTCP" — HDR/WCG, Table 2-137 row 3.
const VVC_VPT_HDR_PQ_ICTCP: u8 = 3;
/// `video_properties_tag` "FRP3D65_YCC" — WCG, Table 2-136 row 4.
const VVC_VPT_WCG_FRP3D65_YCC: u8 = 4;
/// `HDR_WCG_idc` 2 requires `sps_bitdepth_minus8 >= 2` (§2.6.130).
const VVC_HDR_MIN_BIT_DEPTH_MINUS8: u8 = 2;

/// Colour-description CICP codes `video_properties_tag` tables are keyed on
/// (H.273): BT.709 primaries, BT.2020 primaries, BT.2100 PQ and HLG transfer,
/// identity matrix, BT.709 / BT.2020 NCL matrix, P3D65 primaries, BT.2020
/// transfer.
const VVC_PRIMARIES_BT709: u8 = 1;
const VVC_PRIMARIES_BT2020: u8 = 9;
const VVC_PRIMARIES_P3D65: u8 = 12;
const VVC_TRANSFER_BT709: u8 = 1;
const VVC_TRANSFER_BT2020_10: u8 = 14;
const VVC_TRANSFER_PQ: u8 = 16;
const VVC_TRANSFER_HLG: u8 = 18;
const VVC_MATRIX_IDENTITY: u8 = 0;
const VVC_MATRIX_BT709: u8 = 1;
/// BT.601-7 525 matrix (H.273 Table 4), the `FRP3D65_YCC` WCG tag row.
const VVC_MATRIX_BT601_525: u8 = 6;
const VVC_MATRIX_BT2020_NCL: u8 = 9;
const VVC_MATRIX_ICTCP: u8 = 14;

/// Derive `HDR_WCG_idc` and `video_properties_tag` from the SPS colour
/// description per H.222.0 §2.6.130 Table 2-134 and the four tag tables
/// 2-135…2-138. Without a colour description or for an unlisted combination,
/// value 3 ("no indication") and tag 0 ("not specified or unknown").
fn vvc_hdr_wcg_and_video_properties(
    colour: Option<&broadcast_bitstream::sps::VvcColourDescription>,
    bit_depth_minus8: Option<u8>,
) -> (dvb_si::descriptors::hdr_wcg_idc::HdrWcgIdc, u8) {
    use dvb_si::descriptors::hdr_wcg_idc::HdrWcgIdc;
    let Some(c) = colour else {
        return (HdrWcgIdc::NoIndication, VVC_VIDEO_PROPERTIES_UNKNOWN);
    };
    let (p, t, m) = (
        c.colour_primaries(),
        c.transfer_characteristics(),
        c.matrix_coeffs(),
    );
    let hdr_ok = bit_depth_minus8.unwrap_or(0) >= VVC_HDR_MIN_BIT_DEPTH_MINUS8;
    if p == VVC_PRIMARIES_BT2020 && hdr_ok && (t == VVC_TRANSFER_PQ || t == VVC_TRANSFER_HLG) {
        let tag = match (t, m) {
            (VVC_TRANSFER_PQ, VVC_MATRIX_BT2020_NCL) => VVC_VPT_HDR_PQ_YCC,
            (VVC_TRANSFER_HLG, VVC_MATRIX_BT2020_NCL) => VVC_VPT_HDR_HLG_YCC,
            (VVC_TRANSFER_PQ, VVC_MATRIX_ICTCP) => VVC_VPT_HDR_PQ_ICTCP,
            (VVC_TRANSFER_PQ, VVC_MATRIX_IDENTITY) => 4,
            (VVC_TRANSFER_HLG, VVC_MATRIX_IDENTITY) => 5,
            _ => 0,
        };
        return (HdrWcgIdc::HdrAndWcg, tag);
    }
    if p == VVC_PRIMARIES_BT2020 && t == VVC_TRANSFER_BT2020_10 {
        let tag = match m {
            VVC_MATRIX_BT2020_NCL => VVC_VPT_WCG_BT2020_YCC,
            VVC_MATRIX_IDENTITY => 2,
            _ => 0,
        };
        return (HdrWcgIdc::WcgOnly, tag);
    }
    if p == VVC_PRIMARIES_P3D65 && t == VVC_TRANSFER_BT709 && m == VVC_MATRIX_BT601_525 {
        return (HdrWcgIdc::WcgOnly, VVC_VPT_WCG_FRP3D65_YCC);
    }
    if p == VVC_PRIMARIES_BT709 && t == VVC_TRANSFER_BT709 {
        let tag = match m {
            VVC_MATRIX_BT709 => VVC_VPT_SDR_BT709_YCC,
            VVC_MATRIX_IDENTITY => VVC_VPT_SDR_BT709_RGB,
            _ => 0,
        };
        return (HdrWcgIdc::Sdr, tag);
    }
    if p == VVC_PRIMARIES_BT709 && t == VVC_TRANSFER_BT709 && m == VVC_MATRIX_BT709 {
        return (HdrWcgIdc::Sdr, VVC_VPT_SDR_BT709_YCC);
    }
    let _ = (VVC_SOURCE_FLAG_UNKNOWN, VVC_HDR_WCG_NONE);
    (HdrWcgIdc::NoIndication, VVC_VIDEO_PROPERTIES_UNKNOWN)
}

/// Build the `VVC_video_descriptor` ES_info entry (H.222.0 §2.6.129, Table
/// 2-133) for a VVC track, derived from the SPS as §2.6.130 requires:
/// profile/tier/sub-profiles/level from `profile_tier_level()`; the three
/// source/constraint flags from the VUI payload (`vui_*_source_flag`, and 0 —
/// "unknown" — when the SPS carries no VUI); `frame_only_constraint_flag`
/// from `ptl_frame_only_constraint_flag`; `HDR_WCG_idc` and
/// `video_properties_tag` from the VUI colour description (Tables 2-134…2-138,
/// 3/0 when absent). `temporal_layer_subset_flag` is 0 (a full stream, not a
/// temporal sub-bitstream), the still/24-hour flags 0.
///
/// ETSI TS 101 154 V2.10.1 §4.1.8.33 requires the descriptor in the PMT for
/// `stream_type` 0x33. `None` when the SPS does not decode (nothing to derive
/// from).
pub(super) fn vvc_video_descriptor(
    config: &isobmff::vvc_config::VvcDecoderConfigurationRecord,
) -> Option<Vec<u8>> {
    use broadcast_core::Serialize as _;
    use dvb_si::descriptors::vvc_video::VvcVideoDescriptor;
    let sps = config.sps()?;
    let info = broadcast_bitstream::sps::decode_vvc_sps(sps).ok()?;
    let ptl = info.ptl()?;
    let (hdr_wcg_idc, video_properties_tag) = vvc_hdr_wcg_and_video_properties(
        info.colour_description().as_ref(),
        info.bit_depth_minus8(),
    );
    let mut descriptor = VvcVideoDescriptor::new(
        ptl.general_profile_idc(),
        ptl.general_tier_flag(),
        ptl.general_level_idc(),
        hdr_wcg_idc,
        video_properties_tag,
    );
    descriptor.sub_profile_idcs = ptl.general_sub_profile_idc().to_vec();
    descriptor.progressive_source_flag = info.vui_progressive_source_flag().unwrap_or(false);
    descriptor.interlaced_source_flag = info.vui_interlaced_source_flag().unwrap_or(false);
    descriptor.non_packed_constraint_flag = info.vui_non_packed_constraint_flag().unwrap_or(false);
    descriptor.frame_only_constraint_flag = ptl.ptl_frame_only_constraint_flag();
    descriptor.still_present_flag = false;
    descriptor.picture_24hr_present_flag = false;
    descriptor.temporal_layer_subset = None;
    descriptor.try_to_bytes().ok()
}

// ── PES / stream_id constants (ISO/IEC 13818-1 §2.4.3.6, Table 2-22) ────────

/// Base `stream_id` for video elementary streams (`1110 xxxx`, 0xE0–0xEF).
const STREAM_ID_VIDEO_BASE: u8 = 0xE0;
/// Exclusive upper bound of the video `stream_id` family: `0xEF + 1`
/// (Table 2-22), so at most [`MAX_VIDEO_STREAMS`] video ES can be numbered.
const STREAM_ID_VIDEO_LIMIT: u8 = 0xF0;
/// Base `stream_id` for audio elementary streams (`110x xxxx`, 0xC0–0xDF).
const STREAM_ID_AUDIO_BASE: u8 = 0xC0;
/// Exclusive upper bound of the audio `stream_id` family: `0xDF + 1`
/// (Table 2-22), so at most [`MAX_AUDIO_STREAMS`] audio ES can be numbered.
const STREAM_ID_AUDIO_LIMIT: u8 = 0xE0;
/// Most video elementary streams one program may carry (`0xE0..0xEF`).
const MAX_VIDEO_STREAMS: u8 = STREAM_ID_VIDEO_LIMIT - STREAM_ID_VIDEO_BASE;
/// Most audio elementary streams one program may carry (`0xC0..0xDF`).
const MAX_AUDIO_STREAMS: u8 = STREAM_ID_AUDIO_LIMIT - STREAM_ID_AUDIO_BASE;
/// `private_stream_1` — the default `stream_id` for a PES-carried opaque
/// [`CodecConfig::Data`] elementary stream (issue #576), Table 2-22.
const STREAM_ID_PRIVATE_1: u8 = 0xBD;
// ── H.264 NAL constants (ISO/IEC 14496-10 Table 7-1) ────────────────────────

/// `nal_unit_type` for an Access Unit Delimiter.
const H264_NAL_AUD: u8 = 9;
/// AVC AUD NAL header byte: `forbidden_zero_bit`(1)=0 + `nal_ref_idc`(2)=0 +
/// `nal_unit_type`(5)=9 (H.264 §7.3.2.4 / Table 7-1 — Table 7-1 gives the AUD
/// the *category* 6, not `nal_ref_idc` 6: `nal_ref_idc` is a 2-bit field, and an
/// access unit delimiter is `non-VCL`, so it is 0).
const H264_NAL_AUD_BYTE: u8 = 0x09;
/// AVC AUD `primary_pic_type` = 7, which Table 7-5 ("Meaning of
/// `primary_pic_type`") defines as "slice_type values 0..9 may be present" —
/// i.e. a picture of any type. The byte is `primary_pic_type`(3 bits, `111`)
/// followed by `rbsp_trailing_bits` (`1` then zero-padding).
const H264_AUD_PRIMARY_PIC_TYPE: u8 = 0xF0;
/// The complete AVC AUD NAL unit this muxer prepends (H.264 §7.3.2.4).
const AVC_AUD_NAL: [u8; 2] = [H264_NAL_AUD_BYTE, H264_AUD_PRIMARY_PIC_TYPE];

// ── H.265/HEVC NAL constants (ITU-T H.265 Table 7-1) — issue #627 ───────────

/// H.265 `nal_unit_type` for VPS (`VPS_NUT`) — Table 7-1 (type 32).
const HEVC_NAL_VPS: u8 = 32;
/// H.265 `nal_unit_type` for PPS (`PPS_NUT`) — Table 7-1 (type 34).
const HEVC_NAL_PPS: u8 = 34;
/// H.265 `nal_unit_type` for an Access Unit Delimiter (`AUD_NUT`) — Table 7-1
/// (type 35).
const HEVC_NAL_AUD: u8 = 35;
/// HEVC AUD NAL header bytes 1-2: `forbidden_zero_bit`(1)=0,
/// `nal_unit_type`(6)=35, `nuh_layer_id`(6)=0, `nuh_temporal_id_plus1`(3)=1,
/// i.e. `0x46 0x01` (H.265 §7.3.1.2 / Table 7-1).
const HEVC_AUD_FIRST_BYTE: u8 = 0x46;
/// See [`HEVC_AUD_FIRST_BYTE`].
const HEVC_AUD_SECOND_BYTE: u8 = 0x01;
/// HEVC AUD `pic_type` = 2, which Table 7-2 ("Interpretation of `pic_type`")
/// defines as "B, P, I may be present" — every slice type, so the delimiter is
/// valid for any access unit. Followed by `rbsp_trailing_bits` (`1` then
/// zero-padding).
const HEVC_AUD_PIC_TYPE: u8 = 0x50;
/// The complete HEVC AUD NAL unit this muxer prepends (H.265 §7.4.2.4).
const HEVC_AUD_NAL: [u8; 3] = [HEVC_AUD_FIRST_BYTE, HEVC_AUD_SECOND_BYTE, HEVC_AUD_PIC_TYPE];

// ── H.266/VVC NAL constants (ITU-T H.266 (V4) Table 5, §7.3.2.x) ────────────

/// `OPI_NUT` — operating point information (type 12).
const VVC_NAL_OPI: u8 = 12;
/// `PPS_NUT` — picture parameter set (type 16); the last parameter set that
/// precedes the slices of an access unit.
const VVC_NAL_PPS: u8 = 16;
/// `SPS_NUT` — sequence parameter set (type 15).
const VVC_NAL_SPS: u8 = 15;
/// `AUD_NUT` — access unit delimiter (type 20).
const VVC_NAL_AUD: u8 = 20;
/// Highest VCL `nal_unit_type` (`RSV_IRAP_11`); types above it are non-VCL.
const VVC_NAL_VCL_MAX: u8 = 11;
/// `IDR_W_RADL` — first of the IRAP/GDR picture types (type 7).
const VVC_NAL_IRAP_GDR_MIN: u8 = 7;
/// `GDR_NUT` — last of the IRAP/GDR picture types (type 10).
const VVC_NAL_IRAP_GDR_MAX: u8 = 10;
/// VVC AUD header byte 1: `forbidden_zero_bit`(1), `nuh_reserved_zero_bit`(1)
/// and `nuh_layer_id`(6), all 0.
const VVC_AUD_FIRST_BYTE: u8 = 0x00;
/// Shift of `nal_unit_type` within VVC NAL header byte 2.
const VVC_NAL_TYPE_SHIFT: u8 = 3;
/// `nuh_temporal_id_plus1` of the AUD this muxer writes: TemporalId 0.
const VVC_AUD_TEMPORAL_ID_PLUS1: u8 = 1;
/// VVC AUD header byte 2.
const VVC_AUD_SECOND_BYTE: u8 = (VVC_NAL_AUD << VVC_NAL_TYPE_SHIFT) | VVC_AUD_TEMPORAL_ID_PLUS1;
/// `rbsp_trailing_bits` after the 4-bit AUD payload: the stop bit then zeros.
const VVC_AUD_TRAILING: u8 = 0x08;
/// Shift of `aud_irap_or_gdr_flag` in the AUD payload byte.
const VVC_AUD_FLAG_SHIFT: u8 = 7;
/// Shift of `aud_pic_type` in the AUD payload byte.
const VVC_AUD_PIC_TYPE_SHIFT: u8 = 4;
/// `aud_pic_type` 2: B, P and I slices may be present (Table 7).
const VVC_AUD_PIC_TYPE_ANY: u8 = 2;
/// `aud_pic_type` 0: I slices only (Table 7) — what an IRAP/GDR AU holds.
const VVC_AUD_PIC_TYPE_I_ONLY: u8 = 0;

/// The continuity counter before `cc`: a 4-bit counter decrements modulo 16
/// (ISO/IEC 13818-1 §2.4.3.3), so an adaptation-only packet repeats the
/// PID's last counter.
const fn previous_cc(cc: u8) -> u8 {
    cc.wrapping_sub(1) & CC_MASK
}

// ── TS adaptation-field constants (ISO/IEC 13818-1 §2.4.3.4/§2.4.3.5) ───────

/// `adaptation_field_control` bit: adaptation field present.
const AF_CTRL_ADAPTATION: u8 = 0x20;
/// `adaptation_field_control` bit: payload present.
const AF_CTRL_PAYLOAD: u8 = 0x10;
/// Encoded PCR occupies 6 bytes (§2.4.3.5).
const PCR_FIELD_LEN: usize = 6;
/// Stuffing byte for unused TS/PES payload bytes (§2.4.4).
const STUFFING_BYTE: u8 = 0xFF;

/// Bytes of the fixed TS packet header before the adaptation field or payload
/// (§2.4.3.2 Table 2-4).
const TS_HEADER_LEN: usize = 4;
/// Offset of the header byte carrying `adaptation_field_control` and the
/// `continuity_counter`.
const CC_OFFSET: usize = 3;
/// Offset of `adaptation_field_length`, the first adaptation-field byte.
const AF_LENGTH_OFFSET: usize = TS_HEADER_LEN;
/// Offset of the adaptation-field flags byte.
const AF_FLAGS_OFFSET: usize = TS_HEADER_LEN + 1;

/// Offset of the PID's low byte in the TS header (§2.4.3.2).
#[cfg(feature = "hls")]
/// Stamps per gap when scanning consecutive PCR stamps (`windows(2)`).
#[cfg(feature = "hls")]
const PCR_STAMP_PAIR_LEN: usize = 2;

/// Media timescale of a Transport Stream / PES clock (90 kHz).
/// The 90 kHz MPEG-2 Systems clock, both as a `Timescale` and as the `u64`
/// scaling factor the rate arithmetic below uses.
const TS_CLOCK: Timescale = broadcast_core::timescale!(90_000);
const TS_CLOCK_HZ: u64 = 90_000;

pub(crate) const PCR_GAP_DAMAGE: &str =
    "PCR gap over the fill limit, not filled and marked discontinuous";

/// The `what` of a PCR below the last PCR already emitted (out-of-order input).
pub(crate) const PCR_BACKWARD_DAMAGE: &str = "PCR below the last PCR emitted; marked discontinuous";

fn bounded_damage(kind: DamageKind, what: &'static str, track: TrackId, ordinal: u64) -> Damage {
    Damage::new(kind, Severity::Degraded, what).with_location(
        DamageLocation::new()
            .with_track(track)
            .with_ordinal(ordinal),
    )
}

fn pcr_gap_damage(track: TrackId, breaks: u64) -> Damage {
    bounded_damage(DamageKind::LimitReached, PCR_GAP_DAMAGE, track, breaks)
}

fn pcr_backward_damage(track: TrackId, breaks: u64) -> Damage {
    bounded_damage(
        DamageKind::TimelineRepaired,
        PCR_BACKWARD_DAMAGE,
        track,
        breaks,
    )
}

pub(crate) const CLAMPED_SAMPLE_DAMAGE: &str =
    "sample decode time before the stream origin, stamped at the origin";

/// The `what` of a per-track break whose track restarted below the stream
/// origin: the stream was re-anchored there, as at a full-stream break.
pub(crate) const REANCHORED_DAMAGE: &str =
    "per-track break below the stream origin; the stream re-anchored there";

/// The stream's position `fed` on the PCR timeline (the latest fed key), in
/// `timescale`: where a sample with no timing at all is stamped, so its PTS
/// lies beside the clock rather than back at the origin. Rounded up, so on
/// a timescale coarser than the clock the stamp, and the ordering key taken
/// from it, never fall below `fed` (nor below a seam PCR keyed there).
fn running_time(fed: Option<u64>, timescale: Timescale) -> i64 {
    let fed = i64::try_from(fed.unwrap_or(0)).unwrap_or(i64::MAX);
    rescale_i64(fed, TS_CLOCK, timescale, Rounding::Ceil)
}

fn reanchored_damage(track: TrackId, breaks: u64) -> Damage {
    bounded_damage(
        DamageKind::TimelineRepaired,
        REANCHORED_DAMAGE,
        track,
        breaks,
    )
}

fn clamped_damage(track: TrackId, samples: u64) -> Damage {
    bounded_damage(
        DamageKind::TimelineRepaired,
        CLAMPED_SAMPLE_DAMAGE,
        track,
        samples,
    )
}

pub(crate) const ES_INFO_DAMAGE: &str =
    "PMT ES_info inherited descriptor loop ended mid-descriptor, tail dropped";

/// The `what` of a `PidPolicy::Preserve` track whose `source_pid` could not
/// be kept (reserved, the muxer's own PSI PID, null, or already held by a
/// live track): the track was given an allocated PID instead.
pub const PID_NOT_PRESERVED_DAMAGE: &str =
    "source_pid could not be preserved; allocated an elementary PID instead";

fn pid_not_preserved_damage(track: TrackId) -> Damage {
    Damage::new(
        DamageKind::MetadataSkipped,
        Severity::Degraded,
        PID_NOT_PRESERVED_DAMAGE,
    )
    .with_location(DamageLocation::new().with_track(track))
}

fn es_info_damage(track: TrackId, dropped: DroppedDescriptor) -> Damage {
    let offset = u64::try_from(dropped.offset).unwrap_or_default();
    let len = u64::try_from(dropped.len).unwrap_or_default();
    Damage::new(
        DamageKind::MetadataSkipped,
        Severity::Informational,
        ES_INFO_DAMAGE,
    )
    .with_location(
        DamageLocation::new()
            .with_byte_range(ByteRange::new(offset, len))
            .with_track(track),
    )
}

/// The PCR fill limit on the 90 kHz clock, floored at the maximum PCR
/// interval: a gap that needs no fill is never over the limit.
fn fill_limit_ticks(limit: Duration) -> u64 {
    psi_interval_ticks(limit).max(MAX_PCR_INTERVAL_TICKS)
}

/// A PAT/PMT repetition interval in 90 kHz clock ticks, rounded down; a span
/// past the 90 kHz range's whole seconds saturates.
fn psi_interval_ticks(interval: Duration) -> u64 {
    rescale_u64(
        u64::try_from(interval.as_micros()).unwrap_or(u64::MAX),
        Timescale::MICROS,
        TS_CLOCK,
        Rounding::Floor,
    )
}
/// 33-bit PTS/DTS modulus (90 kHz clock, §2.4.3.7) — alias of
/// [`broadcast_common::clock33::WRAP_33BIT`], the shared owner.
const TS_TIMESTAMP_MOD: u64 = broadcast_common::clock33::WRAP_33BIT;
/// PCR lead time ahead of the first DTS, ~100 ms of 90 kHz ticks — keeps the PCR
/// slightly ahead of the earliest presentation so a decoder's STC is primed.
const PCR_LEAD_TICKS: u64 = 9_000;
/// 90 kHz ticks, beyond one tick of the coarsest track timescale, that a seam
/// PCR keeping the stream origin stands ahead of the sample that opens it:
/// one for the floor of the origin re-expressed in a sample's timescale and
/// one for the nearest rounding onto the ordering clock. Two samples of one
/// instant on different timescales land at most that far apart (the source's
/// own rounding onto its timescale adds the timescale tick), so the PCR
/// precedes both. See [`TsMuxStage::seam_slack`].
const SEAM_ROUNDING_TICKS: u64 = 2;

/// Elementary-stream class recovered from a track's [`CodecConfig`], selecting
/// the `stream_type`, PES `stream_id` family, and per-sample payload framing.
/// Data-carrying dispatch discriminant (not a spec label enum).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EsKind {
    /// H.264/AVC video.
    Avc,
    /// H.265/HEVC video (issue #627).
    Hevc,
    /// H.266/VVC video (stream_type 0x33), an Annex B byte stream with an AUD per access unit.
    Vvc,
    /// MPEG-2 video / H.262 (issue #627).
    Mpeg2Video,
    /// AAC audio (re-wrapped in ADTS).
    Aac,
    /// MPEG-1/2 audio, Layers I/II/III, passed through verbatim (issue #627).
    MpegAudio {
        /// Whether the source `esds` carries the MPEG-2 (LSF) `objectTypeIndication`
        /// (`0x69`) rather than MPEG-1 (`0x6B`) — selects `stream_type` 0x04 vs
        /// 0x03 (ISO/IEC 13818-1 Table 2-34).
        is_mpeg2: bool,
    },
    /// AC-3 audio.
    Ac3,
    /// E-AC-3 audio.
    Eac3,
    /// DTS audio (core substream, passed through verbatim).
    Dts,
    /// MPEG-H 3D Audio (MHAS, passed through verbatim) — issue #579.
    MpegH,
    /// AC-4 audio in AC-4 sync frames on `private_stream_1` (stream_type 0x06 + AC-4 descriptor).
    Ac4,
    /// Opaque data (issue #576): the preserved PMT `stream_type` +
    /// [`DataCarriage`] of a [`CodecConfig::Data`] track.
    Data {
        /// PMT `stream_type` (ISO/IEC 13818-1 Table 2-34), carried verbatim.
        stream_type: u8,
        /// PES- or section-carried — selects how samples are re-emitted.
        carriage: DataCarriage,
    },
}

impl EsKind {
    /// The PMT `stream_type` for this elementary stream.
    fn stream_type(self) -> u8 {
        match self {
            EsKind::Avc => STREAM_TYPE_AVC,
            EsKind::Hevc => STREAM_TYPE_HEVC,
            EsKind::Vvc => STREAM_TYPE_VVC,
            EsKind::Ac4 => STREAM_TYPE_PES_PRIVATE,
            EsKind::Mpeg2Video => STREAM_TYPE_MPEG2_VIDEO,
            EsKind::Aac => STREAM_TYPE_AAC_ADTS,
            EsKind::MpegAudio { is_mpeg2: true } => STREAM_TYPE_MPEG2_AUDIO,
            EsKind::MpegAudio { is_mpeg2: false } => STREAM_TYPE_MPEG1_AUDIO,
            EsKind::Ac3 => STREAM_TYPE_AC3,
            EsKind::Eac3 => STREAM_TYPE_EAC3,
            EsKind::Dts => STREAM_TYPE_DTS,
            EsKind::MpegH => STREAM_TYPE_MPEGH,
            EsKind::Data { stream_type, .. } => stream_type,
        }
    }

    /// Whether this is a video stream (drives PES `stream_id` family + PCR PID).
    fn is_video(self) -> bool {
        matches!(
            self,
            EsKind::Avc | EsKind::Hevc | EsKind::Vvc | EsKind::Mpeg2Video
        )
    }

    /// Whether this is a continuous, self-timed audio stream: one whose PES
    /// packets arrive densely enough to anchor the PCR (ISO/IEC 13818-1
    /// §2.4.2.2 bounds the PCR interval at 100 ms). A PES-carried opaque
    /// `Data` stream (DVB subtitles / teletext, `stream_id` `0xBD`) is *not*
    /// one — its PES packets appear only when a subtitle event does, seconds
    /// apart, so a PCR anchored to it violates the repetition bound (TR 101 290
    /// indicator 2.3).
    fn is_continuous_audio(self) -> bool {
        matches!(
            self,
            EsKind::Aac
                | EsKind::MpegAudio { .. }
                | EsKind::Ac3
                | EsKind::Eac3
                | EsKind::Dts
                | EsKind::MpegH
                | EsKind::Ac4
        )
    }

    /// Whether this elementary stream is re-emitted as PSI/private sections
    /// rather than PES (issue #576) — see [`DataCarriage::Sections`].
    fn is_section_carried(self) -> bool {
        matches!(
            self,
            EsKind::Data {
                carriage: DataCarriage::Sections,
                ..
            }
        )
    }

    /// Classify a track's [`CodecConfig`] into the elementary-stream kind the
    /// TS muxer emits it as, or `None` if the TS layer has no `stream_type`
    /// mapping for that codec (issue #627: the track is silently dropped by
    /// [`plan_elementary_streams`], not an error). Decoded codecs get their
    /// canonical `stream_type`; [`CodecConfig::Data`] carries its preserved
    /// `stream_type` + `carriage` straight through (issue #576).
    ///
    /// Not TS-carriable today: [`CodecConfig::Av1`] and [`CodecConfig::Opus`]
    /// (their transport-stream carriage is defined only by an unpublished
    /// draft), [`CodecConfig::Vp9`] (no published carriage exists) and
    /// [`CodecConfig::Flac`] (no ES framing implemented for TS),
    /// [`CodecConfig::Subtitle`] (an fMP4/CMAF-sourced `stpp`/`wvtt` track has
    /// no TS `stream_type` mapping in this crate; a DVB-subtitle/teletext PES
    /// stream is still recovered as [`CodecConfig::Data`] on the TS demux
    /// path), and [`CodecConfig::Vp8`]/[`CodecConfig::Vorbis`] (no TS
    /// `stream_type` mapping).
    fn from_config(config: &CodecConfig) -> Option<Self> {
        match config {
            CodecConfig::Avc { .. } => Some(EsKind::Avc),
            CodecConfig::Hevc { .. } => Some(EsKind::Hevc),
            CodecConfig::Mpeg2Video { .. } => Some(EsKind::Mpeg2Video),
            CodecConfig::Aac { .. } => Some(EsKind::Aac),
            CodecConfig::MpegAudio { esds, .. } => Some(EsKind::MpegAudio {
                is_mpeg2: mpeg_audio_is_mpeg2(esds),
            }),
            CodecConfig::Ac3 { .. } => Some(EsKind::Ac3),
            CodecConfig::Eac3 { .. } => Some(EsKind::Eac3),
            CodecConfig::Dts { .. } => Some(EsKind::Dts),
            CodecConfig::MpegH { .. } => Some(EsKind::MpegH),
            CodecConfig::Vvc { .. } => Some(EsKind::Vvc),
            CodecConfig::Ac4 { .. } => Some(EsKind::Ac4),
            CodecConfig::Data {
                identity:
                    DataIdentity::Ts {
                        stream_type,
                        carriage,
                        ..
                    },
            } => Some(EsKind::Data {
                stream_type: *stream_type,
                carriage: *carriage,
            }),
            _ => None,
        }
    }
}

/// Whether an MPEG-1/2 audio `esds` was recovered from an MPEG-2 (LSF) rather
/// than MPEG-1 elementary stream, from its `objectTypeIndication` — selects TS
/// `stream_type` 0x04 vs 0x03 (ISO/IEC 13818-1 Table 2-34; issue #627).
/// Defaults to MPEG-1 if the decoder-config descriptor is absent (this crate's
/// demuxers always populate it for `CodecConfig::MpegAudio`).
fn mpeg_audio_is_mpeg2(esds: &EsdsBox) -> bool {
    let oti = esds
        .es_descriptor
        .decoder_config
        .as_ref()
        .map(|dc| dc.object_type_indication.get())
        .unwrap_or(OTI_MPEG1_AUDIO);
    oti == OTI_MPEG2_AUDIO
}

/// One elementary stream to emit: its PID, `stream_id`, kind, and codec-derived
/// framing state (AAC ADTS template / AVC parameter sets).
#[derive(Debug, Clone)]
pub(crate) struct EsPlan {
    pid: Pid,
    stream_id: StreamId,
    kind: EsKind,
    /// AAC AudioSpecificConfig (for re-wrapping raw frames in ADTS), else `None`.
    asc: Option<AudioSpecificConfig>,
    /// AVC SPS + PPS NALs (from `avcC`), prepended to a keyframe access unit that
    /// lacks them so every TS video AU is independently decodable. Empty for
    /// non-AVC streams.
    avc_sps_pps: Vec<Vec<u8>>,
    /// HEVC VPS + SPS + PPS NALs (from `hvcC`, in that AU order — ITU-T H.265
    /// §7.4.2.1), prepended to a keyframe access unit that lacks an SPS so
    /// every TS video AU is independently decodable (issue #627). Empty for
    /// non-HEVC streams.
    hevc_vps_sps_pps: Vec<Vec<u8>>,
    /// VVC OPI/DCI/VPS/SPS/PPS NALs (from `vvcC`, in access-unit order,
    /// ITU-T H.266 Table 5), prepended to a keyframe access unit that lacks an
    /// SPS so every TS video AU is independently decodable. Empty for
    /// non-VVC streams.
    vvc_param_sets: Vec<Vec<u8>>,
    /// PMT ES_info descriptor-loop bytes to emit for this stream: the
    /// track's inherited descriptors
    /// ([`TrackSpec::es_info_descriptors`](crate::pipeline::TrackSpec::es_info_descriptors),
    /// or a [`CodecConfig::Data`] track's
    /// [`DataIdentity::Ts`](crate::pipeline::DataIdentity::Ts) descriptors)
    /// merged with this muxer's own synthesised descriptors (issue #576,
    /// #579), per the module doc's ES_info passthrough policy (issue #775) —
    /// `CA_descriptor` denied, everything else passed through de-duplicated
    /// against the synthesised set, source order preserved. Populated for
    /// every track kind, not only [`EsKind::Data`] — the IR carries
    /// ES_info descriptors for a recognised codec's track too.
    descriptors: Vec<u8>,
}

/// TS packet payload capacity: the 188-byte packet less its 4-byte header
/// (ISO/IEC 13818-1 §2.4.3.2).
const TS_PAYLOAD_CAPACITY: usize = TS_PACKET_SIZE - 4;
/// Extra packets budgeted per sample in the packet-count pre-size hint: the PES
/// header spill plus the stuffed final packet.
const PACKETS_PER_SAMPLE_SLACK: usize = 2;

/// A single TS packet queued for output, tagged with a monotonic (never
/// 33-bit-wrapped — see [`rescale_for_ordering`]) decode-order key so the
/// muxer can interleave elementary streams by decode time.
#[derive(Debug, Clone)]
struct TaggedPacket {
    order: u64,
    /// The track's announcement index: the stable tie-break of the interleave
    /// order for packets sharing a key. A PCR-only packet takes
    /// [`TIELESS`], so it follows every real packet keyed at the same time.
    track_index: u32,
    packet: [u8; TS_PACKET_SIZE],
    /// A placeholder, not a packet: the PAT/PMT of the track set this
    /// snapshot (see `TsMuxStage::psi_sets`) recorded are written where it
    /// stands (a track change signalled in stream order).
    psi: Option<u32>,
}

/// The PAT + PMT a held PSI marker writes, recorded when its track change was
/// made.
#[derive(Debug, Clone)]
struct PsiSet {
    id: u32,
    sections: Option<(Vec<u8>, Vec<u8>)>,
    /// The track-set change count when `sections` were built: the set
    /// includes every track announced at or before it.
    changes: u64,
}

/// Tie-break index of a time base's first PCR: ahead of every track's packet
/// at the same key (a packet inserted later at an equal key and index goes
/// after it). For decode-ordered input that is enough: each seam releases
/// what the old base held first, the seam PCR is keyed at its first sample
/// less the cross-timescale rounding of one instant ([`TsMuxStage::seam_slack`]),
/// and an untimed sample is keyed at the running time rounded up
/// ([`running_time`]), so no packet of the new base is keyed below the PCR.
const SEAM_TIE_BREAK: u32 = 0;

/// Tie-break index of a packet that belongs to no track (a PCR-only packet).
const TIELESS: u32 = u32::MAX;

/// Packets budgeted for the usual one-packet PAT and one-packet PMT in an emit
/// buffer; a programme map too large for one packet still grows it.
const PSI_REPEAT_PACKETS: usize = 2;

/// Sections written per PSI occurrence: the PAT and the PMT travel together.
const PSI_SECTIONS_PER_REPEAT: usize = 2;

/// The one MPEG-2 TS muxer: a [`Stage`] fed a track set and its samples,
/// emitting whole 188-byte TS packets as [`MuxOutput::Bytes`].
///
/// A single program (PAT PID `0x0000` → PMT PID `0x1000`) enumerates every
/// carriable track as an elementary stream (PID `0x0100+`, allocated once per
/// track: a track keeps its PID and `stream_id` for its whole life, and a
/// removed track's PID is never given to another stream); the PCR rides the
/// first video PID (or, absent video, the first continuous-audio track, else
/// the first non-section-carried ES). Each sample becomes one PES packet,
/// packetised into 188-byte TS packets, interleaved in ascending decode-time
/// order.
///
/// - **Continuity counters** (ISO/IEC 13818-1 §2.4.3.3) continue on every PID
///   for the life of the stage.
/// - **One time origin**: the first sample carrying a `dts`; every later
///   sample is stamped from its own absolute `dts`/`pts` shifted by that same
///   origin, so inter-track offsets survive. A sample decoding *before* the
///   origin is stamped at it and reported by [`TsMuxStage::take_damage`], so
///   feed samples in (roughly) decode order.
/// - **PSI**: the PAT/PMT are written once at the start and then repeated
///   every constructor-supplied interval of media time, never inside a PES
///   packet (ETSI TR 101 290 indicators 1.3/1.5 require PAT/PMT at least every
///   0.5 s). `None` (or a zero interval) writes them once only.
/// - **A track announced, updated or removed mid-stream** emits a new PAT/PMT,
///   with `version_number` incremented modulo 32 (§2.4.4.9), where the change
///   falls in the output (before the first packet of an announced track),
///   whatever the repetition interval, and the stream continues.
///
/// The stage holds at most one window of built packets: packets may only be
/// released once no further PCR-only packet can be inserted before them, so it
/// retains one PCR-PID interval of media time. That window is packet
/// scheduling under the PCR interval rule, not a sample interleave: the samples
/// must already be in decode order across tracks, which is what an
/// [`InterleaveStage`](crate::mux_stage::InterleaveStage) in front of the stage
/// provides.
///
/// # Input order
///
/// Samples must be fed in decode order across tracks (interleaved: the
/// earliest decode time first), which is what an
/// [`InterleaveStage`](crate::mux_stage::InterleaveStage) in front of the
/// stage provides. The PCR-only fills are emitted as the fed stream moves past
/// their times, so a track fed ahead of another makes the fills overshoot it.
/// A PCR-carrying sample whose PCR would land below the last PCR already
/// emitted is never written silently: its first packet carries the
/// `discontinuity_indicator` (ISO/IEC 13818-1 §2.4.3.5) and the stage reports a
/// `Damage` through [`TsMuxStage::take_damage`].
#[derive(Debug, Clone)]
pub struct TsMuxStage {
    psi_interval: Option<Duration>,
    held_limit_bytes: u64,
    max_pcr_fill_ticks: u64,
    psi_interval_ticks: Option<u64>,
    /// Announced tracks, in announcement order.
    tracks: Vec<StageTrack>,
    /// The stream's time origin: the first sample `dts` and its timescale.
    origin: Option<(i64, Timescale)>,
    /// The PCR PID of the current track set, and the PMT sections that
    /// describe it (rebuilt whenever a track is announced or updated).
    pcr_pid: Option<Pid>,
    pat: Option<Vec<u8>>,
    pmt: Option<Vec<u8>>,
    continuity: TsContinuity,
    /// Built packets awaiting release, ascending by interleave key with equal
    /// keys in insertion order (the stable-sort order the mux describes).
    pending: VecDeque<TaggedPacket>,
    /// Per-sample packetisation scratch, cleared for each sample so a feed does
    /// not allocate its packet run or its PES.
    scratch: Vec<TaggedPacket>,
    pes_buf: Vec<u8>,
    /// Interleave key of the last PCR-carrying sample on [`Self::pcr_pid`],
    /// the key of the next PCR-only fill due after it, the key of the last
    /// PCR emitted on that PID (a sample's or a fill's), and the continuity
    /// counter its last packet carried.
    last_pcr_at: Option<u64>,
    next_fill_at: Option<u64>,
    last_pcr_emitted: Option<u64>,
    pcr_cc: u8,
    /// Interleave key of the most recently fed sample: keys are non-decreasing
    /// in feed order, so no later sample can be keyed below it.
    last_fed_at: Option<u64>,
    /// The leading PSI has been written.
    started: bool,
    /// Media time the next PSI repetition is due, and the interleave key of
    /// the packet emitted last (a repetition lands only on a key change).
    psi_due: Option<u64>,
    prev_at: Option<u64>,
    /// Elementary PIDs whose next packet must carry the adaptation-field
    /// `discontinuity_indicator` (§2.4.3.5): one entry per PID awaiting its
    /// mark, removed as that PID's packet is built.
    discontinuity_marks: Vec<Pid>,
    pcr_gap_breaks: u64,
    pcr_backward_breaks: u64,
    /// The coalesced PCR-gap and backward-PCR reports not yet taken, one slot
    /// per kind.
    damage: Option<Damage>,
    backward_damage: Option<Damage>,
    /// Tracks whose dropped `ES_info` tail is already reported (at most one
    /// entry per announced track), and the reports not yet taken.
    es_info_reported: Vec<TrackId>,
    es_info_damage: VecDeque<Damage>,
    /// Samples stamped earlier than the stream origin and clamped to it, and
    /// the report of those not yet taken.
    clamped_samples: u64,
    clamp_damage: Option<Damage>,
    /// Per-track breaks that re-anchored the whole stream, and the report of
    /// those not yet taken.
    reanchored_breaks: u64,
    reanchor_damage: Option<Damage>,
    /// Each track's PID and `stream_id`, kept for the track's whole life.
    ids: IdAllocator,
    /// Components the source PMT declares that carry no track (yet), emitted
    /// in the PMT under `PidPolicy::Preserve` (issue #5105).
    declared_components: Vec<DeclaredComponent>,
    /// The PAT/PMT were written since the last packet left the muxer.
    psi_fresh: bool,
    /// A full-stream break waits for its first sample: a PCR-only packet,
    /// flagged discontinuous, goes out ahead of every packet of the new time
    /// base (§2.4.3.5). See [`Self::emit_clock_pcr`].
    seam_pcr_due: bool,
    /// A sample with a decode time was fed since the last break.
    timed_since_break: bool,
    /// The latest key fed before the per-track breaks of a seam that waits
    /// for its first timed sample: where an untimed sample fed meanwhile
    /// stands, on the old time base.
    old_base_at: Option<u64>,
    /// A PCR has been emitted: the stream's clock is open.
    clock_opened: bool,
    /// The PAT/PMT of each PSI marker held in `pending`, built when its track
    /// change was made: a marker writes its own set, and a repetition the set
    /// already on the wire (`pat`/`pmt`), so no PMT describes a track set
    /// before the packets of the set ahead of it have gone out (#5029).
    psi_sets: Vec<PsiSet>,
    /// The id the next snapshot takes.
    next_psi_set: u32,
    /// Track-set changes made so far (announcements and removals).
    track_changes: u64,
    out: VecDeque<MuxOutput>,
}

/// PAT/PMT repetition interval of ETSI TS 101 154 V2.10.1 §4.1.7 (100 ms,
/// `private/specs-verified/dvb/dvb-si/tables/ts_101_154/417-program-specific-information-psi-repetition-hand-transcribed.md`),
/// measured on the media timebase and well inside the 0.5 s bound of ETSI
/// TR 101 290 indicators 1.3/1.5. A caller argument, not a stage default:
/// [`TsMuxStage::new`] takes the interval.
pub const DEFAULT_PSI_INTERVAL: Duration = Duration::from_millis(100);

/// One announced track's muxing state.
#[derive(Debug, Clone)]
struct StageTrack {
    spec: TrackSpec,
    /// The elementary stream this track is emitted as; `None` when the TS
    /// layer cannot carry its codec (such a track is skipped, never fatal).
    plan: Option<EsPlan>,
    /// Decode time of the next sample, relative to the stream origin, in this
    /// track's own timescale (the running value
    /// the shared rule derives for a sample with no `dts`).
    next: i64,
    /// Interleave order of the last packet this track produced — a track's own
    /// orders never decrease, so its packets never reorder.
    last_order: u64,
    /// A section-carried `Data` track's next `continuity_counter`, which
    /// persists across its samples (§2.4.3.3). `None` for a PES-carried ES.
    sections_cc: Option<u8>,
    /// The track's PMT entry is new: a PAT/PMT built after its announcement
    /// (track-set change count at or past this one) must stand ahead of its
    /// first packet.
    awaiting_psi: Option<u64>,
    /// A per-track break waits for the track's first timed sample, which is
    /// placed against the stream origin (or re-anchors the stream when it
    /// decodes before it).
    restarted: bool,
}

impl StageTrack {
    fn new(spec: TrackSpec) -> Self {
        Self {
            spec,
            plan: None,
            next: 0,
            last_order: 0,
            sections_cc: None,
            awaiting_psi: None,
            restarted: false,
        }
    }
}

impl TsMuxStage {
    /// A muxer repeating PAT/PMT every `psi_interval` of media time (`None`,
    /// or a zero interval, writes them once only). Callers that want the
    /// usual repetition pass [`DEFAULT_PSI_INTERVAL`].
    ///
    /// `held_limit_bytes` is the most the muxer holds back while the PCR
    /// track has produced nothing to release against (a video track that
    /// stalls or never starts): past it the oldest held packets are written
    /// without waiting, so the stream carries no PCR for that stretch rather
    /// than the muxer growing without bound. The limit is the caller's, with no
    /// default; a caller muxing a finite input may state `u64::MAX`.
    ///
    /// `max_pcr_fill` is the largest gap between two consecutive PCR stamps
    /// the muxer fills with PCR-only packets (one per maximum PCR interval,
    /// §2.4.2.2); a limit under that interval acts as that interval, since a
    /// gap that needs no fill is never over the limit. A gap over it is not filled: the sample after the gap starts
    /// a new time base, so its packet carries the `discontinuity_indicator`
    /// (§2.4.3.5) and [`Self::take_damage`] reports the break. The limit is the
    /// caller's, with no default: a source chooses its own timestamps, so
    /// without it one forward jump asks for output in proportion to the jump.
    pub fn new(
        psi_interval: Option<Duration>,
        held_limit_bytes: u64,
        max_pcr_fill: Duration,
    ) -> Self {
        let interval = psi_interval.filter(|d| !d.is_zero());
        Self {
            psi_interval: interval,
            held_limit_bytes,
            max_pcr_fill_ticks: fill_limit_ticks(max_pcr_fill),
            psi_interval_ticks: interval.map(psi_interval_ticks),
            tracks: Vec::new(),
            origin: None,
            pcr_pid: None,
            pat: None,
            pmt: None,
            continuity: TsContinuity::new(),
            pending: VecDeque::new(),
            scratch: Vec::new(),
            pes_buf: Vec::new(),
            last_pcr_at: None,
            next_fill_at: None,
            last_pcr_emitted: None,
            pcr_cc: 0,
            last_fed_at: None,
            started: false,
            psi_due: None,
            prev_at: None,
            discontinuity_marks: Vec::new(),
            pcr_gap_breaks: 0,
            pcr_backward_breaks: 0,
            damage: None,
            backward_damage: None,
            es_info_reported: Vec::new(),
            es_info_damage: VecDeque::new(),
            clamped_samples: 0,
            clamp_damage: None,
            reanchored_breaks: 0,
            reanchor_damage: None,
            ids: IdAllocator::retaining(),
            declared_components: Vec::new(),
            psi_fresh: false,
            seam_pcr_due: false,
            timed_since_break: false,
            old_base_at: None,
            clock_opened: false,
            psi_sets: Vec::new(),
            next_psi_set: 0,
            track_changes: 0,
            out: VecDeque::new(),
        }
    }

    /// The report of PCR gaps left unfilled since the last call, then of PCRs
    /// that went backwards, then (once none is waiting) one `MetadataSkipped` report
    /// per track whose PMT `ES_info` descriptor loop ended mid-descriptor and
    /// had its tail dropped, then of samples stamped at the stream origin
    /// because they decoded before it; `None` when there is nothing to report.
    ///
    /// PCR-gap, backward-PCR and clamp reports coalesce per kind, each in its
    /// own slot so no kind overwrites another: one report covers every event
    /// of its kind since the previous call, names the track of the latest, and
    /// its ordinal is the running count. A dropped-tail report is made once
    /// per track. A call returns one report; call again for the next.
    pub fn take_damage(&mut self) -> Option<Damage> {
        self.damage
            .take()
            .or_else(|| self.backward_damage.take())
            .or_else(|| self.es_info_damage.pop_front())
            .or_else(|| self.ids.source_pid_damage.pop_front())
            .or_else(|| self.clamp_damage.take())
            .or_else(|| self.reanchor_damage.take())
    }

    /// Select the [`PidPolicy`] this muxer applies to a track's elementary PID
    /// (issue #5105). [`PidPolicy::Allocate`] (the default of [`Self::new`])
    /// numbers the PIDs from `ES_PID_BASE` in announce order;
    /// [`PidPolicy::Preserve`] keeps a track's `TrackSpec::source_pid` when it
    /// is usable (outside `0x0000..=0x000F`, not the PAT PID `0x0000`, the
    /// PMT PID `0x1000` or the null PID `0x1FFF` —
    /// ISO/IEC 13818-1 §2.4.4.9 Table 2-31 — and not already held by another
    /// live track) and allocates otherwise, reporting the allocation through
    /// [`Self::take_damage`] naming the track. The policy must be set before
    /// the first track is announced: a track already given a PID keeps it.
    pub fn with_pid_policy(mut self, policy: PidPolicy) -> Self {
        self.ids.policy = policy;
        self
    }

    /// Carry the program's declared components — from
    /// [`DemuxEvent::ProgramDeclared`](crate::DemuxEvent::ProgramDeclared) — into
    /// the PMT (issue #5105): each component with no announced track yet is
    /// emitted as a PMT entry with its `elementary_PID`, its `stream_type` and
    /// its `ES_info` descriptor loop verbatim (ISO/IEC 13818-1 §2.4.4.9), so
    /// an idle service (e.g. a DVB subtitle the source PMT declares but whose
    /// first cue has not arrived) survives a TS re-mux. When a track for that
    /// PID is announced later the entry is filled in place, with no PMT
    /// `version_number` change (§2.4.4.9).
    ///
    /// Honoured only under [`PidPolicy::Preserve`]: under
    /// [`PidPolicy::Allocate`] the output PIDs are renumbered, so a declared
    /// entry naming the source PID would be a lie; the list is ignored.
    pub fn with_declared_components(mut self, components: Vec<DeclaredComponent>) -> Self {
        self.declared_components = components;
        self
    }

    /// The configured PAT/PMT repetition interval (`None` = written once).
    pub fn psi_interval(&self) -> Option<Duration> {
        self.psi_interval
    }

    /// The configured PAT/PMT repetition interval on the 90 kHz clock
    /// (`None` = written once); the same value as [`Self::psi_interval`].
    pub fn psi_interval_ticks(&self) -> Option<u64> {
        self.psi_interval_ticks
    }

    /// The PID that carries the PCR of the current track set (ISO/IEC
    /// 13818-1 §2.4.4.9 `PCR_PID`): the first video track, else the first
    /// continuous-audio track, else the first non-section-carried track.
    /// `None` before any carriable track has been announced.
    pub fn pcr_pid(&self) -> Option<Pid> {
        self.pcr_pid
    }

    /// Announce or update one track. A new or changed track set is written
    /// with a new PMT `version_number` (§2.4.4.9) ahead of the next packet.
    fn announce(&mut self, spec: TrackSpec) -> Result<()> {
        let track_id = spec.track_id;
        match self.tracks.iter().position(|t| t.spec.track_id == track_id) {
            Some(index) => {
                if self.tracks[index].spec == spec {
                    return Ok(());
                }
                self.keep_wire_psi()?;
                self.tracks[index].spec = spec;
            }
            None => {
                self.keep_wire_psi()?;
                self.tracks.push(StageTrack::new(spec));
            }
        }
        self.rebuild_plans()?;
        self.track_changes = self.track_changes.wrapping_add(1);
        let live = self.started || !self.pending.is_empty();
        let changes = self.track_changes;
        for track in &mut self.tracks {
            if track.spec.track_id == track_id {
                track.awaiting_psi = (live && track.plan.is_some()).then_some(changes);
            }
        }
        self.signal_track_change()
    }

    /// Drop `track` and re-signal the program without its elementary stream:
    /// the next PAT/PMT carries the reduced set (ISO/IEC 13818-1 §2.4.4). Bytes
    /// an already-accepted sample produced are not withdrawn, they are on the
    /// wire, so only the track's future is removed. Its PID is retired.
    fn remove_track(&mut self, track: TrackId) -> Result<()> {
        let retired = self
            .tracks
            .iter()
            .find(|t| t.spec.track_id == track)
            .and_then(|t| t.plan.as_ref().map(|p| p.pid));
        if !self.tracks.iter().any(|t| t.spec.track_id == track) {
            return Ok(());
        }
        self.keep_wire_psi()?;
        self.tracks.retain(|t| t.spec.track_id != track);
        if self.tracks.is_empty() {
            return Err(Error::TrackRemovalNotCarried { stage: "ts" });
        }
        self.ids.retire(track);
        if let Some(pid) = retired {
            self.discontinuity_marks.retain(|&held| held != pid);
        }
        self.rebuild_plans()?;
        self.track_changes = self.track_changes.wrapping_add(1);
        self.signal_track_change()
    }

    /// Queue a PAT/PMT where the track change falls in the output order, so a
    /// receiver sees the new set before any packet that depends on it, with or
    /// without a repetition interval. A change before the first packet needs
    /// none: the leading PSI is built from the set as it then stands.
    fn signal_track_change(&mut self) -> Result<()> {
        if !self.started && self.pending.is_empty() {
            self.pat = None;
            self.pmt = None;
            return Ok(());
        }
        let sections = self.build_sections()?;
        if let Some(set) = self.pending.back().and_then(|held| held.psi) {
            // Nothing stands between this change and the last: one marker
            // writes the set as it now stands.
            let changes = self.track_changes;
            if let Some(held) = self.psi_sets.iter_mut().find(|held| held.id == set) {
                held.sections = sections;
                held.changes = changes;
            }
            return Ok(());
        }
        let key = self.last_fed_at.unwrap_or(0);
        let set = self.snapshot(sections);
        insert_psi_marker(&mut self.pending, key, TIELESS, set);
        Ok(())
    }

    /// Record `sections` as a new PSI snapshot and return its id.
    fn snapshot(&mut self, sections: Option<(Vec<u8>, Vec<u8>)>) -> u32 {
        let id = self.next_psi_set;
        self.next_psi_set = self.next_psi_set.wrapping_add(1);
        self.psi_sets.push(PsiSet {
            id,
            sections,
            changes: self.track_changes,
        });
        id
    }

    /// Before the track set changes while packets of the current set may
    /// still be held, build the current set's PAT/PMT if nothing has yet, so
    /// the PSI written ahead of those packets describes them, not the set
    /// that follows (#5029).
    fn keep_wire_psi(&mut self) -> Result<()> {
        let live = self.started || !self.pending.is_empty();
        if live && (self.pat.is_none() || self.pmt.is_none()) {
            self.build_wire_psi()?;
        }
        Ok(())
    }

    /// Re-derive each announced track's elementary stream, the PCR PID and the
    /// PAT/PMT sections. A track whose codec the TS layer cannot carry gets no
    /// plan; every other track keeps the PID and `stream_id` it was given.
    fn rebuild_plans(&mut self) -> Result<()> {
        let specs: Vec<TrackSpec> = self.tracks.iter().map(|t| t.spec.clone()).collect();
        let (plans, planned_idx, dropped) = plan_plans_with(&specs, &mut self.ids)?;
        for (track, dropped) in dropped {
            if !self.es_info_reported.contains(&track) {
                self.es_info_reported.push(track);
                self.es_info_damage
                    .push_back(es_info_damage(track, dropped));
            }
        }
        for track in &mut self.tracks {
            track.plan = None;
        }
        for (plan, &index) in plans.into_iter().zip(&planned_idx) {
            let track = &mut self.tracks[index];
            if !plan.kind.is_section_carried() {
                track.sections_cc = None;
            } else if track.sections_cc.is_none() {
                track.sections_cc = Some(self.continuity.next_for(plan.pid));
            }
            track.plan = Some(plan);
        }
        let pcr_pid = Self::choose_pcr_pid(&self.tracks);
        if pcr_pid != self.pcr_pid
            && let Some(pid) = pcr_pid
        {
            // The programme clock is one timeline whichever PID carries it:
            // the fills keep their schedule on the new carrier, each carrying
            // that PID's last continuity counter (an adaptation-only packet
            // does not advance it, §2.4.3.3).
            self.pcr_cc = previous_cc(self.continuity.next_for(pid));
        }
        self.pcr_pid = pcr_pid;
        Ok(())
    }

    /// The PCR carrier (§2.4.3.4 / §2.4.2.2): the first video ES; else the
    /// first *continuous* audio ES (its packets arrive at the codec frame
    /// rate, within the 100 ms bound); else the first non-section-carried ES;
    /// else the first ES. A sparse, PES-carried `Data` stream (subtitles,
    /// teletext) must not carry it while any audio ES exists (TR 101 290
    /// indicator 2.3).
    fn choose_pcr_pid(tracks: &[StageTrack]) -> Option<Pid> {
        let plans: Vec<&EsPlan> = tracks.iter().filter_map(|t| t.plan.as_ref()).collect();
        let first = *plans.first()?;
        plans
            .iter()
            .copied()
            .find(|p| p.kind.is_video())
            .or_else(|| plans.iter().copied().find(|p| p.kind.is_continuous_audio()))
            .or_else(|| plans.iter().copied().find(|p| !p.kind.is_section_carried()))
            .or(Some(first))
            .map(|p| p.pid)
    }

    /// Arm the adaptation-field `discontinuity_indicator` (§2.4.3.5) on the
    /// next packet of each elementary PID `track` names — every announced one
    /// when it is `None`. A track the caller filtered out, or whose codec the
    /// TS layer cannot carry, has no packet to mark and arms nothing; a PID
    /// already waiting for its mark keeps the one it has, since two breaks
    /// before its next packet are one mark.
    fn mark_discontinuity(&mut self, track: Option<TrackId>) {
        let pids: Vec<Pid> = match track {
            None => self
                .tracks
                .iter()
                .filter_map(|t| t.plan.as_ref().map(|p| p.pid))
                .collect(),
            Some(track_id) => self
                .tracks
                .iter()
                .filter(|t| t.spec.track_id == track_id)
                .filter_map(|t| t.plan.as_ref().map(|p| p.pid))
                .collect(),
        };
        for pid in pids {
            if !self.discontinuity_marks.contains(&pid) {
                self.discontinuity_marks.push(pid);
            }
        }
    }

    /// A timeline break before the next sample of `track` (every track when
    /// `None`): release the packets held on the old timeline, arm the marks,
    /// and forget the old timeline's ordering keys, running decode times and
    /// PCR fill state, so the new time base's samples order among themselves
    /// and no PCR-only fill carries an old-timeline PCR after the break
    /// (§2.4.3.5). A break of every track also re-anchors the time origin on
    /// the next sample's `dts` (a new time base that starts at the origin
    /// again, wherever the source's timestamps went) and makes the PAT/PMT
    /// due at the seam, from where they repeat on the new base.
    ///
    /// A break of one track keeps the origin: the track restarts against it,
    /// and its first timed sample places it (#5029). When that sample decodes
    /// before the origin the stream is re-anchored there instead of clamping
    /// it, reported as `TimelineRepaired` ([`Self::reanchor_at_break`]). A
    /// break of the PCR track is a new time base for the programme, opened
    /// with a flagged PCR by the first timed sample of a track that broke; an
    /// untimed sample, or one of a track that did not break, stays on the old
    /// base until then.
    fn restart_timeline(&mut self, track: Option<TrackId>) -> Result<()> {
        self.release_all()?;
        self.timed_since_break = false;
        self.old_base_at = match track {
            None => None,
            Some(_) => self.old_base_at.max(self.last_fed_at),
        };
        self.mark_discontinuity(track);
        let mut pcr_track_restarts = false;
        for held in &mut self.tracks {
            if track.is_none_or(|named| named == held.spec.track_id) {
                held.restarted = track.is_some();
                held.next = 0;
                held.last_order = 0;
                pcr_track_restarts |= held
                    .plan
                    .as_ref()
                    .is_some_and(|plan| self.pcr_pid == Some(plan.pid));
            }
        }
        self.last_fed_at = match track {
            None => {
                self.seam_pcr_due = true;
                self.origin = None;
                self.psi_due = self.psi_interval_ticks.map(|_| 0);
                self.prev_at = None;
                None
            }
            // The programme clock waits for the new time base's first timed
            // sample: until then the stream stands where it was.
            Some(_) if pcr_track_restarts || self.seam_pcr_due => self.last_fed_at,
            Some(_) => self.tracks.iter().map(|held| held.last_order).max(),
        };
        if pcr_track_restarts {
            // A full break starts the clock afresh; a break of the PCR track
            // alone keeps the old base's clock running for the tracks that
            // carry on until the new base opens.
            if track.is_none() {
                self.last_pcr_at = None;
                self.next_fill_at = None;
                self.last_pcr_emitted = None;
            }
            // The PCR track carries the programme clock (§2.4.2.2): its break
            // is a new time base for the programme, opened by a flagged PCR
            // ahead of its first packet, with the PAT/PMT due there.
            self.seam_pcr_due = true;
            self.psi_due = self.psi_interval_ticks.map(|_| 0);
            self.prev_at = None;
        }
        Ok(())
    }

    /// 90 kHz ticks a seam that keeps the stream origin opens ahead of its
    /// first sample: one tick of the coarsest track timescale plus
    /// [`SEAM_ROUNDING_TICKS`].
    fn seam_slack(&self) -> u64 {
        self.tracks
            .iter()
            .map(|held| TS_CLOCK_HZ.div_ceil(u64::from(held.spec.timescale.get())))
            .max()
            .unwrap_or(0)
            .saturating_add(SEAM_ROUNDING_TICKS)
    }

    /// Re-anchor the whole stream on the next sample's `dts`, a per-track
    /// break having moved a track below the origin. While nothing timed was
    /// fed since the break, the break itself becomes the new time base's seam
    /// (what was held goes out on the old one first, and every PID's next
    /// packet is marked, as at a full-stream break: a mark already pending is
    /// kept, one spent on the old base is armed again); otherwise the stream
    /// breaks here, as at a full-stream `Discontinuity`.
    fn reanchor_at_break(&mut self) -> Result<()> {
        if self.timed_since_break {
            return self.restart_timeline(None);
        }
        self.release_all()?;
        self.last_fed_at = None;
        self.old_base_at = None;
        self.mark_discontinuity(None);
        for held in &mut self.tracks {
            held.next = 0;
            held.last_order = 0;
            held.restarted = false;
        }
        self.origin = None;
        self.psi_due = self.psi_interval_ticks.map(|_| 0);
        self.prev_at = None;
        self.seam_pcr_due = true;
        self.last_pcr_at = None;
        self.next_fill_at = None;
        self.last_pcr_emitted = None;
        Ok(())
    }

    /// Take `pid`'s pending discontinuity mark, if it has one.
    fn take_discontinuity_mark(&mut self, pid: Pid) -> bool {
        match self
            .discontinuity_marks
            .iter()
            .position(|&held| held == pid)
        {
            Some(index) => {
                self.discontinuity_marks.remove(index);
                true
            }
            None => false,
        }
    }

    /// Feed one coded sample.
    fn push_sample(&mut self, track_id: TrackId, sample: Sample) -> Result<()> {
        sample.require_no_key_group(track_id, "the TS muxer")?;
        let index = self
            .tracks
            .iter()
            .position(|t| t.spec.track_id == track_id)
            .ok_or(Error::InvalidInput(
                "sample for a track the TS muxer was not told about",
            ))?;
        if self.tracks[index].plan.is_none() {
            return Ok(());
        }
        let timescale = self.tracks[index].spec.timescale;
        let dts = sample.timing.and_then(|t| t.dts());
        let restarted = self.tracks[index].restarted;
        if let Some(dts) = dts
            && core::mem::take(&mut self.tracks[index].restarted)
            && let Some((ticks, scale)) = self.origin
            && dts < rescale_i64(ticks, scale, timescale, Rounding::Floor)
        {
            // A per-track break restarts the track against the stream origin
            // (one programme clock, §2.4.2.2), which cannot place a time
            // before the origin: the stream starts a new time base there, as
            // at a full-stream break, and the repair is reported.
            self.reanchor_at_break()?;
            self.reanchored_breaks = self.reanchored_breaks.saturating_add(1);
            self.reanchor_damage = Some(reanchored_damage(track_id, self.reanchored_breaks));
        }
        self.timed_since_break |= dts.is_some();
        let origin_kept = self.origin.is_some();
        if let Some(dts) = dts
            && self.origin.is_none()
        {
            self.origin = Some((dts, timescale));
        }
        // After a per-track break of the PCR track the origin stays, so the
        // new time base's position is known only from the first timed sample
        // of a track that broke: an untimed sample, or one of a track that
        // did not break, stays on the old base and does not open the seam.
        // When the seam opens, what the old base still holds goes out first;
        // the tracks that did not break stay unmarked.
        let on_pcr_pid = self.pcr_pid.is_some()
            && self.pcr_pid == self.tracks[index].plan.as_ref().map(|plan| plan.pid);
        let new_base_sample = dts.is_some() && (restarted || on_pcr_pid);
        let seam_opens = self.seam_pcr_due && (!origin_kept || new_base_sample);
        let seam_waits = self.seam_pcr_due && !seam_opens;
        // The PCR track's own first sample carries the new base's flagged PCR
        // in its PES, keyed early enough to stand ahead of another track's
        // sample of the same instant.
        let own_seam = seam_opens && origin_kept && on_pcr_pid;
        // The old base's clock, for the step the seam takes from it, and
        // whether a track carries on across it without a break of its own.
        let old_clock = self.last_pcr_emitted.max(self.last_pcr_at);
        let carried_on = self
            .tracks
            .iter()
            .enumerate()
            .any(|(at, held)| at != index && held.plan.is_some() && !held.restarted);
        if seam_opens && origin_kept {
            self.release_all()?;
            self.last_fed_at = None;
            self.old_base_at = None;
            self.prev_at = None;
            self.psi_due = self.psi_interval_ticks.map(|_| 0);
            self.last_pcr_at = None;
            self.next_fill_at = None;
            self.last_pcr_emitted = None;
            let waiting: Vec<TrackId> = self
                .tracks
                .iter()
                .filter(|held| held.restarted)
                .map(|held| held.spec.track_id)
                .collect();
            for track in waiting {
                // Its break's mark may have gone on an untimed packet of the
                // old base: its first packet of the new one is marked too.
                self.mark_discontinuity(Some(track));
            }
            for held in &mut self.tracks {
                held.last_order = 0;
            }
        }
        let base = self
            .origin
            .map(|(ticks, scale)| rescale_i64(ticks, scale, timescale, Rounding::Floor))
            .unwrap_or(0);
        let local = match dts {
            Some(dts) => dts.checked_sub(base).ok_or(Error::InvalidInput(
                "sample decode time is more than i64 ticks from the timeline origin",
            ))?,
            None if sample.timing.is_none() && seam_waits => {
                running_time(self.old_base_at.max(self.last_fed_at), timescale)
            }
            None if sample.timing.is_none() => running_time(self.last_fed_at, timescale),
            None => self.tracks[index].next,
        };
        let duration = i64::from(sample.timing.and_then(|t| t.duration()).unwrap_or(0));
        self.tracks[index].next = local.saturating_add(duration);

        if local < 0 {
            self.clamped_samples = self.clamped_samples.saturating_add(1);
            self.clamp_damage = Some(clamped_damage(track_id, self.clamped_samples));
        }
        let dts_local = local.max(0) as u64;
        let dts90 = rescale(dts_local, timescale) + PCR_LEAD_TICKS;
        let ordering = rescale_for_ordering(dts_local, timescale);
        let ordering = if own_seam {
            ordering.saturating_sub(self.seam_slack())
        } else {
            ordering
        };
        let sort_key = ordering.max(self.tracks[index].last_order);
        self.tracks[index].last_order = sort_key;
        self.last_fed_at = Some(self.last_fed_at.map_or(sort_key, |fed| fed.max(sort_key)));
        let opens_the_clock = !self.clock_opened
            && self.pcr_pid.is_some()
            && self.pcr_pid != self.tracks[index].plan.as_ref().map(|plan| plan.pid);
        if seam_opens
            && origin_kept
            && let Some(old) = old_clock
        {
            if sort_key < old {
                // The programme steps back: every stream's stamps step back
                // with it, so each PID's next packet is marked (§2.4.3.5).
                self.mark_discontinuity(None);
            } else if carried_on && sort_key.saturating_sub(old) > self.max_pcr_fill_ticks {
                // A step forward past the fill limit, under a track that
                // carried on without a break, is a gap the PCR fills would
                // not have bridged, reported as such.
                self.pcr_gap_breaks = self.pcr_gap_breaks.saturating_add(1);
                self.damage = Some(pcr_gap_damage(track_id, self.pcr_gap_breaks));
            }
        }
        if seam_opens {
            self.seam_pcr_due = false;
            if !own_seam {
                let at = if origin_kept {
                    sort_key.saturating_sub(self.seam_slack())
                } else {
                    sort_key
                };
                self.emit_clock_pcr(at, true);
            }
        } else if opens_the_clock {
            self.emit_clock_pcr(sort_key, false);
        }
        if let Some(announced) = self.tracks[index].awaiting_psi.take()
            && !self.pending.iter().any(|held| {
                (held.order, held.track_index) < (sort_key, index as u32)
                    && held.psi.is_some_and(|set| {
                        self.psi_sets
                            .iter()
                            .any(|recorded| recorded.id == set && recorded.changes >= announced)
                    })
            })
        {
            let sections = self.build_sections()?;
            let set = self.snapshot(sections);
            insert_psi_marker(&mut self.pending, sort_key, 0, set);
        }

        if self.tracks[index]
            .plan
            .as_ref()
            .is_some_and(|p| p.kind.is_section_carried())
        {
            let pid = self.tracks[index].plan.as_ref().expect("checked above").pid;
            let marked = self.take_discontinuity_mark(pid);
            let track = &mut self.tracks[index];
            let cc = track
                .sections_cc
                .ok_or(Error::InvalidInput("section-carried ES has no packetiser"))?;
            let mut packetiser =
                SectionPacketiser::with_continuity(pid, ContinuityCounter::from_wire_masked(cc));
            let track_index = index as u32;
            let mut packets = packetiser.packetise(&[&sample.data[..]]);
            if marked {
                mark_section_packets(&mut packets, pid, cc, sample.data.len());
            }
            for packet in packets {
                insert_packet(&mut self.pending, sort_key, track_index, packet);
            }
            track.sections_cc = Some(packetiser.continuity_counter().value());
            self.continuity
                .set_next_for(pid, packetiser.continuity_counter().value());
            if let Some(fed) = self.last_fed_at {
                self.emit_pcr_fills_before(fed);
            }
            self.release_ready()?;
            return Ok(());
        }

        let pts_local = local.max(0) + i64::from(sample.composition_offset()?.unwrap_or(0));
        let pts90 = rescale_signed(pts_local, timescale) + PCR_LEAD_TICKS;
        let pid = self.tracks[index].plan.as_ref().expect("checked above").pid;
        // A PES with no decode time has no time on either base: the break's
        // mark waits for the track's first timed packet (§2.4.3.5).
        let mut marked = dts.is_some() && self.take_discontinuity_mark(pid);
        if self.pcr_pid == Some(pid)
            && self
                .last_pcr_at
                .is_some_and(|previous| sort_key.saturating_sub(previous) > self.max_pcr_fill_ticks)
        {
            marked = true;
            self.pcr_gap_breaks = self.pcr_gap_breaks.saturating_add(1);
            self.damage = Some(pcr_gap_damage(track_id, self.pcr_gap_breaks));
        }
        if self.pcr_pid == Some(pid) && self.last_pcr_emitted.is_some_and(|last| sort_key < last) {
            marked = true;
            self.pcr_backward_breaks = self.pcr_backward_breaks.saturating_add(1);
            self.backward_damage = Some(pcr_backward_damage(track_id, self.pcr_backward_breaks));
        }
        let mut cc = self.continuity.next_for(pid);
        let mut tagged = core::mem::take(&mut self.scratch);
        tagged.clear();
        {
            let (tracks, pes_buf) = (&self.tracks, &mut self.pes_buf);
            let plan = tracks[index].plan.as_ref().expect("checked above");
            let es_payload = build_es_payload(plan, &sample)?;
            // One packet per payload chunk plus the PES header spill and the
            // stuffed final packet: an exact reserve keeps the per-sample
            // packetisation from doubling its way up.
            tagged.reserve(es_payload.len() / TS_PAYLOAD_CAPACITY + PACKETS_PER_SAMPLE_SLACK);
            // The seam PCR already stamped this key: a second PCR of the same
            // value would not advance the clock.
            let carry_pcr = self.pcr_pid == Some(plan.pid)
                && (marked || self.last_pcr_emitted != Some(sort_key));
            // An untimed sample of a generic private data stream is written
            // as the source gave it, with no PTS (`PTS_DTS_flags` '00',
            // ISO/IEC 13818-1 §2.4.3.7): the PTS spacing rule of §2.7.4 binds
            // audio and video only (`private/specs-verified/rules/h222_0-rules.md`),
            // so no stamp is invented for it. A data stream whose carriage
            // puts a PTS on every PES keeps the running-time stamp
            // ([`data_requires_pts`]). Its packets order at the running time
            // either way.
            let untimed_data = sample.timing.is_none()
                && matches!(plan.kind, EsKind::Data { .. })
                && !data_requires_pts(&plan.descriptors);
            let stamps = (!untimed_data).then_some((pts90, dts90));
            build_pes_bytes(plan, &es_payload, stamps, pes_buf)?;
            packetise_pes(
                pes_buf,
                &PesPacketing {
                    plan,
                    dts90,
                    carry_pcr,
                    discontinuity: marked,
                    random_access: plan.kind == EsKind::Ac4 && sample.flags.is_sync,
                    sort_key,
                },
                &mut cc,
                &mut tagged,
            )?;
        }
        self.continuity.set_next_for(pid, cc);
        if self.pcr_pid == Some(pid) {
            // A mark's sample starts a new time base, so no PCR-only packet
            // fills the gap into it: the marked packet itself carries the new
            // time base's first PCR (§2.4.3.5).
            if !marked {
                self.emit_pcr_fills_before(sort_key);
            }
            self.clock_opened = true;
            self.last_pcr_at = Some(sort_key);
            self.next_fill_at = Some(sort_key.saturating_add(MAX_PCR_INTERVAL_TICKS));
            self.last_pcr_emitted = Some(sort_key);
            self.pcr_cc = previous_cc(cc);
        } else if let Some(fed) = self.last_fed_at {
            self.emit_pcr_fills_before(fed);
        }
        for (at, held) in tagged.iter().enumerate() {
            // The PCR track's own first sample of a new base carries the
            // base's flagged PCR in its first packet, which takes the seam's
            // tie-break so a sample of a lower-index track stamped at the
            // same key goes out after it.
            let tie = if own_seam && at == 0 {
                SEAM_TIE_BREAK
            } else {
                index as u32
            };
            insert_packet(&mut self.pending, sort_key, tie, held.packet);
        }
        self.scratch = tagged;
        self.release_ready()
    }

    /// The first PCR of a time base, keyed at `key` (its first sample) ahead
    /// of any of its packets, so no PES of the base precedes its clock; the
    /// fill schedule starts from it. A new base after a full-stream break is
    /// `flagged` discontinuous and consumes the PCR PID's pending mark
    /// (§2.4.3.5); the stream's first base opens unflagged (T-STD timing,
    /// §2.4.2, with the PCR interval of §2.7.2), here only when its first
    /// sample is not on the PCR PID (a PCR-carrying sample opens the clock
    /// itself).
    fn emit_clock_pcr(&mut self, key: u64, flagged: bool) {
        let Some(pid) = self.pcr_pid else {
            return;
        };
        if flagged {
            self.take_discontinuity_mark(pid);
        }
        let mut packet = [STUFFING_BYTE; TS_PACKET_SIZE];
        write_pcr_only_packet(
            &mut packet,
            pid,
            ContinuityCounter::from_wire_masked(self.pcr_cc),
            pcr_for(key + PCR_LEAD_TICKS),
            flagged,
        );
        insert_packet(&mut self.pending, key, SEAM_TIE_BREAK, packet);
        self.clock_opened = true;
        self.last_pcr_at = Some(key);
        self.next_fill_at = Some(key.saturating_add(MAX_PCR_INTERVAL_TICKS));
        self.last_pcr_emitted = Some(key);
    }

    /// Emit the PCR-only fill packets due before `before`: one every maximum
    /// PCR interval from the last PCR-carrying sample on the PCR PID, keyed at
    /// the fill's own time, while the gap can still be filled (ISO/IEC
    /// 13818-1 §2.4.2.2). A fill is emitted as soon as the stream has moved
    /// past it, so it is in the output before any packet later in time; no
    /// fill is emitted into a gap a pending `discontinuity_indicator` marks
    /// as a new time base (§2.4.3.5).
    fn emit_pcr_fills_before(&mut self, before: u64) {
        let (Some(pid), Some(previous), Some(mut next)) =
            (self.pcr_pid, self.last_pcr_at, self.next_fill_at)
        else {
            return;
        };
        let limit = previous.saturating_add(self.max_pcr_fill_ticks);
        if self.discontinuity_marks.contains(&pid) {
            // The mark belongs to the new base's first PCR. While a break of
            // the PCR track alone waits for it, the tracks that carry on keep
            // the old base's clock, filled only as far as §2.4.2.2 requires.
            if !(self.seam_pcr_due && self.origin.is_some()) {
                return;
            }
            let mut at = self
                .last_pcr_emitted
                .map_or(previous, |last| last.max(previous));
            while at.saturating_add(PCR_BOUND_TICKS) < before
                && at.saturating_add(PCR_BOUND_TICKS) < limit
            {
                at = at.saturating_add(PCR_BOUND_TICKS);
                let mut packet = [STUFFING_BYTE; TS_PACKET_SIZE];
                write_pcr_only_packet(
                    &mut packet,
                    pid,
                    ContinuityCounter::from_wire_masked(self.pcr_cc),
                    pcr_for(at + PCR_LEAD_TICKS),
                    false,
                );
                insert_packet(&mut self.pending, at, TIELESS, packet);
                self.last_pcr_emitted = Some(at);
            }
            self.last_pcr_at = Some(at);
            self.next_fill_at = Some(next.max(at.saturating_add(MAX_PCR_INTERVAL_TICKS)));
            return;
        }
        while next < before && next < limit {
            let mut packet = [STUFFING_BYTE; TS_PACKET_SIZE];
            write_pcr_only_packet(
                &mut packet,
                pid,
                ContinuityCounter::from_wire_masked(self.pcr_cc),
                pcr_for(next + PCR_LEAD_TICKS),
                false,
            );
            insert_packet(&mut self.pending, next, TIELESS, packet);
            self.last_pcr_emitted = Some(next);
            next = next.saturating_add(MAX_PCR_INTERVAL_TICKS);
        }
        self.next_fill_at = Some(next);
    }

    /// Release every held packet no future PCR-only insertion can precede: a
    /// packet keyed before the latest fed key, because any PCR-only fill for a
    /// gap still open is keyed at or past that key and every fill below it has
    /// already been emitted.
    fn release_ready(&mut self) -> Result<()> {
        let Some(fed) = self.last_fed_at else {
            return Ok(());
        };
        if self.last_pcr_at.is_none() {
            let kept = usize::try_from(self.held_limit_bytes / TS_PACKET_SIZE as u64)
                .unwrap_or(usize::MAX);
            let excess = self.pending.len().saturating_sub(kept);
            return self.emit(excess);
        }
        // A key equal to the one just fed may still be shared by a sample of an
        // earlier track fed next (two tracks can round onto one 90 kHz tick).
        let limit = fed.saturating_sub(1);
        let ready = insertion_point(&self.pending, (limit, TIELESS));
        self.emit(ready)
    }

    /// Release every held packet (end of the input, or an explicit flush).
    fn release_all(&mut self) -> Result<()> {
        let ready = self.pending.len();
        self.emit(ready)
    }

    /// Emit the first `ready` held packets, with the leading and periodic PSI.
    fn emit(&mut self, ready: usize) -> Result<()> {
        if ready == 0 {
            return Ok(());
        }
        // Room for the packets plus any PSI prepended to this run, so a
        // repeat never regrows the buffer.
        let psi_room = if self.psi_interval_ticks.is_some() {
            PSI_SECTIONS_PER_REPEAT * PSI_REPEAT_PACKETS
        } else {
            PSI_REPEAT_PACKETS
        };
        let mut bytes: Vec<u8> =
            Vec::with_capacity(ready * TS_PACKET_SIZE + psi_room * TS_PACKET_SIZE);
        let mut pending = core::mem::take(&mut self.pending);
        for tagged in pending.drain(..ready) {
            let key = tagged.order;
            if let Some(set) = tagged.psi {
                let sections = self
                    .psi_sets
                    .iter()
                    .position(|held| held.id == set)
                    .and_then(|at| self.psi_sets.remove(at).sections);
                let unchanged = match &sections {
                    Some((pat, pmt)) => {
                        self.pat.as_ref() == Some(pat) && self.pmt.as_ref() == Some(pmt)
                    }
                    None => self.pat.is_some(),
                };
                match sections {
                    Some((pat, pmt)) => {
                        self.pat = Some(pat);
                        self.pmt = Some(pmt);
                    }
                    None if self.pat.is_none() || self.pmt.is_none() => self.build_wire_psi()?,
                    None => {}
                }
                if !(self.started && self.psi_fresh && unchanged) {
                    self.write_psi(&mut bytes)?;
                    self.started = true;
                    self.psi_due = self
                        .psi_interval_ticks
                        .map(|interval| key.saturating_add(interval));
                }
                continue;
            }
            if !self.started {
                self.started = true;
                self.write_psi(&mut bytes)?;
                self.psi_due = self
                    .psi_interval_ticks
                    .map(|interval| key.saturating_add(interval));
            } else if let (Some(due), Some(interval)) = (self.psi_due, self.psi_interval_ticks)
                && key >= due
                && self.prev_at != Some(key)
            {
                self.write_psi(&mut bytes)?;
                self.psi_due = Some(key.saturating_add(interval));
            }
            self.prev_at = Some(key);
            self.psi_fresh = false;
            bytes.extend_from_slice(&tagged.packet);
        }
        self.pending = pending;
        if !bytes.is_empty() {
            self.out.push_back(MuxOutput::Bytes(bytes.into()));
        }
        Ok(())
    }

    /// Build the PAT + PMT of the current track set as the set on the wire.
    fn build_wire_psi(&mut self) -> Result<()> {
        if let Some((pat, pmt)) = self.build_sections()? {
            self.pat = Some(pat);
            self.pmt = Some(pmt);
        }
        Ok(())
    }

    /// The PAT + PMT of the current track set (none before a carriable track
    /// gives the programme a PCR PID).
    fn build_sections(&mut self) -> Result<Option<(Vec<u8>, Vec<u8>)>> {
        let Some(pcr_pid) = self.pcr_pid else {
            return Ok(None);
        };
        let ordered: Vec<EsPlan> = self.tracks.iter().filter_map(|t| t.plan.clone()).collect();
        let entries = pmt_entries(&ordered, self.ids.policy, &self.declared_components)?;
        let pmt_v0 = build_pmt_section_entries(pcr_pid, &entries, 0)?;
        let version = self.continuity.pmt_version_for(pmt_v0.clone());
        let pmt = if version == 0 {
            pmt_v0
        } else {
            build_pmt_section_entries(pcr_pid, &entries, version)?
        };
        Ok(Some((build_pat_section(PMT_PID)?, pmt)))
    }

    /// Packetise the PAT + PMT on the wire (built from the current track set
    /// when there is none yet) with the running per-PID continuity counters
    /// and append them to `bytes`.
    fn write_psi(&mut self, bytes: &mut Vec<u8>) -> Result<()> {
        if self.pat.is_none() || self.pmt.is_none() {
            self.build_wire_psi()?;
            if self.pat.is_none() || self.pmt.is_none() {
                return Ok(());
            }
        }
        let pat = self.pat.take().expect("built above");
        let mut pat_cc = self.continuity.next_for(PAT_PID);
        for packet in packetise_section(PAT_PID, &pat, pat_cc) {
            pat_cc = ((packet[CC_OFFSET] & CC_MASK) + 1) & CC_MASK;
            bytes.extend_from_slice(&packet);
        }
        self.continuity.set_next_for(PAT_PID, pat_cc);
        self.pat = Some(pat);

        let pmt = self.pmt.take().expect("built above");
        let mut pmt_cc = self.continuity.next_for(PMT_PID);
        for packet in packetise_section(PMT_PID, &pmt, pmt_cc) {
            pmt_cc = ((packet[CC_OFFSET] & CC_MASK) + 1) & CC_MASK;
            bytes.extend_from_slice(&packet);
        }
        self.continuity.set_next_for(PMT_PID, pmt_cc);
        self.pmt = Some(pmt);
        self.psi_fresh = true;
        Ok(())
    }
}

impl Stage for TsMuxStage {
    type In<'a> = MuxInput;
    type Out = MuxOutput;
    type Error = Error;

    fn feed(&mut self, input: MuxInput, _now: Instant) -> Result<()> {
        input.require_clear("MPEG-2 TS")?;
        match input {
            MuxInput::Track(spec) => self.announce(*spec),
            MuxInput::Sample { track, sample } => self.push_sample(track, sample),
            MuxInput::Discontinuity { track } => self.restart_timeline(track),
            MuxInput::TrackRemoved { track } => self.remove_track(track),
            MuxInput::Flush => self.release_all(),
        }
    }

    fn poll(&mut self) -> Option<MuxOutput> {
        self.out.pop_front()
    }

    fn finish(&mut self) -> Result<()> {
        if self.tracks.is_empty() {
            return Err(Error::NoTracks);
        }
        if self.tracks.iter().all(|t| t.plan.is_none()) {
            let specs: Vec<TrackSpec> = self.tracks.iter().map(|t| t.spec.clone()).collect();
            plan_elementary_streams(&specs)?;
        }
        if !self.started && self.pending.is_empty() {
            // A batch mux with no samples still writes the PSI once.
            self.started = true;
            let mut bytes = Vec::new();
            self.write_psi(&mut bytes)?;
            self.out.push_back(MuxOutput::Bytes(bytes.into()));
        }
        self.release_all()
    }
}

mod pacing;
mod plan;
mod psi;
use psi::*;

use pacing::*;
#[cfg(feature = "hls")]
pub(crate) use plan::mux_tracks_at_continuing;
pub(crate) use plan::plan_elementary_streams;
pub use plan::*;
use plan::{
    DroppedDescriptor, IdAllocator, insert_packet, insert_psi_marker, insertion_point,
    plan_plans_with, pmt_entries,
};

#[cfg(test)]
mod tests;
