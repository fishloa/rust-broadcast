//! `ServiceList` over a real capture where one `service_id` is announced by two
//! transport streams, each with its own LCN (independently decoded with TSDuck
//! `tstables`: SDT actual onid 1 / tsid 6 service 0x0301 "Service A", SDT other
//! tsid 7 service 0x0301 "Service B", NIT LCN 101 and 202).

#![cfg(feature = "ts")]

use dvb_si::TableId;
use dvb_si::collect::SectionSetCollector;
use dvb_si::demux::{SiDemux, SiDemuxConfig};
use dvb_si::services::{ServiceList, logical_channel_registry};
use mpeg_ts::ts::TS_PACKET_SIZE;

const SDT_IDS: [u8; 2] = [
    TableId::ServiceDescriptionActual as u8,
    TableId::ServiceDescriptionOther as u8,
];
const NIT_IDS: [u8; 2] = [
    TableId::NetworkInformationActual as u8,
    TableId::NetworkInformationOther as u8,
];
const SHARED_SERVICE_ID: u16 = 0x0301;

fn list_from_fixture() -> ServiceList {
    let bytes = test_fixtures::read("ts/sdt-nit-two-ts-shared-service-id.ts");
    let registry = logical_channel_registry();
    let mut demux = SiDemux::new(SiDemuxConfig::new(core::num::NonZeroUsize::MAX));
    let mut collector = SectionSetCollector::new(TEST_MAX_PARTIAL_KEYS);
    let mut list = ServiceList::new();
    for packet in bytes.chunks_exact(TS_PACKET_SIZE) {
        for event in demux.feed(packet) {
            let Some(complete) = collector
                .push_section_with_pid(Some(event.pid()), event.bytes())
                .ok()
                .flatten()
            else {
                continue;
            };
            if SDT_IDS.contains(&event.table_id()) {
                list.absorb_sdt(&complete.sdt().expect("SDT"));
            } else if NIT_IDS.contains(&event.table_id()) {
                list.absorb_nit(&complete.nit_with_registry(&registry).expect("NIT"));
            }
        }
    }
    list
}

#[test]
fn a_service_id_shared_by_two_transport_streams_stays_two_services_with_their_own_lcn() {
    let rows = list_from_fixture().sorted();
    assert_eq!(rows.len(), 2);
    let a = &rows[0];
    let b = &rows[1];
    assert_eq!(
        (a.key.transport_stream_id, a.key.service_id),
        (6, SHARED_SERVICE_ID)
    );
    assert_eq!(
        (b.key.transport_stream_id, b.key.service_id),
        (7, SHARED_SERVICE_ID)
    );
    assert_eq!(a.service_name.as_deref(), Some("Service A"));
    assert_eq!(b.service_name.as_deref(), Some("Service B"));
    assert_eq!(a.logical_channel_number, Some(101));
    assert_eq!(b.logical_channel_number, Some(202));
}

#[test]
fn without_a_nit_the_services_sort_by_key_and_carry_no_lcn() {
    let bytes = test_fixtures::read("ts/sdt-nit-two-ts-shared-service-id.ts");
    let mut demux = SiDemux::new(SiDemuxConfig::new(core::num::NonZeroUsize::MAX));
    let mut collector = SectionSetCollector::new(TEST_MAX_PARTIAL_KEYS);
    let mut list = ServiceList::new();
    for packet in bytes.chunks_exact(TS_PACKET_SIZE) {
        for event in demux.feed(packet) {
            if !SDT_IDS.contains(&event.table_id()) {
                continue;
            }
            if let Some(complete) = collector
                .push_section_with_pid(Some(event.pid()), event.bytes())
                .ok()
                .flatten()
            {
                list.absorb_sdt(&complete.sdt().expect("SDT"));
            }
        }
    }
    let rows = list.sorted();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|r| r.logical_channel_number.is_none()));
    assert!(rows[0].key < rows[1].key);
}

#[test]
fn section_by_section_absorption_agrees_with_the_complete_table() {
    let bytes = test_fixtures::read("ts/sdt-nit-two-ts-shared-service-id.ts");
    let mut demux = SiDemux::new(SiDemuxConfig::new(core::num::NonZeroUsize::MAX));
    let mut list = ServiceList::new();
    for packet in bytes.chunks_exact(TS_PACKET_SIZE) {
        for event in demux.feed(packet) {
            if let Ok(dvb_si::tables::AnyTableSection::SdtSection(sdt)) = event.table_section() {
                list.absorb_sdt_section(&sdt);
            }
        }
    }
    let rows = list.sorted();
    let names: Vec<_> = rows.iter().map(|r| r.service_name.as_deref()).collect();
    assert_eq!(names, [Some("Service A"), Some("Service B")]);
}

#[test]
fn feed_section_builds_the_same_list_as_the_explicit_absorb_calls() {
    let expected = list_from_fixture().sorted();
    let bytes = test_fixtures::read("ts/sdt-nit-two-ts-shared-service-id.ts");
    let registry = logical_channel_registry();
    let mut demux = SiDemux::new(SiDemuxConfig::new(core::num::NonZeroUsize::MAX));
    let mut collector = SectionSetCollector::new(TEST_MAX_PARTIAL_KEYS);
    let mut list = ServiceList::new();
    let (mut sdt, mut nit) = (0, 0);
    for packet in bytes.chunks_exact(TS_PACKET_SIZE) {
        for event in demux.feed(packet) {
            match list.feed_section(&mut collector, &registry, event.pid(), event.bytes()) {
                dvb_si::services::Absorbed::Sdt => sdt += 1,
                dvb_si::services::Absorbed::Nit => nit += 1,
                _ => {}
            }
        }
    }
    assert!(sdt >= 2 && nit >= 1, "sdt {sdt} nit {nit}");
    assert_eq!(list.sorted(), expected);
}

const TEST_MAX_PARTIAL_KEYS: core::num::NonZeroUsize = core::num::NonZeroUsize::MIN.saturating_add(255);

fn sdt_other_section(tsid: u16, onid: u16, service_id: u16) -> Vec<u8> {
    let mut payload = onid.to_be_bytes().to_vec();
    payload.push(0xFF);
    payload.extend_from_slice(&service_id.to_be_bytes());
    payload.extend_from_slice(&[0xFD, 0x80, 0x00]);
    test_fixtures::psi::long_section(
        TableId::ServiceDescriptionOther as u8,
        tsid,
        3,
        0,
        &payload,
    )
}

/// R11-d (#4711): an SDT sub_table is told apart by `transport_stream_id`
/// and `original_network_id` (EN 300 468 §5.2.3); two networks announcing one
/// `transport_stream_id` at one version are two sub_tables.
#[test]
fn two_networks_sharing_a_transport_stream_id_keep_their_own_services() {
    let mut collector = SectionSetCollector::new(TEST_MAX_PARTIAL_KEYS);
    let registry = logical_channel_registry();
    let mut list = ServiceList::new();
    let sdt_pid = mpeg_ts::pid::well_known::SDT_BAT;
    for (onid, service_id) in [(1u16, 0x0101u16), (2, 0x0202)] {
        let section = sdt_other_section(1000, onid, service_id);
        let absorbed = list.feed_section(&mut collector, &registry, sdt_pid, &section);
        assert_eq!(absorbed, dvb_si::services::Absorbed::Sdt, "onid {onid}");
    }
    let rows = list.sorted();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].key.original_network_id, 1);
    assert_eq!(rows[1].key.original_network_id, 2);
}
