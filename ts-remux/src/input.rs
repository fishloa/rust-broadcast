//! Per-input state: what the input's PSI said, where its PIDs go, and its queue of rewritten
//! packets waiting for a slot.

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::vec::Vec;
use core::num::NonZeroUsize;

use dvb_si::collect::SectionSetCollector;
use dvb_si::demux::{SiDemux, SiDemuxConfig};
use dvb_si::tables::pat::PatSection;
use mpeg_ts::pcr::PcrDiscDetector;
use mpeg_ts::pid::Pid;
use mpeg_ts::ts::TS_PACKET_SIZE;

use crate::config::{InputConfig, InputId};
use crate::timeline::Timeline;

#[derive(Clone, Copy, Debug)]
pub(crate) struct PcrMeta {
    pub(crate) value: u64,
}

#[derive(Clone, Debug)]
pub(crate) struct Queued {
    pub(crate) idx: u64,
    pub(crate) pkt: [u8; TS_PACKET_SIZE],
    pub(crate) ideal: Option<u64>,
    pub(crate) pcr: Option<PcrMeta>,
    pub(crate) reset: bool,
    pub(crate) in_pid: Pid,
}

#[derive(Debug, Default)]
pub(crate) struct CcState {
    last_out: Option<u8>,
    offset: u8,
    seam: bool,
}

const CC_MODULUS: u8 = 16;

impl CcState {
    pub(crate) fn mark_seam(&mut self) {
        self.seam = true;
    }

    pub(crate) fn apply(&mut self, cc_in: u8, has_payload: bool) -> u8 {
        if self.seam {
            if let Some(last) = self.last_out {
                let next = (last + u8::from(has_payload)) % CC_MODULUS;
                self.offset = (next + CC_MODULUS - cc_in % CC_MODULUS) % CC_MODULUS;
            }
            self.seam = false;
        }
        let out = (cc_in + self.offset) % CC_MODULUS;
        self.last_out = Some(out);
        out
    }
}

pub(crate) struct Input {
    pub(crate) id: InputId,
    pub(crate) cfg: InputConfig,
    pub(crate) demux: SiDemux,
    pub(crate) gate: NonZeroUsize,
    profile: broadcast_core::Profile,
    pub(crate) max_report_keys: usize,
    pub(crate) pat: BTreeMap<u8, PatSection>,
    pub(crate) pat_collector: SectionSetCollector,
    pub(crate) programmes: BTreeMap<u16, Pid>,
    pub(crate) network_pid: Option<Pid>,
    pub(crate) pmts: BTreeMap<u16, Vec<u8>>,
    pub(crate) cat: Vec<Vec<u8>>,
    pub(crate) cat_collector: SectionSetCollector,
    pub(crate) sdt: BTreeMap<u8, Vec<u8>>,
    pub(crate) routes: BTreeMap<Pid, Pid>,
    pub(crate) pcr_pids: BTreeSet<Pid>,
    pub(crate) master: Option<Pid>,
    pub(crate) queue: VecDeque<Queued>,
    pub(crate) pending: VecDeque<(u64, [u8; TS_PACKET_SIZE])>,
    pub(crate) timeline: Timeline,
    pub(crate) cc: BTreeMap<Pid, CcState>,
    pub(crate) detector: PcrDiscDetector,
    pub(crate) reported: BTreeSet<(u16, u8)>,
    pub(crate) unrouted: BTreeSet<Pid>,
    pub(crate) index: u64,
    pub(crate) finished: bool,
    pub(crate) overloaded: bool,
    pub(crate) disconnect: bool,
}

fn demux_for(gate: NonZeroUsize, profile: broadcast_core::Profile) -> SiDemux {
    SiDemux::new(
        SiDemuxConfig::for_profile(profile)
            .with_gate_capacity(gate)
            .with_follow_pat(true)
            .with_dvb_si_pids(true)
            .with_emit_repeats(true),
    )
}

impl Input {
    pub(crate) fn new(
        id: InputId,
        cfg: InputConfig,
        gate: NonZeroUsize,
        profile: broadcast_core::Profile,
        pcr_limit: core::time::Duration,
        max_report_keys: usize,
    ) -> Self {
        Self {
            id,
            cfg,
            demux: demux_for(gate, profile),
            gate,
            profile,
            pat: BTreeMap::new(),
            pat_collector: SectionSetCollector::new(gate),
            programmes: BTreeMap::new(),
            network_pid: None,
            pmts: BTreeMap::new(),
            cat: Vec::new(),
            cat_collector: SectionSetCollector::new(gate),
            sdt: BTreeMap::new(),
            routes: BTreeMap::new(),
            pcr_pids: BTreeSet::new(),
            master: None,
            queue: VecDeque::new(),
            pending: VecDeque::new(),
            timeline: Timeline::default(),
            cc: BTreeMap::new(),
            detector: PcrDiscDetector::new(pcr_limit),
            max_report_keys,
            reported: BTreeSet::new(),
            unrouted: BTreeSet::new(),
            index: 0,
            finished: false,
            overloaded: false,
            disconnect: false,
        }
    }

    pub(crate) fn restart(&mut self) {
        self.demux = demux_for(self.gate, self.profile);
        self.pat.clear();
        self.pat_collector = SectionSetCollector::new(self.gate);
        self.cat.clear();
        self.cat_collector = SectionSetCollector::new(self.gate);
        self.pending.clear();
        self.timeline.restart(&self.pcr_pids);
        for state in self.cc.values_mut() {
            state.mark_seam();
        }
    }

    pub(crate) fn report_once(&mut self, pid: u16, table_id: u8) -> bool {
        self.reported.len() < self.max_report_keys && self.reported.insert((pid, table_id))
    }

    pub(crate) fn override_for(&self, pid: Pid) -> Option<Pid> {
        self.cfg
            .pid_overrides
            .iter()
            .find(|(from, _)| *from == pid)
            .map(|(_, to)| *to)
    }

    pub(crate) fn resolved(&self) -> bool {
        !self.programmes.is_empty()
            && self
                .programmes
                .keys()
                .filter(|n| self.cfg.select.takes(**n))
                .all(|n| self.pmts.contains_key(n))
    }

    /// Whether a free-paced output at `next_tick` must wait for this input: every packet that
    /// could still be due at that tick, and every table change that applies at it, has reached the
    /// queue once the input's last PCR lies beyond the tick.
    pub(crate) fn needs_data(&self, next_tick: u64) -> bool {
        if self.finished {
            return false;
        }
        match (self.master, self.timeline.frontier()) {
            (_, None) => true,
            (None, Some(_)) => false,
            (Some(_), Some(frontier)) => frontier <= next_tick,
        }
    }

    pub(crate) fn is_pmt_pid(&self, pid: Pid) -> bool {
        self.programmes.values().any(|p| *p == pid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Overflow, Selection};

    #[test]
    fn report_once_stops_at_the_callers_key_bound() {
        let gate = NonZeroUsize::new(16).expect("non-zero");
        let mut input = Input::new(
            InputId::new(0),
            InputConfig::new(Selection::All, Overflow::Backpressure),
            gate,
            broadcast_core::Profile::Headend,
            core::time::Duration::from_secs(1),
            2,
        );
        assert!(input.report_once(0x100, 0x42));
        assert!(!input.report_once(0x100, 0x42), "a key is reported once");
        assert!(input.report_once(0x101, 0x42));
        assert!(
            !input.report_once(0x102, 0x42),
            "the third key is past the bound of 2"
        );
    }
}
