//! [`DemuxEvent`] — the streaming-demux event vocabulary, and
//! [`EventProvenance`], its container-native "where did this come from"
//! sidecar.
//!
//! Moved out of `transmux/src/ts_demux.rs` (media plane step 2e): that module
//! was the *only* place this type was defined, but it is not TS-only —
//! [`crate::flv_stream::StreamingFlvDemux`] emits it too (`use
//! crate::ts_demux::DemuxEvent` was the tell). Two variants were TS-specific
//! in a supposedly neutral enum: `Discontinuity { pid: u16 }` hardcoded an
//! MPEG-2 TS PID, and `Pcr(PcrSample)` wrapped the whole TS-shaped
//! [`crate::ir::PcrSample`] (`pid` + `packet_index` + `discontinuity` bool)
//! directly. Both are folded into a provenance-carrying shape here: the
//! concept (a discontinuity was observed; a clock reference was observed)
//! stays in the primary variant, and the TS-only *identity* detail (which PID,
//! which packet) moves into [`EventProvenance`] — `None`/absent for a
//! container that has no such identity (FLV has no PID concept at all).

use super::audio_meta::AudioLanguage;
use super::audio_meta::ComponentMetadata;
use super::display::{DisplayChangeSet, DisplayInfo};
use super::ids::ProgramNumber;
use super::sample::Sample;
use super::track::TrackSpec;
use alloc::sync::Arc;
use alloc::vec::Vec;
use broadcast_core::damage::{Damage, DamageKind, MediaTimeRange, Severity};
use broadcast_core::error::WireError;
use broadcast_core::ids::TrackId;
use broadcast_core::range::ByteRange;
use dvb_si::tables::pmt::StreamType;
use mpeg_ts::pid::Pid;

/// A TS packet's size in bytes, widened for byte-offset arithmetic.
const TS_PACKET_BYTES: u64 = mpeg_ts::ts::TS_PACKET_SIZE as u64;

/// Container-native identity for a [`DemuxEvent`] that is not itself part of
/// the neutral vocabulary — e.g. the MPEG-2 TS PID a
/// [`DemuxEvent::Discontinuity`] / [`DemuxEvent::ClockReference`] was observed
/// on. Every field is `Option`: `None` means "this container has no
/// equivalent", never a fabricated value — a demuxer with no PID concept
/// (FLV, RTP) simply never populates `pid`.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EventProvenance {
    /// The MPEG-2 TS PID this event was observed on (ISO/IEC 13818-1
    /// §2.4.3.2), when the source container is TS.
    pub pid: Option<Pid>,
    /// 0-based index of the source packet the event was observed at, in
    /// whatever unit the container demuxes in (e.g. the 188-byte TS packet
    /// index), when the container has one.
    pub packet_index: Option<u64>,
    /// The MPEG-2 TS `program_number` (ISO/IEC 13818-1 §2.4.4.9, PAT/PMT)
    /// the event is attributed to, when the container has programs and the
    /// attribution is known. Today only [`DemuxEvent::ClockReference`] sets
    /// it: the program whose PMT names the carrying PID as its `PCR_PID`.
    /// `None` means "not attributable (yet)" — never a fabricated value; see
    /// [`DemuxEvent::ClockReference`] for the pre-PMT behaviour.
    pub program_number: Option<u16>,
}

/// A signed distance on a media timeline: ticks of one timescale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimelineStep {
    ticks: i64,
    timescale: broadcast_core::timescale::Timescale,
}

impl TimelineStep {
    /// A step of `ticks` (negative for a step back) at `timescale`.
    #[must_use]
    pub const fn new(ticks: i64, timescale: broadcast_core::timescale::Timescale) -> Self {
        Self { ticks, timescale }
    }

    /// The signed tick count.
    #[must_use]
    pub const fn ticks(&self) -> i64 {
        self.ticks
    }

    /// The time base of [`Self::ticks`].
    #[must_use]
    pub const fn timescale(&self) -> broadcast_core::timescale::Timescale {
        self.timescale
    }
}

impl core::fmt::Display for TimelineStep {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{:+} @ {} Hz", self.ticks, self.timescale)
    }
}

/// Why a [`DemuxEvent::Discontinuity`] was raised. `#[non_exhaustive]`: a
/// future discontinuity source (e.g. issue #778's continuity-counter gap)
/// adds a variant, not a breaking change.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiscontinuityKind {
    /// An explicit MPEG-2 TS adaptation-field `discontinuity_indicator`
    /// (ISO/IEC 13818-1 §2.4.3.5) — the source signalled the gap itself.
    /// Driven strictly by that bit, nothing else (issue #778 keeps a
    /// continuity-counter gap on the same PID a separate, undecided kind, not
    /// folded into this one).
    Signalled,
    /// One track's timeline was re-anchored, so its timestamps jump here: a
    /// live audio track's frame-exact dts/pts anchor drifted from the wire
    /// PES clock past the re-anchor threshold (a genuine splice/encoder
    /// restart, not the 90 kHz/sample-rate rounding drift a real muxer accrues
    /// by construction, which the anchor absorbs silently — see `ts_demux`'s
    /// `audio_discontinuity_threshold_90k` for the threshold and its
    /// derivation), or a track's decode timestamp stepped backwards. The
    /// report is **per track**: `track` names the one that stepped, so a
    /// multi-track break publishes one event for every track it affected
    /// (issue #4196), and the reader also publishes the matching
    /// [`DamageKind::TimelineRepaired`](broadcast_core::damage::DamageKind::TimelineRepaired)
    /// report for the same track.
    TimelineReanchored {
        /// How far the track's timeline moved: negative for a step back.
        step: TimelineStep,
    },
    /// A per-PID buffer cap was exceeded and the in-flight payload was
    /// dropped to keep memory bounded (e.g. [`crate::ts_demux::StreamingTsDemux`]'s
    /// caller-supplied PES unit cap, for a stalled PES that never sees a fresh
    /// `payload_unit_start`).
    BudgetExceeded {
        /// Bytes discarded when the cap tripped.
        bytes: u64,
    },
}

impl DiscontinuityKind {
    /// A short, stable label for this kind — used by `Display`.
    pub fn name(&self) -> &'static str {
        match self {
            DiscontinuityKind::Signalled => "signalled",
            DiscontinuityKind::TimelineReanchored { .. } => "timeline reanchored",
            DiscontinuityKind::BudgetExceeded { .. } => "budget exceeded",
        }
    }
}

broadcast_core::impl_spec_display!(DiscontinuityKind);

/// Why a [`DemuxEvent::TrackAbandoned`] was raised. `#[non_exhaustive]`: a
/// future abandonment cause adds a variant, not a breaking change.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AbandonReason {
    /// The track's codec config never became recoverable before end of
    /// input (e.g. a PMT-listed H.264 PID whose SPS/PPS never arrived) —
    /// [`DemuxEvent::TrackAdded`] never fired for it.
    ConfigUnrecoverable,
    /// A per-PID probe/parked backlog byte cap was exceeded before the
    /// track's config resolved (e.g. [`crate::ts_demux::StreamingTsDemux`]'s
    /// `MAX_PROBE_BACKLOG_BYTES`) — permanently abandoned, never promoted to
    /// live.
    BudgetExceeded,
    /// The track's sample entry names a codec transmux cannot reconstruct into
    /// a [`CodecConfig`](crate::pipeline::CodecConfig) (a QuickTime
    /// hint/chapter track, `c608`/`c708`, GoPro `gpmd`, …).
    UnsupportedSampleEntry {
        /// The rejected sample entry's four-CC, e.g. `b"tmcd"`.
        fourcc: [u8; isobmff::box_types::BOX_TYPE_SIZE],
        /// The sample-entry parser's own message when the four-CC is known but
        /// its body failed to parse (issue #952): the real cause, not just the
        /// entry name.
        detail: Option<alloc::string::String>,
    },
    /// The sample entry is a known box this crate parses but has no
    /// [`CodecConfig`](crate::pipeline::CodecConfig) reconstruction for, so
    /// there is no single four-CC to name (the whole entry is unsupported).
    UnsupportedCodec,
    /// The container encrypts the track's frames under a scheme the IR does not
    /// carry (Matroska `ContentEncryption`): its bytes are ciphertext, and
    /// announcing the track would pass them on as clear coded data.
    ContentEncrypted,
    /// The `trak` was too structurally malformed to reach its sample entry
    /// (it lacked the named box).
    MalformedTrack {
        /// The box the walk required and did not find.
        expected: &'static str,
    },
}

impl AbandonReason {
    /// A short, stable label for this reason — used by `Display`.
    pub fn name(&self) -> &'static str {
        match self {
            AbandonReason::ConfigUnrecoverable => "config unrecoverable",
            AbandonReason::BudgetExceeded => "budget exceeded",
            AbandonReason::UnsupportedSampleEntry { .. } => "unsupported sample entry",
            AbandonReason::UnsupportedCodec => "unsupported codec",
            AbandonReason::ContentEncrypted => "content encrypted",
            AbandonReason::MalformedTrack { .. } => "malformed track",
        }
    }
}

broadcast_core::impl_spec_display!(AbandonReason);

/// What degraded the input signal — a condition the source container reported
/// that the demuxer cannot repair (issue #778). `#[non_exhaustive]`: a future
/// degradation source (e.g. RTP sequence-number gap) adds a variant, not a
/// breaking change.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputDegradation {
    /// The `transport_error_indicator` bit was set in the TS header
    /// (ISO/IEC 13818-1 §2.4.3.2) — the demodulator could not correct this
    /// packet.
    TransportError,
    /// A continuity-counter fault on one PID (ISO/IEC 13818-1 §2.4.3.3; ETSI
    /// TR 101 290 1.4), counted per packet on payload-bearing non-null
    /// packets only: a counter jump, a same-counter packet that is not a
    /// byte-identical repeat (PCR field excepted), or an identical repeat
    /// beyond the ONE duplicate the spec allows (`got` is then the last
    /// counter, one entry per excess packet). Excluded: the one legal
    /// duplicate and signalled discontinuities (`discontinuity_indicator` in
    /// the adaptation field). `expected` is the *last-observed* CC + 1 mod 16;
    /// `got` is the wire value that arrived. The entry names no PID itself:
    /// see the collected form's `degraded_at` /
    /// [`DemuxEvent::InputDegraded`]'s `provenance`.
    ContinuityGap {
        /// The expected counter (`last_cc + 1 & 0x0F`).
        expected: u8,
        /// The counter value that arrived on the wire.
        got: u8,
    },
    /// An H.264/H.265 NAL that carries a parameter-set header (SPS/PPS, or
    /// VPS) was **rejected** as unusable for a decoder configuration and
    /// ignored (issue #1171): it was empty or longer than the `u16` length
    /// field of an `avcC`/`hvcC` record (ISO/IEC 14496-15:2017 §5.3.3.1.2 /
    /// §8.3.3.1.2), had a wrong NAL header, or was an SPS that does not parse.
    /// The track's current config is unchanged and no `TrackAdded` /
    /// `TrackUpdated` is raised for it. One event per rejected NAL.
    InvalidParameterSet,
    /// A whole container unit (a Program Stream pack, an RTP packet, an fMP4
    /// `moof` fragment) failed to parse and was **skipped**; the demuxer
    /// resynchronised on the next unit and carried on instead of failing the
    /// whole input (audit T16, #1144). `position` is the unit's byte offset
    /// for byte-stream inputs (PS pack, fMP4 box) and its index in the packet
    /// list for packet-list inputs (batch RTP).
    MalformedUnit {
        /// Byte offset / packet index of the skipped unit (see variant docs).
        position: u64,
    },
    /// A byte-stream TS input **lost sync** (ISO/IEC 13818-1 §2.4.3.2): a
    /// packet's `sync_byte` was not `0x47` (or garbage sat between packets), so
    /// `dropped_bytes` bytes starting at byte `offset` were discarded until the
    /// resynchroniser re-locked on a run of sync bytes. Whatever those bytes
    /// carried (PES payload, a PSI section) is lost. One event per discarded
    /// span, including the bytes before the first lock (a capture that starts
    /// mid-packet). `provenance.packet_index` is the index of the next intact
    /// packet.
    SyncLoss {
        /// Byte offset of the first discarded byte, from the start of the input.
        offset: u64,
        /// Number of bytes discarded before sync was re-acquired.
        dropped_bytes: u64,
    },
    /// The TS input **ended on a truncated packet**: `dropped_bytes` (fewer than
    /// a whole packet) trailing bytes starting at `offset` were discarded.
    TruncatedPacket {
        /// Byte offset of the first discarded byte, from the start of the input.
        offset: u64,
        /// Number of trailing bytes discarded.
        dropped_bytes: u64,
    },
    /// A payload-bearing TS packet on a PES-carried PID had
    /// `transport_scrambling_control != 0` (ISO/IEC 13818-1 §2.4.3.3 Table
    /// 2-4): its payload is ciphertext the demuxer cannot read, so it was
    /// **dropped**, and the access unit it belonged to is damaged and not
    /// delivered. One event per scrambled packet.
    Scrambled,
    /// A PES unit ended before its declared `PES_packet_length`
    /// (ISO/IEC 13818-1 Table 2-21) — the bytes simply had not arrived when
    /// the next `payload_unit_start_indicator` began the following unit (a
    /// stream join, the norm on mid-stream captures). Nothing is lost: the
    /// unit's payload is kept as received. Reported, not dropped, so a
    /// consumer can tell a short unit apart from a complete one.
    PesUnitTruncated {
        /// The `PES_packet_length` the unit declared (bytes after that field).
        declared: usize,
        /// The bytes that actually followed the length field.
        available: usize,
    },
    /// A PMT-declared elementary stream never yielded an intact unit: every
    /// unit it carried lost bytes and was dropped, so it announced no track.
    /// Raised once per stream, at the end of the input and when the PMT drops
    /// or replaces the stream; a stream that later configures raises none. The
    /// PID is the event's provenance.
    StreamNeverIntact {
        /// The PMT's `stream_type` for the PID, when a PMT stated one.
        stream_type: Option<u8>,
        /// How many units of the stream were dropped.
        units_dropped: u64,
    },
    /// A final container unit's declared size ran past the end of the input.
    /// Every sample fully inside the input was still delivered; nothing after
    /// the truncated unit was read.
    TruncatedUnit {
        /// Absolute byte offset of the truncated unit.
        position: u64,
    },
}

impl InputDegradation {
    /// The kind of report this degradation produces.
    pub fn damage_kind(&self) -> DamageKind {
        match self {
            InputDegradation::InvalidParameterSet => DamageKind::MetadataSkipped,
            InputDegradation::SyncLoss { .. } => DamageKind::Resynchronised,
            InputDegradation::PesUnitTruncated { .. }
            | InputDegradation::TruncatedPacket { .. }
            | InputDegradation::TruncatedUnit { .. } => DamageKind::InputTruncated,
            InputDegradation::TransportError
            | InputDegradation::ContinuityGap { .. }
            | InputDegradation::MalformedUnit { .. }
            | InputDegradation::StreamNeverIntact { .. }
            | InputDegradation::Scrambled => DamageKind::MediaUnitDropped,
        }
    }

    /// The severity of report this degradation produces: a short PES unit
    /// that lost no bytes is informational, everything else costs content.
    pub fn damage_severity(&self) -> Severity {
        match self {
            InputDegradation::InvalidParameterSet | InputDegradation::PesUnitTruncated { .. } => {
                Severity::Informational
            }
            _ => Severity::Degraded,
        }
    }

    /// The structure this degradation damaged, in the format's own terms.
    pub fn damage_what(&self) -> &'static str {
        match self {
            InputDegradation::InvalidParameterSet => "parameter set",
            InputDegradation::PesUnitTruncated { .. } => "PES packet",
            InputDegradation::StreamNeverIntact { .. } => "elementary stream",
            InputDegradation::MalformedUnit { .. } | InputDegradation::TruncatedUnit { .. } => {
                "container unit"
            }
            _ => "TS packet",
        }
    }

    /// The report for this degradation, located at `provenance` and, when the
    /// caller has resolved them, at `track` and `media_time`.
    ///
    /// A loss whose bytes are not in the input at all (dropped packets, a
    /// truncated tail) carries a zero-length [`ByteRange`] marking where it
    /// was observed; a discarded span carries the bytes it covered.
    pub fn to_damage(
        &self,
        track: Option<TrackId>,
        media_time: Option<MediaTimeRange>,
        provenance: EventProvenance,
    ) -> Damage {
        let packet_range = provenance
            .packet_index
            .map(|index| ByteRange::new(index.saturating_mul(TS_PACKET_BYTES), TS_PACKET_BYTES));
        let (range, cause) = match *self {
            InputDegradation::SyncLoss {
                offset,
                dropped_bytes,
            }
            | InputDegradation::TruncatedPacket {
                offset,
                dropped_bytes,
            } => (Some(ByteRange::new(offset, dropped_bytes)), None),
            InputDegradation::MalformedUnit { position }
            | InputDegradation::TruncatedUnit { position } => {
                (Some(ByteRange::new(position, 0)), None)
            }
            InputDegradation::ContinuityGap { .. } => {
                let observed = provenance
                    .packet_index
                    .map(|index| ByteRange::new(index.saturating_mul(TS_PACKET_BYTES), 0));
                (observed, None)
            }
            InputDegradation::PesUnitTruncated {
                declared,
                available,
            } => (
                packet_range,
                Some(WireError::from(broadcast_core::error::LengthMismatch::new(
                    "PES_packet_length",
                    declared,
                    available,
                ))),
            ),
            _ => (packet_range, None),
        };
        let mut damage = Damage::new(
            self.damage_kind(),
            self.damage_severity(),
            self.damage_what(),
        );
        if let Some(range) = range {
            damage = damage.with_byte_range(range);
        }
        if let Some(track) = track {
            damage = damage.with_track(track);
        }
        if let Some(media_time) = media_time {
            damage = damage.with_media_time(media_time);
        }
        if let Some(cause) = cause {
            damage = damage.with_cause(cause);
        }
        if let InputDegradation::StreamNeverIntact { units_dropped, .. } = *self {
            damage = damage.with_ordinal(units_dropped);
        }
        damage
    }

    /// A short, stable label for this degradation — used by `Display`.
    pub fn name(&self) -> &'static str {
        match self {
            InputDegradation::TransportError => "transport error",
            InputDegradation::ContinuityGap { .. } => "continuity gap",
            InputDegradation::InvalidParameterSet => "invalid parameter set",
            InputDegradation::MalformedUnit { .. } => "malformed unit",
            InputDegradation::SyncLoss { .. } => "sync loss",
            InputDegradation::TruncatedPacket { .. } => "truncated packet",
            InputDegradation::Scrambled => "scrambled",
            InputDegradation::PesUnitTruncated { .. } => "truncated PES unit",
            InputDegradation::StreamNeverIntact { .. } => "stream without an intact unit",
            InputDegradation::TruncatedUnit { .. } => "truncated unit",
        }
    }
}

broadcast_core::impl_spec_display!(InputDegradation);

/// One [`DemuxEvent::InputDegraded`] as kept on the collected form's `degraded_at`:
/// the [`InputDegradation`] plus *where* it was observed, so a consumer can
/// tell damage on an unused data PID (a DSM-CC carousel) from damage on a
/// track it keeps. `#[non_exhaustive]`: build one with [`DegradationRecord::new`].
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DegradationRecord {
    /// What degraded.
    pub kind: InputDegradation,
    /// The track the carrying PID maps to. On a collected `degraded_at`
    /// record from the one-shot TS demuxer this is resolved against the final
    /// the collected tracks (match on
    /// `spec.source_pid == provenance.pid`), so damage seen before a Data /
    /// DSM-CC PID was announced still names its track (issue #1348). `None`
    /// means the PID never became a track, or the damage is stream-wide
    /// (`provenance.pid == None`, e.g. sync loss); never fabricated. The live
    /// [`DemuxEvent::InputDegraded::track`] is only what had resolved when the
    /// event fired, so it may be `None` for a PID that later becomes a track.
    pub track: Option<TrackId>,
    /// The TS PID and packet index the event was observed at.
    pub provenance: EventProvenance,
}

impl DegradationRecord {
    /// Build a record from the fields of a [`DemuxEvent::InputDegraded`].
    pub fn new(
        kind: InputDegradation,
        track: Option<TrackId>,
        provenance: EventProvenance,
    ) -> Self {
        Self {
            kind,
            track,
            provenance,
        }
    }
}

/// One elementary stream a program's PMT lists
/// ([`DemuxEvent::ProgramDeclared`]): its PID, its `stream_type` and its
/// `ES_info` descriptor loop, typed for a track picker. Carrying this
/// declares no track.
#[non_exhaustive]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredComponent {
    elementary_pid: Pid,
    stream_type: StreamType,
    es_info_descriptors: Vec<u8>,
    metadata: ComponentMetadata,
}

impl DeclaredComponent {
    /// A declared elementary stream: its PID, `stream_type` and the raw PMT
    /// `ES_info` descriptor-loop bytes (empty when the PMT lists none).
    pub fn new(elementary_pid: Pid, stream_type: StreamType, es_info_descriptors: Vec<u8>) -> Self {
        Self {
            elementary_pid,
            stream_type,
            metadata: ComponentMetadata::from_es_info(&es_info_descriptors),
            es_info_descriptors,
        }
    }

    /// The elementary stream PID (ISO/IEC 13818-1 §2.4.4.9, `elementary_PID`).
    pub fn elementary_pid(&self) -> Pid {
        self.elementary_pid
    }

    /// The `stream_type` byte the PMT states (ISO/IEC 13818-1 Table 2-34).
    pub fn stream_type(&self) -> StreamType {
        self.stream_type
    }

    /// The raw `ES_info` descriptor-loop bytes, verbatim.
    pub fn es_info_descriptors(&self) -> &[u8] {
        &self.es_info_descriptors
    }

    /// Every `subtitling_descriptor` (ETSI EN 300 468 §6.2.41) entry, in
    /// loop order.
    pub fn subtitling(&self) -> &[dvb_si::descriptors::subtitling::SubtitlingEntry] {
        self.metadata.subtitling()
    }

    /// Every `teletext_descriptor` (ETSI EN 300 468 §6.2.43) entry, in loop
    /// order.
    pub fn teletext(&self) -> &[dvb_si::descriptors::teletext::TeletextEntry] {
        self.metadata.teletext()
    }

    /// Every `ISO_639_language_descriptor` (ISO/IEC 13818-1 §2.6.18) entry as
    /// a language code and `audio_type` pair, in loop order.
    pub fn languages(&self) -> &[AudioLanguage] {
        self.metadata.languages()
    }
}

/// A demux event, drained incrementally from a streaming demuxer (issue #555:
/// [`crate::ts_demux::StreamingTsDemux`]; issue #738:
/// [`crate::flv_stream::StreamingFlvDemux`]).
///
/// This is deliberately **not** a universal cross-crate event enum: it is the
/// demux family's own vocabulary (every variant is something a container
/// *demuxer* can observe), not shared with the segmenter/packetiser families,
/// which name their own `Out` types (media plane step 2e, spec §6 "Drive
/// shape, not vocabulary").
///
/// # Event order within one drain
///
/// Observation order **per emission class, not wire order across classes**:
/// [`DemuxEvent::ClockReference`], [`DemuxEvent::Discontinuity`], and
/// section-carried [`DemuxEvent::Sample`]s are emitted at observation time
/// (`LiveKind::Section` pushes immediately, no lookahead), while PES-carried
/// [`DemuxEvent::Sample`]s lag by one access unit (`advance_one_behind`). A
/// consumer projecting a sparse/section event onto the media timeline must
/// anchor it on the most recent [`DemuxEvent::ClockReference`], never on the
/// position of a neighbouring PES-carried [`DemuxEvent::Sample`].
///
/// # Removal semantics (issue #774)
///
/// No [`DemuxEvent::Sample`] for a removed `track_id` is ever queued after
/// that track's [`DemuxEvent::TrackRemoved`] — the demuxer flushes or drops
/// that PID's pending payload first. Removal tracks the **declared** set
/// only (a PMT version change that no longer lists a PID) — it is never
/// synthesised from a silence timeout or any other absence heuristic.
#[non_exhaustive]
#[derive(Debug, Clone)]
pub enum DemuxEvent {
    /// New track discovered. The codec config is fully recovered by the time
    /// this fires — an opaque [`crate::pipeline::CodecConfig::Data`] track
    /// fires on its very first access unit, since its config needs no
    /// in-band header at all.
    TrackAdded(TrackSpec),
    /// An existing track's metadata changed in place. Carries the track's
    /// full, current [`TrackSpec`] — always the same `track_id`, so a consumer
    /// that replaces its stored spec keyed by `track_id` keeps its timeline.
    ///
    /// Three independent causes raise it today:
    /// - TS (issue #774): the PMT-derived metadata changed — its
    ///   `es_info_descriptors` (e.g. a corrected `ISO_639_language_descriptor`,
    ///   or a broadcaster's programme-to-slate PMT that lists fewer
    ///   descriptors) — with the codec config **unchanged**, since
    ///   PMT-declared config recovery stays single-shot and permanent. It is
    ///   raised when the PMT is processed, so it has no ordering relationship
    ///   to the track's samples beyond arriving between two of them.
    /// - TS (r04-W51): the in-band AVC/HEVC parameter sets or the AAC ADTS
    ///   header changed (SD/HD switch, re-encode, slate), so `config` **does**
    ///   change. For video it is released after the last sample of the old
    ///   config and immediately before the first sample under the new one (and
    ///   immediately before that access unit's [`DemuxEvent::DisplayChanged`],
    ///   when one fires).
    /// - FLV (r04-W13): the publisher re-sent the track's sequence header
    ///   (`AVCPacketType`/`AACPacketType` == 0), which encoders do routinely
    ///   after a resolution, profile, sample-rate or channel-count change. Here
    ///   `config` **does** change.
    ///
    /// Whenever `config` changes a consumer must treat the event as "reload the
    /// init segment / rebuild the sample-entry" — the previous config described
    /// a stream that is no longer being sent. **Independent causes are
    /// independent events**: a broadcaster that changes the PMT *and* the SPS at
    /// the same programme switch produces two events (descriptors first, config
    /// unchanged; then the config change), each carrying the full current
    /// spec. Replacing the stored spec by `track_id` is therefore idempotent,
    /// and a consumer that only needs the picture shape can listen to
    /// [`DemuxEvent::DisplayChanged`] alone (issue #1380).
    TrackUpdated(TrackSpec),
    /// A previously-declared track is no longer listed in the source's track
    /// declaration (e.g. a PMT version change that drops a PID). Only ever
    /// raised for a track that had already fired [`DemuxEvent::TrackAdded`]
    /// (i.e. a real `track_id` exists) — see the type-level "Removal
    /// semantics" note above.
    #[non_exhaustive]
    TrackRemoved {
        /// The removed track's ID (matches a prior [`DemuxEvent::TrackAdded`]).
        track_id: TrackId,
        /// Container-native identity for this observation (e.g. the TS PID),
        /// when the container has one.
        provenance: EventProvenance,
    },
    /// A track's config recovery (or backlog budget) was permanently
    /// abandoned — it will never fire [`DemuxEvent::TrackAdded`]. `track_id`
    /// is `None`: abandonment always happens *before* a track_id would be
    /// assigned (config recovery — and therefore promotion — never
    /// completed), never fabricated for a track a consumer has already seen.
    #[non_exhaustive]
    TrackAbandoned {
        /// Always `None` today (see the field doc) — carried as `Option` so
        /// a future abandonment path that *does* have an assigned track_id
        /// is not a breaking change.
        track_id: Option<TrackId>,
        /// Why this track was abandoned.
        reason: AbandonReason,
        /// Container-native identity for this observation (e.g. the TS PID),
        /// when the container has one.
        provenance: EventProvenance,
    },
    /// Two container signals stated different gapless trims. The track's
    /// `padding` carries the higher-precedence trim (edit list, then codec
    /// pre-skip, then `iTunSMPB`); this names the signal that was ignored.
    GaplessSignalConflict {
        /// The track whose signals disagreed.
        track_id: TrackId,
        /// The signal whose trim was used.
        used: crate::ir::GaplessSignal,
        /// The signal whose different trim was ignored.
        ignored: crate::ir::GaplessSignal,
    },
    /// A completed access unit / audio frame, with absolute per-sample
    /// `dts`/`pts` (issue #556 semantics; media plane step 2c: absolute
    /// rather than carried in a separate `SourceTiming`).
    #[non_exhaustive]
    Sample {
        /// The owning track's ID (matches a prior [`DemuxEvent::TrackAdded`]).
        track_id: TrackId,
        /// The coded sample.
        sample: Sample,
    },
    /// A clock reference observed in the source container (e.g. an MPEG-2 TS
    /// PCR, ISO/IEC 13818-1 §2.4.3.4/§2.4.3.5). A container with no such
    /// concept (FLV, RTP) never emits this.
    ///
    /// **TS attribution (issue #1354).** A program's clock is the PCR carried
    /// on the `PCR_PID` its PMT names (§2.4.4.9, Table 2-33; §2.4.3.5: the PCR
    /// fields are "carried in the adaptation field of the transport stream
    /// packets with a PID value equal to the PCR_PID"), and a multiplex has one
    /// independent clock per program. So once the PMTs the PAT announces are
    /// all known, a PCR is emitted **only** from a PID that some program names
    /// as its `PCR_PID`, with `provenance.program_number` set to that
    /// program (one event per program when several share a PCR_PID, so a
    /// per-program consumer never has to guess; dedupe on `provenance.pid`
    /// for a PID-level view). A PCR on any other PID is dropped. **Before**
    /// that point (PAT not seen, or an announced PMT still pending) a PCR on
    /// a PID no applied PMT claims is emitted with `program_number: None`
    /// rather than held: holding would lose the first PMT-interval of clock
    /// samples, and a PID whose program has not been described yet cannot be
    /// ruled out as a PCR_PID. `None` therefore means "not yet attributable",
    /// never "no program".
    #[non_exhaustive]
    ClockReference {
        /// The clock value, in the container's native clock rate (`clock_hz`).
        ticks: u64,
        /// The parsed clock reference itself, when the container has a
        /// structured one: an MPEG-2 TS PCR is a 33-bit base plus a 9-bit
        /// extension (§2.4.3.5), and a wire extension in `300..=511` is off
        /// the 27 MHz clock, so it survives only here — `ticks` cannot name
        /// it. `None` for a caller-built event from a container without one.
        pcr: Option<mpeg_ts::Pcr>,
        /// The rate, in Hz, `ticks` is expressed in (27 MHz for an MPEG-2 TS
        /// PCR).
        clock_hz: broadcast_core::timescale::Timescale,
        /// `true` when this observation follows a signalled discontinuity in
        /// the source clock (e.g. the same TS packet's adaptation-field
        /// `discontinuity_indicator`, §2.4.3.5).
        discontinuous: bool,
        /// Container-native identity for this observation (e.g. the TS PID
        /// carrying it), when the container has one.
        provenance: EventProvenance,
    },
    /// A discontinuity indicator observed on the source stream (e.g. an
    /// MPEG-2 TS adaptation-field `discontinuity_indicator`, ISO/IEC
    /// 13818-1 §2.4.3.5), independent of whether that same observation also
    /// carried a [`DemuxEvent::ClockReference`].
    #[non_exhaustive]
    Discontinuity {
        /// The track this discontinuity was observed on, when the carrying
        /// PID/stream had already resolved to one at the time it fired.
        /// `None` before that resolution (never fabricated) — a discontinuity
        /// can legitimately be observed on a PID whose track isn't known yet.
        track: Option<TrackId>,
        /// What kind of discontinuity this is.
        kind: DiscontinuityKind,
        /// Container-native identity for this observation (e.g. the TS PID),
        /// when the container has one.
        provenance: EventProvenance,
    },
    /// A signal from the source container that the input degraded in a way
    /// the demuxer cannot repair — e.g. an MPEG-2 TS transport-error
    /// indicator (`tei`) or a continuity-counter gap (issue #778). A
    /// consumer repackaging a lossy UDP multicast can expose this as an
    /// operational metric; it is the difference between a diagnosable fault
    /// and a mystery.
    #[non_exhaustive]
    InputDegraded {
        /// The track this degradation was observed on, when the carrying
        /// PID/stream had already resolved to one at the time it fired.
        /// `None` before that resolution (never fabricated) — degradation
        /// can legitimately be observed on a PID whose track isn't known yet.
        track: Option<TrackId>,
        /// What degraded.
        kind: InputDegradation,
        /// Container-native identity for this observation (e.g. the TS PID),
        /// when the container has one.
        provenance: EventProvenance,
    },
    /// A streaming demuxer skipped a span of input it could not parse and
    /// resynchronised after it (audit T16, #1144): one event per skipped span,
    /// carrying its byte offset and length. The TS demuxer's own
    /// [`InputDegradation::SyncLoss`] says the same thing through
    /// [`DemuxEvent::InputDegraded`]; this variant exists for a container
    /// whose damage is a byte span outside the TS event vocabulary (FLV tag
    /// framing), so it never fabricates a track or a PID.
    #[non_exhaustive]
    DamagedSpan {
        /// Byte offset of the first skipped byte, from the start of the input.
        offset: u64,
        /// Number of bytes skipped before the stream was re-locked.
        dropped_bytes: u64,
    },
    /// Content the demuxer skipped, altered, resynchronised past, truncated,
    /// time-repaired or dropped a track for, with everything it knows about it
    /// (`broadcast_core::damage::Damage`, the workspace's one report).
    ///
    /// This is the channel a player reads to decide whether to log, warn,
    /// fail or repair; the demuxer never chooses. [`InputDegradation`] says
    /// the same damage through [`DemuxEvent::InputDegraded`] and converts to
    /// this report ([`InputDegradation::to_damage`]).
    Damage(Damage),
    /// A program's PMT was applied: the program number and every elementary
    /// stream it lists, in PMT order, whether or not any of them has been
    /// announced as a track (TS only, ISO/IEC 13818-1 §2.4.4.9).
    ///
    /// Fires once per *applied* PMT version — the first sight of the program
    /// and every applied version change, never on an identical re-send — and
    /// before every track event that PMT produces (`TrackAdded`,
    /// `TrackUpdated`, `TrackRemoved`, and the `TracksResolved` that follows
    /// the PMT). An idle elementary stream (a DVB subtitle, teletext or VBI
    /// PID that has not sent an access unit yet) appears here, in PMT order,
    /// before any [`DemuxEvent::TrackAdded`] for it.
    ///
    /// When a program leaves the PAT, or its PMT stops listing elementary
    /// streams, the event fires with an empty `components` list.
    ///
    /// This event creates no track and does not advance the
    /// [`DemuxEvent::TracksResolved`] `generation`: a consumer that only
    /// reacts to tracks ignores it, and a player's track picker reads the
    /// declared service set from it.
    #[non_exhaustive]
    ProgramDeclared {
        /// The `program_number` of the PMT (ISO/IEC 13818-1 §2.4.4.9).
        program_number: ProgramNumber,
        /// The elementary streams the PMT lists, in PMT order.
        components: Vec<DeclaredComponent>,
    },
    /// Every currently-known declared track has resolved: none is still
    /// pending config recovery. By the time this fires,
    /// [`DemuxEvent::TrackAdded`] has already been (or is about to be, in the
    /// same event batch) emitted for every track known so far — the signal a
    /// consumer building a multi-track segmenter needs to know it is safe to
    /// construct (or has learned) the full track set, rather than building
    /// video-only at the first video keyframe and silently missing a
    /// later-resolving audio track.
    ///
    /// This means "the declared track set is stable", which requires the
    /// container to *have* an up-front track declaration in the first place
    /// (MPEG-2 TS: the PMT). A container without one — FLV/RTMP, whose
    /// `TypeFlags` header bits are informational only and are not trusted even
    /// by the streaming FLV demuxer — legitimately never emits this;
    /// that asymmetry is for the media plane's ingress layer to handle
    /// explicitly (e.g. gating on the first [`DemuxEvent::Sample`] instead),
    /// not something this event can paper over by pretending every container
    /// has a track-count declaration.
    ///
    /// A PID that the demuxer has *stepped over* — a non-video probe that saw
    /// 512 access units without resolving, or a declared PID that has sent no
    /// packet at all for 8192 TS packets — counts as resolved for this signal:
    /// it means "nothing more is being waited on", not "every declared PID has a
    /// track". Such a PID is not abandoned: if it does resolve later it is
    /// announced with a [`DemuxEvent::TrackAdded`] (a later id, its backlog
    /// replayed) and this event fires again, so a consumer that keys a
    /// track-set change off it sees the late track.
    ///
    /// `generation` is a monotonic counter bumped once per applied track-set
    /// change (add/update/remove — issue #774): it is *not* a PID count, so a
    /// removal immediately followed by an addition that returns the known-PID
    /// count to a previously-seen value still re-arms this event (the count
    /// itself is never a reliable de-dup key — see `ts_demux.rs`'s own
    /// regression test for the failure mode this replaced).
    #[non_exhaustive]
    TracksResolved {
        /// The track-set generation this event confirms is fully resolved.
        generation: u32,
    },
    /// A video track's display state changed, or was first known
    /// (`docs/display-geometry/DESIGN.md` §5.2, §6.5).
    ///
    /// Carries the **full** new state, like [`DemuxEvent::TrackUpdated`]
    /// carries the full spec, plus which parts differ from the previous state.
    /// For every switch, in decode order: the last `Sample` of the previous
    /// state, then this event, then the first `Sample` of the new state, whose
    /// [`Sample::display`] is the **same** `Arc` as `display` here (so a
    /// consumer can match them by `Arc::ptr_eq`). When one access unit
    /// changes both its codec config bytes and its geometry, the order is
    /// `TrackUpdated`, then `DisplayChanged`, then that access unit's
    /// `Sample`; `dts`/`pts` are exactly the following sample's (already
    /// unwrapped absolute ticks in the track timescale) and `random_access`
    /// is that access unit's own IDR / BLA bit.
    ///
    /// Sources (Phase 2, TS): the geometry of the SPS a slice first activates
    /// (by id: slice `pic_parameter_set_id` -> PPS `seq_parameter_set_id` ->
    /// SPS, ITU-T H.264 §7.4.1.2.1 / ITU-T H.265 §7.4.3.2), compared by
    /// parsed value, never by bytes. A re-sent identical SPS emits nothing; an
    /// SPS whose bytes change with an identical geometry raises
    /// `TrackUpdated` only. `random_access` is the access unit's own
    /// IDR/IRAP(-with-NoRaslOutputFlag) bit: a conforming stream only changes
    /// geometry there, a non-conforming one gets the event at the access unit
    /// whose slices first use the new SPS with `random_access == false`.
    ///
    /// Every video track that tracks display state gets exactly one
    /// `DisplayChanged` with `changed.initial == true` after its `TrackAdded`
    /// and before its first `Sample` (owner question Q2: emit). This event
    /// does **not** change the track set: [`DemuxEvent::TracksResolved`]'s
    /// `generation` is unaffected.
    #[non_exhaustive]
    DisplayChanged {
        /// The track whose display state changed (matches a prior
        /// [`DemuxEvent::TrackAdded`]).
        track_id: TrackId,
        /// The full new state, shared with the access unit's `Sample::display`.
        display: Arc<DisplayInfo>,
        /// Which parts of the state differ from the previous one.
        changed: DisplayChangeSet,
        /// The affected access unit's absolute DTS (track timescale ticks).
        dts: Option<i64>,
        /// The affected access unit's absolute PTS.
        pts: Option<i64>,
        /// The affected access unit's sync-sample (IDR / IRAP) bit.
        random_access: bool,
        /// Container-native identity for this observation (e.g. the TS PID).
        provenance: EventProvenance,
    },
}

impl DemuxEvent {
    /// Construct a [`DemuxEvent::ClockReference`] — the only way to build
    /// this variant from outside this crate, since it is `#[non_exhaustive]`
    /// (issue #774 media plane reshape) so a future field (e.g. a
    /// wall-clock/UTC anchor) is not a breaking change.
    pub fn clock_reference(
        ticks: u64,
        pcr: Option<mpeg_ts::Pcr>,
        clock_hz: broadcast_core::timescale::Timescale,
        discontinuous: bool,
        provenance: EventProvenance,
    ) -> Self {
        DemuxEvent::ClockReference {
            ticks,
            pcr,
            clock_hz,
            discontinuous,
            provenance,
        }
    }

    /// Construct a [`DemuxEvent::Discontinuity`] — see
    /// [`Self::clock_reference`] for why this variant needs a constructor.
    pub fn discontinuity(
        track: Option<TrackId>,
        kind: DiscontinuityKind,
        provenance: EventProvenance,
    ) -> Self {
        DemuxEvent::Discontinuity {
            track,
            kind,
            provenance,
        }
    }

    /// Construct a [`DemuxEvent::TrackRemoved`] — see
    /// [`Self::clock_reference`] for why this variant needs a constructor.
    pub fn track_removed(track_id: TrackId, provenance: EventProvenance) -> Self {
        DemuxEvent::TrackRemoved {
            track_id,
            provenance,
        }
    }

    /// Construct a [`DemuxEvent::TrackAbandoned`] — see
    /// [`Self::clock_reference`] for why this variant needs a constructor.
    pub fn track_abandoned(
        track_id: Option<TrackId>,
        reason: AbandonReason,
        provenance: EventProvenance,
    ) -> Self {
        DemuxEvent::TrackAbandoned {
            track_id,
            reason,
            provenance,
        }
    }

    /// Construct a [`DemuxEvent::Sample`] — see [`Self::clock_reference`] for
    /// why this variant needs a constructor.
    pub fn sample(track_id: TrackId, sample: Sample) -> Self {
        DemuxEvent::Sample { track_id, sample }
    }

    /// Construct a [`DemuxEvent::InputDegraded`] — see
    /// [`Self::clock_reference`] for why this variant needs a constructor.
    pub fn input_degraded(
        track: Option<TrackId>,
        kind: InputDegradation,
        provenance: EventProvenance,
    ) -> Self {
        DemuxEvent::InputDegraded {
            track,
            kind,
            provenance,
        }
    }

    /// Construct a [`DemuxEvent::Damage`] — see
    /// [`Self::clock_reference`] for why this variant needs a constructor.
    pub fn damage(damage: Damage) -> Self {
        DemuxEvent::Damage(damage)
    }

    /// Construct a [`DemuxEvent::DamagedSpan`] — see
    /// [`Self::clock_reference`] for why this variant needs a constructor.
    pub fn damaged_span(offset: u64, dropped_bytes: u64) -> Self {
        DemuxEvent::DamagedSpan {
            offset,
            dropped_bytes,
        }
    }

    /// Construct a [`DemuxEvent::ProgramDeclared`] — see
    /// [`Self::clock_reference`] for why this variant needs a constructor.
    pub fn program_declared(
        program_number: ProgramNumber,
        components: Vec<DeclaredComponent>,
    ) -> Self {
        DemuxEvent::ProgramDeclared {
            program_number,
            components,
        }
    }

    /// Construct a [`DemuxEvent::TracksResolved`] — see
    /// [`Self::clock_reference`] for why this variant needs a constructor.
    pub fn tracks_resolved(generation: u32) -> Self {
        DemuxEvent::TracksResolved { generation }
    }

    /// Construct a [`DemuxEvent::DisplayChanged`] — see
    /// [`Self::clock_reference`] for why this variant needs a constructor.
    pub fn display_changed(
        track_id: TrackId,
        display: Arc<DisplayInfo>,
        changed: DisplayChangeSet,
        dts: Option<i64>,
        pts: Option<i64>,
        random_access: bool,
        provenance: EventProvenance,
    ) -> Self {
        DemuxEvent::DisplayChanged {
            track_id,
            display,
            changed,
            dts,
            pts,
            random_access,
            provenance,
        }
    }
}

#[cfg(test)]
mod constructor_tests {
    use super::*;

    #[test]
    fn track_abandoned_builds_the_matching_variant() {
        let provenance = EventProvenance::default();
        let ev = DemuxEvent::track_abandoned(
            Some(TrackId::new(7)),
            AbandonReason::ConfigUnrecoverable,
            provenance,
        );
        match ev {
            DemuxEvent::TrackAbandoned {
                track_id,
                reason,
                provenance: p,
            } => {
                assert_eq!(track_id, Some(TrackId::new(7)));
                assert_eq!(reason, AbandonReason::ConfigUnrecoverable);
                assert_eq!(p, provenance);
            }
            other => panic!("expected TrackAbandoned, got {other:?}"),
        }
    }

    #[test]
    fn display_changed_builds_the_matching_variant() {
        let display = Arc::new(DisplayInfo::new(None));
        let changed = DisplayChangeSet {
            initial: true,
            ..DisplayChangeSet::default()
        };
        let ev = DemuxEvent::display_changed(
            TrackId::new(3),
            Arc::clone(&display),
            changed,
            Some(10),
            Some(20),
            true,
            EventProvenance::default(),
        );
        match ev {
            DemuxEvent::DisplayChanged {
                track_id,
                display: d,
                changed: c,
                dts,
                pts,
                random_access,
                ..
            } => {
                assert_eq!(track_id, TrackId::new(3));
                assert_eq!(d, display);
                assert_eq!(c, changed);
                assert_eq!((dts, pts, random_access), (Some(10), Some(20), true));
            }
            other => panic!("expected DisplayChanged, got {other:?}"),
        }
    }
}
