//! Build a channel list from a real capture: SDT entries joined with the NIT's
//! logical channel numbers.
//!
//! Run with: `cargo run -p dvb-si --example service_list`
//!
//! The capture announces the same `service_id` in two transport streams, each
//! with its own LCN. [`ServiceList`] keys every service by
//! (`original_network_id`, `transport_stream_id`, `service_id`), so both stay
//! separate. [`SectionSetCollector`] waits for every section of a table before
//! the list sees it, and [`logical_channel_registry`] opts in to the private
//! logical channel descriptor inside the NIT.

use std::num::NonZeroUsize;

use dvb_si::collect::SectionSetCollector;
use dvb_si::demux::{SiDemux, SiDemuxConfig};
use dvb_si::services::{Absorbed, ServiceList, ServiceListLimits, logical_channel_registry};
use mpeg_ts::reader::PacketReader;
use mpeg_ts::resync::{LOCK_CONFIRMATIONS, PacketStride, ResyncConfig, Unlocked};

const READ_CHUNK_LEN: NonZeroUsize = NonZeroUsize::MIN.saturating_add((1 << 20) - 1);
const MAX_SERVICES: NonZeroUsize = NonZeroUsize::MIN.saturating_add(1023);
const MAX_PARTIAL_TABLES: NonZeroUsize = NonZeroUsize::MIN.saturating_add(255);
const RESYNC: ResyncConfig = ResyncConfig::standard()
    .with_confirmations(NonZeroUsize::MIN.saturating_add(LOCK_CONFIRMATIONS - 1))
    .with_strides(&PacketStride::ALL)
    .with_unlocked(Unlocked::KeepWindow);

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = test_fixtures::path("ts/sdt-nit-two-ts-shared-service-id.ts");
    let file = std::fs::File::open(&path)?;

    let registry = logical_channel_registry();
    let mut demux = SiDemux::new(
        SiDemuxConfig::for_profile(broadcast_core::Profile::Headend)
            .with_gate_capacity(NonZeroUsize::MAX),
    );
    let mut collector = SectionSetCollector::new(MAX_PARTIAL_TABLES);
    let mut list = ServiceList::new(
        ServiceListLimits::for_profile(broadcast_core::Profile::Headend)
            .with_max_services(MAX_SERVICES),
    );

    for packet in PacketReader::new(file, READ_CHUNK_LEN, RESYNC) {
        for event in demux.feed(&packet?) {
            let absorbed = list.feed_section(&mut collector, &registry, event.pid(), event.bytes());
            if absorbed != Absorbed::Nothing {
                println!("complete {absorbed} on PID {}", event.pid());
            }
        }
    }

    println!("\n{} services:", list.len());
    for service in list.sorted() {
        let lcn = service
            .logical_channel_number
            .map_or_else(|| "-".to_owned(), |n| n.to_string());
        println!(
            "  LCN {lcn:>4}  onid {:#06X} tsid {:#06X} sid {:#06X}  {}",
            service.key.original_network_id,
            service.key.transport_stream_id,
            service.key.service_id,
            service.service_name.as_deref().unwrap_or("(unnamed)"),
        );
    }
    Ok(())
}
