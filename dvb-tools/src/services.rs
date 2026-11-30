//! `dvb-tools services <file.ts>` — SDT service tree with LCNs.
//!
//! Drives `SiDemux` over an aligned 188-byte `.ts` capture, feeds SDT/NIT
//! sections into a `SectionSetCollector` keyed by PID, and prints one line
//! per service sorted by LCN (services without an LCN sort last, by
//! service_id).
//!
//! A `service_id` is only unique within one transport stream's namespace,
//! identified by `(original_network_id, transport_stream_id)` (ETSI EN 300
//! 468 §5.2.2/§5.2.3 — SDT-actual, SDT-other, and every transport-stream
//! entry in a NIT can each carry a service with the same numeric
//! `service_id` belonging to a different TS). Every table row is therefore
//! keyed by `(original_network_id, transport_stream_id, service_id)`, never
//! `service_id` alone.
//!
//! Empty streams (no SDT seen) are not an error — note to stderr and exit
//! successfully.
use mpeg_ts::pid::Pid;
use std::process::ExitCode;

use dvb_si::TableId;
use dvb_si::collect::SectionSetCollector;
use dvb_si::demux::{SiDemux, SiDemuxConfig};
use dvb_si::services::{ServiceInfo, ServiceList, logical_channel_registry};

use crate::util::PacketReader;

/// `table_id`s carrying a Service Description Table (actual + other transport).
const SDT_TABLE_IDS: [u8; 2] = [
    TableId::ServiceDescriptionActual as u8,
    TableId::ServiceDescriptionOther as u8,
];
/// `table_id`s carrying a Network Information Table (actual + other network).
const NIT_TABLE_IDS: [u8; 2] = [
    TableId::NetworkInformationActual as u8,
    TableId::NetworkInformationOther as u8,
];

/// Push one demux event into the collector. Errors (CRC, short-form) are
/// silently dropped — we only want valid long-form SDT/NIT sections.
fn collect_event(
    collector: &mut SectionSetCollector,
    pid: Pid,
    bytes: &[u8],
) -> Option<dvb_si::collect::CompleteSectionSet> {
    collector
        .push_section_with_pid(Some(pid), bytes)
        .ok()
        .flatten()
}

/// Render one service line for stdout.
fn print_row(row: &ServiceInfo) {
    let lcn_str = match row.logical_channel_number {
        Some(n) => format!("{n:>4}"),
        None => "   -".to_string(),
    };
    let type_name = row.service_type.map_or("reserved/unknown", |t| t.name());
    let name = row
        .service_name
        .as_deref()
        .unwrap_or("(no service descriptor)");
    println!(
        "LCN {lcn_str}  onid=0x{:04X} tsid=0x{:04X} service=0x{:04X}  {type_name:<32}  \"{name}\"  running={}",
        row.key.original_network_id,
        row.key.transport_stream_id,
        row.key.service_id,
        row.running_status.name()
    );
}

pub fn run(path: &str) -> ExitCode {
    let mut packets = match PacketReader::open(path, "dvb-tools services") {
        Ok(p) => p,
        Err(code) => return code,
    };

    let mut demux = SiDemux::new(SiDemuxConfig::new(crate::util::SI_GATE_CAPACITY));
    let mut collector = SectionSetCollector::new();
    let mut services = ServiceList::new();
    let lcn_registry = logical_channel_registry();
    let mut sdt_seen = 0u32;
    let mut nit_seen = 0u32;

    for packet in packets.by_ref() {
        for event in demux.feed(&packet) {
            let table_id = event.table_id();
            let bytes = event.bytes().to_vec();
            // SDT (other/current) — table_id 0x42 / 0x46. NIT — 0x40 / 0x41.
            let pid = event.pid();
            if SDT_TABLE_IDS.contains(&table_id) {
                if let Some(complete) = collect_event(&mut collector, pid, &bytes) {
                    sdt_seen += 1;
                    if let Ok(sdt) = complete.sdt() {
                        services.absorb_sdt(&sdt);
                    }
                }
            } else if NIT_TABLE_IDS.contains(&table_id)
                && let Some(complete) = collect_event(&mut collector, pid, &bytes)
            {
                nit_seen += 1;
                if let Ok(nit) = complete.nit_with_registry(&lcn_registry) {
                    services.absorb_nit(&nit);
                }
            }
        }
    }

    if let Err(code) = packets.finish() {
        return code;
    }

    if sdt_seen == 0 {
        eprintln!("dvb-tools services: no SDT seen (stream is empty or has no SDT)");
        return ExitCode::SUCCESS;
    }

    let rows = services.sorted();
    let with_lcn = rows
        .iter()
        .filter(|row| row.logical_channel_number.is_some())
        .count();
    for row in &rows {
        print_row(row);
    }
    eprintln!(
        "-- services={} with_lcn={} sdt_collected={} nit_collected={}",
        services.len(),
        with_lcn,
        sdt_seen,
        nit_seen
    );
    ExitCode::SUCCESS
}
