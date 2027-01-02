use super::*;
/// A long-form PSI section's `current_next_indicator` (§2.4.4.1, byte 5 bit 0):
/// `true` when the table is applicable now, `false` for a not-yet-applicable
/// "next" table. Only ever called on a section that already cleared
/// [`mpeg_ts::section::crc_ok`], which guarantees byte 5 exists.
pub(super) fn section_current_next(section: &[u8]) -> bool {
    section
        .get(CURRENT_NEXT_INDICATOR_OFFSET)
        .is_some_and(|b| b & CURRENT_NEXT_INDICATOR_BIT != 0)
}

// ── Streaming core (issue #555) ─────────────────────────────────────────────

/// One buffered access unit awaiting codec-config recovery, held until the
/// owning [`ConfigProbe`] finds enough header data to build a [`CodecConfig`]
/// (mirrors the old whole-file `find_map` scans this replaces, just applied
/// incrementally — see the module docs' bounded-memory note).
pub(super) struct BufferedAu {
    pub(super) data: bytes::Bytes,
    pub(super) pts_uw: i128,
    pub(super) dts_uw: i128,
    /// How `dts_uw` was obtained; a timeline break needs two wire
    /// observations consistent with the program clock.
    pub(super) dts_source: DtsSource,
    /// Input byte offset of the PES packet the access unit arrived in.
    pub(super) pes_offset: u64,
    /// Whether the access unit lost bytes and is delivered flagged.
    pub(super) damaged: bool,
}

/// What holding one access unit costs against a probe backlog bound: its bytes
/// plus the entry that carries them, so many tiny units cannot hide behind a
/// byte count that ignores what they are held in.
pub(super) fn held_cost(data: &bytes::Bytes) -> usize {
    data.len()
        .saturating_add(core::mem::size_of::<BufferedAu>())
}

/// `data` as a backlog holds it: a view smaller than one TS payload is copied
/// out, so it does not keep the whole PES buffer it was cut from alive.
pub(super) fn retained_view(data: &bytes::Bytes) -> bytes::Bytes {
    if data.len() < TS_MAX_PAYLOAD_BYTES {
        bytes::Bytes::copy_from_slice(data)
    } else {
        data.clone()
    }
}

/// A payload held for a PID no PMT has claimed yet, with what the transport
/// layer established about its packet.
pub(super) struct PendingPacket {
    pub(super) pusi: bool,
    pub(super) scrambled: bool,
    pub(super) gap: bool,
    pub(super) index: u64,
    pub(super) payload: Vec<u8>,
    /// The packet's `continuity_counter` and `discontinuity_indicator`, in
    /// the transport order the packet arrived in, carried to the reassembler
    /// once a PMT claims the PID (ISO/IEC 13818-1 §2.4.3.3).
    pub(super) continuity: Option<mpeg_ts::unit::Continuity>,
}

/// One payload-bearing TS packet of an elementary-stream PID, with what the
/// transport layer established about it.
pub(super) struct EsPacket<'a> {
    pub(super) pusi: bool,
    pub(super) scrambled: bool,
    pub(super) cc_verdict: CcVerdict,
    pub(super) index: u64,
    pub(super) payload: &'a [u8],
    /// The packet's `continuity_counter` and adaptation-field
    /// `discontinuity_indicator` (ISO/IEC 13818-1 §2.4.3.3), passed through
    /// to `PesAssembler`.
    pub(super) continuity: Option<mpeg_ts::unit::Continuity>,
}

impl PendingPacket {
    /// What holding this packet costs against
    /// [`TsDemuxLimits::max_unattributed_bytes`]: its bytes plus the queue
    /// slots that carry it.
    pub(super) fn cost(&self) -> usize {
        Self::cost_of(self.payload.len())
    }

    /// [`Self::cost`] of a packet carrying `payload_len` bytes.
    pub(super) fn cost_of(payload_len: usize) -> usize {
        payload_len
            .saturating_add(core::mem::size_of::<Self>())
            .saturating_add(core::mem::size_of::<u16>())
    }
}

/// The sections of the PAT version in flight, by `section_number`.
#[derive(Default)]
pub(super) struct PatReceiving {
    pub(super) version: Option<u8>,
    pub(super) last: u8,
    pub(super) sections: BTreeMap<u8, Vec<Pid>>,
}

/// The duration a sample states when the true span does not fit its 32-bit
/// field: every bit set, the largest the field holds.
pub(super) use crate::one_behind::SATURATED_SAMPLE_DURATION;

/// Per-PID state accumulated while scanning access units for the codec
/// config. The moment enough header data is seen, [`finalize_probe`] returns
/// the finished [`CodecConfig`] and the owning [`TrackState`] moves to
/// `Parked` (backlog carried over as-is, still accumulating — see
/// [`TrackState`]). A live track whose in-band config header later changes is
/// re-probed through the same function (r04-W51).
pub(super) enum ConfigProbe {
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
    /// carries (resolves on the first access unit), else built from the first
    /// sync frame's `ac4_toc()`; a probe that reads no TOC within the probe
    /// budget or at end of input resolves to the opaque `Data` track
    /// (`ac4_data_fallback`, issue #5061).
    Ac4,
    /// Opaque PES data (#557): the config (`stream_type` + descriptors) is
    /// already fully known from the PMT, so this probe finalizes on the very
    /// first access unit — no header scan needed.
    Data,
}

pub(super) fn initial_probe(codec: Codec) -> ConfigProbe {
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
pub(super) enum VideoCodec {
    H264,
    Hevc,
    Vvc,
    Mpeg2,
}

/// Split-frame family for a [`LiveKind::Audio`] track — a PES access unit may
/// carry more than one coded frame (issue #556); each is emitted immediately
/// with its intrinsic duration (no lookahead needed, unlike video/MPEG-H).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum AudioKind {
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
pub(super) struct AudioAnchor {
    pub(super) seed: Option<AudioAnchorSeed>,
    /// Track ticks per intrinsic audio sample, `0` meaning `1`: `2` for an
    /// explicitly signalled HE-AAC track, whose media timescale is the SBR
    /// output rate while the ADTS frame spans 1024 core-rate samples.
    pub(super) duration_scale: u32,
    /// Per-PID cross-PES carry (issue #1160): the unfinished tail of the last
    /// frame of the previous PES payload — bytes that begin a valid frame
    /// header (or a 1..`HEADER_LEN` byte prefix of one) but run past that
    /// payload. Prepended to the next PES payload of the *same* PID by
    /// [`emit_audio_au`], for every audio family (MPEG audio, ADTS, AC-3,
    /// E-AC-3, DTS core). Strictly bounded by [`audio_carry_limit`]; empty
    /// after a continuity gap, a dropped PES, a codec-config change or a
    /// re-anchor ([`clear_audio_carry`]); a dangling tail at end of stream is
    /// simply never emitted.
    pub(super) carry: Vec<u8>,
    /// E-AC-3 with dependent substreams (issue #1186): hold the *final* whole
    /// access unit of each PES back in `carry` instead of emitting it, because
    /// a dependent substream that belongs to it may begin the next PES
    /// (ETSI TS 102 366 §E.1.3.1.2: dependent substreams follow their
    /// independent substream). Set from the track's `dec3` before each
    /// access unit; released with the next PES, or by `finish()`.
    pub(super) hold_final_au: bool,
    /// The wire stamps of the PES that last set `carry`, for a held access
    /// unit emitted by `finish()` (no later PES supplies one).
    pub(super) carry_provenance: Option<Provenance>,
    /// This access unit's stamp against the program clock, set before each
    /// one; `None` when the PES carried no stamp or no PCR was seen.
    pub(super) clock_lead: Option<i64>,
    /// [`Self::clock_lead`] of the last access unit whose stamp continued the
    /// cursor. `None` until one did since the anchor was (re-)established, so
    /// a stray stamp the track was anchored on vouches for nothing.
    pub(super) steady_lead: Option<i64>,
    /// How far from the cursor the last access unit's stamp was, when that
    /// stamp was left out as a stray.
    pub(super) stray_step: Option<i128>,
}

impl AudioAnchor {
    /// Record a stamp that continued the cursor. One that is a jump away from
    /// the program clock proves that the clock jumped and this access unit is
    /// the end of the old timeline: the lead of before stays the measure for
    /// the first of the new one.
    pub(super) fn note_steady_stamp(&mut self) {
        self.stray_step = None;
        let clock_jumped = self
            .clock_lead
            .zip(self.steady_lead)
            .is_some_and(|(lead, steady)| {
                (i128::from(lead) - i128::from(steady)).abs() >= MIN_STRAY_STEP_TICKS
            });
        if !clock_jumped {
            self.steady_lead = self.clock_lead.or(self.steady_lead);
        }
    }

    /// Whether a stamp `step` ticks away from the cursor is a stray one and
    /// not a jump: the program clock still runs with the cursor
    /// (ISO/IEC 13818-1 §2.4.2.2), and the stamp before it was not as far
    /// away. A stamp the next one confirms is a jump.
    pub(super) fn is_stray(&self, step: i128, threshold: i128) -> bool {
        let confirmed = self
            .stray_step
            .is_some_and(|before| (step - before).abs() <= threshold);
        if confirmed || step.abs() + threshold < MIN_STRAY_STEP_TICKS {
            return false;
        }
        match (self.clock_lead, self.steady_lead) {
            (Some(lead), Some(steady)) => {
                let moved = i128::from(lead) - i128::from(steady);
                (moved - step).abs() < moved.abs()
            }
            _ => false,
        }
    }
}

/// Smallest step from the cursor that is judged against the program clock:
/// the longest a T-STD may hold audio data (ISO/IEC 13818-1 §2.4.2.7), one
/// second. Below it a multiplexer may have moved the audio against its PCRs.
pub(super) const MIN_STRAY_STEP_TICKS: i128 = VIDEO_TIMESCALE.get() as i128;

#[derive(Clone, Copy)]
pub(super) struct AudioAnchorSeed {
    /// Track-tick cursor for the *next* frame's dts.
    pub(super) next_dts: i64,
    /// Track-tick cursor for the *next* frame's pts.
    pub(super) next_pts: i64,
    /// The unwrapped 90 kHz dts this anchor was last (re-)established from —
    /// used only to predict where the wire clock should land next (drift
    /// detection), never to re-derive a per-frame dts/pts.
    pub(super) anchor_dts_uw: i128,
    /// The unwrapped 90 kHz pts this anchor was last (re-)established from.
    pub(super) anchor_pts_uw: i128,
    /// Track ticks advanced since `anchor_dts_uw`/`anchor_pts_uw` were set.
    pub(super) ticks_since_anchor: i64,
}

/// Audio dts/pts re-anchor threshold, in milliseconds of 90 kHz clock —
/// see [`audio_discontinuity_threshold_90k`] for the derivation.
pub(super) const AUDIO_REANCHOR_THRESHOLD_MS: i128 = 20;

/// Fewest intrinsic sample periods the re-anchor threshold may span.
pub(super) const MIN_THRESHOLD_SAMPLE_PERIODS: i128 = 2;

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
pub(super) enum DtsSource {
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
pub(super) fn dts_behind_program_clock(dts: u64, pcr_base: u64) -> bool {
    let pcr = i128::from(pcr_base);
    unwrap_ts(pcr, pcr_base, dts) < pcr
}

/// A completed-but-not-yet-durationed sample, held until the *next* access
/// unit resolves its duration (video: DTS delta; MPEG-H: PTS delta — mirrors
/// the old batch demuxer's "duration = delta to the next access unit, last
/// sample reuses the previous duration" rule).
pub(super) struct PendingOneBehind {
    pub(super) data: bytes::Bytes,
    pub(super) is_sync: bool,
    pub(super) damaged: bool,
    pub(super) pts_uw: i128,
    pub(super) dts_uw: i128,
    /// The most recent decode timestamp this track observed on the wire (the
    /// slot's own, or an earlier one when the slot's `dts` was interpolated
    /// forward for a PES that carried no stamp). Only a step between two wire
    /// observations is a timeline break; an interpolated value overshooting
    /// the next real stamp is a derived guess being corrected.
    pub(super) last_wire_dts_uw: Option<i128>,
    /// The display geometry of the AU this slot was **filled** with, so its
    /// `Sample` carries the state that was in force when it arrived (the
    /// tracker may advance one access unit later).
    pub(super) display: Option<Arc<DisplayInfo>>,
    /// The `TrackUpdated` / `DisplayChanged` this access unit itself raised,
    /// released immediately before this slot's `Sample` and carrying *this*
    /// access unit's `dts`/`pts`/sync flag (design §6.5).
    pub(super) pending_events: PendingDisplayEvents,
}

/// The display events one access unit raises when its slot is released
/// (`docs/display-geometry/DESIGN.md` §6.5): a `TrackUpdated` (the codec
/// config bytes changed at this AU) and/or a `DisplayChanged` (the parsed
/// geometry changed at this AU), pushed immediately before its `Sample`.
#[derive(Default)]
pub(super) struct PendingDisplayEvents {
    pub(super) config: Option<TrackSpec>,
    pub(super) display: Option<(Arc<DisplayInfo>, DisplayChangeSet)>,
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
pub(super) struct PaffPairing {
    /// In-band SPS/PPS, for parsing slice headers.
    pub(super) params: broadcast_bitstream::slice_header::AvcParamSets,
    /// The pending sample is a first field still awaiting its second field.
    pub(super) first_field: Option<broadcast_bitstream::slice_header::AvcFieldInfo>,
}

/// Largest first-field to second-field DTS distance accepted as one frame: a
/// timestamp jump (discontinuity, rebase) between the two fields is not a pair.
pub(super) const MAX_FIELD_PAIR_DTS_TICKS: i128 = MAX_FRAME_PERIOD_TICKS as i128;

/// Clamp an unwrapped 33-bit-derived `i128` timestamp into the `i64` range
/// `Sample::timing` (`.dts`)/`Sample::timing` (`.pts`) carry. `i128` is only used internally for
/// wrap arithmetic headroom; every real value here is a small non-negative
/// multiple of the 33-bit range and fits `i64` with room to spare for
/// centuries of continuous 90 kHz runtime, so this never actually clamps in
/// practice — it exists to make the conversion a checked one, not a silent
/// truncation.
pub(super) fn to_ticks(uw: i128) -> i64 {
    uw.clamp(i64::MIN as i128, i64::MAX as i128) as i64
}

/// Debug-only [`Provenance`] for a 33-bit-wrapped TS/PES clock: the raw wire
/// value is exactly the absolute unwrapped value modulo the wrap (unwrap only
/// ever adds whole multiples of it), so it is recovered losslessly from the
/// already-unwrapped `dts`/`pts` with no extra state threaded through the
/// demux (issue #556 successor — media plane step 2c).
pub(super) fn ts_provenance(dts: i64, pts: i64) -> Provenance {
    Provenance {
        wire_dts: Some(broadcast_common::clock33::PTS_SPACE.reduce(dts.cast_unsigned())),
        wire_pts: Some(broadcast_common::clock33::PTS_SPACE.reduce(pts.cast_unsigned())),
    }
}

/// Per-track live (config-known) processing state.
pub(super) enum LiveKind {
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
    /// Opaque PES data (#557): one `Sample` per access unit, emitted as soon
    /// as its PES completes and with no stated duration (a data stream has no
    /// frame period to derive one from). `last_wire_dts_uw` is the most recent
    /// decode timestamp this track observed on the wire, for the timeline-break
    /// rule.
    Data { last_wire_dts_uw: Option<i128> },
    /// MPEG-H 3D Audio (issue #579): one opaque `Sample` per MHAS access
    /// unit — no MHAS bitstream decode, so there is no intrinsic per-sample
    /// duration to split on; duration is the one-behind PTS delta. `is_sync` is set from whether the access unit's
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
    pub(super) fn padding(&self) -> GaplessTrim {
        match self {
            Self::Audio { padding, .. } => *padding,
            _ => GaplessTrim::NONE,
        }
    }
}

pub(super) struct LiveTrack {
    pub(super) track_id: TrackId,
    pub(super) kind: LiveKind,
    /// This track's current codec config, retained so a later PMT metadata
    /// change (issue #774) and a mid-stream config change (r04-W51) can
    /// rebuild a full [`TrackSpec`] for [`DemuxEvent::TrackUpdated`].
    pub(super) config: CodecConfig,
    /// This track's media timescale, for the same [`DemuxEvent::TrackUpdated`]
    /// reconstruction.
    pub(super) timescale: broadcast_core::timescale::Timescale,
    /// The AVC/HEVC parameter sets this track has seen, tracked as each appears
    /// so a re-probe can tell a real change from a repeat and is not blind to a
    /// parameter set that arrived in an earlier access unit (r04-W51).
    pub(super) parameter_sets: ParameterSets,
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
    pub(super) config_header: Option<Vec<u8>>,
    /// Which SPS this track's pictures activate, and the display geometry
    /// that implies (`docs/display-geometry/DESIGN.md` §6.1/§6.2). `Some`
    /// only for AVC/HEVC: those are the demuxers that track display state
    /// (`Sample::display` is `None` elsewhere).
    /// `Some` for AVC/HEVC only: MPEG-2 picture geometry is not an AVC/HEVC
    /// parameter set, so that path stays untracked (`Sample::display` is
    /// `None`).
    pub(super) sps_tracker: Option<SpsTracker>,
    /// MPEG-2 video's display tracker (`docs/display-geometry/DESIGN.md`
    /// §6.4, Phase 3b): the sequence geometry in force plus the AFD / bar data
    /// under the H.262 `sequence_header()` persistence rule. `Some` only for
    /// `Codec::Mpeg2Video`.
    pub(super) mpeg2_tracker: Option<Mpeg2DisplayTracker>,
    /// The `TrackUpdated` raised by the access unit being applied, released
    /// with its slot.
    pub(super) pending_config: Option<TrackSpec>,
    /// The change resolved for the access unit being applied, not yet
    /// attached to its slot.
    pub(super) display: Option<(Arc<DisplayInfo>, DisplayChangeSet)>,
    /// Suppress the first display change after a damaged-unit promotion
    /// (issue G1), since the tracker state was seeded from a partial backlog.
    pub(super) suppress_next_display_change: bool,
    /// Persistent marker that this track was promoted from a damaged access
    /// unit (issue G1): AFD-only changes are suppressed, since the backlog
    /// that seeded the tracker may have lacked them.
    pub(super) damaged_promotion: bool,
    /// Skip the first re-probe after a damaged-unit promotion (issue G1), so
    /// the first intact access unit does not report a spurious config change.
    pub(super) skip_next_reprobe: bool,
    /// Whether the first access unit carried an HDR10+ T.35 prefix SEI.
    pub(super) hdr10plus: bool,
    /// Whether the access unit being applied lost bytes; its samples carry
    /// [`SampleFlags::damaged`].
    pub(super) damaged_au: bool,
}

impl LiveTrack {
    /// Fold one access unit through the display tracker, returning the state
    /// its `Sample` carries and remembering a resolved change for
    /// [`push_live_au`] to park on that sample's slot.
    ///
    /// Before the first resolved access unit the change is *seed-pending*:
    /// it is released with the first sample (the level-triggered start of
    /// design §5.2, Q2 = emit).
    pub(super) fn display(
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
pub(super) enum TrackState {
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
pub(super) struct ParkedTrack {
    pub(super) config: CodecConfig,
    pub(super) timescale: broadcast_core::timescale::Timescale,
    pub(super) kind: LiveKind,
    pub(super) backlog: Vec<BufferedAu>,
}

/// What [`WrapState::rebase_at_discontinuity`] concluded about a stamp that
/// arrived after a signalled time-base discontinuity (r04-W50 review).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DiscontinuityVerdict {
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
pub(super) struct WrapState {
    pub(super) initialized: bool,
    pub(super) dts_seen_real: bool,
    pub(super) prev_dts_raw: u64,
    pub(super) prev_dts_uw: i128,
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
    pub(super) discontinuity_offset: i128,
}

impl WrapState {
    /// Feed the next access unit's raw 33-bit `(pts, dts)`, returning the
    /// unwrapped `(pts, dts)` with any accumulated discontinuity offset
    /// applied.
    pub(super) fn push(
        &mut self,
        raw_pts: u64,
        raw_dts: u64,
        epoch: &mut ProgramEpoch,
    ) -> (i128, i128) {
        let (pts, dts) = self.push_unshared(raw_pts, raw_dts, epoch);
        if raw_dts != 0 {
            epoch.last = Some((raw_dts, self.prev_dts_uw));
        }
        (pts, dts)
    }

    pub(super) fn push_unshared(
        &mut self,
        raw_pts: u64,
        raw_dts: u64,
        epoch: &ProgramEpoch,
    ) -> (i128, i128) {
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
    pub(super) fn rebase_at_discontinuity(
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
pub(super) struct ProgramEpoch {
    pub(super) last: Option<(u64, i128)>,
    /// The program's most recent `PCR_base` on the 90 kHz clock
    /// (ISO/IEC 13818-1 §2.4.3.5), the reference a wire decode timestamp is
    /// checked against before a backward step is called a timeline break.
    pub(super) last_pcr_90k: Option<u64>,
    /// The `discontinuity_offset` the first stream to reach the new time base
    /// after a signalled discontinuity settled on, for the rest of the program
    /// to share; cleared when the next discontinuity is signalled.
    pub(super) splice_offset: Option<i128>,
}

/// The PMT PID of the program that declares `pid` — the key of its
/// [`ProgramEpoch`] (the PID itself when no PMT declares it yet).
pub(super) fn program_key(declarers: &BTreeMap<Pid, BTreeSet<Pid>>, pid: Pid) -> Pid {
    declarers
        .get(&pid)
        .and_then(|pmts| pmts.iter().next().copied())
        .unwrap_or(pid)
}

/// A PID's reassembly engine: PES access units, or PSI/private sections
/// (issue #576) — chosen once at PID discovery from [`data_carriage`] (a
/// decoded [`Codec`] or a PES-carried [`Codec::Data`] always gets
/// [`Carrier::Pes`]).
pub(super) enum Carrier {
    Pes(alloc::boxed::Box<PesAssembler>),
    Section(SectionReassembler),
}

/// The reassembly engine a newly-discovered `codec` should use.
pub(super) fn initial_carrier(codec: Codec, max_pes_unit_bytes: NonZeroUsize) -> Carrier {
    match codec {
        Codec::Data(stream_type) if data_carriage(stream_type) == DataCarriage::Sections => {
            Carrier::Section(SectionReassembler::default())
        }
        _ => Carrier::Pes(alloc::boxed::Box::new(PesAssembler::with_on_gap(
            max_pes_unit_bytes.get(),
            OnGap::HandOut,
        ))),
    }
}

/// Whether the PES the assembler is currently building is whole.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PesAssembly {
    Whole,
    Damaged,
}

/// Per-PID (elementary stream) engine state.
pub(super) struct StreamState {
    pub(super) codec: Codec,
    pub(super) descriptors: Vec<u8>,
    pub(super) carrier: Carrier,
    /// Previous access unit's resolved `(pts, dts)` — the base a PES carrying
    /// none of its own is interpolated *forward* from (see
    /// [`StreamState::frame_period`]).
    pub(super) fallback: (u64, u64),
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
    /// long one (r04-W48). The T-STD instead derives them: §2.4.2.6 lets the
    /// decoding times of access units that directly follow access unit j,
    /// carrying no DTS or PTS field of their own, be derived from information
    /// in the elementary stream. The closest
    /// container-level estimate of that information is the observed spacing
    /// between stamped access units, which is what this holds.
    ///
    /// `None` until two stamped access units have been seen — a lone
    /// unstamped packet has nothing to interpolate from and keeps the old
    /// verbatim-fallback behaviour rather than inventing a period.
    pub(super) frame_period: Option<u64>,
    /// The DTS of the most recent *stamped* access unit, which is what a new
    /// stamped access unit measures its period against. Kept separate from
    /// [`StreamState::fallback`] because an unstamped access unit advances
    /// `fallback` (that is the interpolation) without being a clock
    /// observation to measure against.
    pub(super) last_stamped_dts: Option<u64>,
    /// Access units seen since that stamped one, so the span it covers is
    /// divided by the right count when the next stamp arrives.
    pub(super) units_since_stamped: u64,
    pub(super) has_any: bool,
    pub(super) wrap: WrapState,
    /// Key of the [`ProgramEpoch`] this PID's stamps are unrolled in, fixed at
    /// registration.
    pub(super) epoch_key: Pid,
    /// Always `Some` except transiently inside [`advance_track`].
    pub(super) track: Option<TrackState>,
    /// This PID's most recent observed inter-access-unit spacing (90 kHz
    /// ticks), used as the step when a signalled discontinuity rebases the
    /// timeline (r04-W50). `0` until a plausible step has been seen, in which
    /// case the rebase falls back to a single tick — monotonic, which is the
    /// invariant that matters.
    pub(super) last_frame_period: i128,
    /// The last [`FRAME_PERIOD_WINDOW`] plausible inter-access-unit steps, from
    /// which the median — and so both the interpolation period and the rebase
    /// step — is taken (r04-W48/W50 review).
    pub(super) recent_steps: FramePeriodWindow,
    /// A signalled time-base discontinuity was observed on this program and
    /// this PID has not yet seen the first access unit of the new base: the
    /// next `(pts, dts)` it resolves is fed to
    /// [`WrapState::rebase_at_discontinuity`] so its decode timeline continues
    /// from where the old base left off instead of jumping backwards
    /// (r04-W50).
    pub(super) pending_rebase: bool,
    /// Whether the PES the assembler is currently building is whole: `false`
    /// once a continuity-counter gap — or a signalled discontinuity — lost one
    /// of its 184-byte payloads. It is dropped on completion rather than
    /// delivered truncated (r04-W49). Set once and never cleared by a later
    /// packet in the same unit; only the next `payload_unit_start` starts a
    /// fresh, whole unit. Unused for a non-PES carrier.
    pub(super) pes_assembly: PesAssembly,
    /// Whether the last packet delivered on this PID filled its whole
    /// 184-byte payload. The final packet of an unbounded PES is normally
    /// short (adaptation-field stuffing), so a full one directly before a
    /// continuity gap at the next `payload_unit_start` is the only evidence an
    /// unbounded PES lost its tail rather than ended at a seam.
    pub(super) last_payload_full: bool,
    /// The `PES_packet_length` this PID's in-progress PES declared, once its
    /// header bytes have been received; `0` while unknown or for an unbounded
    /// PES (ISO/IEC 13818-1 §2.4.3.7 — `0` means unbounded, the ordinary
    /// video case). Compared against [`StreamState::pes_received`] at
    /// completion to decide whether a gap on the *next* packet actually lost
    /// anything (r04-W49).
    pub(super) pes_declared_len: u16,
    /// The first bytes of the unit in progress, up to its `PES_packet_length`.
    pub(super) pes_header: [u8; PES_LENGTH_FIELD_END],
    /// Bytes of the in-progress PES received so far (header + payload), for
    /// the [`StreamState::pes_declared_len`] comparison. Reset on every
    /// `payload_unit_start`.
    pub(super) pes_received: usize,
    /// Byte offset of the in-progress PES unit's first packet in the input,
    /// so a unit dropped whole can report where it was.
    pub(super) pes_start_offset: u64,
    /// Running total of bytes held in `track`'s `Probing`/`Parked` backlog —
    /// enforces [`TsDemuxLimits::max_probe_backlog_bytes`] (issue B8). Kept in sync on every
    /// [`advance_track`] push (never re-walked from the `Vec`), and reset to
    /// `0` when the backlog is abandoned (see [`abandon_backlog`]); `0` and
    /// unused once `track` is `Live` or `Abandoned`.
    pub(super) backlog_bytes: usize,
    /// The caller's [`TsDemuxLimits::max_probe_backlog_bytes`].
    pub(super) max_backlog_bytes: usize,
    /// Bytes this PID's PES assembler has allocated, as last counted into
    /// [`StreamingTsDemux::pes_total`].
    pub(super) pes_held: usize,
    /// While an audio PID is still `Probing`: the last bytes (at most
    /// [`audio_probe_window`]) of the access units already seen, joined in
    /// front of the next one so a frame header (or, for E-AC-3, a whole frame)
    /// that straddles a PES boundary can still resolve the track's config
    /// (issue #1160). Empty otherwise.
    pub(super) probe_tail: Vec<u8>,
    /// Access units pushed while this PID was `Probing` (saturating). Bounds
    /// how long an unresolved probe may hold back later PIDs
    /// ([`PROBE_HEAD_BLOCK_AUS`]).
    pub(super) probe_aus: u32,
    /// E-AC-3 only: payloads that re-walked a non-empty held window (saturating). Past
    /// [`EAC3_PROBE_FULL_WALKS`] the walk is gated (see there).
    pub(super) probe_walks: u32,
    /// E-AC-3 only: length of the window at the last full walk.
    pub(super) probe_walked_len: usize,
    /// Payload-bearing TS packets delivered to this PID (saturating), counting
    /// those replayed from `unattributed`. Zero means the PID has been
    /// completely silent since it was declared (half the backlog bound).
    pub(super) payload_packets: u32,
    /// Whether this PID's probe was resolved from a damaged access unit
    /// (issue G1), so its initial `DisplayChanged` is suppressed.
    pub(super) damaged_promotion: bool,
    /// [`StreamingTsDemux::packet_index`] when this PID was declared, the age
    /// base for [`StreamingTsDemux::stuck_head_input_packets`].
    pub(super) declared_at_packet: u64,
    /// Set by [`StreamingTsDemux::release_silent_heads`] while this PID had
    /// sent nothing: it no longer blocks the PIDs behind it, even after it
    /// starts sending.
    pub(super) unit_released: bool,
    /// Bytes were lost from the unit being assembled (a continuity gap on one
    /// of its own continuation packets), under
    /// [`UnitLossPolicy::DeliverFlagged`].
    pub(super) unit_lost: bool,
    /// The unit now being handed on lost bytes: its samples carry the flag.
    pub(super) unit_damaged: bool,
    /// PES units of this PID dropped whole because they lost bytes.
    pub(super) units_dropped: u64,
    /// Whether the unit in progress is already counted in `units_dropped`.
    pub(super) unit_drop_counted: bool,
    /// Whether [`report_never_intact`] has already spoken for this PID.
    pub(super) never_intact_reported: bool,
}

/// Report a completed PES unit dropped whole because bytes were lost from it.
pub(super) fn events_dropped_unit(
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
pub(super) fn timeline_repair_damage(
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
pub(super) fn video_step(from: i128, to: i128) -> TimelineStep {
    TimelineStep::new(to_ticks(to.saturating_sub(from)), VIDEO_TIMESCALE)
}

/// Report one track's timeline break (issue #4196): the per-track
/// [`DiscontinuityKind::TimelineReanchored`] event a consumer flushes its
/// decoder on, and beside it the [`DamageKind::TimelineRepaired`] report. The
/// event's contract is per track — its `track` field names the one the break
/// was observed on — so every track whose timeline stepped is reported, not
/// only the audio one. Both carry the signed step from `from` to `to`.
pub(super) fn report_timeline_break(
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
pub(super) fn report_parse_findings(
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
pub(super) fn report_degradation(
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
    pub(super) fn live_track(&self) -> Option<TrackId> {
        match &self.track {
            Some(TrackState::Live(live)) => Some(live.track_id),
            _ => None,
        }
    }

    /// The media time of this PID's most recently delivered access unit, in
    /// the 90 kHz PES clock, when it has one.
    pub(super) fn media_time(&self) -> Option<MediaTimeRange> {
        if !self.has_any {
            return None;
        }
        let pts = i64::try_from(self.fallback.0).ok()?;
        Some(MediaTimeRange::at(VIDEO_TIMESCALE, pts))
    }

    /// Count the unit in progress as dropped, once.
    pub(super) fn note_unit_dropped(&mut self) {
        if !self.unit_drop_counted {
            self.unit_drop_counted = true;
            self.units_dropped = self.units_dropped.saturating_add(1);
        }
    }

    /// Report a degradation on this PID.
    pub(super) fn report(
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
    pub(super) fn note_pes_bytes(&mut self, pusi: bool, payload: &[u8]) -> Result<()> {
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
    pub(super) fn damage(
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
    pub(super) fn restart_timeline(&mut self, max_pes_unit_bytes: NonZeroUsize) {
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
