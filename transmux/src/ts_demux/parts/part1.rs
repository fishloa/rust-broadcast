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

