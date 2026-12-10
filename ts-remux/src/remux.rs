//! The remultiplexer: ingest, PID map and table regeneration, and the slot scheduler.

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::vec::Vec;
use core::time::Duration;

use broadcast_common::clock33::{
    Clock27, PCR_TICKS_PER_MICRO, PCR_WRAP_27MHZ, pcr_forward_distance, pcr_ticks_from_duration,
};
use broadcast_core::damage::{Damage, DamageKind, DamageLocation, Severity};
use broadcast_core::stage::{Demand, Instant, Stage};
use dvb_si::collect::SectionSetCollector;
use dvb_si::demux::SectionEvent;
use dvb_si::mux::{SectionInterval, SectionKey, SiMux};
use dvb_si::table_id::TableId;
use dvb_si::tables::eit::EitKind;
use dvb_si::tables::pat::PatSection;
use mpeg_ts::OwnedTsPacket;
use mpeg_ts::mux::SectionPacketiser;
use mpeg_ts::pid::Pid;
use mpeg_ts::ts::{
    AF_DISCONTINUITY, ContinuityCounter, Pcr, TS_PACKET_SIZE, TS_SYNC_BYTE, TsHeader, TsPacket,
};

use broadcast_core::Parse;

use crate::config::{InputConfig, InputId, Overflow, Pacing, RemuxConfig};
use crate::error::{ConfigError, Error};
use crate::input::{Input, PcrMeta, Queued};
use crate::out::{Event, Out, TableKind};
use crate::pidmap::{Key, PidTable, ProgrammeTable, is_allocatable};
use crate::pidwalk::Finding;
use crate::psi::{self, CAT_PID, EIT_PID, NIT_PID, PAT_PID, SDT_PID, TIME_PID};
use crate::slot::SlotClock;
use crate::timeline::{Step, interpolate};

const AF_FLAGS_BYTE: usize = 5;
const SDT_ACTUAL: u8 = TableId::ServiceDescriptionActual as u8;
const PMT_TABLE: u8 = TableId::Pmt as u8;
const PAT_TABLE: u8 = TableId::Pat as u8;
const CAT_TABLE: u8 = TableId::Cat as u8;
const TDT_TABLE: u8 = TableId::TimeAndDate as u8;
const TOT_TABLE: u8 = TableId::TimeOffset as u8;
const VERSION_MODULUS: u8 = 32;
const SERVICE_ID_OFFSET: usize = 3;
const SERVICE_ID_LEN: usize = 2;
const SECTION_NUMBER_OFFSET: usize = 6;
const HEADROOM_DIVISOR: u32 = 2;
const WHAT_PACKET_DROPPED: &str = "input packet dropped on a full queue";
const WHAT_BAD_SYNC: &str = "input packet without a sync byte dropped";
const WHAT_UNROUTED: &str = "packets of a PID no selected programme names dropped";
const WHAT_JUMP: &str = "unflagged PCR jump not adopted";
const WHAT_NO_PCR: &str =
    "queue full before the next PCR: waiting packets released at the last PCR time";
const WHAT_REANCHOR: &str = "input timeline re-anchored";
const WHAT_SI_FULL: &str = "forwarded SI packets dropped on a full queue";
const WHAT_TABLE_DROPPED: &str = "table of other transport streams or networks dropped";
const WHAT_PRE_RESOLVE: &str = "packets dropped before the input's PSI resolved";
const WHAT_PID_RANGE: &str = "no output PID left in the allocation range";
const WHAT_PROGRAMME_LIMIT: &str = "programme beyond max_programmes left out";
const WHAT_SCOPED: &str = "descriptor with a PID passed through unchanged";
const WHAT_UNPARSED: &str = "PID-bearing descriptor did not parse";
const WHAT_UNBUILDABLE: &str = "table could not be regenerated";
const WHAT_REFUSED: &str = "regenerated section refused by the scheduler";
const WHAT_ONID: &str = "input original_network_id differs from the output's";
const WHAT_REPORTS_LOST: &str = "reports lost because the caller did not poll";
const WHAT_DISCONNECT: &str = "input disconnected on overflow";

fn damage(kind: DamageKind, severity: Severity, what: &'static str, input: InputId) -> Damage {
    Damage::new(kind, severity, what).with_location(
        DamageLocation::new().with_track(broadcast_core::ids::TrackId::new(u32::from(input.get()))),
    )
}

#[derive(Default)]
struct Tally {
    dropped: u64,
    bad_sync: u64,
    unrouted: u64,
    jumps: u64,
    si_full: u64,
    pre_resolve: u64,
}

enum SiOp {
    Upsert {
        pid: Pid,
        section: Vec<u8>,
        interval: SectionInterval,
    },
    Remove(SectionKey),
}

struct OutProg {
    input: InputId,
    in_prog: u16,
    pmt_pid: Pid,
    last: Vec<u8>,
    version: u8,
}

#[derive(Default)]
struct TableState {
    bytes: Vec<Vec<u8>>,
    version: u8,
    present: bool,
}

fn next_version(v: u8) -> u8 {
    (v + 1) % VERSION_MODULUS
}

pub(crate) struct Core {
    cfg: RemuxConfig,
    clock: SlotClock,
    order: Vec<InputId>,
    pids: PidTable,
    progs: ProgrammeTable,
    out_progs: BTreeMap<u16, OutProg>,
    simux: SiMux,
    si_ops: BTreeMap<(u64, u64), SiOp>,
    si_seq: u64,
    si_at: u64,
    pat: TableState,
    cat: TableState,
    sdt: TableState,
    onid: Option<u16>,
    psi_out: VecDeque<[u8; TS_PACKET_SIZE]>,
    urgent: VecDeque<[u8; TS_PACKET_SIZE]>,
    idle: VecDeque<[u8; TS_PACKET_SIZE]>,
    eit_pk: SectionPacketiser,
    time_pk: SectionPacketiser,
    scratch: Vec<[u8; TS_PACKET_SIZE]>,
    next_slot: u64,
    started: bool,
    base: Instant,
    now: Instant,
    first_feed: Option<Instant>,
    draining: bool,
    reports: VecDeque<Out>,
    reports_lost: u64,
    last_pcr_emit: BTreeMap<Pid, u64>,
}

/// A remultiplexer: N inputs in, one constant-bitrate transport stream out.
pub struct Remux {
    core: Core,
    inputs: BTreeMap<InputId, Input>,
}

impl Remux {
    /// A remux with no inputs.
    ///
    /// # Errors
    /// [`ConfigError`] for a NIT section the scheduler refuses, a `max_programmes` above what one
    /// PAT section carries, or a `pre_resolve_packets` above the queue bound.
    pub fn new(config: RemuxConfig) -> Result<Self, ConfigError> {
        let mut simux = SiMux::new(config.limits.si_mux);
        for (index, section) in config.nit.iter().enumerate() {
            simux
                .upsert_nit(section.clone())
                .map_err(|e| ConfigError::NitSection {
                    index,
                    reason: e.name(),
                })?;
        }
        if config.limits.pre_resolve_packets > config.limits.max_queued_packets_per_input.get() {
            return Err(ConfigError::PreResolve(config.limits.pre_resolve_packets));
        }
        let pids = PidTable::new(config.pid_alloc);
        let clock = SlotClock::new(config.output_bitrate.bits_per_second());
        let onid = config.original_network_id;
        Ok(Self {
            core: Core {
                clock,
                order: Vec::new(),
                pids,
                progs: ProgrammeTable::new(),
                out_progs: BTreeMap::new(),
                simux,
                si_ops: BTreeMap::new(),
                si_seq: 0,
                si_at: 0,
                pat: TableState::default(),
                cat: TableState::default(),
                sdt: TableState::default(),
                onid,
                psi_out: VecDeque::new(),
                urgent: VecDeque::new(),
                idle: VecDeque::new(),
                eit_pk: SectionPacketiser::new(EIT_PID),
                time_pk: SectionPacketiser::new(TIME_PID),
                scratch: Vec::new(),
                next_slot: 0,
                started: false,
                base: Instant::ZERO,
                now: Instant::ZERO,
                first_feed: None,
                draining: false,
                reports: VecDeque::new(),
                reports_lost: 0,
                last_pcr_emit: BTreeMap::new(),
                cfg: config,
            },
            inputs: BTreeMap::new(),
        })
    }

    /// Add an input.
    ///
    /// # Errors
    /// [`ConfigError`] for a repeated id, an override that targets a reserved or used PID or
    /// programme number, or an unknown `time_source`.
    pub fn add_input(&mut self, id: InputId, config: InputConfig) -> Result<(), ConfigError> {
        if self.inputs.contains_key(&id) {
            return Err(ConfigError::DuplicateInput(id));
        }
        let mut pid_targets: Vec<Pid> = Vec::new();
        let mut prog_targets: Vec<u16> = Vec::new();
        for (_, to) in &config.pid_overrides {
            if pid_targets.contains(to) || !is_allocatable(*to) || !self.core.pids.reserve(*to) {
                for done in &pid_targets {
                    self.core.pids.unreserve(*done);
                }
                return Err(ConfigError::PidOverrideConflict(*to));
            }
            pid_targets.push(*to);
        }
        for (_, to) in &config.programme_overrides {
            if prog_targets.contains(to) || !self.core.progs.reserve(*to) {
                for done in &pid_targets {
                    self.core.pids.unreserve(*done);
                }
                for done in &prog_targets {
                    self.core.progs.unreserve(*done);
                }
                return Err(ConfigError::ProgrammeOverrideConflict(*to));
            }
            prog_targets.push(*to);
        }
        let limits = self.core.cfg.limits;
        self.core.order.push(id);
        self.inputs.insert(
            id,
            Input::new(
                id,
                config,
                limits.si_gate_capacity,
                limits.profile,
                limits.pcr_max_interval,
                limits.max_report_keys,
            ),
        );
        Ok(())
    }

    /// Remove an input; its programmes leave and the tables are versioned.
    pub fn remove_input(&mut self, id: InputId) {
        self.core.drop_input(&mut self.inputs, id);
    }

    /// A time-base discontinuity on an input: its section reassemblers reset and its timeline
    /// re-anchors at the next PCR; the continuity counters stay contiguous across the seam.
    pub fn restart_input(&mut self, id: InputId) {
        if let Some(input) = self.inputs.get_mut(&id) {
            input.restart();
        }
    }

    /// Mark an input finished: it will send no more.
    pub fn finish_input(&mut self, id: InputId) {
        if let Some(input) = self.inputs.get_mut(&id) {
            input.finished = true;
        }
    }

    /// The inputs that must supply more before a free-paced output can continue: those whose last
    /// PCR does not yet lie beyond the next output slot (or that have no PCR yet). Waiting for
    /// exactly these makes the output a function of the data, not of how it was chunked.
    pub fn starving(&self) -> impl Iterator<Item = InputId> + '_ {
        let next = self.core.clock.slot_start(self.core.next_slot);
        self.inputs
            .values()
            .filter(move |i| i.needs_data(next))
            .map(|i| i.id)
    }

    /// Set which input's TDT and TOT are forwarded.
    ///
    /// # Errors
    /// [`ConfigError::TimeSource`] for an id that is not an input.
    pub fn set_time_source(&mut self, id: Option<InputId>) -> Result<(), ConfigError> {
        if let Some(id) = id
            && !self.inputs.contains_key(&id)
        {
            return Err(ConfigError::TimeSource(id));
        }
        self.core.cfg.time_source = id;
        Ok(())
    }

    /// Packets an input has queued.
    #[must_use]
    pub fn queued(&self, id: InputId) -> Option<usize> {
        self.inputs.get(&id).map(|i| i.queue.len())
    }
}

/// One feed: whole 188-byte packets of one input.
#[derive(Clone, Copy, Debug)]
pub struct Fed<'a> {
    /// The input.
    pub input: InputId,
    /// A multiple of 188 bytes.
    pub bytes: &'a [u8],
}

impl Stage for Remux {
    type In<'a> = Fed<'a>;
    type Out = Out;
    type Error = Error;

    fn feed(&mut self, input: Fed<'_>, now: Instant) -> Result<(), Error> {
        self.core.note_time(now);
        let id = input.input;
        let Some(inp) = self.inputs.get(&id) else {
            return Err(Error::UnknownInput(id));
        };
        if inp.finished {
            return Err(Error::InputFinished(id));
        }
        if !input.bytes.len().is_multiple_of(TS_PACKET_SIZE) {
            return Err(Error::UnalignedInput(id, input.bytes.len()));
        }
        let packets = input.bytes.len() / TS_PACKET_SIZE;
        let cap = self.core.cfg.limits.max_queued_packets_per_input.get();
        if inp.cfg.overflow == Overflow::Backpressure {
            if packets > cap {
                return Err(Error::BatchExceedsQueue(id, packets));
            }
            if inp.queue.len() + packets > cap {
                return Err(Error::QueueFull(id));
            }
        }
        let mut tally = Tally::default();
        for chunk in input.bytes.chunks_exact(TS_PACKET_SIZE) {
            let Ok(pkt) = <&[u8; TS_PACKET_SIZE]>::try_from(chunk) else {
                continue;
            };
            let dirty = match self.inputs.get_mut(&id) {
                Some(inp) => self.core.ingest(inp, pkt, &mut tally),
                None => break,
            };
            if dirty {
                self.core.rebuild(&mut self.inputs, id);
            }
            if self.inputs.get(&id).is_some_and(|i| i.disconnect) {
                self.core.drop_input(&mut self.inputs, id);
                self.core.event(Event::InputDisconnected { input: id });
                self.core.report(damage(
                    DamageKind::TrackDropped,
                    Severity::Degraded,
                    WHAT_DISCONNECT,
                    id,
                ));
                break;
            }
        }
        self.core.flush_tally(id, &tally);
        self.core.maybe_start(&self.inputs);
        Ok(())
    }

    fn poll(&mut self) -> Option<Out> {
        if self.core.reports.is_empty() {
            self.core.run_burst(&mut self.inputs);
        }
        self.core.take_report()
    }

    fn finish(&mut self) -> Result<(), Error> {
        for input in self.inputs.values_mut() {
            input.finished = true;
            if !input.pending.is_empty() {
                input.pending.clear();
            }
        }
        self.core.draining = true;
        self.core.maybe_start(&self.inputs);
        Ok(())
    }

    fn next_deadline(&self) -> Option<Instant> {
        if self.core.cfg.pacing != Pacing::Live {
            return None;
        }
        if self.core.started {
            let micros = self.core.clock.slot_start(self.core.next_slot) / PCR_TICKS_PER_MICRO;
            return Some(Instant::from_micros(
                self.core.base.as_micros().saturating_add(micros),
            ));
        }
        self.core
            .first_feed
            .map(|t| t.saturating_add(self.core.cfg.limits.startup_wait))
    }

    fn on_deadline(&mut self, now: Instant) -> Result<(), Self::Error> {
        self.core.note_time(now);
        self.core.maybe_start(&self.inputs);
        Ok(())
    }

    fn demand(&self) -> Demand {
        let cap = self.core.cfg.limits.max_queued_packets_per_input.get();
        let room = self
            .inputs
            .values()
            .filter(|i| i.cfg.overflow == Overflow::Backpressure)
            .map(|i| cap.saturating_sub(i.queue.len()))
            .min();
        match room {
            Some(0) => Demand::Saturated,
            Some(packets) => Demand::Next {
                hint: packets * TS_PACKET_SIZE,
            },
            None => Demand::default(),
        }
    }
}

impl Core {
    fn note_time(&mut self, now: Instant) {
        if now > self.now {
            self.now = now;
        }
        if self.first_feed.is_none() {
            self.first_feed = Some(now);
        }
    }

    fn event(&mut self, e: Event) {
        if self.reports.len() < self.cfg.limits.max_pending_reports.get() {
            self.reports.push_back(Out::Event(e));
        } else {
            self.reports_lost += 1;
        }
    }

    fn report(&mut self, d: Damage) {
        if self.reports.len() < self.cfg.limits.max_pending_reports.get() {
            self.reports.push_back(Out::Damage(d));
        } else {
            self.reports_lost += 1;
        }
    }

    fn take_report(&mut self) -> Option<Out> {
        if self.reports_lost > 0 && self.reports.len() < self.cfg.limits.max_pending_reports.get() {
            let lost = core::mem::take(&mut self.reports_lost);
            return Some(Out::Damage(
                Damage::new(
                    DamageKind::LimitReached,
                    Severity::Degraded,
                    WHAT_REPORTS_LOST,
                )
                .with_location(DamageLocation::new().with_ordinal(lost)),
            ));
        }
        self.reports.pop_front()
    }

    fn flush_tally(&mut self, id: InputId, t: &Tally) {
        let mut one = |count: u64, kind: DamageKind, sev: Severity, what: &'static str| {
            if count > 0 {
                self.report(
                    damage(kind, sev, what, id).with_location(
                        DamageLocation::new()
                            .with_track(broadcast_core::ids::TrackId::new(u32::from(id.get())))
                            .with_ordinal(count),
                    ),
                );
            }
        };
        one(
            t.dropped,
            DamageKind::MediaUnitDropped,
            Severity::Degraded,
            WHAT_PACKET_DROPPED,
        );
        one(
            t.bad_sync,
            DamageKind::Resynchronised,
            Severity::Degraded,
            WHAT_BAD_SYNC,
        );
        one(
            t.unrouted,
            DamageKind::MetadataSkipped,
            Severity::Informational,
            WHAT_UNROUTED,
        );
        one(
            t.jumps,
            DamageKind::TimelineRepaired,
            Severity::Informational,
            WHAT_JUMP,
        );
        one(
            t.si_full,
            DamageKind::LimitReached,
            Severity::Degraded,
            WHAT_SI_FULL,
        );
        one(
            t.pre_resolve,
            DamageKind::LimitReached,
            Severity::Degraded,
            WHAT_PRE_RESOLVE,
        );
    }

    fn anchor_tick(&self) -> u64 {
        let next = self.clock.slot_start(self.next_slot);
        match self.cfg.pacing {
            Pacing::Free => next,
            Pacing::Live => {
                let headroom =
                    pcr_ticks_from_duration(self.cfg.limits.max_displacement / HEADROOM_DIVISOR);
                let since = if self.started {
                    self.now.saturating_duration_since(self.base).as_micros()
                } else {
                    0
                };
                let elapsed = u64::try_from(since)
                    .unwrap_or(u64::MAX)
                    .saturating_mul(PCR_TICKS_PER_MICRO);
                next.max(elapsed).saturating_add(headroom)
            }
        }
    }

    fn ingest(&mut self, inp: &mut Input, pkt: &[u8; TS_PACKET_SIZE], tally: &mut Tally) -> bool {
        if pkt[0] != TS_SYNC_BYTE {
            tally.bad_sync += 1;
            return false;
        }
        let Ok(header) = TsHeader::parse(&pkt[..TsHeader::serialized_len()]) else {
            tally.bad_sync += 1;
            return false;
        };
        let events: Vec<SectionEvent> = inp.demux.feed(pkt).collect();
        let mut dirty = false;
        for event in &events {
            dirty |= self.on_section(inp, event, tally);
        }
        if inp.detector.feed(pkt).is_some() {
            tally.jumps += 1;
        }
        let pid = header.pid;
        if is_si_pid(pid) || inp.is_pmt_pid(pid) || inp.network_pid == Some(pid) {
            inp.index += 1;
            return dirty;
        }
        if pid == mpeg_ts::pid::well_known::NULL {
            inp.index += 1;
            return dirty;
        }
        self.route_packet(inp, *pkt, &header, tally);
        dirty
    }

    fn route_packet(
        &mut self,
        inp: &mut Input,
        pkt: [u8; TS_PACKET_SIZE],
        header: &TsHeader,
        tally: &mut Tally,
    ) {
        let pid = header.pid;
        let Some(out_pid) = inp.routes.get(&pid).copied() else {
            self.hold_unrouted(inp, pkt, pid, tally);
            return;
        };
        let idx = inp.index;
        inp.index += 1;
        self.enqueue(inp, pkt, header, out_pid, idx, tally);
    }

    fn hold_unrouted(
        &mut self,
        inp: &mut Input,
        pkt: [u8; TS_PACKET_SIZE],
        pid: Pid,
        tally: &mut Tally,
    ) {
        let idx = inp.index;
        inp.index += 1;
        if inp.resolved() {
            tally.unrouted += 1;
            return;
        }
        if inp.pending.len() < self.cfg.limits.pre_resolve_packets {
            inp.pending.push_back((idx, pkt));
            return;
        }
        if inp.unrouted.len() < inp.max_report_keys {
            inp.unrouted.insert(pid);
        }
        tally.pre_resolve += 1;
    }

    fn enqueue(
        &mut self,
        inp: &mut Input,
        mut pkt: [u8; TS_PACKET_SIZE],
        header: &TsHeader,
        out_pid: Pid,
        idx: u64,
        tally: &mut Tally,
    ) {
        let (pcr, flagged) = match TsPacket::parse(&pkt)
            .ok()
            .and_then(|t| t.adaptation_field())
            .and_then(Result::ok)
        {
            Some(af) => (
                af.pcr.and_then(|p| p.to_clock27().ok()).map(|c| c.ticks()),
                af.discontinuity_indicator,
            ),
            None => (None, false),
        };
        let cap = self.cfg.limits.max_queued_packets_per_input.get();
        if inp.queue.len() >= cap {
            if inp.queue.back().is_some_and(|q| q.ideal.is_none()) && inp.timeline.anchored() {
                let last = inp.timeline.last_ideal();
                stamp_waiting(&mut inp.queue, |_| last);
                self.report(damage(
                    DamageKind::TimelineRepaired,
                    Severity::Informational,
                    WHAT_NO_PCR,
                    inp.id,
                ));
            }
            if !self.make_room(inp, pcr.is_some(), tally) {
                return;
            }
        }
        let state = inp.cc.entry(header.pid).or_default();
        let has_payload = header.adaptation_field_control.to_flags().1;
        let cc = state.apply(header.continuity_counter.value(), has_payload);
        let mut head = header.clone();
        head.pid = out_pid;
        head.continuity_counter = ContinuityCounter::from_wire_masked(cc);
        pkt[..TsHeader::serialized_len()].copy_from_slice(&head.to_bytes());

        let is_master = inp.master == Some(header.pid);
        let limit = pcr_ticks_from_duration(self.cfg.limits.pcr_max_interval);
        let mut ideal = None;
        let mut reset = pcr.is_some() && (flagged || inp.timeline.reset.remove(&header.pid));
        if inp.master.is_none() {
            ideal = Some(inp.timeline.anchor_free_running(self.anchor_tick()));
        } else if let (Some(value), true) = (pcr, is_master) {
            let anchor = self.anchor_tick();
            match inp.timeline.master_pcr(idx, value, flagged, anchor, limit) {
                Step::Anchored { ideal: at } => {
                    stamp_waiting(&mut inp.queue, |_| at);
                    self.event(Event::Anchored {
                        input: inp.id,
                        reanchor: false,
                    });
                    ideal = Some(at);
                }
                Step::Reanchored {
                    ideal: at,
                    old_ideal,
                } => {
                    stamp_waiting(&mut inp.queue, |_| old_ideal);
                    inp.timeline.reset.extend(inp.pcr_pids.iter().copied());
                    inp.timeline.reset.remove(&header.pid);
                    reset = true;
                    self.report(damage(
                        DamageKind::TimelineRepaired,
                        Severity::Informational,
                        WHAT_REANCHOR,
                        inp.id,
                    ));
                    self.event(Event::Anchored {
                        input: inp.id,
                        reanchor: true,
                    });
                    ideal = Some(at);
                }
                Step::Advanced {
                    ideal: at,
                    prev_idx,
                    prev_ideal,
                } => {
                    stamp_waiting(&mut inp.queue, |k| {
                        interpolate(k, prev_idx, prev_ideal, idx, at)
                    });
                    ideal = Some(at);
                }
                Step::Ignored => {}
            }
        }
        inp.queue.push_back(Queued {
            idx,
            pkt,
            ideal,
            pcr: pcr.map(|value| PcrMeta { value }),
            reset,
            in_pid: header.pid,
        });
    }

    fn make_room(&mut self, inp: &mut Input, is_pcr: bool, tally: &mut Tally) -> bool {
        match inp.cfg.overflow {
            Overflow::DisconnectInput => {
                inp.disconnect = true;
                false
            }
            Overflow::Backpressure | Overflow::DropNewest => {
                if is_pcr && let Some(at) = inp.queue.iter().rposition(|q| q.pcr.is_none()) {
                    inp.queue.remove(at);
                    tally.dropped += 1;
                    return true;
                }
                tally.dropped += 1;
                false
            }
        }
    }

    fn on_pat_section(inp: &mut Input, bytes: &[u8]) -> bool {
        let complete = match inp
            .pat_collector
            .push_section_with_pid(Some(PAT_PID), bytes)
        {
            Ok(complete) => complete,
            Err(_) => {
                inp.pat_collector = SectionSetCollector::new(inp.gate);
                match inp
                    .pat_collector
                    .push_section_with_pid(Some(PAT_PID), bytes)
                {
                    Ok(complete) => complete,
                    Err(_) => return false,
                }
            }
        };
        let Some(complete) = complete else {
            return false;
        };
        let sections: BTreeMap<u8, PatSection> = complete
            .section_bytes()
            .filter_map(|bytes| PatSection::parse(bytes).ok().map(|pat| (pat.section_number, pat)))
            .collect();
        let mut programmes = BTreeMap::new();
        let mut network = None;
        for section in sections.values() {
            for entry in &section.entries {
                if entry.program_number == 0 {
                    network = Some(entry.pid);
                } else {
                    programmes.insert(entry.program_number, entry.pid);
                }
            }
        }
        let changed = programmes != inp.programmes || network != inp.network_pid;
        inp.pat = sections;
        inp.programmes = programmes;
        inp.network_pid = network;
        changed
    }

    fn on_cat_section(inp: &mut Input, bytes: &[u8]) -> bool {
        let complete = match inp
            .cat_collector
            .push_section_with_pid(Some(CAT_PID), bytes)
        {
            Ok(complete) => complete,
            Err(_) => {
                inp.cat_collector = SectionSetCollector::new(inp.gate);
                match inp
                    .cat_collector
                    .push_section_with_pid(Some(CAT_PID), bytes)
                {
                    Ok(complete) => complete,
                    Err(_) => return false,
                }
            }
        };
        let Some(complete) = complete else {
            return false;
        };
        let sections: Vec<Vec<u8>> = complete.section_bytes().map(<[u8]>::to_vec).collect();
        if sections == inp.cat {
            return false;
        }
        inp.cat = sections;
        true
    }

    fn on_section(&mut self, inp: &mut Input, ev: &SectionEvent, tally: &mut Tally) -> bool {
        let pid = ev.pid();
        let table = ev.table_id();
        let bytes = ev.bytes().as_ref();
        if pid == PAT_PID && table == PAT_TABLE {
            return Self::on_pat_section(inp, bytes);
        }
        if pid == CAT_PID && table == CAT_TABLE {
            return Self::on_cat_section(inp, bytes);
        }
        if pid == SDT_PID {
            if table == SDT_ACTUAL {
                let Some(number) = bytes.get(SECTION_NUMBER_OFFSET).copied() else {
                    return false;
                };
                if let Some((onid, _)) = psi::sdt_services(bytes) {
                    if self.onid.is_none() && self.order.first() == Some(&inp.id) {
                        self.onid = Some(onid);
                    } else if self.onid.is_some_and(|o| o != onid)
                        && inp.report_once(pid.value(), table)
                    {
                        self.report(damage(
                            DamageKind::MetadataSkipped,
                            Severity::Informational,
                            WHAT_ONID,
                            inp.id,
                        ));
                    }
                }
                let changed = inp.sdt.get(&number).map(Vec::as_slice) != Some(bytes);
                if changed {
                    inp.sdt.insert(number, bytes.to_vec());
                }
                return changed;
            }
            self.dropped_table(inp, pid, table);
            return false;
        }
        if pid == NIT_PID {
            self.dropped_table(inp, pid, table);
            return false;
        }
        if pid == EIT_PID {
            self.forward_eit(inp, bytes, table, tally);
            return false;
        }
        if pid == TIME_PID {
            if (table == TDT_TABLE || table == TOT_TABLE) && self.cfg.time_source == Some(inp.id) {
                self.time_pk.packetise_into(&[bytes], &mut self.scratch);
                self.push_forwarded(true, tally);
            }
            return false;
        }
        if inp.is_pmt_pid(pid) && table == PMT_TABLE {
            let Some(number) = psi::program_number(bytes) else {
                return false;
            };
            let changed = inp.pmts.get(&number).map(Vec::as_slice) != Some(bytes);
            if changed {
                inp.pmts.insert(number, bytes.to_vec());
            }
            return changed;
        }
        false
    }

    fn dropped_table(&mut self, inp: &mut Input, pid: Pid, table: u8) {
        if inp.report_once(pid.value(), table) {
            self.report(damage(
                DamageKind::MetadataSkipped,
                Severity::Informational,
                WHAT_TABLE_DROPPED,
                inp.id,
            ));
        }
    }

    fn forward_eit(&mut self, inp: &mut Input, bytes: &[u8], table: u8, tally: &mut Tally) {
        let Some(kind) = EitKind::from_table_id(table) else {
            return;
        };
        if matches!(
            kind,
            EitKind::PresentFollowingOther | EitKind::ScheduleOther
        ) {
            self.dropped_table(inp, EIT_PID, table);
            return;
        }
        let Some(service) = bytes
            .get(SERVICE_ID_OFFSET..SERVICE_ID_OFFSET + SERVICE_ID_LEN)
            .map(|b| u16::from_be_bytes([b[0], b[1]]))
        else {
            return;
        };
        let Some(out) = self.progs.get(inp.id, service) else {
            return;
        };
        let Ok(section) = psi::rewrite_eit(bytes, out, self.cfg.transport_stream_id, self.onid)
        else {
            return;
        };
        self.eit_pk.packetise_into(&[&section], &mut self.scratch);
        self.push_forwarded(false, tally);
    }

    fn push_forwarded(&mut self, urgent: bool, tally: &mut Tally) {
        let cap = self.cfg.limits.max_si_queue_packets.get();
        for pkt in self.scratch.drain(..) {
            let queue = if urgent {
                &mut self.urgent
            } else {
                &mut self.idle
            };
            if queue.len() < cap {
                queue.push_back(pkt);
            } else {
                tally.si_full += 1;
            }
        }
    }

    fn rebuild(&mut self, inputs: &mut BTreeMap<InputId, Input>, id: InputId) {
        let Some(inp) = inputs.get_mut(&id) else {
            return;
        };
        self.si_at = inp.timeline.last_ideal();
        let mut keep: BTreeSet<u16> = BTreeSet::new();
        let mut needed: BTreeSet<Pid> = BTreeSet::new();
        let mut pcrs: Vec<Pid> = Vec::new();
        let max_programmes = self.cfg.limits.max_programmes.get();
        let selected: Vec<(u16, Pid)> = inp
            .programmes
            .iter()
            .filter(|(n, _)| inp.cfg.select.takes(**n))
            .map(|(n, p)| (*n, *p))
            .collect();
        for (prog, pmt_pid) in selected {
            let Some(section) = inp.pmts.get(&prog) else {
                continue;
            };
            let Ok(named) = psi::pmt_pids(section) else {
                continue;
            };
            if self.progs.get(id, prog).is_none() && self.progs.len() >= max_programmes {
                self.report(damage(
                    DamageKind::LimitReached,
                    Severity::Degraded,
                    WHAT_PROGRAMME_LIMIT,
                    id,
                ));
                continue;
            }
            let over = inp
                .cfg
                .programme_overrides
                .iter()
                .find(|(i, _)| *i == prog)
                .map(|(_, o)| *o);
            let Some(out_prog) = self.progs.allocate(id, prog, over) else {
                continue;
            };
            let pmt_over = inp.override_for(pmt_pid);
            let Some(pmt_out) = self.pids.allocate(Key::Pmt(id, prog), pmt_pid, pmt_over) else {
                self.report(damage(
                    DamageKind::LimitReached,
                    Severity::Degraded,
                    WHAT_PID_RANGE,
                    id,
                ));
                continue;
            };
            keep.insert(prog);
            let known = self.out_progs.contains_key(&out_prog);
            self.out_progs.entry(out_prog).or_insert(OutProg {
                input: id,
                in_prog: prog,
                pmt_pid: pmt_out,
                last: Vec::new(),
                version: 0,
            });
            if !known {
                self.event(Event::ProgrammeAdded {
                    input: id,
                    input_programme: prog,
                    output_programme: out_prog,
                });
            }
            if is_allocatable(named.pcr) {
                needed.insert(named.pcr);
                pcrs.push(named.pcr);
            }
            needed.extend(named.pids.iter().copied().filter(|p| is_allocatable(*p)));
            for finding in &named.findings {
                if inp.report_once(prog, scoped_key(finding)) {
                    self.report(damage(
                        DamageKind::MetadataUninterpreted,
                        Severity::Informational,
                        finding_what(finding),
                        id,
                    ));
                }
            }
        }
        if !keep.is_empty() && !inp.cat.is_empty() {
            for section in &inp.cat {
                needed.extend(
                    psi::cat_pids(section)
                        .into_iter()
                        .filter(|p| is_allocatable(*p)),
                );
            }
        }
        for pid in &needed {
            let key = Key::Es(id, *pid);
            if self.pids.get(key).is_some() {
                continue;
            }
            let over = inp.override_for(*pid);
            match self.pids.allocate(key, *pid, over) {
                Some(to) => self.event(Event::PidMapped {
                    input: id,
                    from: *pid,
                    to,
                }),
                None => self.report(damage(
                    DamageKind::LimitReached,
                    Severity::Degraded,
                    WHAT_PID_RANGE,
                    id,
                )),
            }
        }
        let stale: Vec<Key> = self
            .pids
            .keys_of(id)
            .filter(|k| match k {
                Key::Es(_, p) => !needed.contains(p),
                Key::Pmt(_, prog) => !keep.contains(prog),
            })
            .collect();
        for key in stale {
            if let Some(to) = self.pids.release(key)
                && let Key::Es(_, from) = key
            {
                self.event(Event::PidUnmapped {
                    input: id,
                    from,
                    to,
                });
            }
        }
        let gone: Vec<u16> = self
            .progs
            .programmes_of(id)
            .filter(|p| !keep.contains(p))
            .collect();
        for prog in gone {
            self.remove_programme(id, prog);
        }
        inp.routes = needed
            .iter()
            .filter_map(|p| self.pids.get(Key::Es(id, *p)).map(|to| (*p, to)))
            .collect();
        inp.pcr_pids = pcrs.iter().copied().collect();
        if !inp.master.is_some_and(|m| inp.pcr_pids.contains(&m)) {
            let next = pcrs.first().copied();
            if inp.master.is_some() {
                inp.timeline.restart(&inp.pcr_pids);
            }
            inp.master = next;
        }
        self.replay_pending(inp);
        self.regen_tables(inputs);
    }

    fn replay_pending(&mut self, inp: &mut Input) {
        let held: Vec<(u64, [u8; TS_PACKET_SIZE])> = inp.pending.drain(..).collect();
        let resolved = inp.resolved();
        let mut tally = Tally::default();
        for (idx, pkt) in held {
            let Ok(header) = TsHeader::parse(&pkt[..TsHeader::serialized_len()]) else {
                continue;
            };
            match inp.routes.get(&header.pid).copied() {
                Some(out_pid) => self.enqueue(inp, pkt, &header, out_pid, idx, &mut tally),
                None if resolved => tally.unrouted += 1,
                None => inp.pending.push_back((idx, pkt)),
            }
        }
        let id = inp.id;
        self.flush_tally(id, &tally);
    }

    fn remove_programme(&mut self, input: InputId, in_prog: u16) {
        if let Some(out) = self.progs.release(input, in_prog)
            && let Some(op) = self.out_progs.remove(&out)
        {
            self.schedule_si(SiOp::Remove(SectionKey::new(op.pmt_pid, PMT_TABLE, 0)));
            self.event(Event::ProgrammeRemoved {
                input,
                input_programme: in_prog,
                output_programme: out,
            });
        }
        self.pids.release(Key::Pmt(input, in_prog));
    }

    fn drop_input(&mut self, inputs: &mut BTreeMap<InputId, Input>, id: InputId) {
        let Some(inp) = inputs.remove(&id) else {
            return;
        };
        self.si_at = self.clock.slot_start(self.next_slot);
        for prog in self.progs.programmes_of(id).collect::<Vec<_>>() {
            self.remove_programme(id, prog);
        }
        for key in self.pids.keys_of(id).collect::<Vec<_>>() {
            if let Some(to) = self.pids.release(key)
                && let Key::Es(_, from) = key
            {
                self.event(Event::PidUnmapped {
                    input: id,
                    from,
                    to,
                });
            }
        }
        for (_, to) in &inp.cfg.pid_overrides {
            self.pids.unreserve(*to);
        }
        for (_, to) in &inp.cfg.programme_overrides {
            self.progs.unreserve(*to);
        }
        self.order.retain(|i| *i != id);
        self.regen_tables(inputs);
    }

    fn schedule_si(&mut self, op: SiOp) {
        self.si_seq += 1;
        self.si_ops.insert((self.si_at, self.si_seq), op);
    }

    /// Upsert every section of a regenerated table and remove any section the
    /// new version no longer has.
    fn schedule_table_sections(
        &mut self,
        pid: Pid,
        table: u8,
        old_count: usize,
        sections: &[Vec<u8>],
        interval: SectionInterval,
    ) {
        for number in sections.len()..old_count {
            self.schedule_si(SiOp::Remove(SectionKey::new(pid, table, number as u8)));
        }
        for section in sections {
            self.schedule_si(SiOp::Upsert {
                pid,
                section: section.clone(),
                interval,
            });
        }
    }

    fn apply_si_ops(&mut self, ticks: u64) {
        while let Some(entry) = self.si_ops.first_entry() {
            if entry.key().0 > ticks && !self.draining {
                break;
            }
            match entry.remove() {
                SiOp::Upsert {
                    pid,
                    section,
                    interval,
                } => {
                    if self.simux.upsert(pid, section, interval).is_err() {
                        self.report(Damage::new(
                            DamageKind::MetadataSkipped,
                            Severity::Degraded,
                            WHAT_REFUSED,
                        ));
                    }
                }
                SiOp::Remove(key) => {
                    self.simux.remove(key);
                }
            }
        }
    }

    fn unbuildable(&mut self) {
        self.report(Damage::new(
            DamageKind::MetadataSkipped,
            Severity::Degraded,
            WHAT_UNBUILDABLE,
        ));
    }

    fn regen_tables(&mut self, inputs: &BTreeMap<InputId, Input>) {
        let out_keys: Vec<u16> = self.out_progs.keys().copied().collect();
        for out in &out_keys {
            let Some((input, prog, last, version, pmt_pid)) = self
                .out_progs
                .get(out)
                .map(|o| (o.input, o.in_prog, o.last.clone(), o.version, o.pmt_pid))
            else {
                continue;
            };
            let Some(inp) = inputs.get(&input) else {
                continue;
            };
            let Some(section) = inp.pmts.get(&prog) else {
                continue;
            };
            let first = last.is_empty();
            let Ok(mut bytes) = psi::build_pmt(section, *out, version, &inp.routes) else {
                self.unbuildable();
                continue;
            };
            let mut new_version = version;
            if !first && bytes == last {
                continue;
            }
            if !first {
                new_version = next_version(version);
                match psi::build_pmt(section, *out, new_version, &inp.routes) {
                    Ok(b) => bytes = b,
                    Err(_) => {
                        self.unbuildable();
                        continue;
                    }
                }
            }
            if let Some(o) = self.out_progs.get_mut(out) {
                o.last = bytes.clone();
                o.version = new_version;
            }
            self.schedule_si(SiOp::Upsert {
                pid: pmt_pid,
                section: bytes,
                interval: dvb_si::mux::PMT_MAX_INTERVAL,
            });
            self.event(Event::TableVersion {
                table: TableKind::Pmt(*out),
                version: new_version,
            });
        }
        self.regen_pat();
        self.regen_cat(inputs);
        self.regen_sdt(inputs);
    }

    fn regen_pat(&mut self) {
        let programmes: Vec<(u16, Pid)> = self
            .out_progs
            .iter()
            .filter(|(_, o)| !o.last.is_empty())
            .map(|(n, o)| (*n, o.pmt_pid))
            .collect();
        if programmes.is_empty() && !self.pat.present {
            return;
        }
        let network = (!self.cfg.nit.is_empty()).then_some(NIT_PID);
        let tsid = self.cfg.transport_stream_id;
        let old_count = self.pat.bytes.len();
        let build = |v: u8| psi::build_pat(tsid, v, &programmes, network);
        let Some((bytes, version)) = self.versioned_pat(&build) else {
            return;
        };
        self.schedule_table_sections(
            PAT_PID,
            PAT_TABLE,
            old_count,
            &bytes,
            dvb_si::mux::PAT_MAX_INTERVAL,
        );
        self.event(Event::TableVersion {
            table: TableKind::Pat,
            version,
        });
    }

    fn versioned_pat(
        &mut self,
        build: &dyn Fn(u8) -> Result<Vec<Vec<u8>>, psi::Unbuildable>,
    ) -> Option<(Vec<Vec<u8>>, u8)> {
        let state = &self.pat;
        let (bytes, version) = match version_step(state, build) {
            Ok(Some(done)) => done,
            Ok(None) => return None,
            Err(_) => {
                self.unbuildable();
                return None;
            }
        };
        self.pat = TableState {
            bytes: bytes.clone(),
            version,
            present: true,
        };
        Some((bytes, version))
    }

    fn regen_cat(&mut self, inputs: &BTreeMap<InputId, Input>) {
        let with_programmes: BTreeSet<InputId> = self.out_progs.values().map(|o| o.input).collect();
        let parts: Vec<(&[Vec<u8>], &psi::PidMap)> = self
            .order
            .iter()
            .filter(|i| with_programmes.contains(i))
            .filter_map(|i| inputs.get(i))
            .filter_map(|i| (!i.cat.is_empty()).then_some((i.cat.as_slice(), &i.routes)))
            .collect();
        let old_count = self.cat.bytes.len();
        let build = |v: u8| psi::build_cat(&parts, v).map(|o| o.unwrap_or_default());
        let state = &self.cat;
        let step = version_step(state, &build);
        match step {
            Err(_) => self.unbuildable(),
            Ok(None) => {}
            Ok(Some((bytes, version))) => {
                if bytes.is_empty() {
                    self.schedule_table_sections(
                        CAT_PID,
                        CAT_TABLE,
                        old_count,
                        &[],
                        dvb_si::mux::PAT_MAX_INTERVAL,
                    );
                } else {
                    self.schedule_table_sections(
                        CAT_PID,
                        CAT_TABLE,
                        old_count,
                        &bytes,
                        dvb_si::mux::PAT_MAX_INTERVAL,
                    );
                }
                self.cat = TableState {
                    bytes,
                    version,
                    present: true,
                };
                self.event(Event::TableVersion {
                    table: TableKind::Cat,
                    version,
                });
            }
        }
    }

    fn regen_sdt(&mut self, inputs: &BTreeMap<InputId, Input>) {
        let mut services = Vec::new();
        let mut onid = self.onid;
        let mut first_seen: Option<u16> = None;
        let mut stored: Vec<(u16, &Vec<u8>)> = Vec::new();
        for (out, op) in &self.out_progs {
            if let Some(inp) = inputs.get(&op.input) {
                for section in inp.sdt.values() {
                    stored.push((*out, section));
                }
            }
        }
        for (out, section) in stored {
            let Some(op) = self.out_progs.get(&out) else {
                continue;
            };
            if let Some((section_onid, list)) = psi::sdt_services(section) {
                first_seen.get_or_insert(section_onid);
                for service in list {
                    if service.service_id == op.in_prog {
                        let mut s = service.clone();
                        s.service_id = out;
                        services.push(s);
                    }
                }
            }
        }
        services.sort_by_key(|s| s.service_id);
        onid = onid.or(first_seen);
        let tsid = self.cfg.transport_stream_id;
        let build = |v: u8| psi::build_sdt(tsid, onid.unwrap_or_default(), v, &services);
        let state = &self.sdt;
        let step = version_step(state, &build);
        match step {
            Err(_) => self.unbuildable(),
            Ok(None) => {}
            Ok(Some((bytes, version))) => {
                for section in &bytes {
                    self.schedule_si(SiOp::Upsert {
                        pid: SDT_PID,
                        section: section.clone(),
                        interval: dvb_si::mux::SDT_ACTUAL_MAX_INTERVAL,
                    });
                }
                for number in bytes.len()..self.sdt.bytes.len() {
                    if let Ok(n) = u8::try_from(number) {
                        self.schedule_si(SiOp::Remove(SectionKey::new(SDT_PID, SDT_ACTUAL, n)));
                    }
                }
                self.sdt = TableState {
                    bytes,
                    version,
                    present: true,
                };
                self.event(Event::TableVersion {
                    table: TableKind::Sdt,
                    version,
                });
            }
        }
    }

    fn maybe_start(&mut self, inputs: &BTreeMap<InputId, Input>) {
        if self.started {
            return;
        }
        let anchored = |i: &Input| i.timeline.anchored() || i.finished;
        let any = inputs.values().any(|i| i.timeline.anchored());
        let required_ready = inputs.values().filter(|i| i.cfg.required).all(anchored);
        let waited = match (self.cfg.pacing, self.first_feed) {
            (Pacing::Live, Some(first)) => {
                self.now.saturating_duration_since(first) >= self.cfg.limits.startup_wait
            }
            _ => false,
        };
        if (any && (required_ready || waited)) || self.draining {
            self.started = true;
            self.base = self.now;
            self.event(Event::Started);
        }
    }

    fn gate_open(&self, inputs: &BTreeMap<InputId, Input>) -> bool {
        if !self.started {
            return false;
        }
        let drained = inputs.values().all(|i| i.queue.is_empty());
        let all_finished = inputs.values().all(|i| i.finished);
        if self.draining || all_finished {
            return !(drained
                && self.si_ops.is_empty()
                && self.psi_out.is_empty()
                && self.urgent.is_empty()
                && self.idle.is_empty());
        }
        match self.cfg.pacing {
            Pacing::Live => {
                let due = self.clock.slot_start(self.next_slot) / PCR_TICKS_PER_MICRO;
                self.now.saturating_duration_since(self.base).as_micros() >= u128::from(due)
            }
            Pacing::Free => {
                let next = self.clock.slot_start(self.next_slot);
                inputs.values().all(|i| !i.needs_data(next))
            }
        }
    }

    fn run_burst(&mut self, inputs: &mut BTreeMap<InputId, Input>) {
        let max = self.cfg.limits.max_burst_packets.get();
        let first_slot = self.next_slot;
        let mut bytes: Vec<u8> = Vec::new();
        let mut count = 0;
        while count < max && self.gate_open(inputs) {
            let packet = self.emit_slot(inputs);
            bytes.extend_from_slice(&packet);
            self.next_slot += 1;
            count += 1;
        }
        if count > 0 {
            let first = Clock27::from_27mhz_wrapping(self.clock.slot_start(first_slot));
            self.reports.push_back(Out::Packets {
                bytes,
                first_slot: first,
                slot_ticks: self.clock.mean_slot_ticks(),
            });
        }
    }

    fn emit_slot(&mut self, inputs: &mut BTreeMap<InputId, Input>) -> [u8; TS_PACKET_SIZE] {
        let slot = self.next_slot;
        let ticks = self.clock.slot_start(slot);
        self.apply_si_ops(ticks);
        if self.psi_out.is_empty() {
            let micros = ticks / PCR_TICKS_PER_MICRO;
            self.simux
                .poll_into(Instant::from_micros(micros), &mut self.scratch);
            self.psi_out.extend(self.scratch.drain(..));
        }
        if let Some(p) = self.psi_out.pop_front() {
            return p;
        }
        if let Some(p) = self.urgent.pop_front() {
            return p;
        }
        let drain = self.draining;
        let pick = inputs
            .values()
            .filter_map(|i| {
                let head = i.queue.front()?;
                let ideal = match head.ideal {
                    Some(x) => x,
                    None if i.finished || drain => i.timeline.last_ideal(),
                    None => return None,
                };
                (ideal <= ticks).then_some((ideal, i.id))
            })
            .min();
        if let Some((ideal, id)) = pick
            && let Some(input) = inputs.get_mut(&id)
            && let Some(q) = input.queue.pop_front()
        {
            return self.finalise(input, q, ideal, slot, ticks);
        }
        if let Some(p) = self.idle.pop_front() {
            return p;
        }
        OwnedTsPacket::null_packet(ContinuityCounter::ZERO)
    }

    fn finalise(
        &mut self,
        input: &mut Input,
        q: Queued,
        ideal: u64,
        slot: u64,
        ticks: u64,
    ) -> [u8; TS_PACKET_SIZE] {
        let mut pkt = q.pkt;
        let lateness = ticks.saturating_sub(ideal);
        let max_late = pcr_ticks_from_duration(self.cfg.limits.max_displacement);
        if lateness > max_late && !input.overloaded {
            input.overloaded = true;
            self.event(Event::Overload {
                input: input.id,
                lateness: Duration::from_micros(lateness / PCR_TICKS_PER_MICRO),
            });
        } else if lateness <= max_late / u64::from(HEADROOM_DIVISOR) {
            input.overloaded = false;
        }
        let Some(meta) = q.pcr else {
            return pkt;
        };
        let byte_ticks = self.clock.pcr_byte(slot);
        let offset = byte_ticks.saturating_sub(ticks);
        if q.reset {
            input.timeline.k.remove(&q.in_pid);
        }
        let k = *input.timeline.k.entry(q.in_pid).or_insert_with(|| {
            pcr_forward_distance(ideal.saturating_add(offset) % PCR_WRAP_27MHZ, meta.value)
        });
        let out = (byte_ticks % PCR_WRAP_27MHZ + k) % PCR_WRAP_27MHZ;
        if let Ok(pcr) = Pcr::from_27mhz(out) {
            let _ = OwnedTsPacket::set_pcr(&mut pkt, pcr);
        }
        if q.reset {
            pkt[AF_FLAGS_BYTE] |= AF_DISCONTINUITY;
        }
        if let Ok(header) = TsHeader::parse(&pkt[..TsHeader::serialized_len()]) {
            let pid = header.pid;
            let limit = pcr_ticks_from_duration(self.cfg.limits.pcr_max_interval);
            if let Some(last) = self.last_pcr_emit.insert(pid, ticks)
                && ticks - last > limit
            {
                self.event(Event::PcrIntervalExceeded {
                    pid,
                    interval: Duration::from_micros((ticks - last) / PCR_TICKS_PER_MICRO),
                });
            }
        }
        pkt
    }
}

fn stamp_waiting(queue: &mut VecDeque<Queued>, mut ideal: impl FnMut(u64) -> u64) {
    for q in queue.iter_mut().rev().take_while(|q| q.ideal.is_none()) {
        q.ideal = Some(ideal(q.idx));
    }
}

fn is_si_pid(pid: Pid) -> bool {
    use mpeg_ts::pid::well_known as wk;
    [
        wk::PAT,
        wk::CAT,
        wk::NIT,
        wk::SDT_BAT,
        wk::EIT,
        wk::RST,
        wk::TDT_TOT,
        wk::SAT,
    ]
    .contains(&pid)
}

type Versioned = Option<(Vec<Vec<u8>>, u8)>;

fn version_step(
    state: &TableState,
    build: &dyn Fn(u8) -> Result<Vec<Vec<u8>>, psi::Unbuildable>,
) -> Result<Versioned, psi::Unbuildable> {
    let current = build(state.version)?;
    if !state.present {
        return Ok((!current.is_empty()).then_some((current, state.version)));
    }
    if current == state.bytes {
        return Ok(None);
    }
    let next = next_version(state.version);
    Ok(Some((build(next)?, next)))
}

fn scoped_key(f: &Finding) -> u8 {
    match f {
        Finding::Scoped { tag } | Finding::Unparsed { tag } => *tag,
    }
}

fn finding_what(f: &Finding) -> &'static str {
    match f {
        Finding::Scoped { .. } => WHAT_SCOPED,
        _ => WHAT_UNPARSED,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Remux;
    use crate::config::{Bitrate, Pacing, PidAllocator, RemuxConfig, RemuxLimits};

    fn config() -> RemuxConfig {
        RemuxConfig::new(
            0x0042,
            Bitrate::bps(38_000_000).expect("bitrate"),
            Pacing::Free,
            PidAllocator::new(Pid::from_const(0x0100), Pid::from_const(0x1F00)).expect("range"),
            RemuxLimits::for_profile(broadcast_core::Profile::Headend),
        )
    }

    #[test]
    fn removing_a_split_cat_removes_every_old_section() {
        let mut remux = Remux::new(config()).expect("remux");
        remux.core.cat.bytes = vec![vec![0x01], vec![0x02], vec![0x03]];
        remux.core.schedule_table_sections(
            CAT_PID,
            CAT_TABLE,
            3,
            &[],
            dvb_si::mux::PAT_MAX_INTERVAL,
        );
        let removed: Vec<u8> = remux
            .core
            .si_ops
            .values()
            .filter_map(|op| match op {
                SiOp::Remove(key) if key.pid == CAT_PID && key.table_id == CAT_TABLE => {
                    Some(key.section_number)
                }
                _ => None,
            })
            .collect();
        assert_eq!(removed, vec![0, 1, 2]);
    }
}
