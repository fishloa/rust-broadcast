use super::*;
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
pub(super) const PAT_PID: Pid = Pid::from_const(0x0000);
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
pub(super) const CURRENT_NEXT_INDICATOR_BIT: u8 = 0x01;
/// Trailing `CRC_32` on every long-form PSI section (§2.4.4.1).
#[cfg(test)]
pub(super) const CRC32_LEN: usize = 4;
/// `section_syntax_indicator` bit within a section's byte 1 (§2.4.4.1). `1`
/// marks the long form — a `table_id_extension`/`version_number` header **and**
/// a trailing [`CRC32_LEN`]-byte `CRC_32`. A PAT (§2.4.4.4 Table 2-30) and a
/// PMT (§2.4.4.9 Table 2-33) both fix it at `1`, so a PAT/PMT section that
/// clears it is malformed and carries no CRC to check.
#[cfg(test)]
pub(super) const SECTION_SYNTAX_INDICATOR_BIT: u8 = 0x80;
/// Mask for the 12-bit `section_length` high nibble (byte 1 of a section).
#[cfg(test)]
pub(super) const SECTION_LENGTH_HI_MASK: u8 = 0x0F;
/// Offset of the `version_number`/`current_next_indicator` byte in a long-form
/// PSI section (§2.4.4.1).
pub(super) const CURRENT_NEXT_INDICATOR_OFFSET: usize = 5;
/// Mask for the 13-bit PID low byte's high 5 bits.
#[cfg(test)]
pub(super) const PID_HI_MASK: u8 = 0x1F;
/// The null packet PID — always stuffing, never meaningful payload
/// (ISO/IEC 13818-1 §2.4.3.2 Table 2-3) — excluded from the
/// `unattributed`-payload replay buffer.
pub(super) const NULL_PACKET_PID: Pid = Pid::from_const(0x1FFF);
/// Hard cap on the total bytes retained across all pre-PMT `unattributed` PID
/// buffers before the oldest payloads are evicted (FIFO). Bounds memory on a
/// full-multiplex feed whose unrelated-service PIDs never appear in the
/// followed PMT (live ingest); comfortably above any real capture's pre-PMT
/// lead-in (a PID's PMT entry resolves within the first PES cycle), so a
/// legitimately-claimed PID's buffered payloads are never evicted in practice.
/// The value the in-crate tests run [`TsDemuxLimits::max_unattributed_bytes`]
/// with.
#[cfg(test)]
pub(super) const MAX_UNATTRIBUTED_BYTES: usize = 4 * 1024 * 1024;
/// Largest possible TS payload (no adaptation field at all, ISO/IEC
/// 13818-1 §2.4.3.2): [`TS_PACKET_SIZE`] minus the 4-byte fixed header.
/// [`Stage::demand`](broadcast_core::stage::Stage::demand)'s saturation check uses
/// this as the "one more worst-case packet" margin against
/// [`TsDemuxLimits::max_unattributed_bytes`] (see that impl's doc comment).
pub(super) const TS_MAX_PAYLOAD_BYTES: usize = TS_PACKET_SIZE - 4;

/// A TS packet's size in bytes, widened for byte-offset arithmetic.
pub(super) const TS_PACKET_BYTES: u64 = TS_PACKET_SIZE as u64;
/// Bytes of the fixed TS packet header before the adaptation field or payload
/// (ISO/IEC 13818-1 §2.4.3.2 Table 2-4).
pub(super) const TS_HEADER_LEN: usize = 4;
/// Offset of `adaptation_field_length` — the first adaptation-field byte.
pub(super) const AF_LENGTH_OFFSET: usize = TS_HEADER_LEN;
/// Offset of the adaptation-field flags byte.
pub(super) const AF_FLAGS_OFFSET: usize = TS_HEADER_LEN + 1;
/// Offset just past `PES_packet_length` within a PES packet — the first 6
/// bytes are `packet_start_code_prefix`(3) + `stream_id`(1) +
/// `PES_packet_length`(2) (ISO/IEC 13818-1 §2.4.3.7, Table 2-21).
pub(super) const PES_LENGTH_FIELD_END: usize = 6;
/// Offset of the 16-bit `PES_packet_length` field within a PES packet: just
/// before [`PES_LENGTH_FIELD_END`] (ISO/IEC 13818-1 §2.4.3.6 Table 2-21).
pub(super) const PES_LENGTH_FIELD_START: usize = PES_LENGTH_FIELD_END - core::mem::size_of::<u16>();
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
pub(super) const MAX_PROBE_BACKLOG_BYTES: usize = 4 * 1024 * 1024;

/// A head is stepped over once the bytes this criterion counts reach the
/// per-PID backlog bound divided by this: half, so the step-over always
/// happens while the parked tracks are still intact.
pub(super) const HEAD_STEP_OVER_DIVISOR: usize = 2;

/// The pre-#4809 per-PID backlog: the Device, Server and Headend
/// [`TsDemuxLimits::max_step_over_bytes`] presets.
pub(super) const STEP_OVER_HORIZON_BYTES: usize = 4 * crate::units::BYTES_PER_MIB;

// ── stream_type → codec (ISO/IEC 13818-1 Table 2-34 + ETSI TS 101 154) ──────

/// MPEG-2 video (ITU-T H.262 / ISO/IEC 13818-2) — ISO/IEC 13818-1 Table 2-34.
pub(crate) const STREAM_TYPE_MPEG2_VIDEO: u8 = 0x02;
/// MPEG-1 audio (ISO/IEC 11172-3) — ISO/IEC 13818-1 Table 2-34.
pub(super) const STREAM_TYPE_MPEG1_AUDIO: u8 = 0x03;
/// MPEG-2 audio (ISO/IEC 13818-3, LSF) — ISO/IEC 13818-1 Table 2-34.
pub(super) const STREAM_TYPE_MPEG2_AUDIO: u8 = 0x04;
/// PES private data (ISO/IEC 13818-1 Table 2-34) — DVB's standard carriage
/// for AC-3/E-AC-3/DTS audio, subtitles, teletext, SMPTE 2038, etc., all
/// disambiguated by the ES_info descriptor loop, not the `stream_type` byte
/// itself (issue #641).
pub(super) const STREAM_TYPE_PES_PRIVATE: u8 = 0x06;
/// ISO/IEC 13818-7 AAC in ADTS — ISO/IEC 13818-1 Table 2-34.
pub(super) const STREAM_TYPE_AAC_ADTS: u8 = 0x0F;
/// Metadata in PES packets (ISO/IEC 13818-1 Table 2-34) — the other
/// descriptor-disambiguated `stream_type`, per [`STREAM_TYPE_PES_PRIVATE`].
pub(super) const STREAM_TYPE_METADATA_PES: u8 = 0x15;
/// AVC (H.264) video — ISO/IEC 13818-1 Table 2-34.
pub(super) const STREAM_TYPE_AVC: u8 = 0x1B;
/// HEVC (H.265) video — ISO/IEC 13818-1 Table 2-34.
pub(super) const STREAM_TYPE_HEVC: u8 = 0x24;
/// MPEG-H 3D Audio main stream (MHAS, ISO/IEC 23008-3) — ISO/IEC 13818-1
/// Table 2-34 / ETSI TS 101 154 §6.8 (issue #579). §6.8 additionally allows
/// `0x2E` for an auxiliary (non-main) multi-stream MPEG-H component
/// (§6.8.7) — out of scope here; only the single/main-stream `0x2D` is
/// recognised.
pub(super) const STREAM_TYPE_MPEGH: u8 = 0x2D;
/// VVC video stream or VVC temporal video sub-bitstream — ISO/IEC 13818-1
/// Table 2-34, clause 2.23.1.
pub(super) const STREAM_TYPE_VVC: u8 = 0x33;
/// AC-3 (ATSC/DVB user-private) — ETSI TS 101 154 §G.
pub(super) const STREAM_TYPE_AC3: u8 = 0x81;
/// DTS (user-private) — ETSI TS 101 154 §G.
pub(super) const STREAM_TYPE_DTS_82: u8 = 0x82;
/// DTS-HD (user-private) — ETSI TS 101 154 §G.
pub(super) const STREAM_TYPE_DTS_85: u8 = 0x85;
/// E-AC-3 (user-private) — ETSI TS 101 154 §G.
pub(super) const STREAM_TYPE_EAC3: u8 = 0x87;
/// DTS (user-private) — ETSI TS 101 154 §G.
pub(super) const STREAM_TYPE_DTS_8A: u8 = 0x8A;
/// AC-3 descriptor tag (ETSI EN 300 468 Annex D, issue #641).
pub(super) const DESC_TAG_AC3: u8 = 0x6A;
/// Enhanced AC-3 (E-AC-3) descriptor tag (ETSI EN 300 468 Annex D).
pub(super) const DESC_TAG_ENHANCED_AC3: u8 = 0x7A;
/// `extension_descriptor` tag (ETSI EN 300 468 §6.2.16) — the AC-4 descriptor is
/// one of its `descriptor_tag_extension` values.
pub(super) const DESC_TAG_DVB_EXTENSION: u8 = 0x7F;
/// `descriptor_tag_extension` of the AC-4 descriptor (ETSI EN 300 468 Table 109).
pub(super) const DESC_EXT_TAG_AC4: u8 = 0x15;
/// `ChannelCount` written for an AC-4 track: the sample entry's value "shall be
/// ignored on decoding" (ETSI TS 103 190-1 Table E.2 note 2) and the in-band
/// configuration does not state it.
pub(super) const AC4_CHANNEL_COUNT_UNSPECIFIED: u16 = 2;
/// DTS descriptor tag (ETSI EN 300 468 Annex G, Table G.1).
pub(super) const DESC_TAG_DTS: u8 = 0x7B;
// ── Section-carried stream_types (ISO/IEC 13818-1 Table 2-34) — issue #576 ──
//
// These stream_types carry PSI/private *sections* directly on their PID, not
// PES packets: PES-reassembling them silently yields nothing (no PES start
// code is ever present), so `data_carriage` routes them to a
// [`mpeg_ts::ts::SectionReassembler`] instead.

/// ISO/IEC 13818-1 `private_sections` carried directly (not in PES packets).
pub(super) const STREAM_TYPE_PRIVATE_SECTIONS: u8 = 0x05;
/// ISO/IEC 13818-6 DSM-CC Type A (Multiprotocol Encapsulation), sectioned.
pub(super) const STREAM_TYPE_DSMCC_TYPE_A: u8 = 0x0A;
/// ISO/IEC 13818-6 DSM-CC Type B (Type B), sectioned.
pub(super) const STREAM_TYPE_DSMCC_TYPE_B: u8 = 0x0B;
/// ISO/IEC 13818-6 DSM-CC Type C (data or object carousel), sectioned.
pub(super) const STREAM_TYPE_DSMCC_TYPE_C: u8 = 0x0C;
/// ISO/IEC 13818-6 DSM-CC Type D, sectioned.
pub(super) const STREAM_TYPE_DSMCC_TYPE_D: u8 = 0x0D;
/// ISO/IEC 13818-6 DSM-CC synchronized download protocol, sectioned.
pub(super) const STREAM_TYPE_DSMCC_SYNC_DOWNLOAD: u8 = 0x14;
/// SCTE-35 / ANSI-scoped applications (splice information table), sectioned.
pub(super) const STREAM_TYPE_SCTE35: u8 = 0x86;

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
pub(super) const MPEGH_REFERENCE_CHANNEL_LAYOUT_UNSPECIFIED: u8 = 0;
/// `CodecConfig::MpegH.channel_count` placeholder — same rationale as
/// [`MPEGH_REFERENCE_CHANNEL_LAYOUT_UNSPECIFIED`]: MPEG-2 TS carriage (PMT
/// `stream_type`/`MPEG-H_3dAudio_descriptor`) signals no channel count.
pub(super) const MPEGH_CHANNEL_COUNT_UNSPECIFIED: u16 = 0;
/// `CodecConfig::MpegH.sample_rate` placeholder — same rationale. Samples
/// are still timed correctly: [`LiveKind::MpegH`] anchors durations on the
/// 90 kHz TS clock ([`VIDEO_TIMESCALE`]) rather than an audio sample count,
/// so an unknown `sample_rate` here never affects timing.
pub(super) const MPEGH_SAMPLE_RATE_UNSPECIFIED: u32 = 0;
/// Largest `mpegh3daConfig()` the `mhaC` record can carry: its
/// `mpegh3daConfigLength` field is `unsigned int(16)` (23008-3:2022 20.4.2, `MHADecoderConfigurationRecord`;
/// evidence-grounded layout, `private/specs-verified/de-facto/isobmff/mpegh-mhac.md`).
/// A damaged MHAS packet may claim a longer payload; it is not a config
/// (issue #1171).
pub(super) const MPEGH_CONFIG_LEN_MAX: usize = u16::MAX as usize;
/// Video media timescale (90 kHz — the TS/PES timestamp clock).
pub(super) const VIDEO_TIMESCALE: Timescale =
    broadcast_core::timescale!(crate::rtp::VIDEO_CLOCK_RATE);
/// Samples per AAC access unit (ISO/IEC 14496-3 — one frame = 1024 samples).
pub(super) const AAC_SAMPLES_PER_FRAME: u32 = 1024;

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
pub(super) const MAX_FRAME_PERIOD_TICKS: u64 = VIDEO_TIMESCALE.get() as u64;

/// How many recent inter-access-unit steps
/// [`StreamState::recent_steps`] keeps for the median estimate. Five is the
/// smallest window in which a single outlier (one late access unit) cannot
/// dominate the middle value.
pub(super) const FRAME_PERIOD_WINDOW: usize = 5;

/// Divisor that indexes the middle element of a sorted window.
pub(super) const MEDIAN_INDEX_DIVISOR: usize = 2;

/// Fixed-size window of plausible inter-access-unit steps: insertion drops
/// the oldest in place, and the median sorts a stack copy rather than cloning
/// and sorting a heap Vec on every stamped access unit.
#[derive(Debug, Clone)]
pub(super) struct FramePeriodWindow {
    pub(super) slots: [u64; FRAME_PERIOD_WINDOW],
    pub(super) len: usize,
}

impl FramePeriodWindow {
    pub(super) fn new() -> Self {
        Self {
            slots: [0; FRAME_PERIOD_WINDOW],
            len: 0,
        }
    }

    pub(super) fn clear(&mut self) {
        self.len = 0;
    }

    pub(super) fn push(&mut self, period: u64) {
        if self.len == FRAME_PERIOD_WINDOW {
            self.slots.copy_within(1.., 0);
            self.len -= 1;
        }
        self.slots[self.len] = period;
        self.len += 1;
    }

    pub(super) fn median(&self) -> u64 {
        let mut sorted = [0u64; FRAME_PERIOD_WINDOW];
        sorted[..self.len].copy_from_slice(&self.slots[..self.len]);
        sorted[..self.len].sort_unstable();
        sorted[self.len / MEDIAN_INDEX_DIVISOR]
    }

    #[cfg(test)]
    pub(super) fn contains(&self, value: u64) -> bool {
        self.slots[..self.len].contains(&value)
    }
}

/// Codec class recovered from a PMT `stream_type` (used to pick the sample /
/// config-recovery path). Data-carrying dispatch discriminant, not a spec label
/// enum — hence no `name()`/`Display` (see `workspace-guards/tests/guards/label.rs` policy).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Codec {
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
    /// (ETSI TS 101 154 §6.6/§6.7, EN 300 468 §D.7) that carries the
    /// `ac4_dsi`, an AC-4 descriptor without one, or a registration descriptor
    /// `'AC-4'`: the `dac4` is then built from the first sync frame's
    /// `ac4_toc()` (ETSI TS 103 190-2 Annex E). A payload giving no TOC falls
    /// back to the opaque `Data` track (`super::live::ac4_data_fallback`).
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
    pub(super) fn from_stream_type(stream_type: u8) -> Self {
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
    pub(super) fn refine_with_descriptors(self, stream_type: u8, descriptors: &[u8]) -> Self {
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
        if stream_type == STREAM_TYPE_PES_PRIVATE && ac4_signalled_by_descriptors(descriptors) {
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
pub(super) fn ac4_dsi_from_descriptors(descriptors: &[u8]) -> Option<Vec<u8>> {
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
            let dsi = match body.dsi() {
                dvb_si::descriptors::extension::Ac4Dsi::Typed(typed) => typed.to_bytes().ok()?,
                dvb_si::descriptors::extension::Ac4Dsi::Unparsed { bytes, .. } => bytes.to_vec(),
                _ => return None,
            };
            Ac4FrameTiming::from_dsi(&dsi).ok()?;
            Some(dsi)
        })
}

/// `format_identifier` of the registration descriptor (ISO/IEC 13818-1
/// §2.6.8) for AC-4 — `'AC-4'`.
const AC4_FORMAT_IDENTIFIER: [u8; 4] = *b"AC-4";
/// Descriptor tag of the registration descriptor (ISO/IEC 13818-1 §2.6.8).
const DESC_TAG_REGISTRATION: u8 = 0x05;

/// Whether the ES_info descriptor loop marks a `stream_type` `0x06` stream as
/// AC-4: an AC-4 descriptor (ETSI EN 300 468 §D.7, with or without its
/// `ac4_dsi`), or a registration descriptor with `format_identifier` `AC-4`
/// (the carriage GPAC writes for an AC-4 elementary stream with no AC-4
/// descriptor). Without an `ac4_dsi` the probe builds the DSI from the first
/// sync frame's `ac4_toc()` (`live::ac4_dsi_from_toc`) and, when no TOC can be
/// read, falls back to the opaque `Data` track the stream was before (#5061).
pub(super) fn ac4_signalled_by_descriptors(descriptors: &[u8]) -> bool {
    if ac4_dsi_from_descriptors(descriptors).is_some() {
        return true;
    }
    RawDescriptorLoop::new(descriptors)
        .entries()
        .filter_map(core::result::Result::ok)
        .any(|entry| match entry.tag {
            DESC_TAG_DVB_EXTENSION => entry.body.first() == Some(&DESC_EXT_TAG_AC4),
            DESC_TAG_REGISTRATION => {
                let Some(body) =
                    <dvb_si::descriptors::RegistrationDescriptor as broadcast_core::Parse>::parse(
                        entry.raw,
                    )
                    .ok()
                else {
                    return false;
                };
                body.format_identifier == AC4_FORMAT_IDENTIFIER
            }
            _ => false,
        })
}

/// The last AC-4 `bitstream_version` whose presentations are
/// `ac4_presentation_info()` (ETSI TS 103 190-2 §6.3.2.1.1, Table 51).
const AC4_BITSTREAM_VERSION_WITHOUT_DSI_V1: u8 = 1;

/// The `ac4_dsi_v1()` built from the `ac4_toc()` of the first sync frame in
/// `latest` (ETSI TS 103 190-2 Annex E; `ac4_toc` §6.2.1): the AC-4 track
/// configuration when the PMT carries no `ac4_dsi` (ETSI TS 101 154 §6.6/§6.7
/// makes the descriptor's DSI optional; the TOC of every frame carries the
/// same information). `None` for a `bitstream_version` 0 or 1 TOC: its
/// presentations have no record in the `ac4_dsi_v1()` built here.
pub(super) fn ac4_dsi_from_toc(latest: &[u8]) -> Option<Vec<u8>> {
    let frames = broadcast_bitstream::ac4_syncframe::split_syncframes(latest);
    let frame = frames.first()?;
    let toc = broadcast_bitstream::ac4_toc::Ac4Toc::parse(frame.raw_frame()).ok()?;
    if toc.header().bitstream_version() <= AC4_BITSTREAM_VERSION_WITHOUT_DSI_V1 {
        return None;
    }
    let dsi = broadcast_bitstream::ac4_dsi::Ac4DsiV1::from_toc(&toc)
        .into_dsi()
        .to_bytes()
        .ok()?;
    Ac4FrameTiming::from_dsi(&dsi).ok()?;
    Some(dsi)
}

/// Classify a [`Codec::Data`] `stream_type` as PES- or section-carried
/// (ISO/IEC 13818-1 §2.4.4.9 / Table 2-34) — see [`DataCarriage`]. A fixed set
/// of `stream_type`s carry PSI/private sections directly; every other
/// `stream_type` (the historical 0x06/0x15 carriage, plus any unrecognised
/// value) is PES-packetised.
pub(super) fn data_carriage(stream_type: u8) -> DataCarriage {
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

#[cfg(test)]
mod ac4_toc_tests {
    use super::*;
    use broadcast_bitstream::ac4_syncframe::build_syncframe;
    use broadcast_bitstream::ac4_toc::Ac4Toc;

    #[test]
    fn a_version_0_toc_gives_no_dsi() {
        // bitstream_version 0, one single-substream stereo presentation.
        let raw = [0x00, 0x03, 0x74, 0x00, 0x04, 0x01, 0x00];
        let toc = Ac4Toc::parse(&raw).expect("a bitstream_version 0 TOC");
        assert_eq!(toc.presentation_infos().len(), 1);
        let frame = build_syncframe(&raw).expect("a sync frame");
        assert_eq!(ac4_dsi_from_toc(&frame), None);
    }
}
