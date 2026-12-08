//! Build an EPG from the EIT of a real capture and print each service's
//! present and following events.
//!
//! Run with: `cargo run -p dvb-si --example epg_now_next`
//!
//! Every EIT section the demux emits goes to [`EpgStore::feed`], which
//! collects the multi-section tables and keeps one time-ordered event list per
//! service. The SDT, fed alongside, names the services. "Now" is the
//! broadcast's own clock from the TDT; this short capture carries none, so
//! the example falls back to the start of its earliest event (a recorded
//! capture's events lie in the past, so the wall clock would find nothing).

use std::num::NonZeroUsize;

use dvb_si::TableId;
use dvb_si::collect::SectionSetCollector;
use dvb_si::demux::{SiDemux, SiDemuxConfig};
use dvb_si::epg::{EIT_LOGICAL_KEYS_PER_SERVICE, EpgEvent, EpgLimits, EpgStore};
use dvb_si::tables::AnyTableSection;
use mpeg_ts::pid::well_known;
use mpeg_ts::reader::PacketReader;
use mpeg_ts::resync::{LOCK_CONFIRMATIONS, PacketStride, ResyncConfig, Unlocked};

const READ_CHUNK_LEN: NonZeroUsize = NonZeroUsize::MIN.saturating_add((1 << 20) - 1);
const MAX_SERVICES: usize = 256;
const MAX_EVENTS_PER_SERVICE: usize = 1024;
const MAX_PARTIAL_TABLES: NonZeroUsize = NonZeroUsize::MIN.saturating_add(255);
const RESYNC: ResyncConfig = ResyncConfig::standard()
    .with_confirmations(NonZeroUsize::MIN.saturating_add(LOCK_CONFIRMATIONS - 1))
    .with_strides(&PacketStride::ALL)
    .with_unlocked(Unlocked::KeepWindow);

fn describe(event: Option<&EpgEvent>) -> String {
    let Some(event) = event else {
        return "-".to_owned();
    };
    let start = event
        .start_time
        .map_or_else(|| "?".to_owned(), |t| t.to_string());
    let name = event.event_name.as_deref().unwrap_or("(untitled)");
    format!("{start}  {name}")
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = test_fixtures::path("ts/tnt-5w-12732v-isi6-10s.ts");
    let file = std::fs::File::open(&path)?;

    let mut demux = SiDemux::new(
        SiDemuxConfig::for_profile(broadcast_core::Profile::Headend)
            .with_gate_capacity(NonZeroUsize::MAX),
    );
    let mut sdt_collector = SectionSetCollector::new(MAX_PARTIAL_TABLES);
    let mut store = EpgStore::new(
        EpgLimits::for_profile(broadcast_core::Profile::Headend)
            .with_max_services(MAX_SERVICES)
            .with_max_events_per_service(MAX_EVENTS_PER_SERVICE)
            .with_collector_max_logical_keys(MAX_SERVICES * EIT_LOGICAL_KEYS_PER_SERVICE),
    );

    let mut now = None;
    for packet in PacketReader::new(file, READ_CHUNK_LEN, RESYNC) {
        for event in demux.feed(&packet?) {
            if event.pid() == well_known::TDT_TOT {
                if let Ok(AnyTableSection::TdtSection(tdt)) = event.table_section() {
                    now = now.or(tdt.utc_time());
                }
            } else if event.pid() == well_known::EIT {
                if let Err(error) = store.feed(event.bytes()) {
                    println!("EIT section skipped: {error}");
                }
            } else if event.table_id() == TableId::ServiceDescriptionActual as u8
                && let Ok(Some(complete)) =
                    sdt_collector.push_section_with_pid(Some(event.pid()), event.bytes())
            {
                store.feed_sdt(&complete.sdt()?);
            }
        }
    }

    let now = now
        .or_else(|| {
            store
                .services()
                .filter_map(|key| store.events(key))
                .flatten()
                .filter_map(|event| event.start_time)
                .min()
        })
        .ok_or("the capture carries no TDT and no time-stamped event")?;

    println!(
        "{} services, {} events; now = {now}",
        store.service_count(),
        store.event_count()
    );
    let mut keys: Vec<_> = store.services().collect();
    keys.sort();
    for key in keys {
        let (present, following) = store.now_and_next(key, now);
        println!(
            "\nservice {:#06X} {}",
            key.service_id,
            store.service_name(key).unwrap_or("(no SDT name)")
        );
        println!("  now : {}", describe(present));
        println!("  next: {}", describe(following));
    }
    Ok(())
}
