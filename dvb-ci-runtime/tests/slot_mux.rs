//! #5080 CI-slot multiplexer tests: the named gates from the issue.

use std::collections::BTreeMap;
use std::sync::Arc;

use broadcast_core::Parse;
use dvb_ci::objects::ca_pmt::CaPmt;
use dvb_ci::objects::ca_pmt::{CaPmtCmdId, CaPmtListManagement};
use dvb_ci_runtime::slot_mux::{
    AddOutcome, CiSlotMux, HolderId, ProgramNumber, QuarantineTimeout, RemoveOutcome, ServiceKey,
    SlotPidMap, SourceId, WriteOutcome,
};

/// The single holder id a test helper derives for a `(source, programme)`
/// key: the tests in this file each use one holder per key.
fn key_holder(key: ServiceKey) -> HolderId {
    HolderId::new((u64::from(key.source.value()) << 32) | u64::from(key.program_number.value()))
}

fn holder_for(source: SourceId, program_number: u16) -> HolderId {
    key_holder(ServiceKey::new(source, ProgramNumber::new(program_number)))
}

#[track_caller]
fn add_service(
    mux: &mut CiSlotMux,
    source: SourceId,
    pmt: &PmtSection<'_>,
) -> Result<Vec<u8>, dvb_ci_runtime::slot_mux::SlotMuxError> {
    let holder = holder_for(source, pmt.program_number);
    match mux.prepare_add(holder, source, pmt)? {
        AddOutcome::Selected {
            ca_pmt,
            prepared: token,
        } => {
            mux.commit(token)?;
            Ok(ca_pmt)
        }
        AddOutcome::AlreadyHeld { prepared: token } => {
            mux.commit(token)?;
            Ok(Vec::new())
        }
        AddOutcome::Updated {
            ca_pmt,
            prepared: token,
        } => {
            mux.commit(token)?;
            Ok(ca_pmt)
        }
        _ => unreachable!("non-exhaustive AddOutcome in helper"),
    }
}

#[track_caller]
fn update_service(
    mux: &mut CiSlotMux,
    source: SourceId,
    pmt: &PmtSection<'_>,
) -> Result<Vec<u8>, dvb_ci_runtime::slot_mux::SlotMuxError> {
    let holder = holder_for(source, pmt.program_number);
    match mux.prepare_update(holder, source, pmt)? {
        AddOutcome::Selected {
            ca_pmt,
            prepared: token,
        }
        | AddOutcome::Updated {
            ca_pmt,
            prepared: token,
        } => {
            mux.commit(token)?;
            Ok(ca_pmt)
        }
        AddOutcome::AlreadyHeld { prepared: token } => {
            mux.commit(token)?;
            Ok(Vec::new())
        }
        _ => unreachable!("non-exhaustive AddOutcome in helper"),
    }
}

#[track_caller]
fn remove_service(
    mux: &mut CiSlotMux,
    key: ServiceKey,
) -> Result<Vec<u8>, dvb_ci_runtime::slot_mux::SlotMuxError> {
    let holder = key_holder(key);
    match mux.prepare_remove(holder, key)? {
        RemoveOutcome::Released {
            ca_pmt,
            prepared: token,
        } => {
            mux.commit(token)?;
            Ok(ca_pmt)
        }
        RemoveOutcome::StillHeld { prepared: token } => {
            mux.commit(token)?;
            Ok(Vec::new())
        }
        _ => unreachable!("non-exhaustive RemoveOutcome in helper"),
    }
}
use dvb_si::descriptors::ca::CaDescriptor;
use dvb_si::tables::cat::CatSection;
use dvb_si::tables::pmt::PmtSection;
use mpeg_ts::pid::Pid;
use mpeg_ts::pid::well_known::CAT as CAT_PID;
use mpeg_ts::ts::{TS_PACKET_SIZE, TS_SYNC_BYTE, TsHeader};

const CA_SYSTEM: u16 = 0x183D;

/// One CA_descriptor TLV (ISO/IEC 13818-1 §2.6.16): tag 0x09, len 4,
/// CA_system_id(2), reserved(3) | CA_PID(13).
fn ca_descriptor(ca_system_id: u16, pid: Pid) -> [u8; 6] {
    [
        0x09,
        0x04,
        (ca_system_id >> 8) as u8,
        ca_system_id as u8,
        0xE0 | ((pid.value() >> 8) as u8 & 0x1F),
        pid.value() as u8,
    ]
}

/// A PMT with programme-level CA descriptor and one ES (video, own CA
/// descriptor) plus a clear audio ES, mirroring the CA-bearing real PMTs.
fn pmt(program_number: u16, pcr: Pid, video: Pid, audio: Pid, ecm: Pid) -> Vec<u8> {
    pmt_v(program_number, pcr, video, audio, ecm, 0)
}

fn pmt_v(program_number: u16, pcr: Pid, video: Pid, audio: Pid, ecm: Pid, version: u8) -> Vec<u8> {
    let prog_ca = ca_descriptor(CA_SYSTEM, ecm);
    let es_ca = ca_descriptor(CA_SYSTEM, ecm);
    let mut body = Vec::new();
    body.push(0x02);
    body.push(0);
    body.push(0);
    body.extend_from_slice(&program_number.to_be_bytes());
    body.push(0xC0 | ((version & 0x1F) << 1) | 0x01);
    body.push(0x00);
    body.push(0x00);
    body.push(0xE0 | ((pcr.value() >> 8) as u8 & 0x1F));
    body.push(pcr.value() as u8);
    body.push(0xF0 | ((prog_ca.len() >> 8) as u8 & 0x0F));
    body.push(prog_ca.len() as u8);
    body.extend_from_slice(&prog_ca);
    // ES0: H.264 video, scrambled.
    body.push(0x1B);
    body.push(0xE0 | ((video.value() >> 8) as u8 & 0x1F));
    body.push(video.value() as u8);
    body.push(0xF0 | ((es_ca.len() >> 8) as u8 & 0x0F));
    body.push(es_ca.len() as u8);
    body.extend_from_slice(&es_ca);
    // ES1: AAC audio, clear.
    body.push(0x0F);
    body.push(0xE0 | ((audio.value() >> 8) as u8 & 0x1F));
    body.push(audio.value() as u8);
    body.push(0xF0);
    body.push(0x00);

    let section_length = body.len() - 3 + 4;
    body[1] = 0xB0 | ((section_length >> 8) as u8 & 0x0F);
    body[2] = (section_length & 0xFF) as u8;
    let crc = broadcast_common::crc32_mpeg2::compute(&body);
    body.extend_from_slice(&crc.to_be_bytes());
    body
}

/// A CAT carrying the given (CAID, EMM PID) descriptors.
fn cat(entries: &[(u16, Pid)]) -> Vec<u8> {
    let mut descs = Vec::new();
    for (caid, pid) in entries {
        descs.extend_from_slice(&ca_descriptor(*caid, *pid));
    }
    let mut body = vec![0x01, 0, 0, 0xFF, 0xFF, 0xC1, 0x00, 0x00];
    body.extend_from_slice(&descs);
    let section_length = body.len() - 3 + 4;
    body[1] = 0xB0 | ((section_length >> 8) as u8 & 0x0F);
    body[2] = (section_length & 0xFF) as u8;
    let crc = broadcast_common::crc32_mpeg2::compute(&body);
    body.extend_from_slice(&crc.to_be_bytes());
    body
}

fn pmt_section(bytes: &[u8]) -> PmtSection<'_> {
    PmtSection::parse(bytes).unwrap()
}

fn cat_section(bytes: &[u8]) -> CatSection<'_> {
    CatSection::parse(bytes).unwrap()
}

/// One 188-byte TS packet with a valid header PID, payload-only AFC, CC.
fn packet(pid: Pid, cc: u8, fill: u8) -> Vec<u8> {
    let mut p = vec![fill; TS_PACKET_SIZE];
    let header = TsHeader::parse(&[
        TS_SYNC_BYTE,
        0x40 | ((pid.value() >> 8) as u8 & 0x1F),
        pid.value() as u8,
        0x10 | (cc & 0x0F),
    ])
    .unwrap();
    p[..4].copy_from_slice(&header.to_bytes());
    p
}

fn pid_of(packet: &[u8]) -> Pid {
    TsHeader::parse(&packet[..4]).unwrap().pid
}

fn cc_of(packet: &[u8]) -> u8 {
    TsHeader::parse(&packet[..4])
        .unwrap()
        .continuity_counter
        .value()
}

/// Extract the `CaPmt` objects a driver sent (from MockCaDevice writes on the
/// CA session: the payload after the session number). Here: parse `ca_pmt`
/// wire bytes directly.
fn parse_ca_pmt(bytes: &[u8]) -> CaPmt<'_> {
    CaPmt::parse(bytes).unwrap()
}

// ---------- Gate 1: shared PID ----------

#[test]
fn shared_pid_delivered_once_per_service_and_written_once() {
    // One source, two services both listing PID 0x0100 (a shared carousel).
    const SRC: SourceId = SourceId::new(1);
    const SHARED: Pid = Pid::from_const(0x0100);
    let p1 = pmt(
        1,
        Pid::from_const(0x0200),
        SHARED,
        Pid::from_const(0x0101),
        Pid::from_const(0x0102),
    );
    let p2 = pmt(
        2,
        Pid::from_const(0x0300),
        SHARED,
        Pid::from_const(0x0103),
        Pid::from_const(0x0102),
    );
    let s1 = pmt_section(&p1);
    let s2 = pmt_section(&p2);
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::never());
    add_service(&mut mux, SRC, &s1).unwrap();
    add_service(&mut mux, SRC, &s2).unwrap();
    // Shared PID 0x0100 is identity-mapped (single source): slot PID 0x0100.
    assert_eq!(mux.slot_pid(SRC, SHARED), Some(SHARED));

    // Feed 4 packets of the shared PID, and one each of the other PIDs.
    let mut written = Vec::new();
    let mut reads: BTreeMap<ServiceKey, Vec<Arc<[u8]>>> = BTreeMap::new();
    for i in 0..4u8 {
        let pkt = packet(SHARED, i, 0xAA + i);
        let (out, outcome, _) = mux.write_packet(SRC, &pkt).unwrap();
        assert!(matches!(outcome, WriteOutcome::Written { .. }));
        assert_eq!(
            out, pkt,
            "single-source identity keeps the packet byte-identical"
        );
        written.push(out.clone());
        // Loopback: slot output straight back as the descrambled stream.
        for d in mux.read_back(&out).unwrap() {
            reads
                .entry(d.service)
                .or_default()
                .push(Arc::clone(&d.packet));
        }
    }
    assert_eq!(written.len(), 4, "ciM sees each packet once");
    // Both services get all four, in order, byte-identical, CC continuous.
    let k1 = ServiceKey::new(SRC, ProgramNumber::new(1));
    let k2 = ServiceKey::new(SRC, ProgramNumber::new(2));
    for k in [k1, k2] {
        let got = reads.get(&k).expect("service receives the shared PID");
        assert_eq!(got.len(), 4);
        for (i, p) in got.iter().enumerate() {
            assert_eq!(pid_of(p.as_ref()), SHARED);
            assert_eq!(cc_of(p), i as u8);
        }
    }

    // Dedicated PCR: each service declares its own PCR PID (0x0200 / 0x0300,
    // not an ES PID of either). A PCR packet is written to the slot once,
    // restored to the original PID on read-back and delivered to the service
    // that lists it.
    for (pcr, key) in [(Pid::from_const(0x0200), k1), (Pid::from_const(0x0300), k2)] {
        assert_eq!(mux.slot_pid(SRC, pcr), Some(pcr));
        let pkt = packet(pcr, 7, 0x5A);
        let (out, outcome, _) = mux.write_packet(SRC, &pkt).unwrap();
        assert!(matches!(outcome, WriteOutcome::Written { .. }));
        assert_eq!(
            out, pkt,
            "single-source identity keeps the PCR packet byte-identical"
        );
        let delivered = mux.read_back(&out).unwrap();
        assert_eq!(delivered.len(), 1, "one service lists the PCR PID");
        assert_eq!(delivered[0].service, key);
        assert_eq!(delivered[0].pid, pcr);
        assert_eq!(delivered[0].packet.as_ref(), pkt.as_slice());
    }

    // A dedicated-PCR PID listed by both services (same source) is shared:
    // written once and delivered to each, the shared allocation cloned.
    let p3 = pmt(
        3,
        Pid::from_const(0x0200),
        Pid::from_const(0x0104),
        Pid::from_const(0x0105),
        Pid::from_const(0x0102),
    );
    let p4 = pmt(
        4,
        Pid::from_const(0x0200),
        Pid::from_const(0x0106),
        Pid::from_const(0x0107),
        Pid::from_const(0x0102),
    );
    add_service(&mut mux, SRC, &pmt_section(&p3)).unwrap();
    add_service(&mut mux, SRC, &pmt_section(&p4)).unwrap();
    let pcr = Pid::from_const(0x0200);
    // The PCR PID 0x0200 was written above with counter 7; the next packet
    // on that slot PID carries counter 8 (`#5122`: the read-back identity
    // check compares each returned counter with the one written).
    let pkt = packet(pcr, 8, 0x44);
    let (out, outcome, _) = mux.write_packet(SRC, &pkt).unwrap();
    assert!(matches!(outcome, WriteOutcome::Written { .. }));
    let delivered = mux.read_back(&out).unwrap();
    assert_eq!(
        delivered.len(),
        3,
        "services 1, 3 and 4 list PCR PID 0x0200; service 2 lists 0x0300"
    );
    assert!(
        delivered
            .iter()
            .all(|d| d.pid == pcr && d.packet.as_ref() == pkt.as_slice()),
        "each delivery restores the PCR PID"
    );
    assert!(
        delivered
            .windows(2)
            .all(|w| Arc::ptr_eq(&w[0].packet, &w[1].packet)),
        "a shared-PID delivery costs one allocation"
    );
}

#[test]
fn deselecting_shared_pid_owner_leaves_other_service_gap_and_duplicate_free() {
    const SRC: SourceId = SourceId::new(1);
    const SHARED: Pid = Pid::from_const(0x0100);
    let p1 = pmt(
        1,
        Pid::from_const(0x0100),
        SHARED,
        Pid::from_const(0x0101),
        Pid::from_const(0x0102),
    );
    let p2 = pmt(
        2,
        Pid::from_const(0x0200),
        SHARED,
        Pid::from_const(0x0103),
        Pid::from_const(0x0102),
    );
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::never());
    add_service(&mut mux, SRC, &pmt_section(&p1)).unwrap();
    add_service(&mut mux, SRC, &pmt_section(&p2)).unwrap();
    let k1 = ServiceKey::new(SRC, ProgramNumber::new(1));
    let k2 = ServiceKey::new(SRC, ProgramNumber::new(2));
    // Feed 0..2, then deselect service 1, then feed 3..5.
    for i in 0..3u8 {
        let (out, _, _) = mux.write_packet(SRC, &packet(SHARED, i, 0xAA)).unwrap();
        let delivered = mux.read_back(&out).unwrap();
        assert_eq!(delivered.len(), 2, "both services receive the shared PID");
        assert!(delivered.iter().any(|d| d.service == k1));
        assert!(delivered.iter().any(|d| d.service == k2));
    }
    remove_service(&mut mux, k1).unwrap();
    // The shared mapping survives the owner's deselection? For a singleton
    // source the remaining service still lists it, so the slot PID persists.
    assert_eq!(mux.slot_pid(SRC, SHARED), Some(SHARED));
    let mut got = Vec::new();
    for i in 3..6u8 {
        let (out, outcome, _) = mux.write_packet(SRC, &packet(SHARED, i, 0xAA)).unwrap();
        assert!(matches!(outcome, WriteOutcome::Written { .. }));
        for d in mux.read_back(&out).unwrap() {
            got.push(d);
        }
    }
    assert_eq!(got.len(), 3);
    for (i, d) in got.iter().enumerate() {
        assert_eq!(d.service, k2, "only the remaining service gets the PID");
        assert_eq!(cc_of(&d.packet), (3 + i) as u8);
    }
}

#[test]
fn two_sources_same_pid_distinct_payloads_remapped_and_restored() {
    const A: SourceId = SourceId::new(1);
    const B: SourceId = SourceId::new(2);
    const ES: Pid = Pid::from_const(0x0100);
    let pa = pmt(
        1,
        Pid::from_const(0x0200),
        ES,
        Pid::from_const(0x0101),
        Pid::from_const(0x0102),
    );
    let pb = pmt(
        1,
        Pid::from_const(0x0300),
        ES,
        Pid::from_const(0x0103),
        Pid::from_const(0x0104),
    );
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::never());
    add_service(&mut mux, A, &pmt_section(&pa)).unwrap();
    add_service(&mut mux, B, &pmt_section(&pb)).unwrap();
    let slot_a = mux.slot_pid(A, ES).unwrap();
    let slot_b = mux.slot_pid(B, ES).unwrap();
    assert_eq!(slot_a, ES, "first source keeps its own PID");
    assert_ne!(slot_b, ES, "second source's colliding PID is remapped");
    assert!(
        slot_b.value() >= 0x0020 && slot_b.value() <= 0x1FFE,
        "remapped slot PID is a user PID, not a signalling or null PID: {slot_b}"
    );
    assert_eq!(mux.inverse_pid(slot_b), Some((B, ES)));

    let ka = ServiceKey::new(A, ProgramNumber::new(1));
    let kb = ServiceKey::new(B, ProgramNumber::new(1));
    let pkt_a = packet(ES, 0, 0xAA);
    let pkt_b = packet(ES, 0, 0xBB);
    let (out_a, _, _) = mux.write_packet(A, &pkt_a).unwrap();
    let (out_b, _, _) = mux.write_packet(B, &pkt_b).unwrap();
    assert_eq!(pid_of(&out_a), slot_a);
    assert_eq!(pid_of(&out_b), slot_b);
    assert_ne!(pid_of(&out_a), pid_of(&out_b), "distinct on the slot");

    let da = mux.read_back(&out_a).unwrap();
    let db = mux.read_back(&out_b).unwrap();
    assert_eq!(da.len(), 1);
    assert_eq!(db.len(), 1);
    assert_eq!(da[0].service, ka);
    assert_eq!(db[0].service, kb);
    assert_eq!(da[0].pid, ES, "original PID restored");
    assert_eq!(db[0].pid, ES);
    assert_eq!(
        da[0].packet.as_ref(),
        pkt_a.as_slice(),
        "owns its own payload"
    );
    assert_eq!(db[0].packet.as_ref(), pkt_b.as_slice());
}

#[test]
fn ca_pmt_for_remapped_programme_has_mapped_number_es_and_ecm_ca_pid() {
    const A: SourceId = SourceId::new(1);
    const B: SourceId = SourceId::new(2);
    let pa = pmt(
        7,
        Pid::from_const(0x0100),
        Pid::from_const(0x0100),
        Pid::from_const(0x0101),
        Pid::from_const(0x0010),
    );
    let pb = pmt(
        7,
        Pid::from_const(0x0100),
        Pid::from_const(0x0100),
        Pid::from_const(0x0101),
        Pid::from_const(0x0010),
    );
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::never());
    let _ca_a = add_service(&mut mux, A, &pmt_section(&pa)).unwrap();
    let ca_b_bytes = add_service(&mut mux, B, &pmt_section(&pb)).unwrap();

    // Slot numbers: B collides with A and is renamed.
    let num_a = mux
        .slot_program_number(ServiceKey::new(A, ProgramNumber::new(7)))
        .unwrap();
    let num_b = mux
        .slot_program_number(ServiceKey::new(B, ProgramNumber::new(7)))
        .unwrap();
    assert_eq!(num_a, ProgramNumber::new(7));
    assert_ne!(num_b, ProgramNumber::new(7));

    let ca_b = parse_ca_pmt(&ca_b_bytes);
    assert_eq!(ca_b.program_number, num_b.value());
    assert_eq!(ca_b.list_management, CaPmtListManagement::Add);
    assert_eq!(ca_b.cmd_id, Some(CaPmtCmdId::OkDescrambling));
    let es_pids: Vec<Pid> = ca_b.streams.iter().map(|s| s.elementary_pid).collect();
    assert_eq!(
        es_pids,
        vec![
            mux.slot_pid(B, Pid::from_const(0x0100)).unwrap(),
            mux.slot_pid(B, Pid::from_const(0x0101)).unwrap()
        ]
    );
    // Programme-level CA descriptor's CA_PID is the slot ECM PID.
    let prog_ca: Vec<(u8, &[u8])> =
        dvb_si::descriptors::DescriptorLoop::new(ca_b.program_ca_descriptors)
            .raw_tags()
            .collect();
    let ca_pid = CaDescriptor::from_body(prog_ca[0].1).unwrap().ca_pid;
    assert_eq!(ca_pid, mux.slot_pid(B, Pid::from_const(0x0010)).unwrap());
    assert_ne!(ca_pid, Pid::from_const(0x0010));
}

#[test]
fn single_source_identity_ca_pmt_and_packets_byte_identical() {
    const SRC: SourceId = SourceId::new(1);
    let pmt_bytes = pmt(
        42,
        Pid::from_const(0x0100),
        Pid::from_const(0x0100),
        Pid::from_const(0x0101),
        Pid::from_const(0x0064),
    );
    let section = pmt_section(&pmt_bytes);
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::never());
    let ca_pmt_bytes = add_service(&mut mux, SRC, &section).unwrap();

    // Today's path: build_ca_pmt on the same PMT, Only + OkDescrambling.
    let want = dvb_ci::builder::build_ca_pmt(
        &section,
        CaPmtListManagement::Only,
        CaPmtCmdId::OkDescrambling,
    )
    .to_bytes()
    .unwrap();
    assert_eq!(
        ca_pmt_bytes, want,
        "identity ca_pmt is byte-identical to today's"
    );

    for pid in [0x0100u16, 0x0101, 0x0064] {
        let pid = Pid::from_const(pid);
        let pkt = packet(pid, 5, 0x33);
        let (out, outcome, _) = mux.write_packet(SRC, &pkt).unwrap();
        assert!(matches!(outcome, WriteOutcome::Written { .. }));
        assert_eq!(out, pkt);
    }
}

#[test]
fn program_number_collision_across_sources_gets_distinct_ca_pmt_numbers() {
    const A: SourceId = SourceId::new(1);
    const B: SourceId = SourceId::new(2);
    let pa = pmt(
        5,
        Pid::from_const(0x0100),
        Pid::from_const(0x0100),
        Pid::from_const(0x0101),
        Pid::from_const(0x0020),
    );
    let pb = pmt(
        5,
        Pid::from_const(0x0100),
        Pid::from_const(0x0100),
        Pid::from_const(0x0101),
        Pid::from_const(0x0020),
    );
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::never());
    let ca_a = add_service(&mut mux, A, &pmt_section(&pa)).unwrap();
    let ca_b = add_service(&mut mux, B, &pmt_section(&pb)).unwrap();
    let na = parse_ca_pmt(&ca_a).program_number;
    let nb = parse_ca_pmt(&ca_b).program_number;
    assert_eq!(na, 5);
    assert_ne!(na, nb);
    assert_ne!(nb, 0);
}

/// Two sources sharing an EMM PID: the EMM PIDs do not merge on the slot
/// (the `(source, PID)` rule), and the CAT stays on 0x0001 and is never
/// bound through the PID map; the slot carries one synthesised CAT whose
/// `CA_descriptor`s name the slot EMM PIDs.
#[test]
fn emm_pids_from_two_cats_follow_the_source_pid_rule() {
    const A: SourceId = SourceId::new(1);
    const B: SourceId = SourceId::new(2);
    let emm = Pid::from_const(0x0A28);
    let pa = pmt(
        1,
        Pid::from_const(0x0100),
        Pid::from_const(0x0100),
        Pid::from_const(0x0101),
        Pid::from_const(0x0020),
    );
    let pb = pmt(
        1,
        Pid::from_const(0x0100),
        Pid::from_const(0x0100),
        Pid::from_const(0x0101),
        Pid::from_const(0x0020),
    );
    let cat_a = cat(&[(CA_SYSTEM, emm)]);
    let cat_b = cat(&[(CA_SYSTEM, emm)]);
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::never());
    mux.set_cat(A, &cat_section(&cat_a)).unwrap();
    mux.set_cat(B, &cat_section(&cat_b)).unwrap();
    add_service(&mut mux, A, &pmt_section(&pa)).unwrap();
    add_service(&mut mux, B, &pmt_section(&pb)).unwrap();
    let sa = mux.slot_pid(A, emm).unwrap();
    let sb = mux.slot_pid(B, emm).unwrap();
    assert_eq!(sa, emm);
    assert_ne!(sb, emm);
    // The CAT PID (0x0001) is never mapped through the PID map.
    assert_eq!(mux.slot_pid(A, CAT_PID), None);
    assert_eq!(mux.slot_pid(B, CAT_PID), None);
    assert_eq!(mux.inverse_pid(CAT_PID), None);

    // The slot's one synthesised CAT carries both sources' CA descriptors,
    // each with its slot EMM PID, deduplicated by (CA_system_id, slot CA_PID).
    let slots = slot_cat_sections(&mux.slot_cat_packets());
    assert_eq!(slots.len(), 1);
    let entries = cat_section(&slots[0]).ca_descriptors().unwrap();
    let named: Vec<(u16, Pid)> = entries.iter().map(|e| (e.ca_system_id, e.ca_pid)).collect();
    assert_eq!(named, vec![(CA_SYSTEM, sa), (CA_SYSTEM, sb)]);
}

/// Reassemble the CAT section(s) out of slot packets carrying them, as raw
/// section bytes.
fn slot_cat_sections(packets: &[u8]) -> Vec<Vec<u8>> {
    let mut reasm = mpeg_ts::ts::SectionReassembler::default();
    for pkt in packets.chunks_exact(TS_PACKET_SIZE) {
        let ts = mpeg_ts::ts::TsPacket::parse(pkt).unwrap();
        assert_eq!(ts.header.pid, CAT_PID, "slot CAT packets are on 0x0001");
        let payload = ts.payload.unwrap_or(&[]);
        reasm.feed_with_continuity(
            payload,
            ts.header.pusi,
            ts.header.continuity_counter,
            ts.adaptation_field()
                .and_then(|r| r.ok())
                .map(|af| af.discontinuity_indicator)
                .unwrap_or(false),
        );
    }
    let mut out = Vec::new();
    while let Some(section) = reasm.pop_section() {
        out.push(section.to_vec());
    }
    out
}

/// A unit-level inverse-map check: the map itself round-trips.
#[test]
fn slot_pid_map_identity_and_allocation() {
    let mut map = SlotPidMap::new();
    let a = SourceId::new(1);
    let b = SourceId::new(2);
    let pid = Pid::from_const(0x0040);
    assert_eq!(map.bind(a, pid).unwrap(), pid);
    let mapped = map.bind(b, pid).unwrap();
    assert_ne!(mapped, pid);
    assert!(mapped.value() >= 0x0020 && mapped.value() <= 0x1FFE);
    assert_eq!(map.inverse(mapped), Some((b, pid)));
    assert_eq!(map.release(b, pid), Some(mapped));
    assert_eq!(map.inverse(mapped), None);
    // a signalling PID is never identity-mapped: it is always allocated
    let pat = Pid::from_const(0x0000);
    let signalling = map.bind(b, pat).unwrap();
    assert_ne!(signalling, pat);
    assert!(signalling.value() >= 0x0020 && signalling.value() <= 0x1FFE);
}

// ---------- Consumer requirement: Send + bind/unbind from a separate thread ----------

#[test]
fn slot_mux_types_are_send() {
    fn assert_send<T: Send>() {}
    assert_send::<CiSlotMux>();
    assert_send::<SlotPidMap>();
    assert_send::<SourceId>();
    assert_send::<ProgramNumber>();
    assert_send::<ServiceKey>();
    fn assert_sync<T: Sync>() {}
    assert_sync::<CiSlotMux>();
    assert_sync::<SlotPidMap>();
    assert_send::<
        dvb_ci_runtime::slot_mux::SlotMuxIo<
            dvb_ci_runtime::MockCaDevice,
            dvb_ci_runtime::MockCiDataDevice,
        >,
    >();
}

#[test]
fn bind_and_unbind_one_service_at_a_time_over_a_shared_pid() {
    const SRC: SourceId = SourceId::new(1);
    const SHARED: Pid = Pid::from_const(0x0101);
    // A: video 0x0100, shared audio/carousel 0x0101, ECM 0x0064.
    // B: video 0x0200, shared audio/carousel 0x0101, ECM 0x0065.
    let pa = pmt(
        1,
        Pid::from_const(0x0100),
        Pid::from_const(0x0100),
        SHARED,
        Pid::from_const(0x0064),
    );
    let pb = pmt(
        2,
        Pid::from_const(0x0200),
        Pid::from_const(0x0200),
        SHARED,
        Pid::from_const(0x0065),
    );
    let ka = ServiceKey::new(SRC, ProgramNumber::new(1));
    let kb = ServiceKey::new(SRC, ProgramNumber::new(2));
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::never());

    // Phase 1: A alone.
    let ca_a1 = parse_ca_pmt_owned(&add_service(&mut mux, SRC, &pmt_section(&pa)).unwrap());
    assert_named_only(
        ca_a1.program_number,
        &[ka],
        mux.slot_program_number(ka).unwrap().value(),
    );
    let slot_shared = mux.slot_pid(SRC, SHARED).unwrap();
    assert_eq!(
        slot_shared, SHARED,
        "identity when free: the slot PID is the source's"
    );

    let mut b_seen: Vec<(u8, Arc<[u8]>)> = Vec::new();
    let mut cc = 0u8;
    for _ in 0..3 {
        let pkt = packet(SHARED, cc, 0x11);
        let (out, _, _) = mux.write_packet(SRC, &pkt).unwrap();
        for d in mux.read_back(&out).unwrap() {
            assert_eq!(d.service, ka, "phase 1: only A is selected");
            assert_eq!(d.packet.as_ref(), pkt.as_slice());
        }
        cc += 1;
    }

    // Phase 2: add B; B shares the PID with A. Its ca_pmt names only B.
    let ca_b = parse_ca_pmt_owned(&add_service(&mut mux, SRC, &pmt_section(&pb)).unwrap());
    assert_named_only(
        ca_b.program_number,
        &[kb],
        mux.slot_program_number(kb).unwrap().value(),
    );
    assert_eq!(
        mux.slot_pid(SRC, SHARED),
        Some(slot_shared),
        "the shared PID keeps its slot PID when B is added"
    );
    for _ in 0..3 {
        let pkt = packet(SHARED, cc, 0x22);
        let (out, _, _) = mux.write_packet(SRC, &pkt).unwrap();
        let mut got_a = 0usize;
        for d in mux.read_back(&out).unwrap() {
            assert_eq!(d.packet.as_ref(), pkt.as_slice());
            if d.service == ka {
                got_a += 1;
            } else if d.service == kb {
                b_seen.push((cc_of(&d.packet), Arc::clone(&d.packet)));
            }
        }
        assert_eq!(got_a, 1, "A receives each shared-PID packet once");
        cc += 1;
    }

    // Phase 3: remove A; the not_selected ca_pmt names only A; B keeps the PID.
    let ca_a_remove = parse_ca_pmt_owned(&remove_service(&mut mux, ka).unwrap());
    assert_eq!(ca_a_remove.list_management, CaPmtListManagement::Update);
    assert_eq!(ca_a_remove.cmd_id, Some(CaPmtCmdId::NotSelected));
    assert_eq!(
        ca_a_remove.program_number, ca_a1.program_number,
        "removing A names A's programme number"
    );
    assert_eq!(
        mux.slot_pid(SRC, SHARED),
        Some(slot_shared),
        "the shared PID keeps its slot PID after A leaves (B still holds it)"
    );
    for _ in 0..3 {
        let pkt = packet(SHARED, cc, 0x33);
        let (out, _, _) = mux.write_packet(SRC, &pkt).unwrap();
        for d in mux.read_back(&out).unwrap() {
            assert_eq!(d.service, kb, "phase 3: only B is selected");
            assert_eq!(d.packet.as_ref(), pkt.as_slice());
            b_seen.push((cc_of(&d.packet), Arc::clone(&d.packet)));
        }
        cc += 1;
    }

    // B received every packet of the shared PID exactly once, in order, with
    // a continuous CC (0..9) across all three phases.
    assert_eq!(b_seen.len(), 6, "B receives phases 2 and 3, once each");
    let ccs: Vec<u8> = b_seen.iter().map(|(c, _)| *c).collect();
    assert_eq!(
        ccs,
        vec![3, 4, 5, 6, 7, 8],
        "continuous CC, no gap, no duplicate"
    );
    for (i, (_, p)) in b_seen.iter().enumerate() {
        assert_eq!(cc_of(p), (3 + i) as u8);
        assert_eq!(pid_of(p.as_ref()), SHARED);
    }
}

/// Owned projection of a parsed `ca_pmt` (the bytes are dropped with the
/// round-trip guard).
struct CaPmtOwned {
    program_number: u16,
    list_management: CaPmtListManagement,
    cmd_id: Option<CaPmtCmdId>,
}

fn parse_ca_pmt_owned(bytes: &[u8]) -> CaPmtOwned {
    let parsed = CaPmt::parse(bytes).unwrap();
    CaPmtOwned {
        program_number: parsed.program_number,
        list_management: parsed.list_management,
        cmd_id: parsed.cmd_id,
    }
}

fn assert_named_only(program_number: u16, keys: &[ServiceKey], expected: u16) {
    assert_eq!(program_number, expected);
    assert_eq!(keys.len(), 1, "one programme per ca_pmt");
}

// ---------- Consumer review: CAT/EMM, quarantine, read-back filtering, RwLock ----------

/// The slot CAT's descriptor list, version and raw section bytes.
fn slot_cat(packets: &[u8]) -> (u8, Vec<(u16, Pid)>, Vec<Vec<u8>>) {
    let sections = slot_cat_packets_to_sections(packets);
    assert_eq!(sections.len(), 1, "the slot carries ONE synthesised CAT");
    let cat = cat_section(&sections[0]);
    let entries = cat.ca_descriptors().unwrap();
    (
        cat.version_number,
        entries.iter().map(|e| (e.ca_system_id, e.ca_pid)).collect(),
        sections,
    )
}

fn slot_cat_packets_to_sections(packets: &[u8]) -> Vec<Vec<u8>> {
    let mut reasm = mpeg_ts::ts::SectionReassembler::default();
    for pkt in packets.chunks_exact(TS_PACKET_SIZE) {
        let ts = mpeg_ts::ts::TsPacket::parse(pkt).unwrap();
        assert_eq!(ts.header.pid, CAT_PID);
        let payload = ts.payload.unwrap_or(&[]);
        reasm.feed_with_continuity(
            payload,
            ts.header.pusi,
            ts.header.continuity_counter,
            ts.adaptation_field()
                .and_then(|r| r.ok())
                .map(|af| af.discontinuity_indicator)
                .unwrap_or(false),
        );
    }
    let mut out = Vec::new();
    while let Some(section) = reasm.pop_section() {
        out.push(section.to_vec());
    }
    out
}

#[test]
fn slot_cat_is_synthesised_with_slot_pids_and_incremented_version() {
    const A: SourceId = SourceId::new(1);
    const B: SourceId = SourceId::new(2);
    let emm_a = Pid::from_const(0x0A28);
    let emm_b = Pid::from_const(0x0A29);
    let cat_a = cat(&[(CA_SYSTEM, emm_a)]);
    let pa = pmt(
        1,
        Pid::from_const(0x0100),
        Pid::from_const(0x0100),
        Pid::from_const(0x0101),
        Pid::from_const(0x0020),
    );
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::never());
    // No CAT yet: empty.
    assert!(mux.slot_cat_packets().is_empty());

    // #5110: a CAT on a source with no selection is stored unbound (no EMM
    // PIDs in the slot, no synthesised CAT) until its first selection.
    mux.set_cat(A, &cat_section(&cat_a)).unwrap();
    assert_eq!(
        mux.slot_pid(A, emm_a),
        None,
        "unselected source binds no EMM"
    );
    assert!(
        mux.slot_cat_packets().is_empty(),
        "unselected source adds no CAT"
    );
    add_service(&mut mux, A, &pmt_section(&pa)).unwrap();
    let (v1, pids1, _) = slot_cat(&mux.slot_cat_packets());
    assert_eq!(
        pids1,
        vec![(CA_SYSTEM, emm_a)],
        "single source: same CA descriptors, no remap"
    );

    // B's CAT collides on the EMM PID: its slot CA_PID is remapped; one CAT
    // carries both sources' descriptors. B is selected so its CAT binds.
    mux.set_cat(B, &cat_section(&cat_a)).unwrap();
    add_service(&mut mux, B, &pmt_section(&pa)).unwrap();
    let (v2, pids2, _) = slot_cat(&mux.slot_cat_packets());
    let slot_emm_a = mux.slot_pid(A, emm_a).unwrap();
    let slot_emm_b = mux.slot_pid(B, emm_a).unwrap();
    assert_ne!(slot_emm_a, slot_emm_b);
    assert_ne!(v1, v2, "version_number increments on a content change");
    assert_eq!(
        pids2,
        vec![(CA_SYSTEM, slot_emm_a), (CA_SYSTEM, slot_emm_b)],
        "both CA descriptors, each naming its source's slot EMM PID"
    );

    // Re-setting the same CAT changes nothing: no version bump.
    mux.set_cat(A, &cat_section(&cat_a)).unwrap();
    let (v3, _, _) = slot_cat(&mux.slot_cat_packets());
    assert_eq!(v3, v2, "unchanged content does not bump the version");

    // Changing source B's CAT to a different EMM PID bumps the version and
    // rewrites the descriptor.
    let cat_b2 = cat(&[(CA_SYSTEM, emm_b)]);
    mux.set_cat(B, &cat_section(&cat_b2)).unwrap();
    let (v4, pids4, _) = slot_cat(&mux.slot_cat_packets());
    assert_ne!(v4, v2);
    let slot_emm_b2 = mux.slot_pid(B, emm_b).unwrap();
    assert_eq!(
        pids4,
        vec![(CA_SYSTEM, slot_emm_a), (CA_SYSTEM, slot_emm_b2)]
    );

    // A source CAT packet is replaced by the slot's current synthesised CAT
    // packet(s) on PID 0x0001, not passed through.
    let cat_pkt = packet(CAT_PID, 0, 0x01);
    let (emitted, outcome, _seq) = mux.write_packet(A, &cat_pkt).unwrap();
    assert!(
        matches!(outcome, WriteOutcome::Written { slot_pid, .. } if slot_pid == CAT_PID),
        "a source CAT packet is emitted as the synthesised CAT on 0x0001"
    );
    assert_ne!(
        emitted, cat_pkt,
        "the source CAT bytes are not passed through"
    );
    let (ev, eids, _) = slot_cat(&emitted);
    assert_eq!(ev, v4, "the emitted CAT carries the current version");
    assert_eq!(eids, pids4);
    // Read-back of the synthesised CAT yields no service delivery.
    assert!(
        mux.read_back(&emitted).unwrap().is_empty(),
        "a read-back CAT packet is never delivered to a service"
    );

    // Dropping source B re-emits the slot CAT without B's descriptor.
    // A's service leaves; B's last selection leaves (its CAT survives a
    // deselect) and `remove_source` then drops B with its CAT.
    remove_service(&mut mux, ServiceKey::new(A, ProgramNumber::new(1))).unwrap();
    remove_service(&mut mux, ServiceKey::new(B, ProgramNumber::new(1))).unwrap();
    mux.remove_source(B).unwrap();
    let (v5, pids5, _) = slot_cat(&mux.slot_cat_packets());
    assert_ne!(v5, v4);
    assert_eq!(pids5, vec![(CA_SYSTEM, slot_emm_a)]);
}

#[test]
fn pure_slot_cat_is_deduplicated_by_ca_system_and_slot_pid() {
    const A: SourceId = SourceId::new(1);
    const B: SourceId = SourceId::new(2);
    let emm = Pid::from_const(0x0A28);
    // Both sources list the same (CAID, EMM PID): on the slot the two PIDs
    // differ (source rule), so both survive; the same CAID on the same
    // source twice is deduplicated.
    let cat_a = cat(&[(CA_SYSTEM, emm), (CA_SYSTEM, emm)]);
    let cat_b = cat(&[(CA_SYSTEM, emm)]);
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::never());
    let pa = pmt(
        1,
        Pid::from_const(0x0100),
        Pid::from_const(0x0100),
        Pid::from_const(0x0101),
        Pid::from_const(0x0020),
    );
    mux.set_cat(A, &cat_section(&cat_a)).unwrap();
    mux.set_cat(B, &cat_section(&cat_b)).unwrap();
    // #5110: the EMM PIDs bind on each source's first selection.
    add_service(&mut mux, A, &pmt_section(&pa)).unwrap();
    add_service(&mut mux, B, &pmt_section(&pa)).unwrap();
    let (_, pids, _) = slot_cat(&mux.slot_cat_packets());
    let sa = mux.slot_pid(A, emm).unwrap();
    let sb = mux.slot_pid(B, emm).unwrap();
    assert_eq!(pids, vec![(CA_SYSTEM, sa), (CA_SYSTEM, sb)]);
}

#[test]
fn quarantine_holds_released_identities_until_drained() {
    use std::time::Duration;
    const A: SourceId = SourceId::new(1);
    const B: SourceId = SourceId::new(2);
    let pa = pmt(
        7,
        Pid::from_const(0x0100),
        Pid::from_const(0x0100),
        Pid::from_const(0x0101),
        Pid::from_const(0x0010),
    );
    let pb = pmt(
        7,
        Pid::from_const(0x0100),
        Pid::from_const(0x0100),
        Pid::from_const(0x0101),
        Pid::from_const(0x0010),
    );
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::new(Duration::from_secs(60)));
    let ka = ServiceKey::new(A, ProgramNumber::new(7));
    let kb = ServiceKey::new(B, ProgramNumber::new(7));
    add_service(&mut mux, A, &pmt_section(&pa)).unwrap();
    let a_es = mux.slot_pid(A, Pid::from_const(0x0100)).unwrap();
    let a_ecm = mux.slot_pid(A, Pid::from_const(0x0010)).unwrap();
    let a_num = mux.slot_program_number(ka).unwrap();
    assert_eq!(a_es, Pid::from_const(0x0100));
    assert_ne!(a_ecm, Pid::from_const(0x0010), "0x0010 is a signalling PID");

    // A packet written to the slot before A is removed and still in flight.
    let in_flight = packet(Pid::from_const(0x0100), 0, 0x55);
    let (slot_pkt, outcome, _seq) = mux.write_packet(A, &in_flight).unwrap();
    assert!(matches!(outcome, WriteOutcome::Written { .. }));

    remove_service(&mut mux, ka).unwrap();
    // The released slot PID and programme number are quarantined: the
    // sequence written before the removal has not come back yet.
    assert!(mux.is_pid_quarantined(a_es));
    assert_eq!(mux.slot_pid(A, Pid::from_const(0x0100)), None);
    assert!(mux.pid_watermark(a_es).is_some());

    // B would take the same identity PID and programme number; while A's are
    // quarantined B gets different ones.
    add_service(&mut mux, B, &pmt_section(&pb)).unwrap();
    let b_es = mux.slot_pid(B, Pid::from_const(0x0100)).unwrap();
    let b_num = mux.slot_program_number(kb).unwrap();
    assert_ne!(
        b_es, a_es,
        "B's PID does not reuse A's quarantined slot PID"
    );
    assert_ne!(
        b_num, a_num,
        "B's programme number does not reuse A's quarantined one"
    );

    // A packet still in flight under A's old slot PID reads back to nothing
    // (A's mapping is gone), never to B, while it is quarantined.
    let stale = packet(a_es, 0, 0x99);
    let delivered = mux.read_back(&stale).unwrap();
    assert!(
        delivered.iter().all(|d| d.service.source == A),
        "an in-flight packet never reads back to B"
    );
    assert!(delivered.is_empty());

    // The pre-removal slot packet read back drains the watermark: now the
    // quarantined identity is released, and re-taking it works. (The reading
    // of `slot_pkt` above was done after B was bound; re-read it now to clear.)
    let _ = mux.read_back(&slot_pkt).unwrap();
    assert!(!mux.is_pid_quarantined(a_es), "drained");

    // The same (source, x) may re-take its own quarantined entry
    // immediately: B's released PIDs come back to B.
    let b_slot = mux.slot_pid(B, Pid::from_const(0x0100)).unwrap();
    // Write a packet on B's slot PID so its removal stamps a non-empty
    // watermark (no traffic means the removal is drained at once and its
    // identity is already free).
    let (b_pkt, _, _) = mux
        .write_packet(B, &packet(Pid::from_const(0x0100), 0, 0x77))
        .unwrap();
    remove_service(&mut mux, kb).unwrap();
    assert!(mux.is_pid_quarantined(b_slot));
    // The same (source, x) may re-take its own quarantined entry immediately.
    add_service(&mut mux, B, &pmt_section(&pb)).unwrap();
    assert_eq!(mux.slot_pid(B, Pid::from_const(0x0100)), Some(b_slot));
    assert_eq!(mux.slot_program_number(kb), Some(b_num));
    let _ = b_pkt;
}

#[test]
fn emm_and_cat_read_back_produce_no_service_delivery() {
    const SRC: SourceId = SourceId::new(1);
    let emm = Pid::from_const(0x0A28);
    let pa = pmt(
        1,
        Pid::from_const(0x0100),
        Pid::from_const(0x0100),
        Pid::from_const(0x0101),
        Pid::from_const(0x0020),
    );
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::never());
    mux.set_cat(SRC, &cat_section(&cat(&[(CA_SYSTEM, emm)])))
        .unwrap();
    add_service(&mut mux, SRC, &pmt_section(&pa)).unwrap();

    // EMM packets pass through the write path under the source rule ...
    let slot_emm = mux.slot_pid(SRC, emm).unwrap();
    let pkt = packet(emm, 0, 0x77);
    let (out, outcome, _) = mux.write_packet(SRC, &pkt).unwrap();
    assert!(matches!(outcome, WriteOutcome::Written { slot_pid, .. } if slot_pid == slot_emm));
    assert_eq!(out, pkt);
    // ... but are the CAM's own input and never delivered to a service.
    assert!(
        mux.read_back(&out).unwrap().is_empty(),
        "an EMM packet read back produces no ServiceDelivery"
    );

    // A CAT packet (the slot's own synthesised CAT on 0x0001) read back
    // produces no ServiceDelivery either.
    let cat_pkt = packet(CAT_PID, 0, 0x1);
    assert!(mux.read_back(&cat_pkt).unwrap().is_empty());
}

#[test]
fn slot_mux_shared_through_rwlock_across_two_threads() {
    use std::sync::RwLock;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    const SRC: SourceId = SourceId::new(1);
    const SHARED: Pid = Pid::from_const(0x0100);
    let pa = pmt(
        1,
        Pid::from_const(0x0100),
        SHARED,
        Pid::from_const(0x0101),
        Pid::from_const(0x0102),
    );
    let pb = pmt(
        2,
        Pid::from_const(0x0200),
        SHARED,
        Pid::from_const(0x0103),
        Pid::from_const(0x0102),
    );
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::never());
    add_service(&mut mux, SRC, &pmt_section(&pa)).unwrap();
    let ka = ServiceKey::new(SRC, ProgramNumber::new(1));
    let kb = ServiceKey::new(SRC, ProgramNumber::new(2));
    let lock = Arc::new(RwLock::new(mux));
    // `phase` changes only under the write lock, together with the selection,
    // so a reader holding a read lock sees one consistent (selection, phase).
    // 0: {A}, 1: {A, B}, 2: {B}.
    let phase = Arc::new(AtomicUsize::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let iterations = Arc::new(AtomicUsize::new(0));
    // The source stream's continuity counter, advanced per written packet
    // (`#5122`): the read-back identity check compares each returned packet
    // with the counter written for its sequence, so a conforming caller
    // writes one continuous counter stream per source PID.
    let stream_cc = Arc::new(AtomicUsize::new(0));
    // The two workers write and read back one shared source stream: the
    // write and the read-back of one packet must not interleave with the
    // other worker's (a read-back returns the stream's next undelivered
    // packet in write order, #5122), so a per-stream mutex serialises
    // those two calls while the outer `RwLock` still lets both hold a read
    // lock together for the selection check.
    let serial = Arc::new(std::sync::Mutex::new(()));

    let worker = |tag: u8| {
        let lock = Arc::clone(&lock);
        let phase = Arc::clone(&phase);
        let stop = Arc::clone(&stop);
        let iterations = Arc::clone(&iterations);
        let stream_cc = Arc::clone(&stream_cc);
        let serial = Arc::clone(&serial);
        std::thread::spawn(move || {
            let mut i = 0u8;
            loop {
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                let guard = lock.read().unwrap();
                let p = phase.load(Ordering::SeqCst);
                let selected: std::collections::BTreeSet<ServiceKey> = guard.services().collect();
                let expected: std::collections::BTreeSet<ServiceKey> = match p {
                    0 => [ka].into_iter().collect(),
                    1 => [ka, kb].into_iter().collect(),
                    2 => [kb].into_iter().collect(),
                    _ => unreachable!(),
                };
                assert_eq!(
                    selected, expected,
                    "phase {p} selection is the one the phase states"
                );
                // Write path: write_packet under the same read lock, with
                // the read-back of one packet serialised against the other
                // worker. The source's continuity counter advances per
                // packet; the two workers draw from one shared counter.
                let serial_guard = serial.lock().unwrap();
                let cc = (stream_cc.fetch_add(1, Ordering::SeqCst) & 0x0F) as u8;
                let pkt = packet(SHARED, cc, 0x10 + tag);
                let (out, outcome, _) = guard.write_packet(SRC, &pkt).unwrap();
                assert!(matches!(outcome, WriteOutcome::Written { .. }));
                // Read-back under the same read lock: a packet is delivered
                // to the selected services of its source that lists the PID,
                // never to one that was not selected at this read-back.
                let deliveries = guard.read_back(&out).unwrap();
                drop(serial_guard);
                let got: std::collections::BTreeSet<ServiceKey> =
                    deliveries.iter().map(|d| d.service).collect();
                assert_eq!(
                    got, selected,
                    "phase {p}: both selected services share PID 0x0100, no other service gets it"
                );
                assert!(
                    deliveries
                        .iter()
                        .all(|d| d.pid == SHARED && d.packet.as_ref() == pkt.as_slice())
                );
                drop(guard);
                i = i.wrapping_add(1);
                iterations.fetch_add(1, Ordering::SeqCst);
            }
        })
    };
    let writer = worker(1);
    let reader = worker(2);

    let wait_for = |target: usize| {
        let mut spins = 0u32;
        while iterations.load(Ordering::SeqCst) < target {
            std::hint::spin_loop();
            spins += 1;
            assert!(
                spins < 1_000_000_000,
                "worker threads stopped making progress (a worker panicked?)"
            );
        }
    };
    wait_for(40);

    // Main thread adds B under the write lock; phase moves 0 -> 1 atomically
    // with the selection.
    {
        let mut guard = lock.write().unwrap();
        phase.store(1, Ordering::SeqCst);
        let ca_pmt = add_service(&mut guard, SRC, &pmt_section(&pb)).unwrap();
        let parsed = CaPmt::parse(&ca_pmt).unwrap();
        assert_eq!(parsed.list_management, CaPmtListManagement::Add);
        assert_eq!(parsed.program_number, 2);
    }
    wait_for(80);

    // Main thread removes A under the write lock; phase moves 1 -> 2.
    {
        let mut guard = lock.write().unwrap();
        phase.store(2, Ordering::SeqCst);
        let ca_pmt = remove_service(&mut guard, ka).unwrap();
        let parsed = CaPmt::parse(&ca_pmt).unwrap();
        assert_eq!(parsed.list_management, CaPmtListManagement::Update);
        assert_eq!(parsed.cmd_id, Some(CaPmtCmdId::NotSelected));
    }
    wait_for(120);
    stop.store(true, Ordering::SeqCst);
    writer.join().unwrap();
    reader.join().unwrap();

    // After both phases: only B is selected and receives the shared PID.
    let guard = lock.read().unwrap();
    let cc = (stream_cc.fetch_add(1, Ordering::SeqCst) & 0x0F) as u8;
    let pkt = packet(SHARED, cc, 0x33);
    let (out, _, _) = guard.write_packet(SRC, &pkt).unwrap();
    let delivered = guard.read_back(&out).unwrap();
    assert_eq!(delivered.len(), 1);
    assert_eq!(delivered[0].service, kb);
}

#[test]
fn slot_cat_cc_is_continuous_across_version_bumps_and_sources() {
    const A: SourceId = SourceId::new(1);
    const B: SourceId = SourceId::new(2);
    let emm_a = Pid::from_const(0x0A28);
    let emm_b = Pid::from_const(0x0A29);
    let cat_a = cat(&[(CA_SYSTEM, emm_a)]);
    let cat_b = cat(&[(CA_SYSTEM, emm_b)]);
    let pa = pmt(
        1,
        Pid::from_const(0x0100),
        Pid::from_const(0x0100),
        Pid::from_const(0x0101),
        Pid::from_const(0x0020),
    );
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::never());
    let source_cat = packet(CAT_PID, 0, 0x01);

    // An unknown source is its own error.
    assert!(matches!(
        mux.write_packet(A, &source_cat).unwrap_err(),
        dvb_ci_runtime::slot_mux::SlotMuxError::UnknownSource { .. }
    ));
    mux.set_cat(A, &cat_section(&cat_a)).unwrap();
    mux.set_cat(B, &cat_section(&cat_b)).unwrap();
    // #5110: a source's CAT binds on its first selection.
    add_service(&mut mux, A, &pmt_section(&pa)).unwrap();
    add_service(&mut mux, B, &pmt_section(&pa)).unwrap();

    fn emit(mux: &CiSlotMux, src: SourceId, source_cat: &[u8]) -> (u8, Vec<(u16, Pid)>, Vec<u8>) {
        let (out, outcome, _) = mux.write_packet(src, source_cat).unwrap();
        assert!(matches!(outcome, WriteOutcome::Written { slot_pid, .. } if slot_pid == CAT_PID));
        let mut ccs = Vec::new();
        for pkt in out.chunks_exact(TS_PACKET_SIZE) {
            assert_eq!(pid_of(pkt), CAT_PID, "the CAT is always on 0x0001");
            ccs.push(cc_of(pkt));
        }
        let (v, pids, _) = slot_cat(&out);
        (v, pids, ccs)
    }

    let mut ccs = Vec::new();
    let mut versions = Vec::new();
    let mut do_emit = |mux: &CiSlotMux, src: SourceId, versions: &mut Vec<u8>| {
        let (v, pids, c) = emit(mux, src, &source_cat);
        versions.push(v);
        ccs.extend(c);
        pids
    };

    // Source A sends its CAT, then source B: the same synthesised CAT content.
    let pids_a = do_emit(&mux, A, &mut versions);
    let pids_b = do_emit(&mux, B, &mut versions);
    assert_eq!(
        pids_a, pids_b,
        "same synthesised CAT for either source CAT packet"
    );
    assert_eq!(versions[0], versions[1], "no content change, same version");

    // A content change bumps the version; the CAT is still emitted on the
    // same 0x0001 continuity sequence.
    let cat_a2 = cat(&[(CA_SYSTEM, Pid::from_const(0x0A2A))]);
    mux.set_cat(A, &cat_section(&cat_a2)).unwrap();
    let pids_a2 = do_emit(&mux, A, &mut versions);
    let pids_b2 = do_emit(&mux, B, &mut versions);
    assert_eq!(pids_a2, pids_b2);
    assert_ne!(
        versions[2], versions[1],
        "version_number bumps on the content change: {versions:?}"
    );
    assert_ne!(pids_a2, pids_a, "the new CAT names the new slot EMM PID");

    // One CC sequence on 0x0001 across all four emissions, continuous across
    // the version bump and across both sources.
    assert!(
        ccs.len() >= 4,
        "one CAT packet per emission at least: {ccs:?}"
    );
    for w in ccs.windows(2) {
        assert_eq!(
            w[1],
            (w[0] + 1) & 0x0F,
            "0x0001 continuity_counter is continuous across bumps and sources: {ccs:?}"
        );
    }
}

// ---------- #5081: multi-section slot CAT ----------

/// A source CAT section whose CA descriptors carry `private_len` bytes of
/// private data each (ISO/IEC 13818-1 §2.6.16: 6 + private_len bytes on the
/// wire).
fn cat_with_private(entries: &[(u16, Pid)], private_len: usize) -> Vec<u8> {
    let mut descs = Vec::new();
    for (caid, pid) in entries {
        let body_len = 4 + private_len;
        descs.push(0x09);
        descs.push(body_len as u8);
        descs.push((caid >> 8) as u8);
        descs.push(*caid as u8);
        descs.push(0xE0 | ((pid.value() >> 8) as u8 & 0x1F));
        descs.push(pid.value() as u8);
        descs.extend(std::iter::repeat_n(0xAB, private_len));
    }
    let mut body = vec![0x01, 0, 0, 0xFF, 0xFF, 0xC1, 0x00, 0x00];
    body.extend_from_slice(&descs);
    let section_length = body.len() - 3 + 4;
    body[1] = 0xB0 | ((section_length >> 8) as u8 & 0x0F);
    body[2] = (section_length & 0xFF) as u8;
    let crc = broadcast_common::crc32_mpeg2::compute(&body);
    body.extend_from_slice(&crc.to_be_bytes());
    body
}

struct SlotCatSection {
    version: u8,
    section_number: u8,
    last_section_number: u8,
    entries: Vec<(u16, Pid)>,
}

/// The slot CAT set as parsed section headers and CA descriptors.
fn slot_cat_set(packets: &[u8]) -> Vec<SlotCatSection> {
    let sections = slot_cat_packets_to_sections(packets);
    assert!(!sections.is_empty(), "the slot carries a CAT");
    sections
        .iter()
        .map(|raw| {
            let cat = cat_section(raw);
            let entries = cat.ca_descriptors().unwrap();
            SlotCatSection {
                version: cat.version_number,
                section_number: cat.section_number,
                last_section_number: cat.last_section_number,
                entries: entries.iter().map(|e| (e.ca_system_id, e.ca_pid)).collect(),
            }
        })
        .collect()
}

/// Assert the structural invariants of a section set and return its union of
/// `(CA_system_id, slot CA_PID)` descriptors and its single version.
fn check_cat_set(set: &[SlotCatSection]) -> (u8, Vec<(u16, Pid)>) {
    assert!(
        set.len() >= 2,
        "the union spans 2+ CAT sections: {}",
        set.len()
    );
    let version = set[0].version;
    let last = u8::try_from(set.len() - 1).unwrap();
    let mut union = Vec::new();
    for (i, section) in set.iter().enumerate() {
        assert_eq!(section.version, version, "one version_number for the set");
        assert_eq!(
            section.section_number, i as u8,
            "section_number runs 0..=last"
        );
        assert_eq!(section.last_section_number, last, "last_section_number");
        assert!(!section.entries.is_empty(), "no empty section");
        union.extend(section.entries.iter().copied());
    }
    (version, union)
}

#[test]
fn slot_cat_spans_several_sections_with_one_version_and_continuous_cc() {
    let a = SourceId::new(1);
    let b = SourceId::new(2);
    let c = SourceId::new(3);
    // 3 sources x 3 descriptors x (6 + 194) bytes = 1800 bytes of descriptor
    // loop; one CAT section holds at most 1012.
    let a_entries = long_cat_entries(Pid::from_const(0x0A00), 3);
    let b_entries = long_cat_entries(Pid::from_const(0x0B00), 3);
    let c_entries = long_cat_entries(Pid::from_const(0x0C00), 3);
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::never());
    mux.set_cat(a, &cat_section(&cat_with_private(&a_entries, 194)))
        .unwrap();
    mux.set_cat(b, &cat_section(&cat_with_private(&b_entries, 194)))
        .unwrap();
    mux.set_cat(c, &cat_section(&cat_with_private(&c_entries, 194)))
        .unwrap();
    // #5110: each source binds its CAT on its first selection.
    let pa = pmt(
        1,
        Pid::from_const(0x0100),
        Pid::from_const(0x0100),
        Pid::from_const(0x0101),
        Pid::from_const(0x0020),
    );
    for src in [a, b, c] {
        add_service(&mut mux, src, &pmt_section(&pa)).unwrap();
    }

    let set = slot_cat_set(&mux.slot_cat_packets());
    let (version, union) = check_cat_set(&set);
    let want: Vec<(u16, Pid)> = [(a, &a_entries), (b, &b_entries), (c, &c_entries)]
        .iter()
        .flat_map(|(src, entries)| {
            let mux = &mux;
            entries
                .iter()
                .map(move |(caid, pid)| (*caid, mux.slot_pid(*src, *pid).unwrap()))
        })
        .collect();
    assert_eq!(
        union, want,
        "the union is the expected deduplicated descriptor set"
    );

    // The set goes out back to back on 0x0001 with one continuous CC, and the
    // next emission (a source CAT packet) continues that CC.
    let source_cat = packet(CAT_PID, 0, 0x01);
    let mut ccs: Vec<u8> = Vec::new();
    for src in [a, b] {
        let (emitted, outcome, _seq) = mux.write_packet(src, &source_cat).unwrap();
        assert!(matches!(outcome, WriteOutcome::Written { slot_pid, .. } if slot_pid == CAT_PID));
        let emitted_ccs: Vec<u8> = emitted.chunks_exact(TS_PACKET_SIZE).map(cc_of).collect();
        for pkt in emitted.chunks_exact(TS_PACKET_SIZE) {
            assert_eq!(pid_of(pkt), CAT_PID, "slot CAT packets are on 0x0001");
        }
        assert!(
            emitted_ccs.len() >= set.len(),
            "at least one packet per section"
        );
        ccs.extend(emitted_ccs);
    }
    for w in ccs.windows(2) {
        assert_eq!(
            w[1],
            (w[0] + 1) & 0x0F,
            "CC continuous across sets and emissions: {ccs:?}"
        );
    }
    let (emitted, _, _) = mux.write_packet(a, &source_cat).unwrap();
    assert_eq!(
        cc_of(&emitted),
        (ccs[ccs.len() - 1] + 1) & 0x0F,
        "CC continues after the previous emission: {ccs:?}"
    );
    let emitted_set = slot_cat_set(&emitted);
    assert_eq!(check_cat_set(&emitted_set).0, version);
    assert_eq!(
        emitted_set
            .iter()
            .map(|s| (s.section_number, s.last_section_number, s.entries.clone()))
            .collect::<Vec<_>>(),
        set.iter()
            .map(|s| (s.section_number, s.last_section_number, s.entries.clone()))
            .collect::<Vec<_>>(),
        "a source CAT packet emits the whole set, unchanged"
    );

    // Unchanged content re-set: no version bump.
    mux.set_cat(a, &cat_section(&cat_with_private(&a_entries, 194)))
        .unwrap();
    assert_eq!(
        slot_cat_set(&mux.slot_cat_packets())[0].version,
        version,
        "unchanged content does not bump the version"
    );

    // A content change bumps the version once for the whole set.
    let a_entries2 = long_cat_entries(Pid::from_const(0x0A00), 2);
    mux.set_cat(a, &cat_section(&cat_with_private(&a_entries2, 194)))
        .unwrap();
    let set2 = slot_cat_set(&mux.slot_cat_packets());
    let (version2, union2) = check_cat_set(&set2);
    assert_eq!(
        version2,
        (version + 1) & 0x1F,
        "version bumps once per content change"
    );
    let want2: Vec<(u16, Pid)> = [(a, &a_entries2), (b, &b_entries), (c, &c_entries)]
        .iter()
        .flat_map(|(src, entries)| {
            let mux = &mux;
            entries
                .iter()
                .map(move |(caid, pid)| (*caid, mux.slot_pid(*src, *pid).unwrap()))
        })
        .collect();
    assert_eq!(union2, want2);
}

fn long_cat_entries(first: Pid, count: u16) -> Vec<(u16, Pid)> {
    (0..count)
        .map(|i| (0x0100_u16 + i, Pid::from_const(first.value() + i)))
        .collect()
}

// ---------- #5090: module CAID filter ----------

/// A PMT with one programme-level and one ES-level `CA_descriptor` of the
/// given system, on PIDs that differ per source so both services map.
fn pmt_one_system(program_number: u16, video: Pid, ecm: Pid, ca_system_id: u16) -> Vec<u8> {
    let prog_ca = ca_descriptor(ca_system_id, ecm);
    let es_ca = ca_descriptor(ca_system_id, ecm);
    let mut body = Vec::new();
    body.push(0x02);
    body.push(0);
    body.push(0);
    body.extend_from_slice(&program_number.to_be_bytes());
    body.push(0xC1);
    body.push(0x00);
    body.push(0x00);
    body.push(0xE0 | ((video.value() >> 8) as u8 & 0x1F));
    body.push(video.value() as u8);
    body.push(0xF0 | ((prog_ca.len() >> 8) as u8 & 0x0F));
    body.push(prog_ca.len() as u8);
    body.extend_from_slice(&prog_ca);
    body.push(0x1B);
    body.push(0xE0 | ((video.value() >> 8) as u8 & 0x1F));
    body.push(video.value() as u8);
    body.push(0xF0 | ((es_ca.len() >> 8) as u8 & 0x0F));
    body.push(es_ca.len() as u8);
    body.extend_from_slice(&es_ca);
    let section_length = body.len() - 3 + 4;
    body[1] = 0xB0 | ((section_length >> 8) as u8 & 0x0F);
    body[2] = (section_length & 0xFF) as u8;
    let crc = broadcast_common::crc32_mpeg2::compute(&body);
    body.extend_from_slice(&crc.to_be_bytes());
    body
}

fn ca_system_ids(loop_bytes: &[u8]) -> Vec<u16> {
    let loop_ = dvb_si::descriptors::DescriptorLoop::new(loop_bytes);
    loop_
        .raw_tags()
        .filter(|(tag, _)| *tag == 0x09)
        .map(|(_, body)| CaDescriptor::from_body(body).unwrap().ca_system_id)
        .collect()
}

const SYSTEM_A: u16 = 0x183D;
const SYSTEM_B: u16 = 0x0500;

fn two_system_sources() -> (CiSlotMux, ServiceKey, ServiceKey) {
    const A: SourceId = SourceId::new(1);
    const B: SourceId = SourceId::new(2);
    let pa = pmt_one_system(
        10,
        Pid::from_const(0x0100),
        Pid::from_const(0x0064),
        SYSTEM_A,
    );
    let pb = pmt_one_system(
        20,
        Pid::from_const(0x0200),
        Pid::from_const(0x0164),
        SYSTEM_B,
    );
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::never());
    add_service(&mut mux, A, &pmt_section(&pa)).unwrap();
    add_service(&mut mux, B, &pmt_section(&pb)).unwrap();
    let key_a = ServiceKey::new(A, ProgramNumber::new(10));
    let key_b = ServiceKey::new(B, ProgramNumber::new(20));
    (mux, key_a, key_b)
}

/// Assert every programme-level and ES-level descriptor of `ca_pmt` names
/// `system`, and at least one exists at each level when `expect_both`.
fn assert_only_system(ca_pmt: &[u8], system: u16, expect_both: bool) {
    let parsed = parse_ca_pmt(ca_pmt);
    let prog = ca_system_ids(parsed.program_ca_descriptors);
    let es: Vec<u16> = parsed
        .streams
        .iter()
        .flat_map(|s| ca_system_ids(s.ca_descriptors))
        .collect();
    assert!(
        prog.iter().all(|&id| id == system),
        "programme-level CAIDs {prog:04X?} must all be {system:#06X}"
    );
    assert!(
        es.iter().all(|&id| id == system),
        "ES-level CAIDs {es:04X?} must all be {system:#06X}"
    );
    if expect_both {
        assert!(!prog.is_empty(), "selected system's programme CA kept");
        assert!(!es.is_empty(), "selected system's ES CA kept");
    }
}

#[test]
fn caid_filter_keeps_only_the_modules_systems_and_still_maps_the_other_source() {
    const A: SourceId = SourceId::new(1);
    const B: SourceId = SourceId::new(2);
    let (mut mux, key_a, key_b) = two_system_sources();
    mux.set_module_caids(&[SYSTEM_A]);

    // Source B's service still maps its PIDs and appears in required_pids
    // though its CA descriptors are filtered away.
    let slot_b_video = mux.slot_pid(B, Pid::from_const(0x0200)).unwrap();
    assert!(mux.required_pids(B).contains(&slot_b_video));

    let updated_a = pmt_one_system(
        10,
        Pid::from_const(0x0100),
        Pid::from_const(0x0064),
        SYSTEM_A,
    );
    let updated_b = pmt_one_system(
        20,
        Pid::from_const(0x0200),
        Pid::from_const(0x0164),
        SYSTEM_B,
    );
    let ca_upd_a = update_service(&mut mux, A, &pmt_section(&updated_a)).unwrap();
    let ca_upd_b = update_service(&mut mux, B, &pmt_section(&updated_b)).unwrap();
    assert_only_system(&ca_upd_a, SYSTEM_A, true);
    assert_only_system(&ca_upd_b, SYSTEM_A, false);
    let parsed_b = parse_ca_pmt(&ca_upd_b);
    assert!(parsed_b.program_ca_descriptors.is_empty());
    assert!(parsed_b.streams.iter().all(|s| s.ca_descriptors.is_empty()));
    assert_eq!(parsed_b.program_number, 20);

    let ca_rem_b = remove_service(&mut mux, key_b).unwrap();
    assert_only_system(&ca_rem_b, SYSTEM_A, false);
    assert!(!remove_service(&mut mux, key_a).unwrap().is_empty());
}

#[test]
fn caid_filter_unset_carries_every_descriptor() {
    let (mut mux, _key_a, key_b) = two_system_sources();
    assert!(mux.module_caids().is_empty());
    let ca_b = remove_service(&mut mux, key_b).unwrap();
    let parsed = parse_ca_pmt(&ca_b);
    assert_eq!(ca_system_ids(parsed.program_ca_descriptors), vec![SYSTEM_B]);
    let es: Vec<u16> = parsed
        .streams
        .iter()
        .flat_map(|s| ca_system_ids(s.ca_descriptors))
        .collect();
    assert_eq!(es, vec![SYSTEM_B]);
}

#[test]
fn caid_filter_set_applies_to_selection_and_pins_unfiltered_bytes() {
    let pa = pmt_one_system(
        10,
        Pid::from_const(0x0100),
        Pid::from_const(0x0064),
        SYSTEM_A,
    );
    let section = pmt_section(&pa);

    let mut plain = CiSlotMux::new_with(QuarantineTimeout::never());
    let bytes_plain = add_service(&mut plain, SourceId::new(1), &section).unwrap();
    assert_eq!(
        bytes_plain,
        dvb_ci::builder::build_ca_pmt(
            &section,
            CaPmtListManagement::Only,
            CaPmtCmdId::OkDescrambling
        )
        .to_bytes()
        .unwrap(),
        "no CAIDs set: today's unfiltered bytes"
    );

    let mut filtered = CiSlotMux::new_with(QuarantineTimeout::never());
    filtered.set_module_caids(&[SYSTEM_A]);
    let ca = add_service(&mut filtered, SourceId::new(1), &section).unwrap();
    assert_only_system(&ca, SYSTEM_A, true);

    let ca_b = pmt_one_system(
        10,
        Pid::from_const(0x0100),
        Pid::from_const(0x0064),
        SYSTEM_B,
    );
    let mut other = CiSlotMux::new_with(QuarantineTimeout::never());
    other.set_module_caids(&[SYSTEM_A]);
    let ca = add_service(&mut other, SourceId::new(1), &pmt_section(&ca_b)).unwrap();
    assert!(
        parse_ca_pmt(&ca).program_ca_descriptors.is_empty(),
        "a service of another system keeps no unsupported descriptor"
    );
}

#[test]
fn slot_cat_is_not_filtered_by_module_caids() {
    const A: SourceId = SourceId::new(1);
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::never());
    mux.set_module_caids(&[SYSTEM_A]);
    let c = cat(&[(SYSTEM_B, Pid::from_const(0x0A28))]);
    mux.set_cat(A, &cat_section(&c)).unwrap();
    // #5110: the CAT binds on the source's first selection.
    let pa = pmt(
        1,
        Pid::from_const(0x0100),
        Pid::from_const(0x0100),
        Pid::from_const(0x0101),
        Pid::from_const(0x0020),
    );
    add_service(&mut mux, A, &pmt_section(&pa)).unwrap();
    let packets = mux.slot_cat_packets();
    let sections = slot_cat_packets_to_sections(&packets);
    let (_, entries, _) = slot_cat(&packets);
    assert!(
        entries.iter().any(|(caid, _)| *caid == SYSTEM_B),
        "the synthesised CAT is the sources' union, unfiltered: {entries:?}"
    );
    assert!(!sections.is_empty());
}

// ---------- #5091.1: reselect after a CA session reopen ----------

/// The list-management byte of a `ca_pmt` wire APDU (`9F 80 32 <len>
/// <list_management>` — the length form follows the tag).
fn list_management_byte(ca_pmt: &[u8]) -> u8 {
    let len_at = 3;
    let header = match ca_pmt[len_at] {
        0x80..=0xFE => 2,
        _ => 1,
    };
    ca_pmt[len_at + header]
}

/// `ca_pmt` bytes with the list-management byte replaced, so two selections
/// differing only in `only`/`add`/`update` compare equal.
fn with_list_management(ca_pmt: &[u8], value: u8) -> Vec<u8> {
    let mut out = ca_pmt.to_vec();
    let len_at = 3;
    let header = match ca_pmt[len_at] {
        0x80..=0xFE => 2,
        _ => 1,
    };
    out[len_at + header] = value;
    out
}

#[test]
fn reselect_ca_pmts_sends_only_then_add_with_the_original_numbers_and_keeps_maps() {
    const A: SourceId = SourceId::new(1);
    const B: SourceId = SourceId::new(2);
    let pa = pmt(
        5,
        Pid::from_const(0x0100),
        Pid::from_const(0x0100),
        Pid::from_const(0x0101),
        Pid::from_const(0x0020),
    );
    let pb = pmt(
        5,
        Pid::from_const(0x0100),
        Pid::from_const(0x0100),
        Pid::from_const(0x0101),
        Pid::from_const(0x0020),
    );
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::never());
    let ca_a = add_service(&mut mux, A, &pmt_section(&pa)).unwrap();
    let ca_b = add_service(&mut mux, B, &pmt_section(&pb)).unwrap();

    let num_before: Vec<(ServiceKey, Option<ProgramNumber>)> = mux
        .services()
        .map(|k| (k, mux.slot_program_number(k)))
        .collect();
    let pids_before: Vec<(SourceId, Pid, Option<Pid>)> =
        [(A, 0x0100u16), (A, 0x0101), (B, 0x0100), (B, 0x0101)]
            .into_iter()
            .map(|(s, p)| (s, Pid::from_const(p), mux.slot_pid(s, Pid::from_const(p))))
            .collect();

    let reselected = mux.reselect_ca_pmts().unwrap();
    assert_eq!(reselected.len(), 2);
    assert_eq!(
        list_management_byte(&reselected[0]),
        CaPmtListManagement::Only.to_u8(),
        "first reselected ca_pmt is only"
    );
    assert_eq!(
        list_management_byte(&reselected[1]),
        CaPmtListManagement::Add.to_u8(),
        "second reselected ca_pmt is add"
    );
    assert_eq!(
        with_list_management(&reselected[0], 0),
        with_list_management(&ca_a, 0)
    );
    assert_eq!(
        with_list_management(&reselected[1], 0),
        with_list_management(&ca_b, 0)
    );

    let num_after: Vec<(ServiceKey, Option<ProgramNumber>)> = mux
        .services()
        .map(|k| (k, mux.slot_program_number(k)))
        .collect();
    assert_eq!(num_before, num_after, "programme numbers unchanged");
    let pids_after: Vec<(SourceId, Pid, Option<Pid>)> = pids_before
        .iter()
        .map(|(s, p, _)| (*s, *p, mux.slot_pid(*s, *p)))
        .collect();
    assert_eq!(
        pids_before
            .iter()
            .map(|(s, p, sp)| (*s, *p, *sp))
            .collect::<Vec<_>>(),
        pids_after,
        "pid map unchanged"
    );
    for slot in [
        Pid::from_const(0x0100),
        Pid::from_const(0x0101),
        Pid::from_const(0x0020),
    ] {
        assert!(!mux.is_pid_quarantined(slot));
        assert!(!mux.is_pid_quarantined(mux.slot_pid(A, slot).unwrap()));
    }
    assert!(mux.reselect_ca_pmts().is_ok_and(|r| r == reselected));

    // A deselect leaves a quarantined programme number and PID; reselect
    // leaves them untouched too.
    let pc = pmt(
        7,
        Pid::from_const(0x0300),
        Pid::from_const(0x0300),
        Pid::from_const(0x0301),
        Pid::from_const(0x0302),
    );
    add_service(&mut mux, SourceId::new(3), &pmt_section(&pc)).unwrap();
    let removed = ServiceKey::new(SourceId::new(3), ProgramNumber::new(7));
    let removed_number = mux.slot_program_number(removed).unwrap();
    let removed_video = mux
        .slot_pid(SourceId::new(3), Pid::from_const(0x0300))
        .unwrap();
    let _ = remove_service(&mut mux, removed).unwrap();
    assert!(mux.is_pid_quarantined(removed_video));
    let reselected2 = mux.reselect_ca_pmts().unwrap();
    assert_eq!(reselected2.len(), 2);
    assert_eq!(
        with_list_management(&reselected2[0], 0),
        with_list_management(&ca_a, 0)
    );
    assert_eq!(
        with_list_management(&reselected2[1], 0),
        with_list_management(&ca_b, 0)
    );
    assert!(mux.is_pid_quarantined(removed_video));
    assert_eq!(mux.slot_program_number(removed), None);
    assert_ne!(Some(removed_number), num_before[0].1);
    assert_ne!(Some(removed_number), num_before[1].1);
    assert_eq!(
        mux.slot_program_number(ServiceKey::new(A, ProgramNumber::new(5))),
        num_before[0].1
    );
}

#[test]
fn reselect_ca_pmts_of_empty_selection_is_empty() {
    let mux = CiSlotMux::new_with(QuarantineTimeout::never());
    assert!(mux.reselect_ca_pmts().unwrap().is_empty());
}

// ---------- #5091.2: reverse programme lookup ----------

#[test]
fn service_for_slot_program_round_trips_with_colliding_source_numbers() {
    const A: SourceId = SourceId::new(1);
    const B: SourceId = SourceId::new(2);
    let pa = pmt(
        5,
        Pid::from_const(0x0100),
        Pid::from_const(0x0100),
        Pid::from_const(0x0101),
        Pid::from_const(0x0020),
    );
    let pb = pmt(
        5,
        Pid::from_const(0x0200),
        Pid::from_const(0x0200),
        Pid::from_const(0x0201),
        Pid::from_const(0x0022),
    );
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::never());
    let _ = add_service(&mut mux, A, &pmt_section(&pa)).unwrap();
    let _ = add_service(&mut mux, B, &pmt_section(&pb)).unwrap();
    let key_a = ServiceKey::new(A, ProgramNumber::new(5));
    let key_b = ServiceKey::new(B, ProgramNumber::new(5));
    let num_a = mux.slot_program_number(key_a).unwrap();
    let num_b = mux.slot_program_number(key_b).unwrap();
    assert_ne!(
        num_a, num_b,
        "colliding source numbers get distinct slot numbers"
    );
    assert_eq!(num_a.value(), 5, "first keeps the source number");

    for key in [key_a, key_b] {
        let slot = mux.slot_program_number(key).unwrap();
        assert_eq!(mux.service_for_slot_program(slot.value()), Some(key));
    }
    assert_eq!(mux.service_for_slot_program(0), None);
    assert_eq!(mux.service_for_slot_program(0xFFFE), None);

    let _ = remove_service(&mut mux, key_b).unwrap();
    assert_eq!(
        mux.service_for_slot_program(num_b.value()),
        None,
        "a removed service's number is no longer allocated"
    );
    assert_eq!(mux.service_for_slot_program(num_a.value()), Some(key_a));
}
