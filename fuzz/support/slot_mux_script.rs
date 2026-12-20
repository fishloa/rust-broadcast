//! An operation script and reference model for `dvb_ci_runtime::slot_mux::CiSlotMux`
//! (#5110). Shared by the crate's model-based test and the `ci_slot_mux` fuzz
//! target.
//!
//! The alphabet is: add / remove a service, write a packet, read back a slot
//! PID, report a loss, and drive the quarantine clock. A deterministic
//! [`Cursor`] decodes bytes into operations (the fuzz target); the model test
//! feeds the same alphabet from a PRNG.
//!
//! After **every** step one invariant is asserted: if a slot PID is neither
//! bound to an owner nor quarantined, the model's in-flight set for it is
//! empty. That is the property all three historical cross-delivery misses (and
//! the timeout-fallback stale-read-back miss, #5110 finding F1) violated.

use std::collections::BTreeMap;
use std::time::Duration;

use broadcast_core::Parse;
use dvb_ci_runtime::slot_mux::{
    AddOutcome, CiSlotMux, HolderId, PacketSeq, ProgramNumber, QuarantineTimeout, RemoveOutcome,
    ServiceKey, SourceId,
};
use dvb_si::tables::pmt::PmtSection;
use mpeg_ts::pid::Pid;
use mpeg_ts::ts::{TS_PACKET_SIZE, TS_SYNC_BYTE, TsHeader};

const CA_SYSTEM: u16 = 0x183D;
/// Tracked PIDs a service carries: two ES PIDs and one ECM.
const VIDEO: Pid = Pid::from_const(0x0100);
const AUDIO: Pid = Pid::from_const(0x0101);
const ECM: Pid = Pid::from_const(0x0064);
/// Packet-feedable (source, pid) pairs. All are tracked (carry sequences).
pub const FEED_PIDS: [Pid; 3] = [VIDEO, AUDIO, ECM];
/// Sources the script may use: `SourceId::new(1..=3)`.
pub const SOURCES: u8 = 3;
/// Programmes the script may select: `1..=3`.
pub const PROGRAMS: u16 = 3;
/// Quarantine timeout the script's mux runs with.
const TIMEOUT_SECS: u64 = 10;
/// Cap on operations decoded from one fuzz input.
const MAX_OPS: usize = 512;

/// One operation of the alphabet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    /// `prepare_add` + `commit` for the single holder on source `src`,
    /// programme `prog`.
    Add { src: u8, prog: u16 },
    /// `prepare_remove` + `commit` the only holder of `(src, prog)`.
    Remove { src: u8, prog: u16 },
    /// Write one packet on `(src, FEED_PIDS[pid])`; ignore filtering.
    Write { src: u8, pid: u8 },
    /// Read back one slot packet on slot PID `slot` (13 bits).
    ReadBack { slot: u16 },
    /// Report the last-written in-flight sequence of `(src, pid)` lost.
    Loss { src: u8, pid: u8 },
    /// Advance the clock by `secs` and poll `release_expired`.
    Clock { secs: u16 },
}

/// A byte cursor over the fuzz input.
pub struct Cursor<'a>(&'a [u8]);

impl<'a> Cursor<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self(bytes)
    }

    pub fn byte(&mut self) -> Option<u8> {
        let (&b, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(b)
    }

    fn u16(&mut self) -> Option<u16> {
        Some(u16::from(self.byte()?) | (u16::from(self.byte()?) << 8))
    }

    /// Decode one operation from the stream, or `None` when the input is
    /// exhausted.
    pub fn op(&mut self) -> Option<Op> {
        let tag = self.byte()?;
        let byte = self.byte().unwrap_or(0);
        match tag % 6 {
            0 => Some(Op::Add {
                src: byte % SOURCES,
                prog: 1 + u16::from(byte / SOURCES % u8::try_from(PROGRAMS).unwrap_or(1)),
            }),
            1 => Some(Op::Remove {
                src: byte % SOURCES,
                prog: 1 + u16::from(byte / SOURCES % u8::try_from(PROGRAMS).unwrap_or(1)),
            }),
            2 => Some(Op::Write {
                src: byte % SOURCES,
                pid: (byte / SOURCES) % 3,
            }),
            3 => Some(Op::ReadBack {
                slot: u16::from(byte) | (self.u16().unwrap_or(0) & 0x1F00),
            }),
            4 => Some(Op::Loss {
                src: byte % SOURCES,
                pid: (byte / SOURCES) % 3,
            }),
            _ => Some(Op::Clock {
                secs: self.u16().unwrap_or(0) % 4,
            }),
        }
    }
}

fn ca_descriptor(ca_system_id: u16, pid: Pid) -> [u8; 6] {
    [
        0x09,
        0x04,
        (ca_system_id >> 8) as u8,
        ca_system_id as u8,
        0xE0 | ((pid.value() >> 8) as u8 & 0x1F),
        pid.value() as u8,
    ]
}

/// A PMT for programme `prog`: H.264 video PID, AAC audio PID, ECM on both
/// the programme and ES levels, PCR = VIDEO. Same content for every programme
/// number, so the selection is the key.
fn pmt_for(prog: u16) -> Vec<u8> {
    let prog_ca = ca_descriptor(CA_SYSTEM, ECM);
    let es_ca = ca_descriptor(CA_SYSTEM, ECM);
    let mut body = vec![0x02, 0, 0];
    body.extend_from_slice(&prog.to_be_bytes());
    body.push(0xC1); // version 0, current_next_indicator = 1
    body.push(0x00);
    body.push(0x00);
    body.push(0xE0 | ((VIDEO.value() >> 8) as u8 & 0x1F));
    body.push(VIDEO.value() as u8);
    body.push(0xF0);
    body.push(prog_ca.len() as u8);
    body.extend_from_slice(&prog_ca);
    body.push(0x1B); // H.264
    body.push(0xE0 | ((VIDEO.value() >> 8) as u8 & 0x1F));
    body.push(VIDEO.value() as u8);
    body.push(0xF0);
    body.push(es_ca.len() as u8);
    body.extend_from_slice(&es_ca);
    body.push(0x0F); // AAC
    body.push(0xE0 | ((AUDIO.value() >> 8) as u8 & 0x1F));
    body.push(AUDIO.value() as u8);
    body.push(0xF0);
    body.push(0x00);
    let section_length = body.len() - 3 + 4;
    body[1] = 0xB0 | ((section_length >> 8) as u8 & 0x0F);
    body[2] = (section_length & 0xFF) as u8;
    let crc = broadcast_common::crc32_mpeg2::compute(&body);
    body.extend_from_slice(&crc.to_be_bytes());
    body
}

fn packet(pid: Pid, cc: u8, fill: u8) -> Vec<u8> {
    let mut p = vec![fill; TS_PACKET_SIZE];
    let header = TsHeader::parse(&[
        TS_SYNC_BYTE,
        0x40 | ((pid.value() >> 8) as u8 & 0x1F),
        pid.value() as u8,
        0x10 | (cc & 0x0F),
    ])
    .unwrap();
    p[..4].copy_from_slice(&header.to_bytes());
    p
}

/// The reference model of the mux's drain accounting: the exact multiset of
/// in-flight packets per slot PID, plus the drain position, the recorded
/// losses and the stale credit a quarantine timeout leaves behind.
#[derive(Default)]
struct Model {
    /// Per slot PID: counters written and not yet delivered, lost or retired.
    in_flight: BTreeMap<Pid, Vec<u64>>,
    /// Per slot PID: the drain position the model infers.
    delivered: BTreeMap<Pid, u64>,
    /// Per slot PID: counters reported lost and still ahead of `delivered`.
    lost: BTreeMap<Pid, Vec<u64>>,
    /// Per slot PID: stale read-back credit after a timeout.
    stale: BTreeMap<Pid, u64>,
    /// Highest counter issued per slot PID.
    top: BTreeMap<Pid, u64>,
    /// Per `(src, pid)` the last-written in-flight sequence (for `Loss`).
    last_written: BTreeMap<(u8, Pid), PacketSeq>,
}

impl Model {
    fn delivered(&self, slot: Pid) -> u64 {
        self.delivered.get(&slot).copied().unwrap_or(0)
    }

    fn pending(&self, slot: Pid) -> usize {
        self.in_flight.get(&slot).map_or(0, Vec::len)
    }

    fn write(&mut self, seq: PacketSeq, src: u8, pid: Pid) {
        let slot = seq.slot_pid();
        self.in_flight.entry(slot).or_default().push(seq.counter());
        self.top.insert(slot, seq.counter());
        self.last_written.insert((src, pid), seq);
    }

    /// One read-back on `slot`: consume stale credit if any, else deliver
    /// the next counter after the position, skipping recorded losses.
    fn read_back(&mut self, slot: Pid) {
        if let Some(stale) = self.stale.get_mut(&slot)
            && *stale > 0
        {
            *stale -= 1;
            return;
        }
        let top = self.top.get(&slot).copied().unwrap_or(0);
        if self.delivered(slot) >= top {
            return;
        }
        let mut next = self.delivered(slot) + 1;
        let lost = self.lost.entry(slot).or_default();
        while lost.contains(&next) {
            next += 1;
        }
        let next = next.min(top);
        self.delivered.insert(slot, next);
        if let Some(v) = self.in_flight.get_mut(&slot) {
            v.retain(|&c| c > next);
        }
    }

    /// A loss reported for `seq`: ahead of the position it is a pending
    /// loss; at or behind it, a no-op.
    fn lose(&mut self, seq: PacketSeq) {
        let slot = seq.slot_pid();
        let c = seq.counter();
        if c > self.delivered(slot) {
            self.lost.entry(slot).or_default().push(c);
            if let Some(v) = self.in_flight.get_mut(&slot) {
                v.retain(|&x| x != c);
            }
        }
    }

    /// A quarantine timeout released `slot`: its outstanding packets become
    /// stale credit and the drain position is retired to the top.
    fn timeout(&mut self, slot: Pid) {
        let pending = self.pending(slot) as u64;
        *self.stale.entry(slot).or_default() += pending;
        let top = self
            .top
            .get(&slot)
            .copied()
            .unwrap_or_else(|| self.delivered(slot));
        self.delivered.insert(slot, top);
        self.in_flight.remove(&slot);
        self.lost.remove(&slot);
    }
}

/// Summary of one run.
pub struct Outcome {
    pub steps: usize,
    pub writes: usize,
    pub read_backs: usize,
    pub timeouts: usize,
}

/// Drive one script against a fresh mux with the timeout `QuarantineTimeout`
/// of the model, asserting the invariant after every step.
pub fn run_ops(ops: &[Op]) -> Outcome {
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::new(Duration::from_secs(TIMEOUT_SECS)));
    let mut model = Model::default();
    let mut now = Duration::ZERO;
    let mut out = Outcome {
        steps: 0,
        writes: 0,
        read_backs: 0,
        timeouts: 0,
    };
    let mut buf = [0u8; TS_PACKET_SIZE];
    let holder = HolderId::new(1);
    let src_of = |s: u8| SourceId::new(u16::from(s) + 1);
    let mut cc = 0u8;

    for (step, op) in ops.iter().enumerate() {
        out.steps += 1;
        match *op {
            Op::Add { src, prog } => {
                let source = src_of(src);
                let pmt_bytes = pmt_for(prog);
                let pmt = PmtSection::parse(&pmt_bytes).unwrap();
                if let Ok(
                    AddOutcome::Selected { prepared, .. }
                    | AddOutcome::Updated { prepared, .. }
                    | AddOutcome::AlreadyHeld { prepared },
                ) = mux.prepare_add(holder, source, &pmt)
                {
                    let _ = mux.commit(prepared);
                }
            }
            Op::Remove { src, prog } => {
                let source = src_of(src);
                let key = ServiceKey::new(source, ProgramNumber::new(prog));
                if let Ok(RemoveOutcome::Released { prepared, .. }) =
                    mux.prepare_remove(holder, key)
                {
                    let _ = mux.commit(prepared);
                }
            }
            Op::Write { src, pid } => {
                let source = src_of(src);
                let p = FEED_PIDS[usize::from(pid) % FEED_PIDS.len()];
                cc = cc.wrapping_add(1);
                let pkt = packet(p, cc, 0x11);
                if let Ok(Some(seq)) = mux.write_packet_into(source, &pkt, &mut buf) {
                    model.write(seq, src, p);
                    out.writes += 1;
                }
            }
            Op::ReadBack { slot } => {
                let slot_pid = Pid::from_const(slot & 0x1FFE);
                let pkt = packet(slot_pid, cc, 0x00);
                let _ = mux.read_back(&pkt);
                model.read_back(slot_pid);
                out.read_backs += 1;
            }
            Op::Loss { src, pid } => {
                let p = FEED_PIDS[usize::from(pid) % FEED_PIDS.len()];
                if let Some(&seq) = model.last_written.get(&(src, p))
                    && mux.packet_lost(seq).is_ok()
                {
                    model.lose(seq);
                }
            }
            Op::Clock { secs } => {
                now += Duration::from_secs(u64::from(secs) % 4);
                mux.observe_clock(now);
            }
        }
        // Reconcile timeout releases on every step: a control call or a
        // read-back on another slot PID can sweep a timed-out entry too, and
        // `release_expired` accumulates every release since the last poll.
        let report = mux.release_expired(now);
        let gaps = report.loss_gaps().count();
        let mut released: Vec<Pid> = Vec::new();
        for &slot in model.in_flight.keys() {
            if !mux.is_pid_quarantined(slot)
                && mux.inverse_pid(slot).is_none()
                && !model.in_flight[&slot].is_empty()
            {
                released.push(slot);
            }
        }
        assert!(
            released.len() <= gaps,
            "slot PIDs freed with packets in flight outside a reported loss gap: \
             {released:?} vs {report:?}"
        );
        for slot in released {
            model.timeout(slot);
            out.timeouts += 1;
        }
        assert_invariant(&mux, &model, step, *op);
    }
    out
}

fn assert_invariant(mux: &CiSlotMux, model: &Model, step: usize, op: Op) {
    for (&slot, inflight) in &model.in_flight {
        if inflight.is_empty() {
            continue;
        }
        if mux.inverse_pid(slot).is_none() && !mux.is_pid_quarantined(slot) {
            panic!(
                "invariant violated at step {step} ({op:?}): slot PID {slot} is free \
                 (not bound, not quarantined) with {} packet(s) still in flight: {inflight:?}",
                inflight.len()
            );
        }
    }
}

/// Decode a fuzz input into operations and run it.
pub fn drive(data: &[u8]) -> Outcome {
    let mut cursor = Cursor::new(data);
    let mut ops = Vec::new();
    while let Some(op) = cursor.op() {
        ops.push(op);
        if ops.len() >= MAX_OPS {
            break;
        }
    }
    run_ops(&ops)
}
