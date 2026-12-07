//! `dvb-tools epg <file.ts> [--json]` — EPG schedule via [`EpgStore`].
//!
//! Constructs an `EpgStore`, drives `SiDemux` over the file, and feeds every
//! section into the store. The store is given every section's bytes (with PID
//! context for disambiguation); it ignores non-EIT sections internally and
//! accepts SDT sections too — service names are derived from the SDT
//! descriptor loop.
//!
//! With `--json`, the store is pretty-printed via serde. Without, a text view:
//! one block per service with one indented line per event.
use std::process::ExitCode;

use dvb_si::collect::SectionSetCollector;
use dvb_si::demux::{SiDemux, SiDemuxConfig};
use dvb_si::epg::EpgStore;

use crate::util::PacketReader;

/// Seconds in one hour, for the `HhMMmSSs` duration rendering.
const SECONDS_PER_HOUR: u64 = 3_600;

/// Seconds in one minute, for the `HhMMmSSs` duration rendering.
const SECONDS_PER_MINUTE: u64 = 60;

/// Section-set keys the SDT collector retains: this tool's chosen bound, kept
/// at the value the library used to impose.
const MAX_PARTIAL_KEYS: core::num::NonZeroUsize = core::num::NonZeroUsize::MIN.saturating_add(255);

/// Limits of the EPG store: this tool's chosen bounds, kept at the values the
/// library used to impose.
const EPG_LIMITS: dvb_si::epg::EpgLimits =
    dvb_si::epg::EpgLimits::for_profile(broadcast_core::Profile::Headend)
        .with_max_services(1024)
        .with_max_events_per_service(8192)
        .with_collector_max_logical_keys(1024 * dvb_si::epg::EIT_LOGICAL_KEYS_PER_SERVICE);

pub fn run(path: &str, json: bool) -> ExitCode {
    let mut packets = match PacketReader::open(path, "dvb-tools epg") {
        Ok(p) => p,
        Err(code) => return code,
    };

    let mut demux = SiDemux::new(
        SiDemuxConfig::for_profile(broadcast_core::Profile::Headend)
            .with_gate_capacity(crate::util::SI_GATE_CAPACITY),
    );
    let mut store = EpgStore::new(EPG_LIMITS);
    // `EpgStore::feed_with_pid` ingests EIT only; SDT must be reassembled
    // separately and handed to `feed_sdt` to attach service names.
    let mut sdt_collector = SectionSetCollector::new(MAX_PARTIAL_KEYS);
    for packet in packets.by_ref() {
        for event in demux.feed(&packet) {
            let pid = event.pid();
            let bytes: &[u8] = event.bytes();
            // EIT → schedule (ignore errors so a malformed/short-form section
            // can't abort the run; non-EIT completes are simply dropped here).
            let _ = store.feed_with_pid(Some(pid), bytes);
            store.feed_sdt_section(&mut sdt_collector, pid, bytes);
        }
    }

    if let Err(code) = packets.finish() {
        return code;
    }

    if json {
        match serde_json::to_string_pretty(&store) {
            Ok(s) => println!("{s}"),
            Err(e) => eprintln!("dvb-tools epg: serialize: {e}"),
        }
    } else {
        for key in store.services() {
            let label = store
                .service_name(key)
                .map(str::to_string)
                .unwrap_or_else(|| {
                    format!(
                        "(no name) orig={} ts={} svc={}",
                        key.original_network_id, key.transport_stream_id, key.service_id
                    )
                });
            println!("service 0x{0:04X}  {label}", key.service_id);
            match store.events(key) {
                Some(events) => {
                    for evt in events {
                        let start = evt
                            .start_time
                            .map(|t| t.to_string())
                            .unwrap_or_else(|| "?".to_string());
                        let duration = evt
                            .duration
                            .map(|d| {
                                format!(
                                    "{}h{:02}m{:02}s",
                                    d.as_secs() / SECONDS_PER_HOUR,
                                    (d.as_secs() / SECONDS_PER_MINUTE) % SECONDS_PER_MINUTE,
                                    d.as_secs() % SECONDS_PER_MINUTE
                                )
                            })
                            .unwrap_or_else(|| "?".to_string());
                        let name = evt.event_name.as_deref().unwrap_or("?");
                        println!(
                            "    event_id=0x{0:04X}  start={start}  duration={duration}  \"{name}\"",
                            evt.event_id
                        );
                    }
                }
                None => println!("    (no events)"),
            }
        }
    }

    eprintln!(
        "-- services={} events={}",
        store.service_count(),
        store.event_count()
    );
    ExitCode::SUCCESS
}
