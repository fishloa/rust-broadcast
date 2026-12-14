use super::*;

// ── ConformanceMonitor ───────────────────────────────────────────────────────

/// ETSI TR 101 290 transport-stream conformance monitor.
///
/// Feed one TS packet at a time via [`feed`](Self::feed); each call returns
/// the events raised by that packet. The monitor is synchronous and
/// single-threaded — no interior mutability, no async.
pub struct ConformanceMonitor {
    pub(crate) config: Config,
    pub(crate) events: Vec<ConformanceEvent>,
    pub(crate) stats: Stats,
    pub(crate) indicator_counts: BTreeMap<&'static str, IndicatorCount>,

    // Sync hysteresis state machine (1.1)
    pub(crate) in_sync: bool,
    pub(crate) good_run: u8,
    pub(crate) bad_run: u8,

    // Per-PID continuity counter (1.4), judged by the shared rule.
    pub(crate) cc_tracker: rules::ContinuityCounterTracker,

    // PAT section reassembly + timing (1.3.a)
    pub(crate) pat_reassembler: SectionReassembler,
    /// 1.3.a presence timer: refreshed only by a completed, CRC-valid
    /// table_id 0x00 section, and armed from the caller clock, never from
    /// `Duration::ZERO` (W-CONF-1, W-CONF-4, #1096).
    pub(crate) pat_timer: PresenceTimer,
    /// Whether the T-STD model has been anchored to the caller clock
    /// (W-CONF-4, #1096).
    pub(crate) tstd_anchored: bool,

    // PMT section reassembly + timing per program_map_PID (1.5.a)
    pub(crate) pmt_trackings: BTreeMap<Pid, PmtTracking>,

    // Referenced ES PID timing (1.6)
    pub(crate) es_trackings: BTreeMap<Pid, EsTracking>,

    // Well-known SI/PSI section reassembly + CRC checking (2.2)
    pub(crate) si_reassemblies: BTreeMap<Pid, SiReassembly>,

    // Per-PID PCR tracking (2.3a, 2.3b)
    pub(crate) pcr_states: BTreeMap<Pid, PcrState>,

    // PCR_PID each currently referenced program_map_PID's latest PMT declares.
    // Keyed by program_map_PID so the PAT rebuild prunes a departed program.
    pub(crate) declared_pcr_pids: BTreeMap<Pid, Pid>,

    // Per-PID PTS tracking (2.5)
    pub(crate) pts_states: BTreeMap<Pid, PtsState>,

    // CAT tracking (2.6)
    pub(crate) cat_seen: bool,
    pub(crate) scrambled_without_cat_reported: bool,

    // SI repetition-interval timers keyed by table_id (3.2)
    pub(crate) si_timers: BTreeMap<u8, SiRepetitionTimer>,
    pub(crate) eit_pf_section_timers: [SiRepetitionTimer; EIT_PF_SECTIONS],

    // Unreferenced_PID candidate tracking (3.4)
    pub(crate) unreferenced_pid_timers: BTreeMap<Pid, UnreferencedPidTracking>,

    // Per-sub-table `(pid, table_id, table_id_extension)` min-gap tracking
    // (25 ms minimum-gap dimension of 3.1.a / 3.2 / 3.5.a / 3.6.a / 3.7 / 3.8)
    pub(crate) min_gap_timers: BTreeMap<MinGapKey, Duration>,

    // Per-section_number `_other` repetition tracking (3.1.b / 3.5.b / 3.6.b)
    pub(crate) other_repetition_timers: BTreeMap<(u8, u8), OtherRepetitionState>,

    // EIT P/F pairing tracking per sub-table (3.6.c)
    pub(crate) eit_pf_pairs: BTreeMap<EitSubTableKey, EitPfPairState>,

    // Earliest clock at which any armed, unreported timeout can expire. The
    // sweeps run only at or after this deadline, and on a newly noted timer.
    pub(crate) next_timeout_check: Duration,
    pub(crate) timeout_sweep_due: bool,
    #[cfg(test)]
    pub(crate) force_sweep_every_packet: bool,

    // T-STD buffer model (3.3, 3.9, 3.10)
    pub(crate) tstd: TstdModel,
    // H.222.0 §2.4.2 main-buffer model (Bsys, Bn, MBn, EBn).
    pub(crate) main_tstd: MainTstdDriver,
    pub(crate) tstd_findings: Vec<tstd_model::Event>,
}

pub(crate) struct SiTableInfo {
    limit: Duration,
    pid: Pid,
    name: &'static str,
    group: Option<Indicator>,
}

pub(crate) type SiTimeout = (u8, u64, Pid, u64, &'static str, Option<Indicator>);

impl ConformanceMonitor {
    /// Create a monitor with the TR 101 290 thresholds and the caller's bound
    /// on the wire-keyed tables (see [`Config::max_tracked_si_keys`]).
    pub fn new(max_tracked_si_keys: NonZeroUsize) -> Self {
        Self::with_config(Config::new(max_tracked_si_keys))
    }

    /// Create a monitor with the [`broadcast_core::Profile`] tracked-key cap.
    pub fn for_profile(profile: broadcast_core::Profile) -> Self {
        Self::with_config(Config::for_profile(profile))
    }

    /// Create a monitor with the given configuration.
    pub fn with_config(config: Config) -> Self {
        let config_tstd_program = config.tstd_program;
        let config_tstd_held = config.tstd_max_held_packets;
        let mut si_reassemblies = BTreeMap::new();
        for &pid in &SI_PIDS {
            si_reassemblies.insert(
                pid,
                SiReassembly {
                    reassembler: SectionReassembler::default(),
                },
            );
        }
        Self {
            config,
            events: Vec::new(),
            stats: Stats {
                packets: 0,
                events: 0,
                in_sync: false,
            },
            indicator_counts: BTreeMap::new(),
            in_sync: false,
            good_run: 0,
            bad_run: 0,
            cc_tracker: rules::ContinuityCounterTracker::new(),
            pat_reassembler: SectionReassembler::default(),
            pat_timer: PresenceTimer::unarmed(),
            pmt_trackings: BTreeMap::new(),
            es_trackings: BTreeMap::new(),
            si_reassemblies,
            pcr_states: BTreeMap::new(),
            declared_pcr_pids: BTreeMap::new(),
            pts_states: BTreeMap::new(),
            cat_seen: false,
            scrambled_without_cat_reported: false,
            si_timers: BTreeMap::new(),
            eit_pf_section_timers: [SiRepetitionTimer::unarmed(), SiRepetitionTimer::unarmed()],
            unreferenced_pid_timers: BTreeMap::new(),
            min_gap_timers: BTreeMap::new(),
            other_repetition_timers: BTreeMap::new(),
            eit_pf_pairs: BTreeMap::new(),
            next_timeout_check: Duration::ZERO,
            timeout_sweep_due: true,
            #[cfg(test)]
            force_sweep_every_packet: false,
            tstd: TstdModel::new(Duration::ZERO),
            tstd_anchored: false,
            main_tstd: MainTstdDriver::new(config_tstd_program, config_tstd_held),
            tstd_findings: Vec::new(),
        }
    }

    /// Events raised by the most recent [`Self::feed`] call (or by a direct
    /// model event collection in tests).
    #[must_use]
    pub fn events(&self) -> &[ConformanceEvent] {
        &self.events
    }

    /// The H.222.0 §2.4.2 main-buffer model of the selected program. It is
    /// driven only when [`Config::with_tstd_reporting`] is on.
    #[must_use]
    pub const fn main_tstd(&self) -> &tstd_model::Tstd {
        self.main_tstd.model()
    }

    /// Every main-buffer finding raised by the most recent [`Self::feed`],
    /// including [`tstd_model::Event::Unmodelled`], which has no TR 101 290
    /// indicator.
    #[must_use]
    pub fn tstd_findings(&self) -> &[tstd_model::Event] {
        &self.tstd_findings
    }

    /// Feed ONE TS packet (any length; 188 expected) with its caller-supplied
    /// arrival time `t`.
    ///
    /// `t` must be monotonic non-decreasing across calls (documented but not
    /// enforced). Returns the events raised by this packet.
    pub(crate) fn check_sync_and_header<'a>(
        &mut self,
        ts_packet: &'a [u8],
        t: Duration,
    ) -> Option<TsPacket<'a>> {
        let sync_ok = !rules::sync_byte_error(ts_packet);
        if !sync_ok {
            self.emit(Indicator::SyncByteError, None, t, "sync_byte != 0x47");
        }
        self.update_sync_state(sync_ok, t);
        if !self.in_sync {
            return None;
        }
        let packet = TsPacket::parse(ts_packet).ok()?;
        if packet.header.tei {
            self.emit(
                Indicator::TransportError,
                Some(packet.header.pid),
                t,
                format!(
                    "transport_error_indicator set on PID 0x{:04X}",
                    packet.header.pid.value()
                ),
            );
        }
        Some(packet)
    }

    /// Feed ONE TS packet (any length; 188 expected) with its arrival time.
    ///
    /// `t` must be monotonic non-decreasing across calls. Returns this packet's events.
    pub fn feed(&mut self, ts_packet: &[u8], t: Duration) -> &[ConformanceEvent] {
        self.events.clear();
        self.tstd_findings.clear();
        self.stats.packets += 1;

        let packet = match self.check_sync_and_header(ts_packet, t) {
            Some(packet) => packet,
            None => return &self.events,
        };
        let header = &packet.header;
        let pid = header.pid;

        // ── Step 5: Continuity_count_error (1.4) ─────────────────────────
        let mut duplicate = false;
        let mut lost = false;
        if pid != PID_NULL {
            // W-CONF-5 (#1096): the discontinuity indicator is taken from the
            // adaptation field `TsPacket::parse` already decoded, so the
            // continuity check and the discontinuity decision cannot disagree
            // and no raw bit-masking is needed here.
            let discontinuity = packet
                .adaptation_field()
                .and_then(|af| af.ok())
                .is_some_and(|af| af.discontinuity_indicator);
            (duplicate, lost) = self.check_cc(
                pid,
                header.continuity_counter,
                header.has_payload(),
                t,
                ts_packet,
                discontinuity,
            );
        }

        self.check_scrambling(pid, header, t);

        // ── Step 6: Section reassembly — PAT ─────────────────────────────
        //
        // W-CONF-4 (#1096): before anything reaches the T-STD model, anchor its
        // relative windows (TBsys/TBn empty-interval and data-delay checks,
        // indicators 3.9/3.10) to the caller clock. That clock may start at the
        // UNIX epoch or at a PCR-derived value rather than at zero, so a
        // `Duration::ZERO` window boundary makes the first packet look like an
        // arbitrarily long interval.
        if !self.tstd_anchored {
            self.tstd_anchored = true;
            self.tstd.anchor(t);
        }

        let payload = packet.payload;
        self.feed_pat(pid, header, payload, duplicate, t);
        self.feed_pmt(pid, header, payload, duplicate, t);
        self.feed_si(pid, header, payload, duplicate, t);

        // Also CRC-check completed PAT/PMT sections via the si_reassemblies
        // map (these share the same PID). PAT and PMT already have their own
        // reassemblers above — the si_reassemblies entries for those PIDs are
        // not fed again. CRC checking for PAT/PMT is done inside
        // check_crc_and_process_pat / check_crc_and_process_pmt.

        // ── Step 9: PID_error — update last_seen for referenced PIDs ─────
        if let Some(tracking) = self.es_trackings.get_mut(&pid) {
            tracking.timer.refresh(t);
            self.note_timeout_at(t, self.config.pid_error_period);
        }

        // ── 2.3a / 2.3b: PCR checks (Table 5.0b indicators 2.3a, 2.3b) ──
        if let Some(Ok(af)) = packet.adaptation_field()
            && let Some(pcr) = af.pcr
        {
            // A value off the 27 MHz clock (9-bit extension 300..=511) names no
            // time on the PCR clock; as on 101 290 indicator 2.1's error path,
            // the packet is not measured rather than folded in.
            if let Ok(clock) = pcr.to_clock27() {
                self.check_pcr(pid, clock, af.discontinuity_indicator, t);
            }
        } else {
            self.check_pcr_silence(pid, t);
        }

        // ── 2.5: PTS check (Table 5.0b indicator 2.5) ───────────────────
        if header.pusi
            && header.scrambling == ScramblingControl::NotScrambled
            && self.es_trackings.contains_key(&pid)
            && header.has_payload()
            && let Some(payload) = packet.payload
        {
            self.check_pts(pid, payload, t);
        }

        // ── 3.4: Unreferenced_PID bookkeeping ───────────────────────────
        if pid != PID_NULL {
            self.track_unreferenced_pid(pid, t);
        }

        // ── T-STD buffer model (3.3, 3.9, 3.10) ─────────────────────────
        // ts_packet is a raw 188-byte (or larger) TS packet.
        self.process_tstd(header, ts_packet, t);
        if self.config.tstd_reporting {
            self.main_tstd.on_packet(
                &packet,
                ts_packet.len(),
                tstd_drive::Delivery { duplicate, lost },
                self.config.pcr_discontinuity_limit,
                t,
            );
            self.collect_main_tstd_events(t);
        }

        // ── Presence-timeout evaluation (1.3.a, 1.5.a, 1.6, 3.4) ────────
        // ── EIT P/F pairing evaluation (3.6.c) ──────────────────────────
        self.check_timeouts(t);

        &self.events
    }

    pub(crate) fn update_sync_state(&mut self, sync_ok: bool, t: Duration) {
        // ── Step 3: Sync hysteresis state machine (1.1) ──────────────────
        if sync_ok {
            self.good_run = self.good_run.saturating_add(1);
            self.bad_run = 0;
            if !self.in_sync && self.good_run >= self.config.sync_acquire_packets {
                self.in_sync = true;
            }
        } else {
            self.bad_run = self.bad_run.saturating_add(1);
            self.good_run = 0;
            if self.in_sync && self.bad_run >= self.config.sync_loss_packets {
                self.in_sync = false;
                self.emit(
                    Indicator::TsSyncLoss,
                    None,
                    t,
                    "sync lost after hysteresis threshold",
                );
            }
        }
    }

    pub(crate) fn check_scrambling(&mut self, pid: Pid, header: &TsHeader, t: Duration) {
        // ── Step 7: PAT_error_2 — scrambling check (1.3.a) ──────────────
        if pid == PID_PAT && header.scrambling != ScramblingControl::NotScrambled {
            self.emit(
                Indicator::PatError2,
                Some(PID_PAT),
                t,
                format!(
                    "scrambling_control_field != 00 on PID 0x0000 (got {})",
                    header.scrambling
                ),
            );
        }

        // ── Step 8: PMT_error_2 — scrambling check (1.5.a) ──────────────
        if self.pmt_trackings.contains_key(&pid)
            && header.scrambling != ScramblingControl::NotScrambled
        {
            self.emit(
                Indicator::PmtError2,
                Some(pid),
                t,
                format!("scrambling_control_field != 00 on program_map_PID 0x{pid:04X}"),
            );
        }

        // ── 2.6 CAT_error — scrambled packet with no CAT (Table 5.0b 2.6)
        //
        // At stream start, scrambled packets may arrive before a CAT section
        // has been acquired; this check fires once in that case. It re-arms
        // (see `check_cat_table_id`) when a CAT later appears, so the error is
        // re-detectable after a CAT section is seen.
        if header.scrambling != ScramblingControl::NotScrambled
            && !self.cat_seen
            && !self.scrambled_without_cat_reported
        {
            self.scrambled_without_cat_reported = true;
            self.emit(
                Indicator::CatError,
                Some(pid),
                t,
                format!("scrambled packet on PID 0x{pid:04X} but no CAT seen on PID 0x0001"),
            );
        }
    }

    pub(crate) fn feed_pat(
        &mut self,
        pid: Pid,
        header: &TsHeader,
        payload: Option<&[u8]>,
        duplicate: bool,
        t: Duration,
    ) {
        if pid == PID_PAT && header.has_payload() {
            if let Some(payload) = payload {
                // TBsys (indicator 3.3) is fed per TS packet, as bytes
                // physically arrive — not once with the whole section's
                // length once it has fully reassembled (issue #1035).
                self.feed_tbsys_bytes(payload.len() as u64, pid, t);
                if !duplicate {
                    self.pat_reassembler.feed(payload, header.pusi);
                }
            }
            // W-CONF-1 (#1096): 1.3.a checks *section* presence, so the timer
            // is refreshed only by a completed CRC-valid table_id 0x00 section
            // (see check_crc_and_process_pat), never by payload arrival.
            while let Some(section_bytes) = self.pat_reassembler.pop_section() {
                self.check_crc_and_process_pat(&section_bytes, pid, t);
            }
        }
    }

    pub(crate) fn feed_pmt(
        &mut self,
        pid: Pid,
        header: &TsHeader,
        payload: Option<&[u8]>,
        duplicate: bool,
        t: Duration,
    ) {
        if self.pmt_trackings.contains_key(&pid) && header.has_payload() {
            if let Some(payload) = payload {
                // TBsys (indicator 3.3) is fed per TS packet, as bytes
                // physically arrive — not once with the whole section's
                // length once it has fully reassembled (issue #1035).
                self.feed_tbsys_bytes(payload.len() as u64, pid, t);
                if !duplicate && let Some(tracking) = self.pmt_trackings.get_mut(&pid) {
                    tracking.reassembler.feed(payload, header.pusi);
                }
            }
            let sections: Vec<_> = if let Some(tracking) = self.pmt_trackings.get_mut(&pid) {
                core::iter::from_fn(|| tracking.reassembler.pop_section()).collect()
            } else {
                Vec::new()
            };
            for section_bytes in &sections {
                self.check_crc_and_process_pmt(section_bytes, pid, t);
            }
        }
    }

    pub(crate) fn feed_si(
        &mut self,
        pid: Pid,
        header: &TsHeader,
        payload: Option<&[u8]>,
        duplicate: bool,
        t: Duration,
    ) {
        if pid != PID_PAT
            && !self.pmt_trackings.contains_key(&pid)
            && self.si_reassemblies.contains_key(&pid)
            && header.has_payload()
        {
            if let Some(payload) = payload {
                // TBsys (indicator 3.3) is fed per TS packet, as bytes
                // physically arrive — not once with the whole section's
                // length once it has fully reassembled (issue #1035) — and
                // only for PSI (H.222.0 §2.4.2.1: "system information for
                // the program being decoded"). Of the well-known SI PIDs
                // reaching this branch only CAT and NIT are PSI; SDT/BAT,
                // EIT, RST and TDT/TOT are DVB SI (EN 300 468) the T-STD
                // does not model, and a real multiplex bursts EIT packets
                // back-to-back far faster than 1 Mbit/s (#1035).
                if pid == PID_CAT || pid == PID_NIT {
                    self.feed_tbsys_bytes(payload.len() as u64, pid, t);
                }
                if !duplicate && let Some(si_ra) = self.si_reassemblies.get_mut(&pid) {
                    si_ra.reassembler.feed(payload, header.pusi);
                }
            }
            let sections: Vec<_> = if let Some(si_ra) = self.si_reassemblies.get_mut(&pid) {
                core::iter::from_fn(|| si_ra.reassembler.pop_section()).collect()
            } else {
                Vec::new()
            };
            for section_bytes in &sections {
                let Ok(section) = Section::parse(section_bytes) else {
                    continue;
                };
                let crc = section.validate_crc();
                self.check_crc_for_si(section.table_id, &crc, pid, t);
                self.check_cat_table_id(&section, pid, t);
                self.check_nit_table_id(&section, pid, t);
                self.check_sdt_table_id(&section, pid, t);
                self.check_eit_table_id(&section, pid, t);
                self.check_rst_table_id(&section, pid, t);
                self.check_tdt_table_id(&section, pid, t);
                if crc.is_err() {
                    continue;
                }
                self.update_si_repetition(&section, t);
                self.check_si_min_gap(&section, pid, t);
                self.check_si_other_section(&section, pid, t);
                self.track_eit_pf_pair(section_bytes, t);
            }
        }
    }

    /// Diagnostic counters.
    pub fn stats(&self) -> Stats {
        Stats {
            in_sync: self.in_sync,
            ..self.stats
        }
    }

    /// Accumulated per-indicator event counts.
    #[must_use]
    pub fn indicator_counts(&self) -> alloc::vec::Vec<IndicatorCount> {
        self.indicator_counts.values().cloned().collect()
    }

    /// Whether `pid` is the `PCR_PID` the latest PMT of any currently
    /// PAT-referenced program declares (ISO/IEC 13818-1 §2.4.4.9). Empty
    /// until a PMT has been parsed; a program whose PMT signals the null PID,
    /// or whose program disappears from the PAT, declares nothing.
    ///
    /// Lets a consumer of this monitor that exports per-PCR-PID derived
    /// series (a drift gauge, say) restrict them to the PIDs the stream
    /// actually designates, rather than every PID that happens to carry a
    /// PCR field.
    #[must_use]
    pub fn declares_pcr_pid(&self, pid: Pid) -> bool {
        self.declared_pcr_pids
            .values()
            .any(|&declared| declared == pid)
    }

    /// Surface the main-buffer model's findings: each is kept in
    /// [`Self::tstd_findings`], and overflow/underflow, the MBn empty rule and
    /// data delay are also emitted as TR 101 290 3.3, 3.9 and 3.10.
    pub(crate) fn collect_main_tstd_events(&mut self, t: Duration) {
        for finding in self.main_tstd.take_events() {
            if let Some(indicator) = Indicator::for_tstd(&finding) {
                self.emit(
                    indicator,
                    Some(finding.pid()),
                    t,
                    format!("H.222.0 T-STD {finding}: {finding:?}"),
                );
                if let Some(event) = self.events.last_mut() {
                    event.tstd = Some(finding.clone());
                }
            }
            self.tstd_findings.push(finding);
        }
    }

    // ── Internal helpers ──────────────────────────────────────────────────

    pub(crate) fn emit(
        &mut self,
        indicator: Indicator,
        pid: Option<Pid>,
        at: Duration,
        detail: impl Into<String>,
    ) {
        let event = ConformanceEvent {
            indicator,
            priority: indicator.priority(),
            pid,
            at,
            detail: detail.into(),
            tstd: None,
        };
        self.stats.events += 1;
        self.events.push(event);
        let entry = self
            .indicator_counts
            .entry(indicator.name())
            .or_insert_with(|| IndicatorCount {
                indicator: indicator.name(),
                priority: indicator.priority().name(),
                clause: indicator.clause(),
                count: 0,
            });
        entry.count += 1;
    }

    /// Continuity_count_error (1.4) check.
    pub(crate) fn check_cc(
        &mut self,
        pid: Pid,
        cc: ContinuityCounter,
        has_payload: bool,
        t: Duration,
        raw: &[u8],
        discontinuity: bool,
    ) -> (bool, bool) {
        use rules::CcVerdict;

        let verdict = self.cc_tracker.observe(
            pid,
            rules::CcObservation::new(cc.value(), has_payload, discontinuity, raw),
        );
        let lost = matches!(verdict, CcVerdict::CountMismatch { .. });
        let (error, duplicate) = match verdict {
            CcVerdict::CountAdvanced => (false, false),
            CcVerdict::CountDuplicate => (false, true),
            CcVerdict::IllegalThirdRepeat { .. } => (true, true),
            CcVerdict::CountMismatch { .. } | CcVerdict::AdaptationOnlyIncremented { .. } => {
                (true, false)
            }
        };
        if error {
            self.emit(
                Indicator::ContinuityCountError,
                Some(pid),
                t,
                format!("continuity counter fault on PID 0x{pid:04X} ({verdict})"),
            );
        }
        (duplicate, lost)
    }

    /// CRC-check a completed section and, if on PID_PAT, process it.
    pub(crate) fn check_crc_and_process_pat(
        &mut self,
        section_bytes: &[u8],
        pid: Pid,
        t: Duration,
    ) {
        let Ok(section) = Section::parse(section_bytes) else {
            return;
        };
        let crc = section.validate_crc();
        // 2.2: CRC check on PAT section.
        self.report_crc(section.table_id, &crc, pid, t);
        let crc_valid = crc.is_ok();

        // 1.3.a (W-CONF-1, #1096): the presence timer is armed/refreshed only
        // by a *completed and CRC-valid* table_id 0x00 section. Sections that
        // never complete, or that complete with a CRC mismatch, are exactly
        // the condition the indicator is for — a decoder that cannot acquire
        // the PAT cannot decode the service at all — so they must leave the
        // timer counting.
        if crc_valid && section.table_id == PAT_TABLE_ID {
            self.pat_timer.refresh(t);
            self.note_timeout_at(t, self.config.pat_max_interval);
        }

        if crc_valid {
            self.process_pat_section(section_bytes, t);
        }
    }

    /// CRC-check a completed section and, if on a PMT PID, process it.
    pub(crate) fn check_crc_and_process_pmt(
        &mut self,
        section_bytes: &[u8],
        pid: Pid,
        t: Duration,
    ) {
        let Ok(section) = Section::parse(section_bytes) else {
            return;
        };
        let crc = section.validate_crc();
        // 2.2: CRC check on PMT section.
        self.report_crc(section.table_id, &crc, pid, t);
        let crc_valid = crc.is_ok();

        // 1.5.a (W-CONF-1, #1096): presence is a completed, CRC-valid
        // table_id 0x02 section. Sections that never complete, that fail CRC,
        // or that carry a different table_id on a program_map_PID must leave
        // the timer counting — otherwise 1.5.a never fires on a stream whose
        // PMT no decoder can actually acquire.
        if crc_valid
            && section.table_id == dvb_si::tables::pmt::TABLE_ID
            && let Some(tracking) = self.pmt_trackings.get_mut(&pid)
        {
            tracking.timer.refresh(t);
            self.note_timeout_at(t, self.config.pmt_max_interval);
        }

        if crc_valid {
            self.process_pmt_section(section_bytes, pid, t);
        }
    }

    /// TR 101 290 v1.4.1 Table 5.0b indicator 2.2 — CRC_error.
    ///
    /// On any tracked PID, if a completed long-form section has a CRC
    /// mismatch, emit `CrcError`. TBsys `Buffer_error` tracking (indicator
    /// 3.3) is fed separately, per TS packet, not here — see
    /// [`feed_tbsys_bytes`](Self::feed_tbsys_bytes).
    pub(crate) fn report_crc(
        &mut self,
        table_id: u8,
        crc: &Result<(), mpeg_ts::error::Error>,
        pid: Pid,
        t: Duration,
    ) {
        // validate_crc returns Ok for short-form sections (no CRC to check).
        if let Err(mpeg_ts::error::Error::CrcMismatch(..)) = crc {
            self.emit(
                Indicator::CrcError,
                Some(pid),
                t,
                format!(
                    "CRC-32 mismatch on PID 0x{:04X} (table_id 0x{:02X})",
                    pid, table_id
                ),
            );
        }
    }

    /// Feed one TS packet's payload byte count into TBsys and check for
    /// overflow.
    ///
    /// TBsys (ISO/IEC 13818-1 §2.4.2.3): 512-byte transport buffer for system
    /// information. Receives PSI/SI payload bytes from the well-known SI/PSI
    /// PIDs *as each TS packet carrying them arrives* — a section spans many
    /// packets, and TBsys must drain between them, not receive the whole
    /// section's length in one instant (issue #1035). Drains at 1 Mbit/s
    /// (125 000 bytes/s). Overflow fires Buffer_error (3.3).
    pub(crate) fn feed_tbsys_bytes(&mut self, n_bytes: u64, pid: Pid, t: Duration) {
        self.tstd.drain_tb_sys(t);

        // A new overflow episode may be reported once the buffer has fully
        // drained (latched per buffer, like 3.9/3.10 below): a burst that
        // keeps it full must not flood one event per packet.
        if self.tstd.tb_sys.occupancy() == 0 {
            self.tstd.tb_sys_overflow_reported = false;
        }

        // Check if adding this packet's payload bytes would overflow TBsys.
        // TBsys has 512 bytes capacity at 1 Mbit/s drain. Checked (and fed)
        // per TS packet, not per whole reassembled section: the bytes of a
        // long section physically arrive one 184-byte payload at a time,
        // draining continuously in between (H.222.0 §2.4.2.3) — feeding the
        // full section length in one instant would flag `Buffer_error` on
        // any legally-paced section over 512 bytes, which every long-form
        // SDT/NIT/EIT section routinely is.
        if self.tstd.tb_sys.would_overflow(n_bytes, t) && !self.tstd.tb_sys_overflow_reported {
            self.tstd.tb_sys_overflow_reported = true;
            self.emit(
                Indicator::BufferError,
                Some(pid),
                t,
                format!(
                    "TBsys overflow on PID 0x{pid:04X}: {n_bytes} bytes exceeds {} byte capacity at 1 Mbit/s drain",
                    tstd::TB_SYS_SIZE,
                ),
            );
        }

        let _overflow = self.tstd.tb_sys.feed(n_bytes, t);

        // Indicator 3.9: TBsys empty at least once per second?
        if self.tstd.tb_sys.check_empty_interval(t) && !self.tstd.tb_sys_empty_reported {
            self.tstd.tb_sys_empty_reported = true;
            self.emit(
                Indicator::EmptyBufferError,
                Some(pid),
                t,
                format!(
                    "TBsys not empty in the last {} s",
                    tstd::TB_SYS_EMPTY_INTERVAL_SECS
                ),
            );
        }

        // Indicator 3.10: TBsys data delay > 1 s?
        if let Some(delay) = self.tstd.tb_sys.delay_secs(t)
            && delay > tstd::DATA_DELAY_LIMIT_SECS as f64
        {
            self.emit(
                Indicator::DataDelayError,
                Some(pid),
                t,
                format!(
                    "TBsys data delay {delay:.2} s exceeds {} s on PID 0x{pid:04X}",
                    tstd::DATA_DELAY_LIMIT_SECS,
                ),
            );
        }
    }

    /// CRC-check for SI PIDs that are not PAT/PMT (handled via si_reassemblies).
    pub(crate) fn check_crc_for_si(
        &mut self,
        table_id: u8,
        crc: &Result<(), mpeg_ts::error::Error>,
        pid: Pid,
        t: Duration,
    ) {
        self.report_crc(table_id, crc, pid, t);
    }

    /// TR 101 290 v1.4.1 Table 5.0b indicator 2.6 — CAT_error, condition 1:
    /// section with `table_id != 0x01` on PID_CAT.
    pub(crate) fn check_cat_table_id(&mut self, section: &Section<'_>, pid: Pid, t: Duration) {
        if pid != PID_CAT {
            return;
        }
        if section.table_id == CAT_TABLE_ID {
            // Valid CAT section — mark as seen.
            self.cat_seen = true;
            // Re-arm the "scrambled without CAT" check so that if a CAT was
            // previously absent and then appears, the check resets.
            self.scrambled_without_cat_reported = false;
        } else {
            self.emit(
                Indicator::CatError,
                Some(PID_CAT),
                t,
                format!(
                    "section with table_id 0x{:02X} on PID 0x0001 (expected 0x01 for CAT)",
                    section.table_id
                ),
            );
        }
    }

    /// TR 101 290 v1.4.1 Table 5.0c indicator 3.1 — NIT_error, bad-table_id
    /// dimension. `private/specs-verified/dvb/dvb-conformance/tr_101_290.md` clause 3.1: allowed table_ids on
    /// PID 0x0010 are NIT_actual (0x40), NIT_other (0x41), stuffing/ST
    /// (0x72). The absence dimension (NIT_actual missing for the
    /// EN 300 468 §5.1.4 repetition interval) is raised from the shared 3.2
    /// SI timer in `check_presence_timeouts`.
    pub(crate) fn check_nit_table_id(&mut self, section: &Section<'_>, pid: Pid, t: Duration) {
        if pid != PID_NIT {
            return;
        }
        let allowed = section.table_id == NIT_ACTUAL_TABLE_ID
            || section.table_id == NIT_OTHER_TABLE_ID
            || section.table_id == STUFFING_TABLE_ID;
        if !allowed {
            self.emit(
                Indicator::NitError,
                Some(PID_NIT),
                t,
                format!(
                    "section with table_id 0x{:02X} on PID 0x0010 (expected NIT_actual/NIT_other/ST)",
                    section.table_id
                ),
            );
        }
    }

    /// TR 101 290 v1.4.1 Table 5.0c indicator 3.5 — SDT_error, bad-table_id
    /// dimension. `private/specs-verified/dvb/dvb-conformance/tr_101_290.md` clause 3.5: allowed table_ids on
    /// PID 0x0011 are SDT_actual (0x42), SDT_other (0x46), BAT (0x4A),
    /// stuffing/ST (0x72). The absence dimension (SDT_actual missing) is
    /// raised from the shared 3.2 SI timer in `check_presence_timeouts`.
    pub(crate) fn check_sdt_table_id(&mut self, section: &Section<'_>, pid: Pid, t: Duration) {
        if pid != PID_SDT_BAT {
            return;
        }
        let allowed = section.table_id == SDT_ACTUAL_TABLE_ID
            || section.table_id == SDT_OTHER_TABLE_ID
            || section.table_id == BAT_TABLE_ID
            || section.table_id == STUFFING_TABLE_ID;
        if !allowed {
            self.emit(
                Indicator::SdtError,
                Some(PID_SDT_BAT),
                t,
                format!(
                    "section with table_id 0x{:02X} on PID 0x0011 (expected SDT_actual/SDT_other/BAT/ST)",
                    section.table_id
                ),
            );
        }
    }

    /// TR 101 290 v1.4.1 Table 5.0c indicator 3.6 — EIT_error, bad-table_id
    /// dimension. `private/specs-verified/dvb/dvb-conformance/tr_101_290.md` clause 3.6: allowed table_ids on
    /// PID 0x0012 are EIT P/F actual (0x4E), EIT P/F other (0x4F), EIT
    /// schedule actual (0x50..=0x5F), EIT schedule other (0x60..=0x6F),
    /// stuffing/ST (0x72). The absence dimension (EIT P/F actual missing) is
    /// raised from the shared 3.2 SI timer in `check_presence_timeouts`.
    pub(crate) fn check_eit_table_id(&mut self, section: &Section<'_>, pid: Pid, t: Duration) {
        if pid != PID_EIT {
            return;
        }
        let table_id = section.table_id;
        let allowed = table_id == EIT_PF_ACTUAL_TABLE_ID
            || table_id == EIT_PF_OTHER_TABLE_ID
            || (dvb_si::tables::eit::TABLE_ID_SCHEDULE_ACTUAL_FIRST
                ..=dvb_si::tables::eit::TABLE_ID_SCHEDULE_ACTUAL_LAST)
                .contains(&table_id)
            || (dvb_si::tables::eit::TABLE_ID_SCHEDULE_OTHER_FIRST
                ..=dvb_si::tables::eit::TABLE_ID_SCHEDULE_OTHER_LAST)
                .contains(&table_id)
            || table_id == STUFFING_TABLE_ID;
        if !allowed {
            self.emit(
                Indicator::EitError,
                Some(PID_EIT),
                t,
                format!(
                    "section with table_id 0x{table_id:02X} on PID 0x0012 (expected EIT P/F or schedule range or ST)"
                ),
            );
        }
    }

    /// TR 101 290 v1.4.1 Table 5.0c indicator 3.7 — RST_error, bad-table_id
    /// dimension. `private/specs-verified/dvb/dvb-conformance/tr_101_290.md` clause 3.7: allowed table_ids on
    /// PID 0x0013 are RST (0x71), stuffing/ST (0x72). RST has no documented
    /// absence threshold in Table 5.0c, so there is no presence dimension.
    pub(crate) fn check_rst_table_id(&mut self, section: &Section<'_>, pid: Pid, t: Duration) {
        if pid != PID_RST {
            return;
        }
        let allowed = section.table_id == RST_TABLE_ID || section.table_id == STUFFING_TABLE_ID;
        if !allowed {
            self.emit(
                Indicator::RstError,
                Some(PID_RST),
                t,
                format!(
                    "section with table_id 0x{:02X} on PID 0x0013 (expected RST/ST)",
                    section.table_id
                ),
            );
        }
    }

    /// TR 101 290 v1.4.1 Table 5.0c indicator 3.8 — TDT_error, bad-table_id
    /// dimension. `private/specs-verified/dvb/dvb-conformance/tr_101_290.md` clause 3.8: allowed table_ids on
    /// PID 0x0014 are TDT (0x70), stuffing/ST (0x72), TOT (0x73). The
    /// absence dimension (TDT missing) is raised from the shared 3.2 SI
    /// timer in `check_presence_timeouts`.
    pub(crate) fn check_tdt_table_id(&mut self, section: &Section<'_>, pid: Pid, t: Duration) {
        if pid != PID_TDT_TOT {
            return;
        }
        let allowed = section.table_id == TDT_TABLE_ID
            || section.table_id == TOT_TABLE_ID
            || section.table_id == STUFFING_TABLE_ID;
        if !allowed {
            self.emit(
                Indicator::TdtError,
                Some(PID_TDT_TOT),
                t,
                format!(
                    "section with table_id 0x{:02X} on PID 0x0014 (expected TDT/TOT/ST)",
                    section.table_id
                ),
            );
        }
    }

    /// Whether `pid` is (currently) part of the TR 101 290 v1.4.1 Table 5.0c
    /// indicator 3.4 referenced set: PAT, CAT, well-known SI PIDs (NIT/
    /// SDT-BAT/EIT/RST/TDT-TOT), the null PID, the reserved-for-future-use
    /// range, PMT_PIDs referenced by the PAT, and ES/PCR PIDs referenced by
    /// a PMT.
    ///
    /// Not tracked: CAT-referenced EMM PIDs (this monitor does not decode CA
    /// descriptors) and PIDs "user defined as private data streams" (the
    /// spec's own carve-out — not distinguishable from the wire alone). Both
    /// are documented limitations; see the crate `//!` and README.
    pub(crate) fn is_referenced_or_reserved_pid(&self, pid: Pid) -> bool {
        pid == PID_PAT
            || pid == PID_CAT
            || pid == PID_NIT
            || pid == PID_SDT_BAT
            || pid == PID_EIT
            || pid == PID_RST
            || pid == PID_TDT_TOT
            || pid == PID_NULL
            || (RESERVED_PID_MIN..=RESERVED_PID_MAX).contains(&pid.value())
            || self.pmt_trackings.contains_key(&pid)
            || self.es_trackings.contains_key(&pid)
    }

    /// TR 101 290 v1.4.1 Table 5.0c indicator 3.4 — Unreferenced_PID
    /// bookkeeping. Records the first-seen time of a PID that is not
    /// (currently) part of the referenced set. If the PID is already
    /// referenced, drops any stale tracking entry. Absence-timeout
    /// evaluation happens in `check_presence_timeouts`; a PID that later
    /// becomes referenced (see `process_pat_section` / `process_pmt_section`)
    /// has its entry removed there.
    pub(crate) fn track_unreferenced_pid(&mut self, pid: Pid, t: Duration) {
        if self.is_referenced_or_reserved_pid(pid) {
            self.unreferenced_pid_timers.remove(&pid);
            return;
        }
        self.unreferenced_pid_timers
            .entry(pid)
            .or_insert_with(|| UnreferencedPidTracking {
                first_seen: t,
                reported: false,
            });
        self.note_timeout_at(t, self.config.unreferenced_pid_period);
    }

    /// Process a completed section on PID_PAT.
    pub(crate) fn process_pat_section(&mut self, section_bytes: &[u8], t: Duration) {
        let section = match Section::parse(section_bytes) {
            Ok(s) => s,
            Err(_) => return,
        };

        // 1.3.a: section with table_id other than 0x00 found on PID 0x0000.
        if section.table_id != PAT_TABLE_ID {
            // The wrong-table_id condition is reported per section. The
            // presence timer is deliberately *not* refreshed: this is not a
            // table_id 0x00 section, so 1.3.a's presence condition is also
            // unmet (W-CONF-1, #1096).
            self.emit(
                Indicator::PatError2,
                Some(PID_PAT),
                t,
                format!(
                    "section with table_id 0x{:02X} on PID 0x0000 (expected 0x00)",
                    section.table_id
                ),
            );
            return;
        }

        let pat = match PatSection::parse(section_bytes) {
            Ok(p) => p,
            Err(_) => return,
        };

        // Discover program_map_PIDs and track exactly the ones this PAT
        // version references.
        //
        // W-CONF-2 (#1096): the referenced set is *rebuilt* from every new PAT
        // version rather than only grown. A new version that removes a
        // programme used to leave its program_map_PID tracked forever, so
        // 1.5.a (PMT_error_2) kept firing for a PID the current lineup no
        // longer references, and 3.4 (Unreferenced_PID) never fired for that
        // PID because it still looked referenced. Lineup changes are routine
        // (regional opt-outs, event channels).
        let referenced: BTreeSet<Pid> = pat.programmes().map(|entry| entry.pid).collect();
        let stale: Vec<Pid> = self
            .pmt_trackings
            .keys()
            .copied()
            .filter(|pmt_pid| !referenced.contains(pmt_pid))
            .collect();
        for pmt_pid in stale {
            self.pmt_trackings.remove(&pmt_pid);
            self.declared_pcr_pids.remove(&pmt_pid);
            // The PID is no longer referenced, so it becomes a candidate for
            // 3.4 Unreferenced_PID again if it keeps arriving.
            self.unreferenced_pid_timers
                .entry(pmt_pid)
                .or_insert_with(|| UnreferencedPidTracking {
                    first_seen: t,
                    reported: false,
                });
            self.note_timeout_at(t, self.config.unreferenced_pid_period);
        }

        for entry in pat.programmes() {
            let pmt_pid = entry.pid;
            let is_new_pmt = !self.pmt_trackings.contains_key(&pmt_pid);
            self.pmt_trackings.entry(pmt_pid).or_insert_with(|| {
                // 1.5.a's absence window for a freshly discovered
                // program_map_PID runs from this discovery, not from zero
                // on the caller clock (W-CONF-4, #1096).
                let mut timer = PresenceTimer::unarmed();
                timer.anchor(t);
                PmtTracking {
                    timer,
                    reassembler: SectionReassembler::default(),
                }
            });
            if is_new_pmt {
                self.note_timeout_at(t, self.config.pmt_max_interval);
            }
            // 3.4: a program_map_PID is now referenced — it is no longer an
            // Unreferenced_PID candidate even if its own packets have not
            // been observed yet.
            self.unreferenced_pid_timers.remove(&pmt_pid);
        }
    }

    /// Process a completed section on a program_map_PID.
    pub(crate) fn process_pmt_section(&mut self, section_bytes: &[u8], pid: Pid, t: Duration) {
        let section = match Section::parse(section_bytes) {
            Ok(s) => s,
            Err(_) => return,
        };

        // A wrong table_id on a program_map_PID is not 1.5.a's concern (that
        // indicator only checks presence and scrambling of table_id 0x02
        // sections), so it is skipped here. 1.5.a presence is refreshed in
        // check_crc_and_process_pmt, for a completed CRC-valid table_id 0x02
        // section only (W-CONF-1, #1096).
        let pmt_table_id: u8 = dvb_si::tables::pmt::TABLE_ID;
        if section.table_id != pmt_table_id {
            return;
        }

        let pmt = match PmtSection::parse(section_bytes) {
            Ok(p) => p,
            Err(_) => return,
        };
        if self.config.tstd_reporting {
            self.main_tstd.on_pmt(pid, &pmt, self.config.tstd_levels);
            self.collect_main_tstd_events(t);
        }

        // The referenced PID set is *rebuilt* from every new PMT version
        // (W-CONF-2, #1096): a version that drops or moves an ES PID must stop
        // tracking it, otherwise 1.6 (PID_error) keeps firing for a PID the
        // current lineup no longer references and 3.4 (Unreferenced_PID) never
        // fires for it.
        let mut referenced: BTreeSet<Pid> = BTreeSet::new();
        if pmt.pcr_pid != PID_NULL {
            referenced.insert(pmt.pcr_pid);
            self.declared_pcr_pids.insert(pid, pmt.pcr_pid);
        } else {
            self.declared_pcr_pids.remove(&pid);
        }
        for stream in &pmt.streams {
            referenced.insert(stream.elementary_pid);
        }
        let stale: Vec<Pid> = self
            .es_trackings
            .keys()
            .copied()
            .filter(|es_pid| !referenced.contains(es_pid))
            .collect();
        for es_pid in stale {
            // The PID is no longer referenced: drop the 1.6 tracking (otherwise
            // `is_referenced_or_reserved_pid` still sees it, so it can never be
            // classed 3.4 Unreferenced_PID), and make it a 3.4 candidate again
            // if it keeps arriving.
            self.es_trackings.remove(&es_pid);
            self.unreferenced_pid_timers
                .entry(es_pid)
                .or_insert_with(|| UnreferencedPidTracking {
                    first_seen: t,
                    reported: false,
                });
            self.note_timeout_at(t, self.config.unreferenced_pid_period);
        }

        for es_pid in referenced {
            if self.es_trackings.contains_key(&es_pid) {
                continue;
            }
            let mut timer = PresenceTimer::unarmed();
            // 1.6 measures absence from when the PID is first seen; a PID that
            // a PMT version has only just started to reference gets this one
            // anchor point (W-CONF-4, #1096).
            timer.anchor(t);
            self.note_timeout_at(t, self.config.pid_error_period);
            self.es_trackings.insert(es_pid, EsTracking { timer });
            // 3.4: an ES/PCR PID is now referenced by a PMT — no longer an
            // Unreferenced_PID candidate.
            self.unreferenced_pid_timers.remove(&es_pid);
        }
    }

    /// TR 101 290 v1.4.1 Table 5.0b indicators 2.3a / 2.3b — PCR checks.
    pub(crate) fn check_pcr(
        &mut self,
        pid: Pid,
        pcr_27mhz: Clock27,
        discontinuity: bool,
        t: Duration,
    ) {
        let state = self.pcr_states.entry(pid).or_insert_with(|| PcrState {
            last_pcr_27mhz: Clock27::default(),
            last_pcr_time: Duration::ZERO,
            initialised: false,
            silence_reported: false,
        });

        if !state.initialised {
            state.last_pcr_27mhz = pcr_27mhz;
            state.last_pcr_time = t;
            state.initialised = true;
            return;
        }

        // Snapshot state for decision-making before any emit.
        let last_pcr_time = state.last_pcr_time;
        let last_pcr_27mhz = state.last_pcr_27mhz;

        // 2.3a: PCR_repetition_error — interval between consecutive PCR
        // values exceeds the configured limit.
        let rep_interval = t.saturating_sub(last_pcr_time);
        let should_emit_rep =
            rep_interval > self.config.pcr_repetition_limit && !state.silence_reported;

        // 2.3b: PCR_discontinuity_indicator_error — PCR delta exceeds 100 ms
        // without a signalled discontinuity.
        let delta_ms = last_pcr_27mhz.signed_distance_to(pcr_27mhz).unsigned_abs() * MILLIS_PER_SEC
            / CLOCK_27MHZ;
        let limit_ms = self.config.pcr_discontinuity_limit.as_millis() as u64;
        let should_emit_disc = rules::pcr_discontinuity_with_limit(
            last_pcr_27mhz.ticks(),
            pcr_27mhz.ticks(),
            discontinuity,
            self.config.pcr_discontinuity_limit,
        )
        .step_ticks()
        .is_some();

        if should_emit_rep {
            self.emit(
                Indicator::PcrRepetitionError,
                Some(pid),
                t,
                format!(
                    "PCR interval {} ms exceeds limit {} ms on PID 0x{:04X}",
                    rep_interval.as_millis(),
                    self.config.pcr_repetition_limit.as_millis(),
                    pid
                ),
            );
        }
        if should_emit_disc {
            self.emit(
                Indicator::PcrDiscontinuityError,
                Some(pid),
                t,
                format!(
                    "PCR delta {delta_ms} ms exceeds limit {limit_ms} ms on PID 0x{pid:04X} without discontinuity_indicator"
                ),
            );
        }

        let state = self.pcr_states.get_mut(&pid).unwrap();
        state.last_pcr_27mhz = pcr_27mhz;
        state.last_pcr_time = t;
        state.silence_reported = false;
    }

    /// 2.3a for a PCR PID that keeps sending packets but no longer carries a
    /// PCR: the repetition limit is judged at every packet of the PID, not
    /// only when the next PCR finally arrives.
    pub(crate) fn check_pcr_silence(&mut self, pid: Pid, t: Duration) {
        let limit = self.config.pcr_repetition_limit;
        let Some(state) = self.pcr_states.get_mut(&pid) else {
            return;
        };
        let interval = t.saturating_sub(state.last_pcr_time);
        if !state.initialised || state.silence_reported || interval <= limit {
            return;
        }
        state.silence_reported = true;
        self.emit(
            Indicator::PcrRepetitionError,
            Some(pid),
            t,
            format!(
                "no PCR for {} ms (limit {} ms) while PID 0x{pid:04X} keeps sending",
                interval.as_millis(),
                limit.as_millis(),
            ),
        );
    }

    /// TR 101 290 v1.4.1 Table 5.0b indicator 2.5 — PTS_error.
    ///
    /// Peeks the PES header on an elementary-stream PID for PTS_DTS_flags.
    /// Only checks PIDs that have been "armed" by seeing at least one PTS.
    pub(crate) fn check_pts(&mut self, pid: Pid, payload: &[u8], t: Duration) {
        if !mpeg_pes::PesPacket::announces_pts(payload) {
            return;
        }

        let state = self.pts_states.entry(pid).or_insert_with(|| PtsState {
            last_pts_time: Duration::ZERO,
            armed: false,
        });

        if !state.armed {
            // First PTS on this PID — arm the check, no error yet.
            state.last_pts_time = t;
            state.armed = true;
            return;
        }

        // Snapshot state for decision-making before any emit.
        let last_pts_time = state.last_pts_time;
        let pts_interval = t.saturating_sub(last_pts_time);
        let should_emit = pts_interval > self.config.pts_repetition_limit;

        if should_emit {
            self.emit(
                Indicator::PtsError,
                Some(pid),
                t,
                format!(
                    "PTS interval {} ms exceeds limit {} ms on PID 0x{:04X}",
                    pts_interval.as_millis(),
                    self.config.pts_repetition_limit.as_millis(),
                    pid
                ),
            );
        }

        let state = self.pts_states.get_mut(&pid).unwrap();
        state.last_pts_time = t;
    }

    /// TR 101 290 v1.4.1 Table 5.0c indicator 3.2 — update SI repetition timer
    /// when a completed section on a well-known SI PID matches one of the four
    /// tracked table_ids.
    pub(crate) fn update_si_repetition(&mut self, section: &Section<'_>, t: Duration) {
        let table_id = section.table_id;

        let is_tracked = table_id == NIT_ACTUAL_TABLE_ID
            || table_id == SDT_ACTUAL_TABLE_ID
            || table_id == EIT_PF_ACTUAL_TABLE_ID
            || table_id == TDT_TABLE_ID;

        if !is_tracked {
            return;
        }

        let timer = self
            .si_timers
            .entry(table_id)
            .or_insert_with(|| SiRepetitionTimer {
                last_seen: Duration::ZERO,
                reported: false,
                armed: false,
            });

        timer.last_seen = t;
        timer.reported = false;
        timer.armed = true;
        self.note_timeout_at(
            t,
            self.si_table_info(table_id)
                .map_or(Duration::ZERO, |i| i.limit),
        );

        if table_id == EIT_PF_ACTUAL_TABLE_ID
            && let Some(timer) = self
                .eit_pf_section_timers
                .get_mut(usize::from(section.section_number))
        {
            timer.last_seen = t;
            timer.reported = false;
            timer.armed = true;
            self.note_timeout_at(t, self.config.si_eit_pf_interval);
        }
    }

    /// TR 101 290 v1.4.1 Table 5.0c — 25 ms minimum-gap check shared by
    /// 3.1.a / 3.2 / 3.5.a / 3.6.a / 3.7 / 3.8.
    ///
    /// Tracks last-seen time per **sub-table** — `(pid, table_id,
    /// table_id_extension)` — per ETSI TR 101 211 §4.4, the clause Table 5.0c
    /// cites for this dimension: the interval is measured between consecutive
    /// sections of one sub-table with the same `pid`, `table_id` and
    /// `table_id_extension`, regardless of whether their `section_number`s are
    /// the same or different (W-CONF-3, #1096). Keying on `section_number`
    /// instead both flagged legitimate back-to-back sections of a dense
    /// multi-section table and missed one sub-table's sections 0/1/2 sent 1 ms
    /// apart. `pid` is included so the same sub-table identity on different
    /// PIDs is not conflated.
    ///
    /// Called for every completed section on the well-known SI PIDs.
    pub(crate) fn check_si_min_gap(&mut self, section: &Section<'_>, pid: Pid, t: Duration) {
        let table_id = section.table_id;

        // Only the tracked table_ids participate in the min-gap check.
        let min_gap_table_ids = [
            NIT_ACTUAL_TABLE_ID,
            SDT_ACTUAL_TABLE_ID,
            EIT_PF_ACTUAL_TABLE_ID,
            RST_TABLE_ID,
            TDT_TABLE_ID,
        ];
        if !min_gap_table_ids.contains(&table_id) {
            return;
        }

        let key = MinGapKey {
            pid,
            table_id,
            table_id_extension: section.extension_id,
        };

        if let Some(&last_time) = self.min_gap_timers.get(&key) {
            let gap = t.saturating_sub(last_time);
            if gap < self.config.si_min_gap {
                self.emit(
                    Indicator::SiMinGapError,
                    Some(pid),
                    t,
                    format!(
                        "table_id 0x{table_id:02X} table_id_extension 0x{extension:04X} on PID 0x{pid:04X}: gap {gap} µs < {limit} ms minimum",
                        extension = section.extension_id,
                        gap = gap.as_micros(),
                        limit = self.config.si_min_gap.as_millis(),
                    ),
                );
            }
        }

        if self.min_gap_timers.len() >= self.config.max_tracked_si_keys.get()
            && !self.min_gap_timers.contains_key(&key)
        {
            let oldest = self
                .min_gap_timers
                .iter()
                .min_by_key(|(_, seen)| **seen)
                .map(|(k, _)| *k);
            if let Some(oldest) = oldest {
                self.min_gap_timers.remove(&oldest);
            }
        }
        self.min_gap_timers.insert(key, t);
    }

    /// TR 101 290 v1.4.1 Table 5.0c indicators 3.1.b / 3.5.b / 3.6.b —
    /// `_other` repetition interval check.
    ///
    /// Only checks once the sub-table's presence is **established** (observed
    /// at least twice). A stream that legitimately carries no `_other` table
    /// is never flagged.
    pub(crate) fn check_other_repetition(
        &mut self,
        table_id: u8,
        section_number: u8,
        pid: Pid,
        t: Duration,
    ) {
        // Only the three `_other` table_ids.
        if table_id != NIT_OTHER_TABLE_ID
            && table_id != SDT_OTHER_TABLE_ID
            && table_id != EIT_PF_OTHER_TABLE_ID
        {
            return;
        }

        let key = (table_id, section_number);
        let entry =
            self.other_repetition_timers
                .entry(key)
                .or_insert_with(|| OtherRepetitionState {
                    occurrences: 0,
                    last_seen: Duration::ZERO,
                });

        entry.occurrences += 1;

        // Snapshot what we need before any emit.
        let should_report = entry.occurrences >= SI_OTHER_MIN_OCCURRENCES
            && t.saturating_sub(entry.last_seen) > self.config.si_other_interval;
        let last_seen = entry.last_seen;

        entry.last_seen = t;

        if should_report {
            let indicator = match table_id {
                NIT_OTHER_TABLE_ID => Indicator::NitOtherError,
                SDT_OTHER_TABLE_ID => Indicator::SdtOtherError,
                _ => Indicator::EitOtherError,
            };
            let (table_name, clause) = match table_id {
                NIT_OTHER_TABLE_ID => ("NIT_other (0x41)", "3.1.b"),
                SDT_OTHER_TABLE_ID => ("SDT_other (0x46)", "3.5.b"),
                _ => ("EIT_other (0x4F)", "3.6.b"),
            };
            let interval = t.saturating_sub(last_seen);
            let interval_ms = interval.as_millis();
            let limit = self.config.si_other_interval.as_secs();
            self.emit(
                indicator,
                Some(pid),
                t,
                format!(
                    "{table_name} section_number {section_number}: interval {interval_ms} ms exceeds {limit} s ({clause})",
                ),
            );
        }
    }

    /// TR 101 290 v1.4.1 Table 5.0c indicator 3.6.c — EIT_PF_error: track
    /// section-0/section-1 presence per sub-table.
    ///
    /// A sub-table is keyed by `(service_id, transport_stream_id,
    /// original_network_id)`. If either section exists, both should.
    pub(crate) fn track_eit_pf_pair(&mut self, section_bytes: &[u8], t: Duration) {
        let table_id = match Section::parse(section_bytes) {
            Ok(s) => s.table_id,
            Err(_) => return,
        };

        // Only EIT P/F actual
        if table_id != EIT_PF_ACTUAL_TABLE_ID {
            return;
        }

        let eit = match EitSection::parse(section_bytes) {
            Ok(e) => e,
            Err(_) => return,
        };

        if eit.section_number > 1 {
            // Only sections '0' (present) and '1' (following) participate.
            return;
        }

        let key = EitSubTableKey {
            service_id: eit.service_id,
            transport_stream_id: eit.transport_stream_id,
            original_network_id: eit.original_network_id,
        };

        if self.eit_pf_pairs.len() >= self.config.max_tracked_si_keys.get()
            && !self.eit_pf_pairs.contains_key(&key)
        {
            return;
        }

        let entry = self
            .eit_pf_pairs
            .entry(key)
            .or_insert_with(|| EitPfPairState {
                has_section_0: false,
                has_section_1: false,
                reported: false,
                first_incomplete_at: None,
            });

        if eit.section_number == 0 {
            entry.has_section_0 = true;
        } else {
            entry.has_section_1 = true;
        }

        let mut new_incomplete = false;
        if entry.first_incomplete_at.is_none() && (entry.has_section_0 != entry.has_section_1) {
            entry.first_incomplete_at = Some(t);
            new_incomplete = true;
        }

        if entry.has_section_0 && entry.has_section_1 {
            entry.first_incomplete_at = None;
        }
        if new_incomplete {
            self.note_timeout_at(t, self.config.si_eit_pf_interval);
        }
    }

    /// Evaluate EIT P/F pairing and emit EIT_PF_error for any sub-table where
    /// one section exists without the other for longer than the EIT P/F
    /// repetition interval (2 s per EN 300 468 §5.2.4).
    pub(crate) fn check_eit_pf_pairs(&mut self, t: Duration) {
        let limit = self.config.si_eit_pf_interval;

        let to_report: Vec<EitSubTableKey> = self
            .eit_pf_pairs
            .iter()
            .filter_map(|(&key, state)| {
                if state.reported {
                    return None;
                }
                match (state.has_section_0, state.has_section_1) {
                    (true, false) | (false, true) => {
                        if let Some(first_at) = state.first_incomplete_at {
                            if t.saturating_sub(first_at) > limit {
                                Some(key)
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    }
                    _ => None,
                }
            })
            .collect();

        for key in to_report {
            if let Some(state) = self.eit_pf_pairs.get_mut(&key) {
                state.reported = true;
            }
            self.emit(
                Indicator::EitPfError,
                Some(PID_EIT),
                t,
                format!(
                    "EIT P/F sub-table (service_id=0x{:04X} ts_id=0x{:04X} onw_id=0x{:04X}): one section present without the other",
                    key.service_id, key.transport_stream_id, key.original_network_id,
                ),
            );
        }
    }

    /// Dispatch `_other` repetition tracking for completed SI sections on
    /// the well-known PIDs. Only sections with `table_id` NIT_other (0x41),
    /// SDT_other (0x46), or EIT P/F other (0x4F) are tracked.
    pub(crate) fn check_si_other_section(&mut self, section: &Section<'_>, pid: Pid, t: Duration) {
        let table_id = section.table_id;
        if table_id != NIT_OTHER_TABLE_ID
            && table_id != SDT_OTHER_TABLE_ID
            && table_id != EIT_PF_OTHER_TABLE_ID
        {
            return;
        }

        self.check_other_repetition(table_id, section.section_number, pid, t);
    }

    /// T-STD buffer model processing: run the buffer simulation for one TS
    /// packet and evaluate indicators 3.3 (Buffer_error), 3.9
    /// (Empty_buffer_error), and 3.10 (Data_delay_error).
    ///
    /// # Buffer model
    ///
    /// - **TBn** (per-PID, 512 bytes): each payload PID gets a transport
    ///   buffer. The full 188-byte packet (minus sync) enters the buffer
    ///   instantaneously at the caller's timestamp `t`. The buffer drains at
    ///   the stream's effective bitrate (estimated from accumulated bytes
    ///   divided by elapsed wall-clock time, clamped to a floor of
    ///   125 kbit/s).
    /// - **TBsys** (global, 512 bytes, 1 Mbit/s leak): the PSI/SI PIDs (PAT,
    ///   CAT, NIT, SDT/BAT, EIT, RST, TDT/TOT) feed into TBsys. When a
    ///   completed section is assembled and passed to the SI/PSI decoder, the
    ///   section bytes are removed from TBsys.
    ///
    /// # Known limitation
    ///
    /// The effective bitrate estimate from accumulated bytes / wall-clock time
    /// is inherently approximate when the caller's timestamps do not match the
    /// actual transport rate. The monitor documents this: the caller is
    /// responsible for supplying realistic timestamps.
    pub(crate) fn process_tstd(
        &mut self,
        header: &mpeg_ts::ts::TsHeader,
        ts_packet: &[u8],
        t: Duration,
    ) {
        let pid = header.pid;

        // Periodic TBsys drain and empty-interval check. TBsys feeds at
        // section-completion, but we must drain it on every packet to
        // accurately model the 1 Mbit/s continuous drain rate.
        self.tstd.drain_tb_sys(t);

        // ── TBsys: PSI/SI PIDs ──────────────────────────────────────────
        let is_si_pid = pid == PID_PAT
            || pid == PID_CAT
            || pid == PID_NIT
            || pid == PID_SDT_BAT
            || pid == PID_EIT
            || pid == PID_RST
            || pid == PID_TDT_TOT;

        // Count the packet bytes for T-STD accounting.
        // The T-STD model uses the full 188-byte TS packet as the arrival
        // unit (ISO/IEC 13818-1 §2.4.2.3: the transport buffer receives TS
        // packets and strips the TS header + adaptation field before passing
        // bytes downstream; but for TBn overflow, the relevant input unit
        // is the packet's contribution to buffer occupancy).
        let packet_bytes = ts_packet.len() as u64;

        // ── TBn: per-PID buffers for all non-SI, non-null PIDs ──────────
        if pid == PID_NULL || is_si_pid {
            return;
        }

        // Compute T-STD checks without holding a mutable borrow on self.tstd
        // across any self.emit() calls. We collect the events to emit, then
        // emit them after releasing the borrow.
        struct TstdCheck {
            empty_interval: bool,
            delay_exceeded: bool,
        }

        let check = {
            let entry = self.tstd.pid_buffers.entry(pid).or_insert_with(|| {
                // Initial leak rate conservatively high: the effective
                // bitrate will be estimated once we have timing data.
                tstd::PidStdState::new(INITIAL_TB_LEAK_RATE_BYTES_PER_SEC, t)
            });

            // Accumulate bytes for effective bitrate estimation.
            entry.total_bytes += packet_bytes;

            // Estimate the effective transport rate from accumulated bytes
            // and elapsed wall-clock time. Wait until we have at least
            // 1 ms of history before estimating; use a default of
            // ~6 Mbit/s (750 KB/s) until then.
            let leak = {
                let elapsed_us = t.saturating_sub(entry.first_seen).as_micros() as u64;
                if elapsed_us >= MICROS_PER_MILLI {
                    // bytes per second = total_bytes * MICROS_PER_SEC / elapsed_us
                    (entry.total_bytes * MICROS_PER_SEC / elapsed_us).max(tstd::TB_LEAK_RATE_FLOOR)
                } else {
                    // Default: generous initial rate (~40 Mbit/s).
                    // This prevents false overflows during the first
                    // millisecond before we have enough data to estimate
                    // the effective bitrate. For a real ~38 Mbit/s stream
                    // with 40 µs inter-packet, this is close enough to
                    // prevent overflow during the convergence period.
                    BOOTSTRAP_TB_LEAK_RATE_BYTES_PER_SEC
                }
            };
            entry.tb.set_leak_rate(leak);

            // Drain the buffer TO the current time (i.e. drain up to the
            // arrival instant of this packet, before the packet data enters).
            entry.tb.drain_to(t);

            entry.tb.feed(packet_bytes, t);
            let empty_interval = entry.tb.check_empty_interval(t) && !entry.empty_reported;
            let delay_exceeded = if let Some(delay) = entry.tb.delay_secs(t) {
                delay > tstd::DATA_DELAY_LIMIT_SECS as f64 && !entry.delay_reported
            } else {
                false
            };

            if empty_interval {
                entry.empty_reported = true;
            }
            if delay_exceeded {
                entry.delay_reported = true;
            }
            entry.last_packet_time = t;

            TstdCheck {
                empty_interval,
                delay_exceeded,
            }
        };

        if check.empty_interval {
            self.emit(
                Indicator::EmptyBufferError,
                Some(pid),
                t,
                format!(
                    "TBn not empty in the last {} s on PID 0x{pid:04X}",
                    tstd::TB_EMPTY_INTERVAL_SECS,
                ),
            );
        }

        if check.delay_exceeded {
            self.emit(
                Indicator::DataDelayError,
                Some(pid),
                t,
                format!(
                    "TBn data delay exceeds {} s on PID 0x{pid:04X}",
                    tstd::DATA_DELAY_LIMIT_SECS,
                ),
            );
        }
    }

    /// Run the presence and pairing sweeps only when a timer can have expired.
    pub(crate) fn check_timeouts(&mut self, t: Duration) {
        #[cfg(test)]
        if self.force_sweep_every_packet {
            self.timeout_sweep_due = true;
        }
        if !self.timeout_sweep_due && t < self.next_timeout_check {
            return;
        }
        self.timeout_sweep_due = false;
        self.check_presence_timeouts(t);
        self.check_eit_pf_pairs(t);
        self.recompute_next_timeout();
    }

    /// Earliest instant at which a current timer's `>` comparison can first
    /// become true, or `Duration::MAX` when nothing is armed to report.
    pub(crate) fn recompute_next_timeout(&mut self) {
        let mut next = Duration::MAX;
        let mut consider = |base: Duration, limit: Duration| {
            let deadline = base
                .saturating_add(limit)
                .saturating_add(Duration::from_nanos(1));
            if deadline < next {
                next = deadline;
            }
        };
        if self.pat_timer.armed && !self.pat_timer.reported {
            consider(self.pat_timer.last_seen, self.config.pat_max_interval);
        }
        for tracking in self.pmt_trackings.values() {
            if tracking.timer.armed && !tracking.timer.reported {
                consider(tracking.timer.last_seen, self.config.pmt_max_interval);
            }
        }
        for tracking in self.es_trackings.values() {
            if tracking.timer.armed && !tracking.timer.reported {
                consider(tracking.timer.last_seen, self.config.pid_error_period);
            }
        }
        for (&table_id, timer) in &self.si_timers {
            if !timer.armed || timer.reported {
                continue;
            }
            let Some(info) = self.si_table_info(table_id) else {
                continue;
            };
            consider(timer.last_seen, info.limit);
        }
        for timer in &self.eit_pf_section_timers {
            if timer.armed && !timer.reported {
                consider(timer.last_seen, self.config.si_eit_pf_interval);
            }
        }
        for state in self.eit_pf_pairs.values() {
            if !state.reported
                && let Some(first_at) = state.first_incomplete_at
            {
                consider(first_at, self.config.si_eit_pf_interval);
            }
        }
        for timer in self.unreferenced_pid_timers.values() {
            if !timer.reported {
                consider(timer.first_seen, self.config.unreferenced_pid_period);
            }
        }
        self.next_timeout_check = next;
    }

    pub(crate) fn si_table_info(&self, table_id: u8) -> Option<SiTableInfo> {
        let info = match table_id {
            NIT_ACTUAL_TABLE_ID => (
                self.config.si_nit_interval,
                PID_NIT,
                "NIT_actual",
                Some(Indicator::NitError),
            ),
            SDT_ACTUAL_TABLE_ID => (
                self.config.si_sdt_interval,
                PID_SDT_BAT,
                "SDT_actual",
                Some(Indicator::SdtError),
            ),
            EIT_PF_ACTUAL_TABLE_ID => (
                self.config.si_eit_pf_interval,
                PID_EIT,
                "EIT_P/F_actual",
                Some(Indicator::EitError),
            ),
            TDT_TABLE_ID => (
                self.config.si_tdt_interval,
                PID_TDT_TOT,
                "TDT",
                Some(Indicator::TdtError),
            ),
            _ => return None,
        };
        Some(SiTableInfo {
            limit: info.0,
            pid: info.1,
            name: info.2,
            group: info.3,
        })
    }

    /// Pull a newly armed or refreshed deadline into the next-sweep gate.
    pub(crate) fn note_timeout_at(&mut self, base: Duration, limit: Duration) {
        let deadline = base
            .saturating_add(limit)
            .saturating_add(Duration::from_nanos(1));
        if deadline < self.next_timeout_check {
            self.next_timeout_check = deadline;
        }
    }

    pub(crate) fn check_pat_timeout(&mut self, t: Duration) {
        if !self.pat_timer.armed {
            self.pat_timer.anchor(t);
        }
        if t.saturating_sub(self.pat_timer.last_seen) > self.config.pat_max_interval
            && !self.pat_timer.reported
        {
            self.pat_timer.reported = true;
            self.emit(
                Indicator::PatError2,
                Some(PID_PAT),
                t,
                format!(
                    "no PAT section within {} ms",
                    self.config.pat_max_interval.as_millis()
                ),
            );
        }
    }

    /// Evaluate all presence/absence timeouts against the current time `t`.
    pub(crate) fn check_pmt_timeouts(&mut self, t: Duration) {
        // 1.5.a: PMT presence timeout per program_map_PID
        // Collect PIDs that need events, then emit outside the iteration.
        // A program_map_PID discovered in process_pat_section is armed from
        // that discovery (W-CONF-4); anything else is armed here so the
        // absence window never runs back to `Duration::ZERO` on an
        // epoch-based caller clock.
        let mut to_anchor: Vec<Pid> = Vec::new();
        for (&pid, tracking) in self.pmt_trackings.iter_mut() {
            if !tracking.timer.armed {
                tracking.timer.anchor(t);
            }
            if tracking.timer.armed && !tracking.timer.reported {
                let absence = t.saturating_sub(tracking.timer.last_seen);
                if absence > self.config.pmt_max_interval {
                    to_anchor.push(pid);
                }
            }
        }
        let pmt_timeouts: Vec<(Pid, u64)> = to_anchor
            .iter()
            .map(|&pid| (pid, self.config.pmt_max_interval.as_millis() as u64))
            .collect();
        for (pid, interval_ms) in pmt_timeouts {
            if let Some(tracking) = self.pmt_trackings.get_mut(&pid) {
                tracking.timer.reported = true;
            }
            self.emit(
                Indicator::PmtError2,
                Some(pid),
                t,
                format!("no PMT section on program_map_PID 0x{pid:04X} within {interval_ms} ms"),
            );
        }
    }

    pub(crate) fn check_pid_timeouts(&mut self, t: Duration) {
        // 1.6: PID_error — referenced PID absence
        let pid_timeouts: Vec<(Pid, u64)> = self
            .es_trackings
            .iter()
            .filter_map(|(&pid, tracking)| {
                if !tracking.timer.armed || tracking.timer.reported {
                    return None;
                }
                // 1.6 measures absence from when the PID was last seen; a PID
                // a PAT/PMT version has only just started to reference is
                // anchored at that discovery (see process_pmt_section), so the
                // window never runs back to `Duration::ZERO` on an epoch-based
                // caller clock (W-CONF-4, #1096).
                if t.saturating_sub(tracking.timer.last_seen) > self.config.pid_error_period {
                    Some((pid, self.config.pid_error_period.as_secs()))
                } else {
                    None
                }
            })
            .collect();
        for (pid, period_secs) in pid_timeouts {
            if let Some(tracking) = self.es_trackings.get_mut(&pid) {
                tracking.timer.reported = true;
            }
            self.emit(
                Indicator::PidError,
                Some(pid),
                t,
                format!("referenced PID 0x{pid:04X} absent for > {period_secs} s"),
            );
        }
    }

    pub(crate) fn check_si_repetition(&mut self, t: Duration) {
        // 3.2: SI_repetition_error — maximum interval for tracked SI tables.
        // Collect table_ids that need events, then emit outside the iteration.
        let si_timeouts: Vec<SiTimeout> = self
            .si_timers
            .iter()
            .filter_map(|(&table_id, timer)| {
                if !timer.armed || timer.reported {
                    return None;
                }
                let info = self.si_table_info(table_id)?;
                let (limit, pid) = (info.limit, info.pid);
                let interval = t.saturating_sub(timer.last_seen);
                if interval > limit {
                    Some((
                        table_id,
                        interval.as_millis() as u64,
                        pid,
                        limit.as_millis() as u64,
                        info.name,
                        info.group,
                    ))
                } else {
                    None
                }
            })
            .collect();
        for (table_id, interval_ms, pid, limit_ms, table_name, group_indicator) in si_timeouts {
            if let Some(timer) = self.si_timers.get_mut(&table_id) {
                timer.reported = true;
            }
            // The four `_actual` table_ids share this ONE lazily-armed
            // timer: an absence past the interval is simultaneously
            // SI_repetition_error (3.2, the general repetition-rate
            // indicator, emitted unconditionally below) AND the presence
            // dimension of the corresponding table-specific indicator
            // (NIT_error 3.1 / SDT_error 3.5 / EIT_error 3.6 / TDT_error 3.8)
            // — the same underlying absence, per the spec's historical
            // combined indicator vs. the split `_actual` variants (see
            // private/specs-verified/dvb/dvb-conformance/tr_101_290.md notes 2-4).
            self.emit(
                Indicator::SiRepetitionError,
                Some(pid),
                t,
                format!("{table_name} repetition interval {interval_ms} ms exceeds {limit_ms} ms"),
            );
            if let Some(indicator) = group_indicator {
                self.emit(
                    indicator,
                    Some(pid),
                    t,
                    format!("no {table_name} section on PID 0x{pid:04X} within {limit_ms} ms"),
                );
            }
        }
    }

    pub(crate) fn check_eit_pf_section_timers(&mut self, t: Duration) {
        // 3.6.a: one EIT_PF_actual section ('0' or '1') absent while its
        // partner keeps arriving. Both absent is the table-level 3.2 timer's.
        let eit_limit = self.config.si_eit_pf_interval;
        for section in 0..EIT_PF_SECTIONS {
            let own = &self.eit_pf_section_timers[section];
            let partner = &self.eit_pf_section_timers[EIT_PF_SECTIONS - 1 - section];
            let gap = t.saturating_sub(own.last_seen);
            if own.armed
                && !own.reported
                && gap > eit_limit
                && partner.armed
                && t.saturating_sub(partner.last_seen) <= eit_limit
            {
                self.eit_pf_section_timers[section].reported = true;
                self.emit(
                    Indicator::EitError,
                    Some(PID_EIT),
                    t,
                    format!(
                        "EIT_P/F_actual section '{section}' absent for {} ms (limit {} ms) while the other section keeps arriving",
                        gap.as_millis(),
                        eit_limit.as_millis(),
                    ),
                );
            }
        }
    }

    pub(crate) fn check_unreferenced_pids(&mut self, t: Duration) {
        // 3.4: Unreferenced_PID — a PID persisting beyond the presence
        // threshold without being referenced by the PAT/CAT/a PMT or one of
        // the well-known SI PIDs.
        let unref_timeouts: Vec<(Pid, u64)> = self
            .unreferenced_pid_timers
            .iter()
            .filter_map(|(&pid, timer)| {
                if timer.reported {
                    return None;
                }
                let elapsed = t.saturating_sub(timer.first_seen);
                if elapsed > self.config.unreferenced_pid_period {
                    Some((pid, self.config.unreferenced_pid_period.as_millis() as u64))
                } else {
                    None
                }
            })
            .collect();
        for (pid, period_ms) in unref_timeouts {
            if let Some(timer) = self.unreferenced_pid_timers.get_mut(&pid) {
                timer.reported = true;
            }
            self.emit(
                Indicator::UnreferencedPid,
                Some(pid),
                t,
                format!(
                    "PID 0x{pid:04X} present for > {period_ms} ms without being referenced by PAT/CAT/a PMT or a well-known SI PID"
                ),
            );
        }
    }

    pub(crate) fn check_presence_timeouts(&mut self, t: Duration) {
        self.check_pat_timeout(t);
        self.check_pmt_timeouts(t);
        self.check_pid_timeouts(t);
        self.check_si_repetition(t);
        self.check_eit_pf_section_timers(t);
        self.check_unreferenced_pids(t);
    }
}
