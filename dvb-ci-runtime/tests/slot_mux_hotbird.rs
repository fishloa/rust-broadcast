//! #5080 gate 2: real-capture test over the scrambled Hot Bird capture fed
//! as two sources (same capture twice, so every PID and programme number
//! collides). Private fixture `private/fixtures/ts/hotbird-mhp-si.ts`; skips
//! loudly when the private checkout is absent, hard-fails under
//! `REQUIRE_PRIVATE_FIXTURES=1`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use broadcast_core::Parse;
use dvb_ci::objects::ca_pmt::{CaPmt, CaPmtListManagement};
use dvb_ci_runtime::slot_mux::{
    AddOutcome, CiSlotMux, HolderId, ProgramNumber, QuarantineTimeout, ServiceKey, SourceId,
    WriteOutcome,
};

#[track_caller]
fn add(mux: &mut CiSlotMux, holder: u64, src: SourceId, pmt: &PmtSection<'_>) -> Vec<u8> {
    match mux.prepare_add(HolderId::new(holder), src, pmt).unwrap() {
        AddOutcome::Selected {
            ca_pmt,
            prepared: token,
        }
        | AddOutcome::Updated {
            ca_pmt,
            prepared: token,
        } => {
            mux.commit(token).unwrap();
            ca_pmt
        }
        AddOutcome::AlreadyHeld { prepared: token } => {
            mux.commit(token).unwrap();
            Vec::new()
        }
        _ => unreachable!(),
    }
}
use dvb_si::demux::{SiDemux, SiDemuxConfig};
use dvb_si::descriptors::DescriptorLoop;
use dvb_si::descriptors::ca::{CaDescriptor, TAG as CA_DESCRIPTOR_TAG};
use dvb_si::tables::cat::CatSection;
use dvb_si::tables::pmt::PmtSection;
use mpeg_ts::pid::Pid;
use mpeg_ts::pid::well_known::CAT as CAT_PID;
use mpeg_ts::ts::{TS_PACKET_SIZE, TsHeader};

const FIXTURE: &str = "ts/hotbird-mhp-si.ts";
const WHO: &str = "slot_mux_hotbird";

/// The first PMT section per programme number and the first CAT in the
/// capture, scanned with the dvb-si demux (PAT-following). The returned bytes
/// are the raw sections; the caller parses them in a scope that owns them.
fn scan_tables(bytes: &[u8]) -> (BTreeMap<u16, Vec<u8>>, Option<Vec<u8>>) {
    let mut demux = SiDemux::new(SiDemuxConfig::for_profile(broadcast_core::Profile::Server));
    let mut pmts: BTreeMap<u16, Vec<u8>> = BTreeMap::new();
    let mut cat: Option<Vec<u8>> = None;
    for pkt in bytes.chunks_exact(TS_PACKET_SIZE) {
        for ev in demux.feed(pkt) {
            if ev.table_id() == 0x02 {
                if let Ok(p) = ev.parse::<PmtSection>() {
                    pmts.entry(p.program_number)
                        .or_insert_with(|| ev.bytes().to_vec());
                }
            } else if ev.table_id() == 0x01 && cat.is_none() && ev.parse::<CatSection>().is_ok() {
                cat = Some(ev.bytes().to_vec());
            }
        }
    }
    (pmts, cat)
}

/// Pick the first programme whose PMT carries an ES-level `CA_descriptor`
/// (a scrambled service). Returns its programme number and the raw PMT bytes.
fn pick_scrambled(pmts: &BTreeMap<u16, Vec<u8>>) -> Option<(u16, Vec<u8>)> {
    for (&pn, raw) in pmts {
        let Ok(p) = PmtSection::parse(raw) else {
            continue;
        };
        let has_ca = p.streams.iter().any(|s| {
            s.es_info.raw_tags().any(|(tag, body)| {
                tag == CA_DESCRIPTOR_TAG && CaDescriptor::from_body(body).is_ok()
            })
        });
        if has_ca {
            return Some((pn, raw.clone()));
        }
    }
    None
}

/// Every PID a parsed `ca_pmt` names: each elementary stream's PID and every
/// `CA_descriptor` `CA_PID` at programme and ES level.
fn ca_pmt_pids(ca_pmt: &CaPmt<'_>) -> BTreeSet<Pid> {
    let mut pids: BTreeSet<Pid> = ca_pmt.streams.iter().map(|s| s.elementary_pid).collect();
    let ca_pids = |loop_bytes: &[u8]| -> Vec<Pid> {
        DescriptorLoop::new(loop_bytes)
            .raw_tags()
            .filter(|(tag, _)| *tag == CA_DESCRIPTOR_TAG)
            .filter_map(|(_, body)| CaDescriptor::from_body(body).ok())
            .map(|ca| ca.ca_pid)
            .collect()
    };
    pids.extend(ca_pids(ca_pmt.program_ca_descriptors));
    for stream in &ca_pmt.streams {
        pids.extend(ca_pids(stream.ca_descriptors));
    }
    pids
}

/// Every source PID a PMT names: its streams' PIDs and every `CA_descriptor`
/// `CA_PID` at programme and ES level.
fn pmt_pids(pmt: &PmtSection<'_>) -> BTreeSet<Pid> {
    let mut pids: BTreeSet<Pid> = pmt.streams.iter().map(|s| s.elementary_pid).collect();
    let ca_pids = |loop_: &DescriptorLoop<'_>| -> Vec<Pid> {
        loop_
            .raw_tags()
            .filter(|(tag, _)| *tag == CA_DESCRIPTOR_TAG)
            .filter_map(|(_, body)| CaDescriptor::from_body(body).ok())
            .map(|ca| ca.ca_pid)
            .collect()
    };
    pids.extend(ca_pids(&pmt.program_info));
    for stream in &pmt.streams {
        pids.extend(ca_pids(&stream.es_info));
    }
    pids
}

#[test]
fn hotbird_two_sources_slot_mux_loopback() {
    let Some(bytes) = test_fixtures::require_bytes(FIXTURE, WHO) else {
        return;
    };
    assert_eq!(bytes.len() % TS_PACKET_SIZE, 0, "capture is packet-aligned");
    let (pmts, cat_raw) = scan_tables(&bytes);
    let (pn, pmt_raw) = pick_scrambled(&pmts).expect("capture has a scrambled programme");
    let cat_raw = cat_raw.expect("capture has a CAT");
    let pmt = PmtSection::parse(&pmt_raw).unwrap();
    let cat = CatSection::parse(&cat_raw).unwrap();

    let src_a = SourceId::new(1);
    let src_b = SourceId::new(2);
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::never());
    mux.set_cat(src_a, &cat).unwrap();
    mux.set_cat(src_b, &cat).unwrap();
    let ca_a = add(&mut mux, 1, src_a, &pmt);
    let ca_b = add(&mut mux, 2, src_b, &pmt);

    let key_a = ServiceKey::new(src_a, ProgramNumber::new(pn));
    let key_b = ServiceKey::new(src_b, ProgramNumber::new(pn));
    let num_a = mux.slot_program_number(key_a).unwrap();
    let num_b = mux.slot_program_number(key_b).unwrap();
    assert_eq!(num_a, ProgramNumber::new(pn));
    assert_ne!(
        num_a, num_b,
        "colliding programme numbers get distinct slot numbers"
    );

    // Every `ca_pmt` parses back (dvb-ci) with PIDs that are exactly the slot
    // PIDs carried.
    let parsed_a = CaPmt::parse(&ca_a).unwrap();
    let parsed_b = CaPmt::parse(&ca_b).unwrap();
    assert_eq!(parsed_a.program_number, num_a.value());
    assert_eq!(parsed_b.program_number, num_b.value());
    assert_eq!(parsed_a.list_management, CaPmtListManagement::Only);
    assert_eq!(parsed_b.list_management, CaPmtListManagement::Add);

    let named_a = ca_pmt_pids(&parsed_a);
    let named_b = ca_pmt_pids(&parsed_b);
    assert!(
        named_a.is_disjoint(&named_b),
        "the two ca_pmts name disjoint slot PID sets"
    );
    let expected_a: BTreeSet<Pid> = pmt_pids(&pmt)
        .into_iter()
        .map(|orig| mux.slot_pid(src_a, orig).expect("bound slot PID"))
        .collect();
    let expected_b: BTreeSet<Pid> = pmt_pids(&pmt)
        .into_iter()
        .map(|orig| mux.slot_pid(src_b, orig).expect("bound slot PID"))
        .collect();
    assert_eq!(
        named_a, expected_a,
        "A's ca_pmt names exactly A's slot PIDs"
    );
    assert_eq!(
        named_b, expected_b,
        "B's ca_pmt names exactly B's slot PIDs"
    );

    // The capture's packets: walk it once and collect each required PID's
    // packets (the excerpt drops video and audio PES but keeps every other
    // stream; a PID with no packets cannot be asserted on).
    let req_a: BTreeSet<Pid> = mux.required_pids(src_a).into_iter().collect();
    let req_b: BTreeSet<Pid> = mux.required_pids(src_b).into_iter().collect();
    let mut source_packets: Vec<Vec<u8>> = Vec::new();
    for pkt in bytes.chunks_exact(TS_PACKET_SIZE) {
        let pid = TsHeader::parse(&pkt[..4]).unwrap().pid;
        if req_a.contains(&pid) || req_b.contains(&pid) {
            source_packets.push(pkt.to_vec());
        }
    }
    assert!(
        !source_packets.is_empty(),
        "capture carries some required PID of the service"
    );

    let mut slot_seen: BTreeMap<Pid, SourceId> = BTreeMap::new();
    let mut got_a: BTreeMap<Pid, Vec<Arc<[u8]>>> = BTreeMap::new();
    let mut got_b: BTreeMap<Pid, Vec<Arc<[u8]>>> = BTreeMap::new();
    for pkt in &source_packets {
        let orig = pid_of(pkt);
        if orig == CAT_PID {
            // A source CAT packet is replaced by the slot's synthesised CAT
            // on 0x0001, whichever source sent it; its read-back delivers
            // nothing to a service.
            for src in [src_a, src_b] {
                let (out, outcome, _seq) = mux.write_packet(src, pkt).unwrap();
                assert!(
                    matches!(outcome, WriteOutcome::Written { slot_pid, .. } if slot_pid == CAT_PID),
                    "a source CAT packet emits the synthesised CAT on 0x0001"
                );
                assert!(
                    out.chunks_exact(TS_PACKET_SIZE)
                        .all(|p| pid_of(p) == CAT_PID)
                );
                assert!(mux.read_back(&out).unwrap().is_empty());
            }
            continue;
        }
        for src in [src_a, src_b] {
            let (out, outcome, _seq) = mux.write_packet(src, pkt).unwrap();
            let WriteOutcome::Written { slot_pid, .. } = outcome else {
                panic!("required PID packet must be written");
            };
            assert_eq!(pid_of(&out), slot_pid);
            if let Some(prev) = slot_seen.get(&slot_pid) {
                assert_eq!(
                    *prev, src,
                    "no two packets of different origin under one slot PID"
                );
            } else {
                slot_seen.insert(slot_pid, src);
            }
            for d in mux.read_back(&out).unwrap() {
                assert_eq!(d.service.source, src);
                assert_eq!(d.pid, orig);
                assert_eq!(
                    d.packet.as_ref(),
                    pkt.as_slice(),
                    "byte-identical to its own source's packet"
                );
                if d.service == key_a {
                    got_a.entry(d.pid).or_default().push(d.packet);
                } else if d.service == key_b {
                    got_b.entry(d.pid).or_default().push(d.packet);
                }
            }
        }
    }
    // Boundary: every packet on the slot is either source A's slot pid or
    // source B's, never both; every required PID's packets came back to each
    // service in order.
    let a_pids: BTreeSet<Pid> = req_a
        .iter()
        .filter(|p| **p != CAT_PID)
        .map(|p| mux.slot_pid(src_a, *p).unwrap())
        .collect();
    let b_pids: BTreeSet<Pid> = req_b
        .iter()
        .filter(|p| **p != CAT_PID)
        .map(|p| mux.slot_pid(src_b, *p).unwrap())
        .collect();
    assert!(
        a_pids.is_disjoint(&b_pids),
        "the two sources' slot PIDs are disjoint"
    );
    for orig in pmt.streams.iter().map(|s| s.elementary_pid) {
        let Some(expected) = got_a.get(&orig) else {
            continue;
        };
        let other = got_b.get(&orig).expect("both services get the same PIDs");
        assert_eq!(
            expected, other,
            "both sources fed the same packet: identical after restore"
        );
        // In order, byte-identical to the source's own packets for this PID.
        let want: Vec<&Vec<u8>> = source_packets
            .iter()
            .filter(|p| pid_of(p) == orig)
            .collect();
        let got: Vec<&[u8]> = expected.iter().map(|a| a.as_ref()).collect();
        let want: Vec<&[u8]> = want.iter().map(|v| v.as_slice()).collect();
        assert_eq!(
            got, want,
            "service A's PID {orig} packets are its own source's, in order"
        );
    }
    assert!(!got_a.is_empty() && !got_b.is_empty());
    for (slot, src) in &slot_seen {
        let (inv_src, orig) = mux
            .inverse_pid(*slot)
            .expect("every slot PID has an inverse");
        assert_eq!(inv_src, *src);
        assert_eq!(Some(*slot), mux.slot_pid(inv_src, orig));
    }
}

fn pid_of(packet: &[u8]) -> Pid {
    TsHeader::parse(&packet[..4]).unwrap().pid
}
