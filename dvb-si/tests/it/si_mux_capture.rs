//! `SiMux` and `SectionSetCollector` over a real capture whose present/following
//! EIT carries several services on PID 0x12: every service's section is
//! scheduled, emitted, demultiplexed and collected (R11-c/d, #4711).
#![cfg(feature = "ts")]

use std::collections::BTreeMap;
use std::time::Duration;

use dvb_si::collect::SectionSetCollector;
use dvb_si::demux::{SiDemux, SiDemuxConfig};
use dvb_si::mux::{EIT_PF_ACTUAL_MAX_INTERVAL, SectionKey, SiMux, SiMuxLimits};
use dvb_si::sub_table::SubTableId;
use mpeg_ts::pid::Pid;
use mpeg_ts::section::Section;
use mpeg_ts::ts::TS_PACKET_SIZE;

const EIT_PID: Pid = Pid::from_const(0x0012);
const FIRST_PF: u8 = 0x4E;
const LAST_PF: u8 = 0x4F;
const FIXTURE: &str = "ts/tnt-5w-12732v-isi6-10s.ts";
const MAX_PARTIAL_KEYS: core::num::NonZeroUsize = core::num::NonZeroUsize::MIN.saturating_add(1023);

fn pf_sections() -> BTreeMap<SectionKey, Vec<u8>> {
    use broadcast_core::Parse;
    let data = test_fixtures::read(FIXTURE);
    let mut demux = SiDemux::new(
        SiDemuxConfig::for_profile(broadcast_core::Profile::Headend)
            .with_gate_capacity(core::num::NonZeroUsize::MAX),
    );
    let mut latest = BTreeMap::new();
    for packet in data.chunks_exact(TS_PACKET_SIZE) {
        for event in demux.feed(packet) {
            if event.pid() != EIT_PID || !(FIRST_PF..=LAST_PF).contains(&event.table_id()) {
                continue;
            }
            let section = Section::parse(event.bytes()).expect("a CRC-checked section");
            let key = SectionKey::new(EIT_PID, section.table_id, section.section_number)
                .in_sub_table(SubTableId::of_section(&section));
            latest.insert(key, event.bytes().to_vec());
        }
    }
    latest
}

#[test]
fn every_services_present_following_survives_mux_demux_and_collect() {
    let input = pf_sections();
    let services: std::collections::BTreeSet<u16> = input
        .keys()
        .filter_map(|k| k.sub_table.map(|s| s.table_id_extension))
        .collect();
    assert!(services.len() >= 5, "the capture carries several services");

    let mut mux = SiMux::new(
        SiMuxLimits::for_profile(broadcast_core::Profile::Headend)
            .with_max_rejected(core::num::NonZeroUsize::MIN),
    );
    for section in input.values() {
        mux.upsert(EIT_PID, section.clone(), EIT_PF_ACTUAL_MAX_INTERVAL)
            .expect("scheduled");
    }
    assert_eq!(mux.keys().count(), input.len());

    let mut packets = Vec::new();
    mux.poll_into(broadcast_core::stage::Instant::ZERO, &mut packets);
    mux.poll_into(
        broadcast_core::stage::Instant::after_epoch(Duration::from_secs(60)),
        &mut packets,
    );
    let mut demux = SiDemux::new(
        SiDemuxConfig::for_profile(broadcast_core::Profile::Headend)
            .with_gate_capacity(core::num::NonZeroUsize::MAX),
    );
    let mut collector = SectionSetCollector::new(MAX_PARTIAL_KEYS);
    let mut round_trip = BTreeMap::new();
    let mut complete_sets = 0usize;
    for packet in &packets {
        for event in demux.feed(packet) {
            if event.pid() != EIT_PID {
                continue;
            }
            use broadcast_core::Parse;
            let section = Section::parse(event.bytes()).expect("section");
            let key = SectionKey::new(EIT_PID, section.table_id, section.section_number)
                .in_sub_table(SubTableId::of_section(&section));
            round_trip.insert(key, event.bytes().to_vec());
            if collector
                .push_section_with_pid(Some(EIT_PID), event.bytes())
                .expect("collect")
                .is_some()
            {
                complete_sets += 1;
            }
        }
    }
    assert_eq!(round_trip, input);
    let mut groups: BTreeMap<(u8, SubTableId), (usize, u8)> = BTreeMap::new();
    for (key, bytes) in &input {
        use broadcast_core::Parse;
        let section = Section::parse(bytes).expect("section");
        let group = groups
            .entry((key.table_id, key.sub_table.expect("long form")))
            .or_insert((0, section.last_section_number));
        group.0 += 1;
    }
    let expected = groups
        .values()
        .filter(|(held, last)| *held == usize::from(*last) + 1)
        .count();
    assert!(expected >= 1);
    assert_eq!(complete_sets, expected);
}
