//! Shared drivers and analysis for the integration tests.

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroUsize;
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

pub fn nz(n: usize) -> NonZeroUsize {
    NonZeroUsize::new(n).expect("non-zero")
}

pub fn limits() -> RemuxLimits {
    RemuxLimits {
        max_queued_packets_per_input: nz(4096),
        max_displacement: Duration::from_millis(200),
        startup_wait: Duration::from_millis(500),
        pre_resolve_packets: 4096,
        max_burst_packets: nz(512),
        max_programmes: nz(32),
        si_gate_capacity: nz(4096),
        max_si_queue_packets: nz(4096),
        pcr_max_interval: Duration::from_millis(100),
        max_pending_reports: nz(65_536),
    }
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
            r.feed(
                Fed {
                    input: *id,
                    bytes: &bytes[*pos..end],
                },
                Instant::ZERO,
            )
            .expect("feed");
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
    let mut demux = SiDemux::new(SiDemuxConfig::new(nz(4096)));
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
    let mut monitor = ConformanceMonitor::with_config(Config::new(nz(4096)));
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

pub fn pcrs(bytes: &[u8]) -> Vec<(usize, u16, u64)> {
    packets(bytes)
        .enumerate()
        .filter_map(|(i, p)| {
            let ts = TsPacket::parse(p).ok()?;
            let af = ts.adaptation_field()?.ok()?;
            let pcr = af.pcr?.to_clock27().ok()?;
            Some((i, ts.header.pid.value(), pcr.ticks()))
        })
        .collect()
}
