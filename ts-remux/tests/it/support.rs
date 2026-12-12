//! Shared drivers and analysis for the integration tests.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use broadcast_core::Parse;
use broadcast_core::damage::Damage;
use broadcast_core::stage::{Instant, Stage};
use dvb_si::demux::{SiDemux, SiDemuxConfig};
use dvb_si::tables::cat::CatSection;
use dvb_si::tables::pat::PatSection;
use dvb_si::tables::pmt::PmtSection;
use dvb_si::tables::sdt::SdtSection;
use mpeg_ts::pid::Pid;
use mpeg_ts::ts::{TS_PACKET_SIZE, TsPacket};
use ts_remux::{
    Bitrate, Event, Fed, InputConfig, InputId, Out, Overflow, Pacing, PidAllocator, Remux,
    RemuxConfig, RemuxLimits, Selection,
};

pub const CHUNK_PACKETS: usize = 7;

pub use test_harness::values::nz;
pub fn limits() -> RemuxLimits {
    RemuxLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_queued_packets_per_input(nz(4096))
        .with_max_displacement(Duration::from_millis(200))
        .with_startup_wait(Duration::from_millis(500))
        .with_pre_resolve_packets(4096)
        .with_max_burst_packets(nz(512))
        .with_max_programmes(nz(32))
        .with_si_gate_capacity(nz(4096))
        .with_max_si_queue_packets(nz(4096))
        .with_pcr_max_interval(Duration::from_millis(100))
        .with_max_pending_reports(nz(65_536))
        .with_max_report_keys(256)
}

pub fn config(bitrate: u64) -> RemuxConfig {
    RemuxConfig::new(
        0x0042,
        Bitrate::bps(bitrate).expect("bitrate"),
        Pacing::Free,
        PidAllocator::new(Pid::from_const(0x0100), Pid::from_const(0x1F00)).expect("range"),
        limits(),
    )
}

pub fn input(select: Selection) -> InputConfig {
    InputConfig::new(select, Overflow::Backpressure)
}

pub struct Run {
    pub bytes: Vec<u8>,
    pub damage: Vec<Damage>,
    pub events: Vec<Event>,
}

pub fn drain(r: &mut Remux, run: &mut Run) -> bool {
    let mut any = false;
    while let Some(out) = r.poll() {
        any = true;
        match out {
            Out::Packets { bytes, .. } => {
                assert_eq!(bytes.len() % TS_PACKET_SIZE, 0);
                run.bytes.extend_from_slice(&bytes);
            }
            Out::Damage(d) => run.damage.push(d),
            Out::Event(e) => run.events.push(e),
            other => panic!("unexpected {other:?}"),
        }
    }
    any
}

pub fn run_free(cfg: RemuxConfig, inputs: Vec<(InputId, InputConfig, Vec<u8>)>) -> Run {
    let mut r = Remux::new(cfg).expect("remux");
    let mut data: BTreeMap<InputId, (Vec<u8>, usize)> = BTreeMap::new();
    for (id, c, bytes) in inputs {
        r.add_input(id, c).expect("input");
        data.insert(id, (bytes, 0));
    }
    let mut run = Run {
        bytes: Vec::new(),
        damage: Vec::new(),
        events: Vec::new(),
    };
    let mut idle_rounds = 0;
    loop {
        let want: Vec<InputId> = r.starving().collect();
        let mut progressed = false;
        for id in &want {
            let (bytes, pos) = data.get_mut(id).expect("known");
            if *pos >= bytes.len() {
                r.finish_input(*id);
                progressed = true;
                continue;
            }
            let end = (*pos + CHUNK_PACKETS * TS_PACKET_SIZE).min(bytes.len());
            let end = end - (end - *pos) % TS_PACKET_SIZE;
            if let Err(e) = r.feed(
                Fed {
                    input: *id,
                    bytes: &bytes[*pos..end],
                },
                Instant::ZERO,
            ) {
                panic!(
                    "{e} queued {:?}/{:?} want {want:?} events {:?}",
                    r.queued(InputId::new(0)),
                    r.queued(InputId::new(1)),
                    run.events.iter().rev().take(6).collect::<Vec<_>>()
                );
            }
            *pos = end;
            progressed = true;
        }
        progressed |= drain(&mut r, &mut run);
        if want.is_empty() && !progressed {
            break;
        }
        if !progressed {
            idle_rounds += 1;
            assert!(idle_rounds < 4, "the stage stalled");
        }
    }
    r.finish().expect("finish");
    drain(&mut r, &mut run);
    run
}

pub fn packets(bytes: &[u8]) -> impl Iterator<Item = &[u8; TS_PACKET_SIZE]> {
    bytes
        .chunks_exact(TS_PACKET_SIZE)
        .map(|c| <&[u8; TS_PACKET_SIZE]>::try_from(c).expect("188"))
}

pub fn payloads_by_pid(bytes: &[u8]) -> BTreeMap<u16, Vec<u8>> {
    let mut map: BTreeMap<u16, Vec<u8>> = BTreeMap::new();
    for pkt in packets(bytes) {
        let ts = TsPacket::parse(pkt).expect("packet");
        if let Some(payload) = ts.payload {
            map.entry(ts.header.pid.value())
                .or_default()
                .extend_from_slice(payload);
        }
    }
    map
}

pub fn pids(bytes: &[u8]) -> BTreeSet<u16> {
    packets(bytes)
        .map(|p| TsPacket::parse(p).expect("packet").header.pid.value())
        .collect()
}

pub struct Si {
    pub pat: Vec<(u16, u16)>,
    pub pmts: BTreeMap<u16, (u16, Vec<(u8, u16)>)>,
    pub sdt_services: Vec<u16>,
    pub tsid: u16,
    pub cat_pids: Vec<u16>,
}

pub fn read_si(bytes: &[u8]) -> Si {
    let mut demux = SiDemux::new(
        SiDemuxConfig::for_profile(broadcast_core::Profile::Headend).with_gate_capacity(nz(4096)),
    );
    let mut si = Si {
        pat: Vec::new(),
        pmts: BTreeMap::new(),
        sdt_services: Vec::new(),
        tsid: 0,
        cat_pids: Vec::new(),
    };
    for pkt in packets(bytes) {
        for ev in demux.feed(pkt) {
            let bytes = ev.bytes().as_ref();
            match ev.table_id() {
                0x00 => {
                    let p = PatSection::parse(bytes).expect("pat");
                    si.tsid = p.transport_stream_id;
                    si.pat = p
                        .entries
                        .iter()
                        .map(|e| (e.program_number, e.pid.value()))
                        .collect();
                }
                0x02 => {
                    let p = PmtSection::parse(bytes).expect("pmt");
                    si.pmts.insert(
                        p.program_number,
                        (
                            p.pcr_pid.value(),
                            p.streams
                                .iter()
                                .map(|s| (s.stream_type.to_u8(), s.elementary_pid.value()))
                                .collect(),
                        ),
                    );
                }
                0x42 => {
                    let s = SdtSection::parse(bytes).expect("sdt");
                    si.sdt_services = s.services.iter().map(|x| x.service_id).collect();
                }
                0x01 => {
                    let c = CatSection::parse(bytes).expect("cat");
                    si.cat_pids = c
                        .ca_descriptors()
                        .expect("ca")
                        .iter()
                        .map(|e| e.ca_pid.value())
                        .collect();
                }
                _ => {}
            }
        }
    }
    si
}

pub fn fnv(data: &[u8]) -> u64 {
    data.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
    })
}

pub fn conformance(bytes: &[u8], bitrate: u64) -> BTreeMap<String, u64> {
    use dvb_conformance::{Config, ConformanceMonitor};
    let mut monitor = ConformanceMonitor::with_config(
        Config::for_profile(broadcast_core::Profile::Headend).with_max_tracked_si_keys(nz(4096)),
    );
    for (i, pkt) in packets(bytes).enumerate() {
        let nanos = (i as u128) * 1504 * 1_000_000_000 / u128::from(bitrate);
        monitor.feed(pkt, Duration::from_nanos(nanos as u64));
    }
    monitor
        .indicator_counts()
        .into_iter()
        .map(|c| (c.indicator.to_string(), c.count))
        .collect()
}

pub const MUST_BE_ZERO: &[&str] = &[
    "TS_sync_loss",
    "Sync_byte_error",
    "PAT_error_2",
    "Continuity_count_error",
    "PMT_error_2",
    "PID_error",
    "CRC_error",
    "PCR_repetition_error",
    "PCR_discontinuity_indicator_error",
];

pub fn pcrs(bytes: &[u8]) -> Vec<(usize, u16, u64, bool)> {
    packets(bytes)
        .enumerate()
        .filter_map(|(i, p)| {
            let ts = TsPacket::parse(p).ok()?;
            let af = ts.adaptation_field()?.ok()?;
            let pcr = af.pcr?.to_clock27().ok()?;
            Some((
                i,
                ts.header.pid.value(),
                pcr.ticks(),
                af.discontinuity_indicator,
            ))
        })
        .collect()
}

const PCR_BYTE: u128 = 10;

fn slot_pcr(slot: usize, bitrate: u64) -> u64 {
    let bits = (slot as u128) * 1504 + PCR_BYTE * 8;
    (bits * 27_000_000 / u128::from(bitrate)) as u64
}

pub struct PcrCheck {
    pub per_pid: BTreeMap<u16, usize>,
    pub max_interval_ticks: u64,
}

pub fn check_pcr(bytes: &[u8], bitrate: u64) -> PcrCheck {
    use broadcast_common::clock33::{PCR_WRAP_27MHZ, pcr_forward_distance};
    let mut last: BTreeMap<u16, (usize, u64)> = BTreeMap::new();
    let mut k: BTreeMap<u16, u64> = BTreeMap::new();
    let mut per_pid: BTreeMap<u16, usize> = BTreeMap::new();
    let mut max_interval = 0;
    for (slot, pid, pcr, flagged) in pcrs(bytes) {
        if flagged {
            k.remove(&pid);
            last.remove(&pid);
        }
        let constant = pcr_forward_distance(slot_pcr(slot, bitrate) % PCR_WRAP_27MHZ, pcr);
        assert_eq!(
            *k.entry(pid).or_insert(constant),
            constant,
            "PCR of pid {pid:#x} at slot {slot} is not a function of the slot"
        );
        if let Some((prev_slot, prev_pcr)) = last.get(&pid) {
            let step = pcr_forward_distance(*prev_pcr, pcr);
            assert!(
                step > 0 && step < PCR_WRAP_27MHZ / 2,
                "PCR not monotonic on {pid:#x}"
            );
            let expected = slot_pcr(slot, bitrate) - slot_pcr(*prev_slot, bitrate);
            assert_eq!(step, expected, "pid {pid:#x}");
            max_interval = max_interval.max(step);
        }
        *per_pid.entry(pid).or_default() += 1;
        last.insert(pid, (slot, pcr));
    }
    PcrCheck {
        per_pid,
        max_interval_ticks: max_interval,
    }
}

pub fn assert_clean(bytes: &[u8], bitrate: u64) {
    assert_clean_except(bytes, bitrate, &[]);
}

pub fn assert_clean_except(bytes: &[u8], bitrate: u64, except: &[&str]) {
    let counts = conformance(bytes, bitrate);
    for name in MUST_BE_ZERO.iter().filter(|n| !except.contains(n)) {
        assert_eq!(
            counts.get(*name).copied().unwrap_or(0),
            0,
            "{name}: {counts:?}"
        );
    }
}

pub fn input_pid_payloads(bytes: &[u8]) -> BTreeMap<u16, u64> {
    payloads_by_pid(bytes)
        .into_iter()
        .map(|(p, v)| (p, fnv(&v)))
        .collect()
}

pub fn scrambling_by_pid(bytes: &[u8]) -> BTreeMap<u16, Vec<u8>> {
    let mut map: BTreeMap<u16, Vec<u8>> = BTreeMap::new();
    for pkt in packets(bytes) {
        map.entry(u16::from_be_bytes([pkt[1] & 0x1F, pkt[2]]))
            .or_default()
            .push(pkt[3] >> 6);
    }
    map
}

pub fn cc_by_pid(bytes: &[u8]) -> BTreeMap<u16, Vec<u8>> {
    let mut map: BTreeMap<u16, Vec<u8>> = BTreeMap::new();
    for pkt in packets(bytes) {
        map.entry(u16::from_be_bytes([pkt[1] & 0x1F, pkt[2]]))
            .or_default()
            .push(pkt[3] & 0x0F);
    }
    map
}

pub fn shift_pcrs(bytes: &[u8], target_first: u64) -> Vec<u8> {
    use broadcast_common::clock33::{PCR_WRAP_27MHZ, pcr_forward_distance};
    let mut first: BTreeMap<u16, u64> = BTreeMap::new();
    let mut out = bytes.to_vec();
    for chunk in out.chunks_exact_mut(TS_PACKET_SIZE) {
        let pkt: &mut [u8; TS_PACKET_SIZE] = chunk.try_into().expect("188");
        let Some(af) = TsPacket::parse(pkt)
            .ok()
            .and_then(|t| t.adaptation_field())
            .and_then(Result::ok)
        else {
            continue;
        };
        let Some(pcr) = af.pcr.and_then(|p| p.to_clock27().ok()) else {
            continue;
        };
        let pid = u16::from_be_bytes([pkt[1] & 0x1F, pkt[2]]);
        let origin = *first.entry(pid).or_insert(pcr.ticks());
        let shifted = (pcr_forward_distance(origin, pcr.ticks()) + target_first) % PCR_WRAP_27MHZ;
        mpeg_ts::OwnedTsPacket::set_pcr(pkt, mpeg_ts::Pcr::from_27mhz(shifted).expect("range"))
            .expect("pcr slot");
    }
    out
}

pub fn mapped(run: &Run, input: InputId) -> BTreeMap<u16, u16> {
    run.events
        .iter()
        .filter_map(|e| match e {
            Event::PidMapped { input: i, from, to } if *i == input => {
                Some((from.value(), to.value()))
            }
            _ => None,
        })
        .collect()
}

pub fn assert_es_identity(input_bytes: &[u8], run: &Run, input: InputId) {
    let ins = input_pid_payloads(input_bytes);
    let outs = input_pid_payloads(&run.bytes);
    let sc_in = scrambling_by_pid(input_bytes);
    let sc_out = scrambling_by_pid(&run.bytes);
    let map = mapped(run, input);
    assert!(!map.is_empty());
    for (from, to) in map {
        let Some(h) = ins.get(&from) else { continue };
        assert_eq!(
            Some(h),
            outs.get(&to),
            "payload of input pid {from:#x} -> {to:#x}"
        );
        assert_eq!(
            sc_in.get(&from),
            sc_out.get(&to),
            "scrambling bits of {from:#x} -> {to:#x}"
        );
    }
}

pub struct Lcg(pub u64);

impl Lcg {
    pub fn next(&mut self, bound: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % bound
    }
}

pub fn run_free_random(
    cfg: RemuxConfig,
    inputs: Vec<(InputId, InputConfig, Vec<u8>)>,
    seed: u64,
) -> Run {
    let mut rng = Lcg(seed | 1);
    let mut r = Remux::new(cfg).expect("remux");
    let mut data: BTreeMap<InputId, (Vec<u8>, usize)> = BTreeMap::new();
    for (id, c, bytes) in inputs {
        r.add_input(id, c).expect("input");
        data.insert(id, (bytes, 0));
    }
    let mut run = Run {
        bytes: Vec::new(),
        damage: Vec::new(),
        events: Vec::new(),
    };
    loop {
        let mut want: Vec<InputId> = r.starving().collect();
        if want.is_empty() {
            drain(&mut r, &mut run);
            if r.starving().next().is_none() {
                break;
            }
            continue;
        }
        let pick = want.swap_remove(rng.next(want.len() as u64) as usize);
        let (bytes, pos) = data.get_mut(&pick).expect("known");
        if *pos >= bytes.len() {
            r.finish_input(pick);
        } else {
            let packets = 1 + rng.next(40) as usize;
            let end = (*pos + packets * TS_PACKET_SIZE).min(bytes.len());
            r.feed(
                Fed {
                    input: pick,
                    bytes: &bytes[*pos..end],
                },
                Instant::ZERO,
            )
            .expect("feed");
            *pos = end;
        }
        if rng.next(3) == 0 {
            drain(&mut r, &mut run);
        }
    }
    r.finish().expect("finish");
    drain(&mut r, &mut run);
    run
}

const PCR_TICKS_PER_MS: i64 = (broadcast_common::clock33::PCR_HZ / 1_000) as i64;

/// Rewrites the PCRs of `pid` from its `nth` onward so the step into the `nth` is `step_ms`
/// (signed) and every later step stays as captured.
pub fn with_pcr_step(bytes: &[u8], pid: u16, nth: usize, step_ms: i64) -> Vec<u8> {
    use broadcast_common::clock33::{PCR_WRAP_27MHZ, pcr_signed_distance};
    let mut out = bytes.to_vec();
    let mut seen = 0usize;
    let mut previous = 0u64;
    let mut shift = 0i64;
    for chunk in out.chunks_exact_mut(TS_PACKET_SIZE) {
        let pkt: &mut [u8; TS_PACKET_SIZE] = chunk.try_into().expect("188");
        let Some(pcr) = TsPacket::parse(pkt)
            .ok()
            .filter(|t| t.header.pid.value() == pid)
            .and_then(|t| t.adaptation_field())
            .and_then(Result::ok)
            .and_then(|af| af.pcr)
            .and_then(|p| p.to_clock27().ok())
            .map(|c| c.ticks())
        else {
            continue;
        };
        if seen == nth {
            shift = pcr_signed_distance(previous, pcr) - step_ms * PCR_TICKS_PER_MS;
        }
        if seen >= nth {
            let moved = (pcr as i64 - shift).rem_euclid(PCR_WRAP_27MHZ as i64);
            mpeg_ts::OwnedTsPacket::set_pcr(
                pkt,
                mpeg_ts::Pcr::from_27mhz(moved as u64).expect("range"),
            )
            .expect("pcr slot");
        }
        previous = pcr;
        seen += 1;
    }
    out
}
