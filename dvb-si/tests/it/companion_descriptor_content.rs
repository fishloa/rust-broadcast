//! Descriptor contents defined by a companion standard, checked against the
//! real captures that carry them: the typed reading, and a byte-exact rebuild
//! from the typed value.

#![cfg(feature = "ts")]

use broadcast_core::{Parse, Serialize};
use dvb_si::demux::{SiDemux, SiDemuxConfig};
use dvb_si::descriptors::data_broadcast::{
    DataBroadcastDescriptor, DatagramAlignment, MacAddressRange, MultiprotocolEncapsulationInfo,
    Selector,
};
use dvb_si::descriptors::data_broadcast_id::{
    AutostartApplicationType, DATA_BROADCAST_ID_HBBTV, DATA_BROADCAST_ID_INT,
    DATA_BROADCAST_ID_MHP_OBJECT_CAROUSEL, DATA_BROADCAST_ID_MPE, DATA_BROADCAST_ID_SSU,
    DataBroadcastIdDescriptor, IdSelector, IntSubTable, IpMacNotificationInfo,
};
use dvb_si::descriptors::linkage::{
    IpMacLinkage, LinkageData, LinkageDescriptor, LinkageType, SsuLinkage,
};
use dvb_si::descriptors::muxcode::{
    MuxCodeSlot, MuxCodeSubstructure, MuxCodeTable, MuxCodeTableEntry, MuxcodeDescriptor,
};
use dvb_si::tables::AnyTableSection;
use dvb_si::tables::ait::ApplicationType;
use dvb_si::tables::int::IntActionType;
use mpeg_ts::ts::{TS_PACKET_SIZE, TsPacket};
use std::collections::BTreeSet;

const WHO: &str = "companion_descriptor_content";

/// Every distinct descriptor with `tag` in the PMT, NIT, BAT and SDT sections
/// of a capture, as carried. A file without a PAT is read on the PID of its
/// first packet.
fn descriptors_of(rel: &str, tag: u8) -> Option<BTreeSet<Vec<u8>>> {
    let bytes = test_fixtures::require_bytes(rel, WHO)?;
    let first = TsPacket::parse(&bytes[..TS_PACKET_SIZE]).unwrap();
    let mut demux = SiDemux::new(
        SiDemuxConfig::for_profile(broadcast_core::Profile::Headend)
            .with_gate_capacity(core::num::NonZeroUsize::MAX)
            .with_pid(first.header.pid),
    );
    let mut found = BTreeSet::new();
    let mut take = |raw: &[u8]| {
        let mut rest = raw;
        while let [t, len, ..] = *rest {
            let end = 2 + usize::from(len);
            if t == tag {
                found.insert(rest[..end].to_vec());
            }
            rest = &rest[end..];
        }
    };
    for packet in bytes.chunks_exact(TS_PACKET_SIZE) {
        for event in demux.feed(packet) {
            match event.table_section() {
                Ok(AnyTableSection::PmtSection(t)) => {
                    take(&t.program_info);
                    t.streams.iter().for_each(|s| take(&s.es_info));
                }
                Ok(AnyTableSection::NitSection(t)) => {
                    take(&t.network_descriptors);
                    t.transport_streams
                        .iter()
                        .for_each(|s| take(&s.descriptors));
                }
                Ok(AnyTableSection::BatSection(t)) => {
                    take(&t.bouquet_descriptors);
                    t.transport_streams
                        .iter()
                        .for_each(|s| take(&s.descriptors));
                }
                Ok(AnyTableSection::SdtSection(t)) => {
                    t.services.iter().for_each(|s| take(&s.descriptors));
                }
                _ => {}
            }
        }
    }
    Some(found)
}

fn rebuilt(d: &LinkageDescriptor<'_>, data: LinkageData<'_>) -> Vec<u8> {
    LinkageDescriptor {
        transport_stream_id: d.transport_stream_id,
        original_network_id: d.original_network_id,
        service_id: d.service_id,
        linkage_type: d.linkage_type,
        linkage_data: data,
        private_data: d.private_data,
    }
    .try_to_bytes()
    .unwrap()
}

#[test]
fn captured_ssu_linkages_are_typed_and_rebuild_from_typed_values() {
    for (rel, ouis) in [
        (
            "ts/france-tnt-uhf32-si-audio.ts",
            vec![([0x00, 0x01, 0x5A], vec![])],
        ),
        (
            "suites/tsduck/input/test-002.ts",
            vec![
                ([0x00, 0x03, 0x78], vec![]),
                ([0x00, 0x0D, 0xF9], vec![0xAF, 0x12, 0x01]),
                ([0x00, 0x0D, 0xF9], vec![0xAF, 0x13, 0x01]),
                ([0x00, 0x0D, 0xF9], vec![0xAF, 0x92, 0x01]),
                ([0x00, 0x0D, 0xF9], vec![0xAF, 0x93, 0x01]),
                ([0x00, 0x0D, 0xF9], vec![0x67, 0x63, 0xA3]),
                ([0x00, 0x0D, 0xF9], vec![0x67, 0xF3, 0xA3]),
            ],
        ),
    ] {
        let Some(found) = descriptors_of(rel, dvb_si::descriptors::linkage::TAG) else {
            continue;
        };
        let mut seen = BTreeSet::new();
        for raw in &found {
            let d = LinkageDescriptor::parse(raw).unwrap();
            if d.linkage_type != LinkageType::SsuService {
                continue;
            }
            let LinkageData::SsuService(ssu) = d.typed_data() else {
                panic!("{rel}: {:?}", d.typed_data())
            };
            assert!(ssu.private_data.is_empty());
            for o in &ssu.ouis {
                seen.insert((o.oui, o.selector.to_vec()));
            }
            let built = SsuLinkage::new(ssu.ouis.clone(), &[]);
            assert_eq!(&rebuilt(&d, LinkageData::SsuService(built)), raw);
        }
        assert_eq!(seen, ouis.into_iter().collect(), "{rel}");
    }
}

#[test]
fn captured_ip_mac_notification_linkage_is_typed_and_rebuilds() {
    let rel = "suites/tsduck/input/test-016.ts";
    let Some(found) = descriptors_of(rel, dvb_si::descriptors::linkage::TAG) else {
        return;
    };
    assert_eq!(found.len(), 1);
    let raw = found.first().unwrap();
    let d = LinkageDescriptor::parse(raw).unwrap();
    assert_eq!(d.linkage_type, LinkageType::IpMacNotificationService);
    let LinkageData::IpMacNotification(link) = d.typed_data() else {
        panic!("{:?}", d.typed_data())
    };
    assert_eq!(link.platforms.len(), 1);
    assert_eq!(link.platforms[0].platform_id, 0x00_0004);
    assert_eq!(link.platforms[0].names.len(), 1);
    assert_eq!(&link.platforms[0].names[0].language_code.get(), b"ENG");
    assert_eq!(link.platforms[0].names[0].name.decode(), "CANALETTO");
    let built = IpMacLinkage::new(link.platforms.clone(), &[]);
    assert_eq!(&rebuilt(&d, LinkageData::IpMacNotification(built)), raw);
}

#[test]
fn captured_multiprotocol_encapsulation_selectors_are_typed_and_rebuild() {
    let rel = "suites/tsduck/input/test-016.ts";
    let Some(found) = descriptors_of(rel, dvb_si::descriptors::data_broadcast::TAG) else {
        return;
    };
    let expected = Selector::MultiprotocolEncapsulation(MultiprotocolEncapsulationInfo::new(
        MacAddressRange::Bytes6To1,
        true,
        DatagramAlignment::Bits8,
        1,
    ));
    assert_eq!(found.len(), 7);
    for raw in &found {
        let d = DataBroadcastDescriptor::parse(raw).unwrap();
        assert_eq!(d.data_broadcast_id, DATA_BROADCAST_ID_MPE);
        assert_eq!(d.typed_selector(), expected);
        let mut storage = Vec::new();
        let built = DataBroadcastDescriptor::with_selector(
            d.data_broadcast_id,
            d.component_tag,
            &expected,
            d.language_code,
            d.text,
            &mut storage,
        )
        .unwrap();
        assert_eq!(&built.try_to_bytes().unwrap(), raw);
    }
}

/// The distinct selectors of `id` in a capture, each rebuilt from its typed
/// value.
fn id_selectors(rel: &str, id: u16) -> Option<Vec<Vec<u8>>> {
    let found = descriptors_of(rel, dvb_si::descriptors::data_broadcast_id::TAG)?;
    let mut selectors = Vec::new();
    for raw in &found {
        let d = DataBroadcastIdDescriptor::parse(raw).unwrap();
        if d.data_broadcast_id != id {
            continue;
        }
        let typed = d.typed_selector();
        assert!(!matches!(typed, IdSelector::Unparsed { .. }), "{typed:?}");
        let mut storage = Vec::new();
        let built = DataBroadcastIdDescriptor::with_selector(id, &typed, &mut storage).unwrap();
        assert_eq!(&built.try_to_bytes().unwrap(), raw);
        selectors.push(raw[4..].to_vec());
    }
    Some(selectors)
}

#[test]
fn captured_int_selector_is_typed_and_rebuilds() {
    let Some(found) = id_selectors("suites/tsduck/input/test-016.ts", DATA_BROADCAST_ID_INT) else {
        return;
    };
    assert_eq!(found.len(), 1);
    assert_eq!(
        IdSelector::read(DATA_BROADCAST_ID_INT, &found[0]),
        IdSelector::IpMacNotification(IpMacNotificationInfo::new(
            vec![IntSubTable::new(
                4,
                IntActionType::IpMacStreamLocation,
                Some(6)
            )],
            &[]
        ))
    );
}

#[test]
fn captured_ssu_selector_is_typed_and_rebuilds() {
    let Some(found) = id_selectors("suites/tsduck/input/test-002.ts", DATA_BROADCAST_ID_SSU) else {
        return;
    };
    assert_eq!(found, [[0x06, 0x00, 0x0D, 0xF9, 0, 0, 0]]);
    let IdSelector::Ssu(ssu) = IdSelector::read(DATA_BROADCAST_ID_SSU, &found[0]) else {
        panic!("typed")
    };
    assert_eq!(ssu.oui_entries.len(), 1);
    assert_eq!(ssu.oui_entries[0].oui, [0x00, 0x0D, 0xF9]);
}

#[test]
fn captured_mhp_object_carousel_selectors_are_typed_and_rebuild() {
    let id = DATA_BROADCAST_ID_MHP_OBJECT_CAROUSEL;
    let Some(found) = id_selectors("ts/hotbird-mhp-si.ts", id) else {
        return;
    };
    let types: Vec<Vec<ApplicationType>> = found
        .iter()
        .map(|bytes| match IdSelector::read(id, bytes) {
            IdSelector::ApplicationTypes(types) => types
                .iter()
                .map(|t: &AutostartApplicationType| t.application_type)
                .collect(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(types, [vec![], vec![ApplicationType::DvbJ]]);
}

/// TS 102 796 leaves the id specific bytes of an HbbTV carousel undefined.
#[test]
fn captured_hbbtv_selectors_stay_bytes() {
    for (rel, bytes) in [
        ("suites/tsduck/input/test-059.ts", vec![0x80, 0x10]),
        ("ts/m6-single.ts", vec![]),
    ] {
        let Some(found) = id_selectors(rel, DATA_BROADCAST_ID_HBBTV) else {
            continue;
        };
        assert_eq!(found, std::slice::from_ref(&bytes), "{rel}");
        assert_eq!(
            IdSelector::read(DATA_BROADCAST_ID_HBBTV, &found[0]),
            IdSelector::Raw(&bytes)
        );
    }
}

/// The Muxcode descriptors TSDuck encodes from its own XML
/// (`test-115.decompile.xml` states the values).
#[test]
fn muxcode_descriptors_encoded_by_tsduck_are_typed_and_rebuild() {
    let rel = "suites/tsduck/reference/test-115/test-115.pack.ts";
    let Some(found) = descriptors_of(rel, dvb_si::descriptors::muxcode::TAG) else {
        return;
    };
    let slots = || vec![MuxCodeSlot::new(240, 16), MuxCodeSlot::new(1, 253)];
    let of = |repetition, slots| MuxCodeSubstructure::new(repetition, slots);
    let mut expected = vec![
        vec![MuxCodeTableEntry::new(15, 12, vec![])],
        vec![MuxCodeTableEntry::new(
            6,
            6,
            vec![of(4, vec![]), of(0, vec![])],
        )],
        vec![MuxCodeTableEntry::new(4, 1, vec![of(7, slots())])],
        vec![
            MuxCodeTableEntry::new(6, 6, vec![of(4, vec![])]),
            MuxCodeTableEntry::new(5, 6, vec![of(7, slots())]),
        ],
    ];
    assert_eq!(found.len(), expected.len());
    for raw in &found {
        let d = MuxcodeDescriptor::parse(raw).unwrap();
        let MuxCodeTable::Entries(entries) = d.typed_entries() else {
            panic!("{:?}", d.typed_entries())
        };
        let mut storage = Vec::new();
        let built = MuxcodeDescriptor::with_entries(&entries, &mut storage).unwrap();
        assert_eq!(&built.try_to_bytes().unwrap(), raw);
        let at = expected.iter().position(|e| *e == entries);
        expected.remove(at.unwrap_or_else(|| panic!("not in the XML: {entries:?}")));
    }
}
