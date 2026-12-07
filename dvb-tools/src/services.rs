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
use std::process::ExitCode;

use dvb_si::collect::SectionSetCollector;
use dvb_si::demux::{SiDemux, SiDemuxConfig};
use dvb_si::services::{
    Absorbed, ServiceInfo, ServiceList, ServiceListLimits, logical_channel_registry,
};

use crate::util::PacketReader;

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

/// Section-set keys the SDT collector retains: this tool's chosen bound, kept
/// at the value the library used to impose.
const MAX_PARTIAL_KEYS: core::num::NonZeroUsize = core::num::NonZeroUsize::MIN.saturating_add(255);

/// Services the list keeps: this tool's chosen bound, above any real multiplex.
const MAX_SERVICES: core::num::NonZeroUsize = core::num::NonZeroUsize::MIN.saturating_add(65_535);

pub fn run(path: &str) -> ExitCode {
    let mut packets = match PacketReader::open(path, "dvb-tools services") {
        Ok(p) => p,
        Err(code) => return code,
    };

    let mut demux = SiDemux::new(
        SiDemuxConfig::for_profile(broadcast_core::Profile::Headend)
            .with_gate_capacity(crate::util::SI_GATE_CAPACITY),
    );
    let mut collector = SectionSetCollector::new(MAX_PARTIAL_KEYS);
    let mut services = ServiceList::new(
        ServiceListLimits::for_profile(broadcast_core::Profile::Headend)
            .with_max_services(MAX_SERVICES),
    );
    let lcn_registry = logical_channel_registry();
    let mut sdt_seen = 0u32;
    let mut nit_seen = 0u32;

    for packet in packets.by_ref() {
        for event in demux.feed(&packet) {
            match services.feed_section(&mut collector, &lcn_registry, event.pid(), event.bytes()) {
                Absorbed::Sdt => sdt_seen += 1,
                Absorbed::Nit => nit_seen += 1,
                _ => {}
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
