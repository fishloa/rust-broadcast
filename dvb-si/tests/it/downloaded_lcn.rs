//! Real-capture LCN capture test — exercises PDS-scoped logical_channel
//! descriptor decoding against the French TNT mux (issue #218).
//!
//! Keyed on `private/fixtures/ts/france-tnt-uhf32-si-audio.ts` (non-video packets of the whole capture). Uses `SectionSetCollector` to
//! gather the complete NIT, then walks the transport-stream loop with a
//! PDS-scoped registry (`PDS_EACEM`, `PDS_NORDIG`). When a transport stream
//! carries a logical_channel descriptor (tag 0x83) under a recognised PDS, the
//! test asserts typed `LogicalChannel` variants. The capture is fixed, so the
//! observed counts are pinned: a parser regression that finds nothing fails
//! rather than passing vacuously.
//!
//! When the capture is absent, the test **skips loudly** (private/ not checked out) so the suite passes
//! without the private fixtures repo.
#![cfg(feature = "ts")]

use mpeg_ts::pid::Pid;
use std::fs;

use dvb_si::collect::SectionSetCollector;
use dvb_si::demux::{SiDemux, SiDemuxConfig};
use dvb_si::descriptors::{AnyDescriptor, DescriptorRegistry, PDS_EACEM, PDS_NORDIG};
use mpeg_ts::ts::TS_PACKET_SIZE;

const CAPTURE: &str = "france-tnt-uhf32-si-audio";

#[test]
fn france_tnt_lcn_descriptors_parse() {
    let Some(path) = test_fixtures::require(&format!("ts/{CAPTURE}.ts"), "downloaded_lcn") else {
        return;
    };

    let data = fs::read(&path).expect("read capture");

    let mut registry = DescriptorRegistry::new();
    registry
        .with_logical_channel_for_pds(PDS_EACEM)
        .with_logical_channel_for_pds(PDS_NORDIG);

    let mut demux = SiDemux::new(
        SiDemuxConfig::for_profile(broadcast_core::Profile::Headend)
            .with_gate_capacity(core::num::NonZeroUsize::MAX),
    );
    let mut collector = SectionSetCollector::new(TEST_MAX_PARTIAL_KEYS);

    let mut nit_sets = 0usize;
    let mut ts_entries = 0usize;
    let mut lcn_entries = 0usize;
    let mut lcn_channel_count = 0usize;

    for chunk in data.chunks(TS_PACKET_SIZE) {
        if chunk.len() != TS_PACKET_SIZE || chunk[0] != 0x47 {
            continue;
        }
        for ev in demux.feed(chunk) {
            // collector.push_section_with_pid returns Some if the set just completed.
            let pid = Some(u16::from(ev.pid()));
            let complete =
                match collector.push_section_with_pid(pid.map(Pid::from_const), ev.bytes()) {
                    Ok(Some(set)) => set,
                    _ => continue,
                };

            // Try NIT decode.  SDT/BAT also arrive here; only NIT is interesting.
            let Ok(nit) = complete.nit_with_registry(&registry) else {
                continue;
            };
            nit_sets += 1;

            for ts in &nit.transport_streams {
                ts_entries += 1;
                for desc in ts.descriptors.descriptors() {
                    let Ok(desc) = desc else {
                        continue;
                    };
                    if matches!(desc, AnyDescriptor::LogicalChannel(_)) {
                        lcn_entries += 1;
                        if let AnyDescriptor::LogicalChannel(lc) = desc {
                            lcn_channel_count += lc.entries.len();
                        }
                    }
                }
            }
        }
    }

    eprintln!(
        "downloaded_lcn: {CAPTURE} — {nit_sets} NIT sets, \
         {ts_entries} TS entries, \
         {lcn_entries} logical_channel descriptors ({lcn_channel_count} entries), \
         {} bytes",
        data.len()
    );

    assert_eq!(nit_sets, 1, "{CAPTURE}: NIT sets");
    assert_eq!(ts_entries, 7, "{CAPTURE}: transport stream entries");
    assert_eq!(lcn_entries, 7, "{CAPTURE}: logical_channel descriptors");
    assert_eq!(lcn_channel_count, 59, "{CAPTURE}: logical_channel entries");
}

const TEST_MAX_PARTIAL_KEYS: core::num::NonZeroUsize =
    core::num::NonZeroUsize::MIN.saturating_add(255);
