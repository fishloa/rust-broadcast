use super::*;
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
/// with a later track id and re-arms that signal. A data PID carrying a
/// `subtitling_descriptor` (ETSI EN 300 468 §6.2.41), `teletext_descriptor`
/// (§6.2.43) or `VBI_data_descriptor` (§6.2.47) is stepped over as soon as the
/// PMT declares it and never holds `TracksResolved` back (#5078); every other
/// declared PID keeps its place. Each applied PMT is published as
/// [`DemuxEvent::ProgramDeclared`] (the program number and every elementary
/// stream it lists, in PMT order) before that PMT's track events.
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
///   backwards. One audio stamp a second or more away from a track that the
///   program's PCRs still run with is left out, with only the damage report;
///   when the next stamp agrees with it, the track is re-anchored there. The event is per track (`track` names the one that stepped),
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
    pub(super) resync: TsResync,
    /// One reusable packet vector for [`TsResync::feed_into`], so a steady
    /// stream pays for the vector's capacity once, not once per `feed` call.
    resync_packets: Vec<[u8; TS_PACKET_SIZE]>,
    pub(super) packet_index: u64,
    /// Cap on queued [`DemuxEvent::InputDegraded`] events, the caller's
    /// [`TsDemuxLimits::max_degraded_events`].
    pub(super) degraded_cap: usize,
    /// `InputDegraded` events dropped because `degraded_cap` was reached.
    pub(super) degraded_dropped: u64,
    /// Leading `events` entries already counted against `degraded_cap`.
    pub(super) queue_scanned: usize,
    /// `InputDegraded` events among those `queue_scanned` entries.
    pub(super) degraded_queued: usize,
    pub(super) pat_reasm: SectionReassembler,
    pub(super) pmt_reasm: BTreeMap<Pid, PmtState>,
    /// The PAT version being received, section by section.
    pub(super) pat_receiving: PatReceiving,
    /// The PMT PIDs the last complete PAT listed: the baseline the next one
    /// is diffed against.
    pub(super) pat_applied: BTreeSet<Pid>,
    pub(super) es_seen: BTreeSet<Pid>,
    /// ES PIDs whose PMT ES_info loop carried a subtitling (ETSI EN 300 468
    /// §6.2.41), teletext (§6.2.43) or VBI data (§6.2.47) descriptor: these
    /// PIDs are stepped over as soon as they are declared and never hold
    /// [`DemuxEvent::TracksResolved`] back.
    pub(super) late_join_pids: BTreeSet<Pid>,
    pub(super) streams: BTreeMap<Pid, StreamState>,
    /// One 33-bit unroll epoch per program (keyed by PMT PID), shared by all
    /// of that program's elementary streams.
    pub(super) program_epochs: BTreeMap<Pid, ProgramEpoch>,
    /// Payloads for a PID not yet classified as PAT/PMT/a known ES — a real
    /// capture excerpt need not start at a clean PAT/PMT boundary, so an ES's
    /// own packets can arrive before its PMT registration completes (see the
    /// module-level `# Memory` note). Replayed into the new [`StreamState`]
    /// the moment that PID is discovered in a PMT, restoring the same
    /// full-file view the old two-pass batch demuxer had for free. FIFO-bounded
    /// by [`TsDemuxLimits::max_unattributed_bytes`] (see `unattributed_order` /
    /// `unattributed_bytes`).
    pub(super) unattributed: BTreeMap<Pid, VecDeque<PendingPacket>>,
    /// ES PIDs whose declaration was withdrawn by an applied PMT diff, and
    /// which no PMT has declared since. Payload arriving on such a PID is
    /// dropped outright rather than buffered into `unattributed`: that buffer
    /// is strictly a *pre*-registration replay window, and replaying
    /// post-removal orphan traffic into a later re-registration would deliver
    /// stale bytes as the re-added track's first samples and anchor its
    /// `start_decode_time` in the past. Cleared per PID by
    /// [`Self::register_new_es`]. Bounded by the 13-bit PID space.
    pub(super) removed_pids: BTreeSet<Pid>,
    /// Which PMT PIDs currently declare each elementary PID — the refcount
    /// behind PMT-diff removal. `streams`/`es_seen` are global but `applied_es`
    /// is per-PMT, so without this a PID declared by two programs is torn down
    /// the moment *either* program's PMT stops listing it.
    pub(super) es_declarers: BTreeMap<Pid, BTreeSet<Pid>>,
    /// One entry per buffered `unattributed` payload, in insertion order — the
    /// FIFO eviction queue backing [`TsDemuxLimits::max_unattributed_bytes`]. Stale entries
    /// (for a PID already replayed into `streams`) are skipped harmlessly when
    /// popped.
    pub(super) unattributed_order: VecDeque<u16>,
    /// Running total of bytes held in `unattributed`, kept in sync on push,
    /// eviction, and replay to enforce [`TsDemuxLimits::max_unattributed_bytes`].
    pub(super) unattributed_bytes: usize,
    /// Entries of `unattributed_order` whose PID's buffer has since been
    /// replayed or dropped; compacted away once they outnumber the live ones.
    pub(super) unattributed_stale: usize,
    /// Codec-track PIDs, in PMT discovery order.
    pub(super) codec_order: Vec<Pid>,
    /// Data-track (opaque PES, issue #557) PIDs, in PMT discovery order.
    pub(super) data_order: Vec<Pid>,
    /// PIDs that have reached a final disposition: promoted to `Live` (a
    /// track_id assigned and `TrackAdded` fired) or abandoned (config never
    /// recoverable / no access units ever arrived, concluded at `finish()`).
    pub(super) resolved: BTreeSet<Pid>,
    /// Unresolved `Probing` heads that [`PROBE_HEAD_BLOCK_AUS`] (or
    /// half the backlog bound) stepped over. Disjoint from `resolved`.
    /// They count toward [`DemuxEvent::TracksResolved`] (the declared set is
    /// "stable enough": nothing more is being waited on) but are *not*
    /// resolved: such a PID is still promoted, with a `TrackAdded` and its
    /// whole backlog, if it later resolves, and that promotion re-arms
    /// `TracksResolved` so a consumer learns of the late track.
    pub(super) skipped: BTreeSet<Pid>,
    pub(super) next_track_id: TrackId,
    pub(super) events: VecDeque<DemuxEvent>,
    /// Monotonic track-set generation (issue #774): bumped exactly once per
    /// *applied* PMT diff (add/update/remove), never per PID count. This is
    /// the [`DemuxEvent::TracksResolved`] de-dup key — a PID count is not
    /// reliable (a removal immediately followed by an addition can return the
    /// count to a previously-seen value, which a count-keyed de-dup would
    /// wrongly treat as "already signalled").
    pub(super) generation: u32,
    /// The [`generation`](Self::generation) value at which
    /// [`DemuxEvent::TracksResolved`] last fired, if ever — re-arms whenever
    /// `generation` advances past this value (issue #624 original mechanism;
    /// re-keyed off `generation` instead of a PID count by issue #774).
    pub(super) tracks_resolved_signalled_at: Option<u32>,
    /// Per-PID continuity-counter state for `InputDegraded::ContinuityGap`
    /// detection (issue #778). Only populated for payload-bearing, non-null
    /// packets; non-payload-bearing packets (AFC `00`/`10`) are skipped and do
    /// not create entries or advance the counter. Null PID (0x1FFF) is always
    /// excluded. Removing a PID removes its state: a PMT that toggles an ES
    /// PID must not leak one 188-byte packet record per flip.
    pub(super) cc_states: BTreeMap<Pid, CcState>,
    pub(super) afd_persistence: AfdPersistence,
    pub(super) strict_pmt_order: bool,
    /// The input-packet index from which a promotion pass can change its
    /// outcome without a packet on a waiting PID (a stepped-over head's
    /// timeout); `None` when only such a packet can. Recomputed by every
    /// pass, so a packet on a PID already `Live` costs no pass.
    pub(super) promote_deadline: Option<u64>,
    /// Bytes allocated across every PID's in-progress PES buffer, the sum of
    /// [`StreamState::pes_held`] against [`TsDemuxLimits::max_pes_total_bytes`].
    pub(super) pes_total: usize,
    /// Whether a programme over [`TsDemuxLimits::max_programs`] has been
    /// reported since the count last fell below it.
    pub(super) programs_over: bool,
    /// As `programs_over`, for [`TsDemuxLimits::max_es_pids`].
    pub(super) es_over: bool,
    /// The caller's memory bounds.
    pub(super) limits: TsDemuxLimits,
    /// An upper bound on the bytes held across every PID's probe backlog:
    /// raised as a backlog grows, recounted when it passes
    /// [`TsDemuxLimits::max_probe_backlog_total_bytes`].
    pub(super) backlog_estimate: usize,
    /// What each [`Damage`] this demuxer publishes means to the caller.
    pub(super) damage_policy: DamagePolicy,
    /// The `stream_type` each declared PID's PMT entry last stated, for the
    /// report of a stream that never yielded an intact unit.
    pub(super) es_stream_types: BTreeMap<Pid, u8>,
}

/// One PMT version ready to apply: the program number, its declared
/// components (for [`DemuxEvent::ProgramDeclared`]) and its ES list.
type PmtApplied = (
    ProgramNumber,
    Vec<DeclaredComponent>,
    Vec<(Pid, Codec, Vec<u8>)>,
);

/// Whether a PMT entry is a DVB subtitle (ETSI EN 300 468 §6.2.41), teletext
/// (§6.2.43) or VBI data (§6.2.47) component: such a PID is routinely idle
/// and joins late through a later [`DemuxEvent::TrackAdded`] instead of
/// holding [`DemuxEvent::TracksResolved`] back.
pub(super) fn lazy_join_pid(codec: Codec, descriptors: &[u8]) -> bool {
    matches!(codec, Codec::Data(_))
        && RawDescriptorLoop::new(descriptors)
            .entries()
            .filter_map(core::result::Result::ok)
            .any(|entry| {
                entry.tag == dvb_si::descriptors::subtitling::TAG
                    || entry.tag == dvb_si::descriptors::teletext::TAG
                    || entry.tag == dvb_si::descriptors::vbi_data::TAG
            })
}

/// Per-PMT-PID reassembly + version-diffing state (issue #774): the
/// `program_number` this PID was learned under from the PAT (a defensive
/// cross-check against the PMT section's own `program_number`), the last
/// **applied** `version_number` (so a carousel-repeated identical-version
/// section — PMTs repeat several times a second on a real broadcast — is
/// parsed but never re-diffed), and the ES PID set this PMT last applied (the
/// diff baseline: only PIDs *this* PMT declared can be removed by it, never
/// another program's).
pub(super) struct PmtState {
    pub(super) reasm: SectionReassembler,
    pub(super) program_number: u16,
    /// The program's `PCR_PID` (§2.4.4.9 Table 2-33), or `None` until a PMT
    /// has been applied. A system time-base discontinuity is signalled on this
    /// PID (§2.4.3.5), and only this program's elementary streams are rebased
    /// by it (r04-W50 review).
    pub(super) pcr_pid: Option<Pid>,
    pub(super) last_applied_version: Option<u8>,
    pub(super) applied_es: BTreeSet<Pid>,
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
pub(super) const RESYNC: mpeg_ts::resync::ResyncConfig = mpeg_ts::resync::ResyncConfig::standard()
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
            resync_packets: Vec::new(),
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
            late_join_pids: BTreeSet::new(),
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
    pub(super) fn stuck_head_input_packets(&self) -> u64 {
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
    pub(super) fn enforce_degraded_cap(&mut self) {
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
        self.resync_packets.clear();
        for piece in data.chunks(TS_PACKET_SIZE) {
            self.resync_packets.clear();
            self.resync.feed_into(piece, &mut self.resync_packets);
            self.process_resynced()?;
        }
        self.resync_packets.shrink_to_fit();
        self.enforce_degraded_cap();
        demux_damage::admit_new(&self.events, &self.damage_policy, from)
    }

    /// Process the packets the resynchroniser just emitted, interleaving the
    /// losses it recorded with them. The reusable packet vector is taken out
    /// for the duration so the demuxer can be borrowed mutably.
    pub(super) fn process_resynced(&mut self) -> Result<()> {
        let packets = core::mem::take(&mut self.resync_packets);
        let result = self.process_taken_packets(&packets);
        self.resync_packets = packets;
        result
    }

    fn process_taken_packets(&mut self, packets: &[[u8; TS_PACKET_SIZE]]) -> Result<()> {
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
    pub(super) fn push_resync_loss(&mut self, loss: mpeg_ts::resync::ResyncLoss) {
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
    pub(super) fn live_track_id(&self, pid: Pid) -> Option<TrackId> {
        match self.streams.get(&pid)?.track.as_ref()? {
            TrackState::Live(live) => Some(live.track_id),
            _ => None,
        }
    }

    pub(super) fn process_packet(&mut self, raw: &[u8; TS_PACKET_SIZE]) -> Result<()> {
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
                let mut to_apply: Option<PmtApplied> = None;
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
                    let mut components: Vec<DeclaredComponent> = Vec::new();
                    for stream in &pmt.streams {
                        let descriptors = stream.es_info.raw().to_vec();
                        let codec = Codec::from_stream_type(stream.stream_type.to_u8())
                            .refine_with_descriptors(stream.stream_type.to_u8(), &descriptors);
                        self.es_stream_types
                            .insert(stream.elementary_pid, stream.stream_type.to_u8());
                        components.push(DeclaredComponent::new(
                            stream.elementary_pid,
                            stream.stream_type,
                            descriptors.clone(),
                        ));
                        es_list.push((stream.elementary_pid, codec, descriptors));
                    }
                    pmt_state.last_applied_version = Some(pmt.version_number);
                    // Record the PCR_PID the program just declared: it is the
                    // PID on which a system time-base discontinuity for this
                    // program is signalled (§2.4.3.5), and the key for scoping
                    // a rebase to this program's streams (r04-W50 review).
                    pmt_state.pcr_pid = Some(pmt.pcr_pid);
                    to_apply = Some((ProgramNumber::new(program_number), components, es_list));
                }
                if let Some((program, components, es_list)) = to_apply {
                    self.events
                        .push_back(DemuxEvent::program_declared(program, components));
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
            let continuity = Some(Continuity::new(
                pkt.header.continuity_counter,
                discontinuity_signalled,
            ));
            let mut grown = 0usize;
            match self.feed_es_packet(
                pid,
                EsPacket {
                    pusi,
                    scrambled,
                    cc_verdict,
                    index: idx,
                    payload,
                    continuity,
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
                            continuity,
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
    pub(super) fn feed_es_packet(
        &mut self,
        pid: Pid,
        packet: EsPacket<'_>,
    ) -> Result<Option<usize>> {
        let EsPacket {
            pusi,
            scrambled,
            cc_verdict,
            index: idx,
            payload,
            continuity,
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
            // A unit is damaged only by something that actually lost bytes from
            // it: a continuity-counter gap on one of its own packets (the mark,
            // under the caller's `DeliverFlagged` policy), or — an unbounded
            // unit whose last packet before a gap'd `payload_unit_start`
            // filled its 184-byte payload, so its tail probably went missing —
            // `tail_lost`. A bounded PES that arrives short of its declared
            // length no longer completes at all: `PesAssembler` drops it and
            // reports it. A `discontinuity_indicator` is *not* such evidence on
            // its own.
            let tail_lost = gap && pusi && stream.pes_declared_len == 0 && stream.last_payload_full;
            let damaged_unit = stream.unit_lost || tail_lost;
            let completed_intact =
                matches!(stream.pes_assembly, PesAssembly::Whole) && (deliver || !damaged_unit);
            let mut completed_pes: Vec<Vec<u8>> = Vec::new();
            if matches!(stream.carrier, Carrier::Pes(_)) {
                completed_pes = feed_pes_bounded(
                    stream,
                    pid,
                    pusi,
                    payload,
                    if deliver { None } else { continuity },
                    self.limits.max_pes_unit_bytes,
                    epoch,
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
            for completed in completed_pes {
                let deliver_flagged = deliver && damaged_unit;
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
                if !completed_intact {
                    // `completed_intact` false means dropped, not delivered (r04-W49).
                    // An AC-3 / E-AC-3 unit is salvaged frame by frame under
                    // either policy (#5053): its CRC-verified syncframes are
                    // delivered, the broken ones dropped and reported.
                    let salvaged = deliver_salvaged_unit(
                        stream,
                        pid,
                        unit_start,
                        &completed,
                        epoch,
                        &mut self.events,
                    )?;
                    if !salvaged {
                        events_dropped_unit(stream, unit_start, &completed, &mut self.events);
                        stream.note_unit_dropped();
                        // A dropped unit loses its bytes, so an audio frame tail
                        // held from the previous unit can no longer be joined to
                        // what follows (issue #1160).
                        clear_audio_carry(stream, &mut self.events)?;
                        // The dropped unit's parameter sets still seed a probing
                        // H.264/HEVC track (issue G1).
                        if matches!(stream.codec, Codec::H264 | Codec::Hevc) {
                            harvest_damaged_au(stream, pid, &completed, &mut self.events);
                        }
                    }
                } else {
                    // A damaged AC-3 / E-AC-3 unit delivered flagged under
                    // DeliverFlagged goes through the ordinary path: its frames
                    // are emitted through `emit_audio_au`, which keeps only the
                    // CRC-valid syncframes (#5053).
                    on_completed_pes(
                        stream,
                        pid,
                        unit_start,
                        &bytes::Bytes::from(completed),
                        epoch,
                        &mut self.events,
                    )?;
                }
                stream.unit_damaged = false;
            }
            account_pes_held(
                stream,
                pid,
                &mut self.pes_total,
                self.limits.max_pes_total_bytes,
                &mut self.events,
            );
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
    pub(super) fn bound_backlog_total(&mut self, pid: Pid, grown: usize) {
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
    pub(super) fn check_cc(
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
    pub(super) fn report_cc_gap(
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
    pub(super) fn learn_pmt_pid(&mut self, pmt_pid: Pid, program_number: u16) {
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
    pub(super) fn hold_unattributed(&mut self, pid: Pid, packet: PendingPacket) {
        self.unattributed_bytes = self.unattributed_bytes.saturating_add(packet.cost());
        self.unattributed.entry(pid).or_default().push_back(packet);
        self.unattributed_order.push_back(pid.value());
        self.evict_unattributed();
    }

    /// Release one PID's pre-PMT buffer, leaving its order entries stale.
    pub(super) fn take_unattributed(&mut self, pid: Pid) -> Option<VecDeque<PendingPacket>> {
        let buffered = self.unattributed.remove(&pid)?;
        for packet in &buffered {
            self.unattributed_bytes = self.unattributed_bytes.saturating_sub(packet.cost());
        }
        self.unattributed_stale = self.unattributed_stale.saturating_add(buffered.len());
        self.compact_unattributed_order();
        Some(buffered)
    }

    pub(super) fn compact_unattributed_order(&mut self) {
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
    pub(super) fn note_pat_section(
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
    pub(super) fn drop_programme(&mut self, pmt_pid: Pid) -> Result<()> {
        let Some(state) = self.pmt_reasm.remove(&pmt_pid) else {
            return Ok(());
        };
        self.programs_over = false;
        self.removed_pids.insert(pmt_pid);
        self.cc_states.remove(&pmt_pid);
        self.events.push_back(DemuxEvent::program_declared(
            ProgramNumber::new(state.program_number),
            Vec::new(),
        ));
        self.apply_pmt_diff(pmt_pid, &state.applied_es, Vec::new())
    }

    /// Enforce [`TsDemuxLimits::max_unattributed_bytes`] by FIFO-evicting the oldest buffered
    /// `unattributed` payloads. Order entries whose PID has already been
    /// replayed into `streams` (and thus removed from the map) are stale and
    /// skipped without touching the byte counter.
    pub(super) fn evict_unattributed(&mut self) {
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
    pub(super) fn register_new_es(
        &mut self,
        es_pid: Pid,
        codec: Codec,
        descriptors: Vec<u8>,
    ) -> Result<()> {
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
    pub(super) fn register_new_es_at(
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
                        continuity: packet.continuity,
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
    pub(super) fn remove_track(&mut self, pid: Pid) -> Result<()> {
        self.remove_tracks(&[pid])
    }

    /// [`Self::remove_track`] for several PIDs, dropping them from the
    /// declaration-order lists in one pass instead of one scan each.
    pub(super) fn remove_tracks(&mut self, pids: &[Pid]) -> Result<()> {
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

    pub(super) fn remove_track_state(&mut self, pid: Pid) -> Result<()> {
        self.es_seen.remove(&pid);
        self.resolved.remove(&pid);
        self.skipped.remove(&pid);
        self.late_join_pids.remove(&pid);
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
    pub(super) fn admit_es_list(
        &mut self,
        es_list: Vec<(Pid, Codec, Vec<u8>)>,
    ) -> Vec<(Pid, Codec, Vec<u8>)> {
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
    pub(super) fn apply_pmt_diff(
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
                let lazy = lazy_join_pid(codec, &descriptors);
                self.register_new_es(es_pid, codec, descriptors)?;
                if lazy {
                    self.late_join_pids.insert(es_pid);
                }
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
                let lazy = lazy_join_pid(codec, &descriptors);
                self.register_new_es_at(es_pid, codec, descriptors, order_slot)?;
                if lazy {
                    self.late_join_pids.insert(es_pid);
                }
                continue;
            }
            // Descriptors-only change: nothing derived from the codec is
            // stale, so the track keeps its identity and is updated in place.
            let Some(stream) = self.streams.get_mut(&es_pid) else {
                continue;
            };
            if lazy_join_pid(codec, &descriptors) {
                self.late_join_pids.insert(es_pid);
            } else {
                self.late_join_pids.remove(&es_pid);
            }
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
    pub(super) fn try_promote_ready(&mut self) -> Result<()> {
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
            if self.late_join_pids.contains(&next_pid) {
                if matches!(track, TrackState::Probing { .. }) {
                    stream.track = Some(track);
                    self.skipped.insert(next_pid);
                    continue;
                }
                self.late_join_pids.remove(&next_pid);
            }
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
    pub(super) fn promote_if_due(&mut self, pid: Pid) -> Result<()> {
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
    pub(super) fn unresolved_backlog(&self) -> usize {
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
    pub(super) fn maybe_signal_tracks_resolved(&mut self) {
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
            // An AC-4 probe whose DSI would come from the `ac4_toc()` read no
            // TOC before end of input: best effort, fall back to the opaque
            // `stream_type` 0x06 `Data` track it was before #5061 (with its
            // backlog) instead of abandoning the stream.
            if let Some(stream) = self.streams.get_mut(&next_pid)
                && stream.codec == Codec::Ac4
                && matches!(stream.track, Some(TrackState::Probing { .. }))
                && !ac4_probe_uses_descriptor_dsi(&stream.descriptors)
            {
                if let Some(TrackState::Probing { backlog, .. }) = stream.track.take() {
                    let (config, timescale, kind) = ac4_data_fallback(&stream.descriptors);
                    stream.track = Some(TrackState::Parked(Box::new(ParkedTrack {
                        config,
                        timescale,
                        kind,
                        backlog,
                    })));
                }
                self.try_promote_ready()?;
                continue;
            }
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
    pub(super) fn flush_pes_tails(&mut self) -> Result<()> {
        self.resync.finish();
        self.resync_packets.clear();
        self.resync_packets.extend(self.resync.take_tail_packets());
        let result = self.process_resynced();
        self.resync_packets.shrink_to_fit();
        result?;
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

    pub(super) fn resolve_eac3_probes_from_tail(&mut self) {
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
            let resolved = eac3_probe_result(&stream.probe_tail, Eac3Accept::VerifiedOpen);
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
    pub(super) fn flush_live_tails(&mut self) -> Result<()> {
        for (&pid, stream) in self.streams.iter_mut() {
            flush_stream_live_tail(pid, stream, &mut self.events)?;
        }
        Ok(())
    }
}
