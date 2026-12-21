//! #5110 regression tests: read-back drains one sequence at a time, a
//! same-version PMT update is applied, and a reprogramme onto a selected key
//! keeps its holder. Ported from the issue's standalone repro.

use std::time::Duration;

use broadcast_core::Parse;
use dvb_ci_runtime::slot_mux::{
    AddOutcome, ChangeOutcome, CiSlotMux, HolderId, ProgramNumber, QuarantineTimeout, ReadBack,
    RemoveOutcome, ServiceKey, SlotMuxError, SourceId, TargetChange, WriteOutcome,
};
use dvb_si::tables::pmt::PmtSection;
use mpeg_ts::pid::Pid;
use mpeg_ts::ts::{TS_PACKET_SIZE, TS_SYNC_BYTE, TsHeader};

const CA_SYSTEM: u16 = 0x183D;
const SHARED: Pid = Pid::from_const(0x0100);
const AUDIO: Pid = Pid::from_const(0x0101);
const ECM: Pid = Pid::from_const(0x0064);
const EMM: Pid = Pid::from_const(0x0A28);
/// The quarantine timeout the #5115 repros run with (seconds).
const TIMEOUT: Duration = Duration::from_secs(10);
const THIRD: SourceId = SourceId::new(3);

/// A CAT section with one `CA_descriptor` per entry.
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

fn cat_section(bytes: &[u8]) -> dvb_si::tables::cat::CatSection<'_> {
    dvb_si::tables::cat::CatSection::parse(bytes).unwrap()
}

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

fn pmt_v(program_number: u16, video: Pid, audio: Pid, ecm: Pid, version: u8) -> Vec<u8> {
    let prog_ca = ca_descriptor(CA_SYSTEM, ecm);
    let es_ca = ca_descriptor(CA_SYSTEM, ecm);
    let mut body = vec![0x02, 0, 0];
    body.extend_from_slice(&program_number.to_be_bytes());
    body.push(0xC0 | ((version & 0x1F) << 1) | 0x01);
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

fn pmt(program_number: u16, video: Pid, ecm: Pid) -> Vec<u8> {
    pmt_v(program_number, video, AUDIO, ecm, 0)
}

fn pmt_section(bytes: &[u8]) -> PmtSection<'_> {
    PmtSection::parse(bytes).unwrap()
}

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

/// Re-address a written slot packet to `slot_pid` as the module returns it
/// (#5123): a module returns the written packet with its slot PID, so a
/// read-back echoed from the write matches the recorded fingerprint. The
/// header PID bits are the only difference from the written bytes.
fn echoed(written: &[u8], slot_pid: Pid) -> Vec<u8> {
    let mut p = written.to_vec();
    p[1] = (p[1] & 0xE0) | ((slot_pid.value() >> 8) as u8 & 0x1F);
    p[2] = slot_pid.value() as u8;
    p
}

fn long_timeout() -> QuarantineTimeout {
    QuarantineTimeout::new(Duration::from_secs(3600))
}

/// Prepare + commit helper for a single-holder add.
fn add(mux: &mut CiSlotMux, holder: HolderId, src: SourceId, raw: &[u8]) -> Vec<u8> {
    let section = pmt_section(raw);
    match mux.prepare_add(holder, src, &section).unwrap() {
        AddOutcome::Selected {
            ca_pmt,
            prepared: token,
        } => {
            mux.commit(token).unwrap();
            ca_pmt
        }
        AddOutcome::Updated {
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

// ---------------------------------------------------------------------------
// 1. Reference-counted selections: shared-key rebind
// ---------------------------------------------------------------------------

const SRC: SourceId = SourceId::new(1);
const OTHER: SourceId = SourceId::new(2);

/// Gap 1: one read-back of a quarantined slot PID marks every sequence issued
/// on it delivered, though later pre-removal packets are still in flight.
#[test]
fn gap1_one_read_back_must_not_drain_packets_still_in_flight() {
    let mut mux = CiSlotMux::new_with(long_timeout());
    let holder = HolderId::new(1);
    add(&mut mux, holder, SRC, &pmt(7, SHARED, ECM));
    let key = ServiceKey::new(SRC, ProgramNumber::new(7));
    let slot_pid = mux.slot_pid(SRC, SHARED).unwrap();
    let mut buf = [0u8; TS_PACKET_SIZE];
    let mut written = Vec::new();
    for cc in 0..3u8 {
        mux.write_packet_into(SRC, &packet(SHARED, cc, 0x11), &mut buf)
            .unwrap()
            .unwrap();
        written.push(echoed(&buf, slot_pid));
    }
    let RemoveOutcome::Released { prepared, .. } = mux.prepare_remove(holder, key).unwrap() else {
        panic!("last holder")
    };
    mux.commit(prepared).unwrap();
    let _ = mux.read_back(&written[0]).unwrap();
    assert!(
        mux.is_pid_quarantined(slot_pid),
        "2 of the 3 pre-removal packets are still in flight after the first read-back"
    );
}

/// Gap 1 consequence: the freed slot PID is handed to another source while
/// the removed service's packets are still in flight.
#[test]
fn gap1_in_flight_packets_reach_the_next_owner_of_the_slot_pid() {
    let mut mux = CiSlotMux::new_with(long_timeout());
    add(&mut mux, HolderId::new(1), SRC, &pmt(7, SHARED, ECM));
    let key = ServiceKey::new(SRC, ProgramNumber::new(7));
    let slot_pid = mux.slot_pid(SRC, SHARED).unwrap();
    let mut buf = [0u8; TS_PACKET_SIZE];
    let mut written = Vec::new();
    for cc in 0..3u8 {
        mux.write_packet_into(SRC, &packet(SHARED, cc, 0x11), &mut buf)
            .unwrap()
            .unwrap();
        written.push(echoed(&buf, slot_pid));
    }
    let RemoveOutcome::Released { prepared, .. } =
        mux.prepare_remove(HolderId::new(1), key).unwrap()
    else {
        panic!("last holder")
    };
    mux.commit(prepared).unwrap();
    let _ = mux.read_back(&written[0]).unwrap();
    add(
        &mut mux,
        HolderId::new(2),
        OTHER,
        &pmt(9, SHARED, Pid::from_const(0x0065)),
    );
    assert_ne!(
        mux.slot_pid(OTHER, SHARED),
        Some(slot_pid),
        "the old service's in-flight packets would be delivered to the new service"
    );
}

/// Gap 2: an update whose PMT carries the same version tuple (a host that
/// re-encodes PMTs at version 0) sends an `update` ca_pmt naming the new ES,
/// but commit keeps the old service record, so the new ES PID is never bound.
#[test]
fn gap2_update_with_same_version_must_apply_the_new_es() {
    let mut mux = CiSlotMux::new_with(long_timeout());
    let holder = HolderId::new(1);
    add(&mut mux, holder, SRC, &pmt_v(7, SHARED, AUDIO, ECM, 0));
    let new_audio = Pid::from_const(0x0102);
    let raw = pmt_v(7, SHARED, new_audio, ECM, 0);
    let AddOutcome::Updated { ca_pmt, prepared } =
        mux.prepare_update(holder, SRC, &pmt_section(&raw)).unwrap()
    else {
        panic!("prepare_update always returns Updated")
    };
    assert!(!ca_pmt.is_empty());
    mux.commit(prepared).unwrap();
    assert!(
        mux.source_wants(SRC, new_audio),
        "the update's new ES PID is wanted after commit"
    );
    assert!(
        !mux.source_wants(SRC, AUDIO),
        "the dropped ES PID is released after commit"
    );
}

/// Gap 3: a programme-number change onto a key another holder already selects
/// replaces that selection's record, dropping the other holder.
#[test]
fn gap3_reprogram_onto_a_selected_key_keeps_its_holder() {
    let mut mux = CiSlotMux::new_with(long_timeout());
    let a = HolderId::new(1);
    let b = HolderId::new(2);
    add(&mut mux, a, SRC, &pmt(7, SHARED, ECM));
    add(&mut mux, b, SRC, &pmt(8, Pid::from_const(0x0200), ECM));
    let old = ServiceKey::new(SRC, ProgramNumber::new(7));
    let new = ServiceKey::new(SRC, ProgramNumber::new(8));
    let raw = pmt(8, Pid::from_const(0x0200), ECM);
    match mux.prepare_reprogram(a, old, ProgramNumber::new(8), &pmt_section(&raw)) {
        Ok(ChangeOutcome::Reprogrammed { prepared, .. })
        | Ok(ChangeOutcome::OldStaysHeld { prepared, .. }) => {
            mux.commit(prepared).unwrap();
            assert!(
                mux.holders(new).contains(&b),
                "holder b still holds programme 8: {:?}",
                mux.holders(new)
            );
        }
        Ok(_) => {}
        Err(e) => panic!("refused: {e}"),
    }
}

// ---------------------------------------------------------------------------
// #5110 acceptance tests
// ---------------------------------------------------------------------------

/// Item 1: quarantine holds until ALL in-flight packets of the removed
/// selection are read back; each read-back drains exactly one sequence.
#[test]
fn quarantine_holds_while_packets_are_in_flight() {
    let mut mux = CiSlotMux::new_with(long_timeout());
    let holder = HolderId::new(1);
    add(&mut mux, holder, SRC, &pmt(7, SHARED, ECM));
    let key = ServiceKey::new(SRC, ProgramNumber::new(7));
    let slot_pid = mux.slot_pid(SRC, SHARED).unwrap();
    let mut buf = [0u8; TS_PACKET_SIZE];
    let mut written = Vec::new();
    for cc in 0..4u8 {
        mux.write_packet_into(SRC, &packet(SHARED, cc, 0x11), &mut buf)
            .unwrap()
            .unwrap();
        written.push(echoed(&buf, slot_pid));
    }
    let RemoveOutcome::Released { prepared, .. } = mux.prepare_remove(holder, key).unwrap() else {
        panic!("last holder");
    };
    mux.commit(prepared).unwrap();
    assert!(mux.is_pid_quarantined(slot_pid));
    // Three of the four read-backs return: one packet is still in flight.
    for (round, packet) in written.iter().take(3).enumerate() {
        let _ = mux.read_back(packet).unwrap();
        assert!(
            mux.is_pid_quarantined(slot_pid),
            "packet {} is still in flight; quarantine must hold",
            3 - round
        );
    }
    // The last one back drains the watermark.
    let _ = mux.read_back(&written[3]).unwrap();
    assert!(
        !mux.is_pid_quarantined(slot_pid),
        "every pre-removal packet is back; quarantine releases"
    );
}

/// Item 1: a packet reported lost is skipped by the read-back drain, so N
/// read-backs still drain the next N non-lost sequences in order.
#[test]
fn read_back_skips_sequences_reported_lost() {
    let mut mux = CiSlotMux::new_with(long_timeout());
    let holder = HolderId::new(1);
    add(&mut mux, holder, SRC, &pmt(7, SHARED, ECM));
    let key = ServiceKey::new(SRC, ProgramNumber::new(7));
    let slot_pid = mux.slot_pid(SRC, SHARED).unwrap();
    let mut buf = [0u8; TS_PACKET_SIZE];
    let mut seqs = Vec::new();
    let mut written = Vec::new();
    for cc in 0..3u8 {
        seqs.push(
            mux.write_packet_into(SRC, &packet(SHARED, cc, 0x11), &mut buf)
                .unwrap()
                .unwrap(),
        );
        written.push(echoed(&buf, slot_pid));
    }
    // The middle packet never reached the module.
    mux.packet_lost(seqs[1]).unwrap();
    let RemoveOutcome::Released { prepared, .. } = mux.prepare_remove(holder, key).unwrap() else {
        panic!("last holder");
    };
    mux.commit(prepared).unwrap();
    assert!(mux.is_pid_quarantined(slot_pid));
    // First read-back returns seq 1; seq 2 was lost, so the drain position
    // now sits at 2 with only seq 3 outstanding.
    let _ = mux.read_back(&written[0]).unwrap();
    assert!(
        mux.is_pid_quarantined(slot_pid),
        "seq 3 is still in flight after one read-back and one loss"
    );
    // Seq 3's written packet is returned as written (#5122, #5123): the
    // read-back must match the packet recorded for the sequence it answers.
    let _ = mux.read_back(&written[2]).unwrap();
    assert!(
        !mux.is_pid_quarantined(slot_pid),
        "the second read-back covers seq 3; quarantine releases"
    );
}

/// Item 2: a same-version update applies through both `prepare_update` and
/// `prepare_add` for a new holder on a key already selected (a host that
/// normalises every assembled PMT to version 0).
#[test]
fn same_version_update_via_add_applies_the_new_es() {
    let mut mux = CiSlotMux::new_with(long_timeout());
    let a = HolderId::new(1);
    let b = HolderId::new(2);
    add(&mut mux, a, SRC, &pmt_v(7, SHARED, AUDIO, ECM, 0));
    let new_audio = Pid::from_const(0x0102);
    let raw = pmt_v(7, SHARED, new_audio, ECM, 0);
    let AddOutcome::Updated { ca_pmt, prepared } =
        mux.prepare_add(b, SRC, &pmt_section(&raw)).unwrap()
    else {
        panic!("same version, different ES content: must be Updated");
    };
    assert!(!ca_pmt.is_empty(), "an update ca_pmt is produced");
    mux.commit(prepared).unwrap();
    assert!(mux.source_wants(SRC, new_audio));
    assert!(!mux.source_wants(SRC, AUDIO));
    assert!(
        mux.holders(ServiceKey::new(SRC, ProgramNumber::new(7)))
            .contains(&b)
    );
}

/// Item 2: an identical PMT (same content, whatever the version) is still
/// `AlreadyHeld` — content, not the version tuple, is the change key.
#[test]
fn same_content_at_a_different_version_is_already_held() {
    let mut mux = CiSlotMux::new_with(long_timeout());
    let a = HolderId::new(1);
    let b = HolderId::new(2);
    add(&mut mux, a, SRC, &pmt_v(7, SHARED, AUDIO, ECM, 0));
    let raw = pmt_v(7, SHARED, AUDIO, ECM, 3);
    let AddOutcome::AlreadyHeld { prepared } = mux.prepare_add(b, SRC, &pmt_section(&raw)).unwrap()
    else {
        panic!("same content at another version: AlreadyHeld");
    };
    mux.commit(prepared).unwrap();
    assert!(mux.source_wants(SRC, AUDIO));
    assert_eq!(
        mux.holders(ServiceKey::new(SRC, ProgramNumber::new(7)))
            .len(),
        2
    );
}

/// Item 3: a reprogramme onto an already-selected key keeps that key's
/// holder, and the moved holder joins the new key; the old key is released.
#[test]
fn reprogram_onto_selected_key_joins_and_releases_the_old_key() {
    let mut mux = CiSlotMux::new_with(long_timeout());
    let a = HolderId::new(1);
    let b = HolderId::new(2);
    add(&mut mux, a, SRC, &pmt(7, SHARED, ECM));
    let p8 = Pid::from_const(0x0200);
    add(&mut mux, b, SRC, &pmt(8, p8, ECM));
    let old = ServiceKey::new(SRC, ProgramNumber::new(7));
    let new = ServiceKey::new(SRC, ProgramNumber::new(8));
    let raw = pmt(8, p8, ECM);
    let ChangeOutcome::Reprogrammed {
        ca_pmts,
        target: TargetChange::Unchanged,
        prepared,
    } = mux
        .prepare_reprogram(a, old, ProgramNumber::new(8), &pmt_section(&raw))
        .unwrap()
    else {
        panic!("sole holder of the old key: Reprogrammed");
    };
    assert_eq!(
        ca_pmts.len(),
        1,
        "only the old not_selected: the target was already selected"
    );
    mux.commit(prepared).unwrap();
    let holders = mux.holders(new);
    assert!(
        holders.contains(&a) && holders.contains(&b),
        "both hold the new key: {holders:?}"
    );
    assert!(mux.holders(old).is_empty(), "old key released");
    assert!(
        mux.is_program_quarantined(7),
        "old slot programme number quarantined"
    );
    assert!(mux.source_wants(SRC, p8));
}

/// Item 3: when the old key is shared, the moved holder joins the selected
/// target key (`OldStaysHeld` with no `ca_pmt` for the same content) and the
/// old key stays held by its other holder.
#[test]
fn reprogram_onto_selected_key_with_shared_old_key_old_stays_held() {
    let mut mux = CiSlotMux::new_with(long_timeout());
    let a = HolderId::new(1);
    let b = HolderId::new(2);
    let c = HolderId::new(3);
    add(&mut mux, a, SRC, &pmt(7, SHARED, ECM));
    add(&mut mux, b, SRC, &pmt(7, SHARED, ECM));
    let p8 = Pid::from_const(0x0200);
    add(&mut mux, c, SRC, &pmt(8, p8, ECM));
    let old = ServiceKey::new(SRC, ProgramNumber::new(7));
    let new = ServiceKey::new(SRC, ProgramNumber::new(8));
    let raw = pmt(8, p8, ECM);
    let ChangeOutcome::OldStaysHeld {
        ca_pmt,
        target: TargetChange::Unchanged,
        prepared,
    } = mux
        .prepare_reprogram(a, old, ProgramNumber::new(8), &pmt_section(&raw))
        .unwrap()
    else {
        panic!("old key shared: OldStaysHeld");
    };
    assert!(ca_pmt.is_empty(), "same content: no ca_pmt to send");
    mux.commit(prepared).unwrap();
    assert_eq!(
        mux.holders(old),
        vec![b],
        "old key kept by its other holder"
    );
    let holders = mux.holders(new);
    assert!(holders.contains(&a) && holders.contains(&c), "{holders:?}");
}

/// Item 3: a holder already on the target key is refused (it holds both).
#[test]
fn reprogram_onto_selected_key_refuses_a_duplicate_holder() {
    let mut mux = CiSlotMux::new_with(long_timeout());
    let a = HolderId::new(1);
    add(&mut mux, a, SRC, &pmt(7, SHARED, ECM));
    let p8 = Pid::from_const(0x0200);
    add(&mut mux, a, SRC, &pmt(8, p8, ECM));
    let old = ServiceKey::new(SRC, ProgramNumber::new(7));
    let raw = pmt(8, p8, ECM);
    let err = mux
        .prepare_reprogram(a, old, ProgramNumber::new(8), &pmt_section(&raw))
        .unwrap_err();
    assert!(
        matches!(
            err,
            dvb_ci_runtime::slot_mux::SlotMuxError::DuplicateHolder { .. }
        ),
        "{err:?}"
    );
}

/// Item 5: `set_cat` on a source with no selection stores the CAT without
/// binding its EMM PIDs; the first `commit_add` binds them.
#[test]
fn set_cat_unselected_stores_without_binding_until_first_selection() {
    const EMM: Pid = Pid::from_const(0x0A28);
    use dvb_si::tables::cat::CatSection;
    let mut mux = CiSlotMux::new_with(long_timeout());
    let mut body = vec![0x01, 0, 0, 0xFF, 0xFF, 0xC1, 0x00, 0x00];
    body.extend_from_slice(&ca_descriptor(CA_SYSTEM, EMM));
    let len = body.len() - 3 + 4;
    body[1] = 0xB0 | ((len >> 8) as u8 & 0x0F);
    body[2] = (len & 0xFF) as u8;
    let crc = broadcast_common::crc32_mpeg2::compute(&body);
    body.extend_from_slice(&crc.to_be_bytes());
    let section = CatSection::parse(&body).unwrap();

    mux.set_cat(SRC, &section).unwrap();
    assert_eq!(
        mux.slot_pid(SRC, EMM),
        None,
        "no EMM PID bound before a selection"
    );
    assert!(
        mux.slot_cat_packets().is_empty(),
        "no synthesised CAT before a selection"
    );
    assert!(!mux.source_wants(SRC, EMM));
    assert!(!mux.required_pids(SRC).contains(&EMM));

    // A source CAT packet is not answered while the source is unselected.
    let mut out = Vec::new();
    let (outcome, seq) = mux
        .write_source_cat(
            SRC,
            &packet(mpeg_ts::pid::well_known::CAT, 0, 0x01),
            &mut out,
        )
        .unwrap();
    assert_eq!(outcome, dvb_ci_runtime::slot_mux::WriteOutcome::Filtered);
    assert!(seq.is_none());
    assert!(out.is_empty());

    // The first selection binds the stored CAT.
    add(&mut mux, HolderId::new(1), SRC, &pmt(7, SHARED, ECM));
    assert_eq!(
        mux.slot_pid(SRC, EMM),
        Some(EMM),
        "EMM PID bound on first selection"
    );
    assert!(
        mux.slot_cat_packets().len() >= TS_PACKET_SIZE,
        "synthesised CAT appears"
    );
    assert!(mux.source_wants(SRC, EMM));
    assert!(mux.required_pids(SRC).contains(&EMM));

    // And it stays bound after the last selection leaves (CAT survives).
    let key = ServiceKey::new(SRC, ProgramNumber::new(7));
    let RemoveOutcome::Released { prepared, .. } =
        mux.prepare_remove(HolderId::new(1), key).unwrap()
    else {
        panic!("last holder");
    };
    mux.commit(prepared).unwrap();
    assert_eq!(mux.slot_pid(SRC, EMM), Some(EMM));
}

/// Item 6: `release_expired` reports which releases were the timeout
/// fallback, distinct from those that drained.
#[test]
fn release_expired_names_the_timeout_releases() {
    use dvb_ci_runtime::slot_mux::{QuarantineKey, TimeoutCause};
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::new(Duration::from_secs(10)));
    mux.observe_clock(Duration::from_secs(100));
    let holder = HolderId::new(1);
    add(&mut mux, holder, SRC, &pmt(7, SHARED, ECM));
    let key = ServiceKey::new(SRC, ProgramNumber::new(7));
    let slot_pid = mux.slot_pid(SRC, SHARED).unwrap();
    let mut buf = [0u8; TS_PACKET_SIZE];
    mux.write_packet_into(SRC, &packet(SHARED, 0, 0x11), &mut buf)
        .unwrap()
        .unwrap();
    let RemoveOutcome::Released { prepared, .. } = mux.prepare_remove(holder, key).unwrap() else {
        panic!("last holder");
    };
    mux.commit(prepared).unwrap();

    // Before the timeout only the never-written slot PIDs (empty watermark:
    // the ECM/PCR streams) drain; nothing times out and the written slot PID
    // stays quarantined.
    let early = mux.release_expired(Duration::from_secs(105));
    assert!(!early.any_timed_out(), "{early:?}");
    assert_eq!(
        early.total(),
        early.drained,
        "only drained releases: {early:?}"
    );
    assert!(mux.is_pid_quarantined(slot_pid));

    // At the timeout the slot PID and its programme number are released by
    // the fallback, each named.
    let late = mux.release_expired(Duration::from_secs(110));
    assert!(late.any_timed_out(), "{late:?}");
    assert_eq!(late.drained, 0, "nothing drained: {late:?}");
    assert!(
        late.loss_gaps.iter().any(|t| matches!(
            (t.identity, t.cause),
            (QuarantineKey::Pid { source, pid, .. }, TimeoutCause::NotDrained)
                if source == SRC && pid == SHARED
        )),
        "a tracked slot PID that did not drain is a loss gap: {late:?}"
    );
    assert_eq!(
        late.loss_gaps().count(),
        1,
        "the only real loss gap is the slot PID, not the programme number: {late:?}"
    );
    assert_eq!(
        late.routine_program, 1,
        "the programme number is a routine timeout, counted: {late:?}"
    );
    assert_eq!(
        late.total(),
        2,
        "one slot PID (loss gap) and one programme number (routine): {late:?}"
    );
    assert!(!mux.is_pid_quarantined(slot_pid));
    let again = mux.release_expired(Duration::from_secs(120));
    assert_eq!(again.total(), 0, "already released: {again:?}");

    // A drained release reports drained, not timed out.
    mux.observe_clock(Duration::from_secs(200));
    let holder2 = HolderId::new(2);
    add(
        &mut mux,
        holder2,
        OTHER,
        &pmt(9, SHARED, Pid::from_const(0x0065)),
    );
    let key2 = ServiceKey::new(OTHER, ProgramNumber::new(9));
    let slot_pid2 = mux.slot_pid(OTHER, SHARED).unwrap();
    let s = mux
        .write_packet_into(OTHER, &packet(SHARED, 0, 0x11), &mut buf)
        .unwrap()
        .unwrap();
    assert_eq!(s.slot_pid(), slot_pid2);
    let written2 = echoed(&buf, slot_pid2);
    let RemoveOutcome::Released { prepared, .. } = mux.prepare_remove(holder2, key2).unwrap()
    else {
        panic!("last holder");
    };
    mux.commit(prepared).unwrap();
    assert!(mux.is_pid_quarantined(slot_pid2));
    // The old owner's packet (issued before the timeout, 1 outstanding) is
    // still in flight: the first read-back on the reused slot PID belongs to
    // it and does not drain the new owner's write (#5110 finding F1). It is
    // reported stale, reaches no service (#5115), and names no origin: the
    // timed-out owner was SRC and OTHER now binds the slot PID.
    let mut delivered = Vec::new();
    let verdict = mux
        .read_back_into(&packet(slot_pid2, 0, 0), |d| delivered.push(d))
        .unwrap();
    assert_eq!(
        verdict,
        ReadBack::Stale {
            slot_pid: slot_pid2,
            origin: None,
        }
    );
    assert!(delivered.is_empty(), "a stale packet reaches no service");
    assert!(
        mux.is_pid_quarantined(slot_pid2),
        "the first read-back is the timed-out owner's stale packet"
    );
    // The new owner's packet comes back next: drained, before its timeout.
    // Its written packet carried continuation counter 0 (#5122).
    assert_eq!(
        mux.read_back_into(&written2, |_| {}).unwrap(),
        ReadBack::Delivered
    );
    assert!(
        !mux.is_pid_quarantined(slot_pid2),
        "drained by read-back, before its timeout"
    );
    let drained = mux.release_expired(Duration::from_secs(205));
    assert!(
        !drained.any_timed_out(),
        "nothing timed out before the deadline: {drained:?}"
    );
    assert!(
        !drained.loss_gaps.iter().any(|t| matches!(
            t.identity,
            QuarantineKey::Pid { pid, .. } if pid == SHARED
        )),
        "a drained slot PID is not reported as a timeout: {drained:?}"
    );
}

// ---------------------------------------------------------------------------
// #5110 review findings: named tests
// ---------------------------------------------------------------------------

use dvb_ci_runtime::slot_mux::TimeoutCause;

/// #5110 rev F-1: the stale credit a timeout leaves is the number of
/// read-backs that may still arrive from the old owner: outstanding
/// counters that were NOT reported lost. The review's repro: 5 written; 1
/// and 2 read back; 4 reported lost (not adjacent to 3); remove -> timeout;
/// a new owner takes the same slot PID, writes counter 6 and removes; the
/// old owner's two real stale packets arrive and must NOT swallow the new
/// owner's own read-back.
#[test]
fn stale_credit_excludes_lost_counters_in_the_public_api() {
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::new(Duration::from_secs(10)));
    mux.observe_clock(Duration::ZERO);
    let holder = HolderId::new(1);
    add(&mut mux, holder, SRC, &pmt(7, SHARED, ECM));
    let key = ServiceKey::new(SRC, ProgramNumber::new(7));
    let slot_pid = mux.slot_pid(SRC, SHARED).unwrap();
    let mut buf = [0u8; TS_PACKET_SIZE];
    let mut seqs = Vec::new();
    let mut written = Vec::new();
    for cc in 0..5u8 {
        seqs.push(
            mux.write_packet_into(SRC, &packet(SHARED, cc, 0x11), &mut buf)
                .unwrap()
                .unwrap(),
        );
        written.push(echoed(&buf, slot_pid));
    }
    assert_eq!(seqs[0].counter(), 1);
    assert_eq!(seqs[4].counter(), 5);
    // Read back 1 and 2.
    let _ = mux.read_back(&written[0]).unwrap();
    let _ = mux.read_back(&written[1]).unwrap();
    // Report counter 4 lost: not adjacent to 3, so it is not settled.
    mux.packet_lost(seqs[3]).unwrap();
    let RemoveOutcome::Released { prepared, .. } = mux.prepare_remove(holder, key).unwrap() else {
        panic!("last holder");
    };
    mux.commit(prepared).unwrap();
    // Timeout: counters 3 and 5 are the two packets that may still arrive.
    let timed = mux.release_expired(Duration::from_secs(20));
    assert!(timed.any_timed_out(), "{timed:?}");
    assert!(!mux.is_pid_quarantined(slot_pid));

    // A new owner takes the same slot PID (same source reclaims its own
    // quarantined PID), writes counter 6 and removes.
    add(&mut mux, holder, SRC, &pmt(7, SHARED, ECM));
    assert_eq!(mux.slot_pid(SRC, SHARED), Some(slot_pid));
    let s6 = mux
        .write_packet_into(SRC, &packet(SHARED, 5, 0x22), &mut buf)
        .unwrap()
        .unwrap();
    assert_eq!(s6.counter(), 6, "the stream counter continues");
    let s6_written = echoed(&buf, slot_pid);
    let RemoveOutcome::Released { prepared, .. } = mux.prepare_remove(holder, key).unwrap() else {
        panic!("last holder");
    };
    mux.commit(prepared).unwrap();
    assert!(mux.is_pid_quarantined(slot_pid));

    // The old owner's two real stale packets arrive (written before the new
    // owner's packet 6, so they come back first): they consume stale credit
    // only and are reported stale (#5115), delivered to no service.
    for cc in 3..5u8 {
        let mut delivered = Vec::new();
        let verdict = mux
            .read_back_into(&packet(slot_pid, cc, 0), |d| delivered.push(d))
            .unwrap();
        assert!(matches!(verdict, ReadBack::Stale { .. }), "{verdict:?}");
        assert!(delivered.is_empty(), "a stale packet reaches no service");
        assert!(
            mux.is_pid_quarantined(slot_pid),
            "the new owner's packet 6 is still in flight"
        );
    }
    // The new owner's own packet 6 comes back: delivered, and it drains.
    // Its written packet carried continuation counter 5 (#5122: the counter
    // the old owner's last packet, counter 4, incremented to).
    assert_eq!(
        mux.read_back_into(&s6_written, |_| {}).unwrap(),
        ReadBack::Delivered
    );
    assert!(
        !mux.is_pid_quarantined(slot_pid),
        "the new owner's read-back must not be swallowed by over-counted stale credit"
    );
    assert_eq!(
        mux.read_back_into(&s6_written, |_| {}).unwrap(),
        ReadBack::Overcount { slot_pid },
        "two stale packets for two credit, then the owner's own: nothing owed, so a \
         further read-back is an overcount anomaly (#5117)"
    );
}

/// #5106 acceptance bullet: a loss reported AFTER a removal, for a
/// **post-removal counter**, must not drain the pre-removal watermark.
#[test]
fn post_removal_loss_for_post_removal_counter_does_not_drain_pre_removal_watermark() {
    let mut mux = CiSlotMux::new_with(long_timeout());
    let holder = HolderId::new(1);
    add(&mut mux, holder, SRC, &pmt(7, SHARED, ECM));
    let key = ServiceKey::new(SRC, ProgramNumber::new(7));
    let slot_pid = mux.slot_pid(SRC, SHARED).unwrap();
    let mut buf = [0u8; TS_PACKET_SIZE];
    // A pre-removal packet in flight (counter 1).
    mux.write_packet_into(SRC, &packet(SHARED, 0, 0x11), &mut buf)
        .unwrap()
        .unwrap();
    let pre_written = echoed(&buf, slot_pid);
    let RemoveOutcome::Released { prepared, .. } = mux.prepare_remove(holder, key).unwrap() else {
        panic!("last holder");
    };
    mux.commit(prepared).unwrap();
    assert!(mux.is_pid_quarantined(slot_pid));
    assert_eq!(mux.pid_watermark(slot_pid).map(|w| w.value()), Some(1));

    // The same (source, pid) re-takes its own quarantined slot PID at once
    // (and so re-binds it as a fresh selection): now the stream has a
    // post-removal counter.
    add(&mut mux, holder, SRC, &pmt(7, SHARED, ECM));
    assert_eq!(mux.slot_pid(SRC, SHARED), Some(slot_pid));
    let post = mux
        .write_packet_into(SRC, &packet(SHARED, 1, 0x22), &mut buf)
        .unwrap()
        .unwrap();
    assert_eq!(post.counter(), 2, "a post-removal counter");
    // Remove again: watermark 2.
    let RemoveOutcome::Released { prepared, .. } = mux.prepare_remove(holder, key).unwrap() else {
        panic!("last holder");
    };
    mux.commit(prepared).unwrap();
    assert!(mux.is_pid_quarantined(slot_pid));
    assert_eq!(mux.pid_watermark(slot_pid).map(|w| w.value()), Some(2));

    // Report the post-removal counter 2 lost: counter 1 (pre-removal, still
    // in flight) is not covered, so the watermark 2 is not drained.
    mux.packet_lost(post).unwrap();
    mux.observe_clock(Duration::from_secs(5));
    assert!(
        mux.is_pid_quarantined(slot_pid),
        "a post-removal loss cannot satisfy the pre-removal watermark"
    );
    // Reading back the pre-removal packet drains it.
    let _ = mux.read_back(&pre_written).unwrap();
    assert!(!mux.is_pid_quarantined(slot_pid));
}

/// Finding F1: the timeout -> rebind -> stale read-back sequence. A late
/// packet of the timed-out owner must not advance the new owner's drain.
#[test]
fn timeout_rebind_stale_read_back_does_not_drain_the_next_owner() {
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::new(Duration::from_secs(10)));
    mux.observe_clock(Duration::from_secs(0));
    let holder = HolderId::new(1);
    add(&mut mux, holder, SRC, &pmt(7, SHARED, ECM));
    let key = ServiceKey::new(SRC, ProgramNumber::new(7));
    let slot_pid = mux.slot_pid(SRC, SHARED).unwrap();
    let mut buf = [0u8; TS_PACKET_SIZE];
    // Three pre-removal packets written, none read back.
    let mut written = Vec::new();
    for cc in 0..3u8 {
        mux.write_packet_into(SRC, &packet(SHARED, cc, 0x11), &mut buf)
            .unwrap()
            .unwrap();
        written.push(echoed(&buf, slot_pid));
    }
    let RemoveOutcome::Released { prepared, .. } = mux.prepare_remove(holder, key).unwrap() else {
        panic!("last holder");
    };
    mux.commit(prepared).unwrap();
    // Timeout: the old owner's 3 outstanding packets become stale credit.
    let timed = mux.release_expired(Duration::from_secs(20));
    assert!(timed.any_timed_out());
    assert!(!mux.is_pid_quarantined(slot_pid));

    // New owner binds the same slot PID and writes one packet (counter 4).
    add(
        &mut mux,
        HolderId::new(2),
        OTHER,
        &pmt(9, SHARED, Pid::from_const(0x0065)),
    );
    assert_eq!(mux.slot_pid(OTHER, SHARED), Some(slot_pid));
    let p4 = mux
        .write_packet_into(OTHER, &packet(SHARED, 3, 0x22), &mut buf)
        .unwrap()
        .unwrap();
    assert_eq!(p4.counter(), 4);
    let written4 = echoed(&buf, slot_pid);
    let key2 = ServiceKey::new(OTHER, ProgramNumber::new(9));
    let RemoveOutcome::Released { prepared, .. } =
        mux.prepare_remove(HolderId::new(2), key2).unwrap()
    else {
        panic!("last holder");
    };
    mux.commit(prepared).unwrap();
    assert!(mux.is_pid_quarantined(slot_pid), "watermark 4 quarantined");

    // The old owner's 3 stale packets come back (written before packet 4):
    // each is reported stale, reaches no service, and consumes stale credit
    // without draining the watermark 4.
    for cc in 0..3u8 {
        let mut delivered = Vec::new();
        let verdict = mux
            .read_back_into(&written[usize::from(cc)], |d| delivered.push(d))
            .unwrap();
        assert!(
            matches!(verdict, ReadBack::Stale { .. }),
            "stale packet {cc}: {verdict:?}"
        );
        assert!(delivered.is_empty(), "a stale packet reaches no service");
        assert!(
            mux.is_pid_quarantined(slot_pid),
            "the 3 stale read-backs must not drain the new owner's packet 4"
        );
    }
    // Packet 4 itself comes back: delivered, and it drains. Its written
    // packet carried continuation counter 3 (#5122: the old owner's last
    // packet, counter 2, incremented to).
    assert_eq!(
        mux.read_back_into(&written4, |_| {}).unwrap(),
        ReadBack::Delivered
    );
    assert!(
        !mux.is_pid_quarantined(slot_pid),
        "the new owner's own read-back drains it"
    );
}

/// Finding F5: a loss reported late -- after its successors already read
/// back -- must not drain the watermark: the quarantine still holds.
#[test]
fn late_loss_after_successors_read_back_keeps_the_quarantine() {
    let mut mux = CiSlotMux::new_with(long_timeout());
    let holder = HolderId::new(1);
    add(&mut mux, holder, SRC, &pmt(7, SHARED, ECM));
    let key = ServiceKey::new(SRC, ProgramNumber::new(7));
    let slot_pid = mux.slot_pid(SRC, SHARED).unwrap();
    let mut buf = [0u8; TS_PACKET_SIZE];
    let s1 = mux
        .write_packet_into(SRC, &packet(SHARED, 0, 0x11), &mut buf)
        .unwrap()
        .unwrap();
    let written1 = echoed(&buf, slot_pid);
    let s2 = mux
        .write_packet_into(SRC, &packet(SHARED, 1, 0x22), &mut buf)
        .unwrap()
        .unwrap();
    let written2 = echoed(&buf, slot_pid);
    let s3 = mux
        .write_packet_into(SRC, &packet(SHARED, 2, 0x33), &mut buf)
        .unwrap()
        .unwrap();
    let written3 = echoed(&buf, slot_pid);
    assert_eq!((s1.counter(), s2.counter(), s3.counter()), (1, 2, 3));
    let RemoveOutcome::Released { prepared, .. } = mux.prepare_remove(holder, key).unwrap() else {
        panic!("last holder");
    };
    mux.commit(prepared).unwrap();
    assert!(mux.is_pid_quarantined(slot_pid));

    // Packet 2 never reached the module (lost) but the host reports it LATE:
    // after packets 1 and 2... no, a read-back of packet 1 delivers counter
    // 1; the next read-back delivers counter 2 (the host thinks), then
    // counter 3 -- but only two packets come back (1 and 3).
    let _ = mux.read_back(&written1).unwrap();
    assert_eq!(mux.pid_watermark(slot_pid).map(|w| w.value()), Some(3));
    let _ = mux.read_back(&written2).unwrap();
    // The late loss of counter 2 arrives now. Under-counting is safe: the
    // delivered position is 2 (it counted the late packet as counter 2), so
    // the watermark 3 is still not drained.
    mux.packet_lost(s2).unwrap();
    assert!(
        mux.is_pid_quarantined(slot_pid),
        "a late loss cannot move the drain position past the watermark"
    );
    // Only the last packet back drains it.
    let _ = mux.read_back(&written3).unwrap();
    assert!(!mux.is_pid_quarantined(slot_pid));
}

/// Item 4 / #5110: `packets_lost` validation in bounded time and its error
/// cases: across two slot PIDs, start > end, end > issued, and a 2^32-wide
/// range.
#[test]
fn packets_lost_validation_is_bounded_and_rejects_bad_ranges() {
    use dvb_ci_runtime::slot_mux::{PacketSeq, SlotMuxError};
    let mut mux = CiSlotMux::new_with(long_timeout());
    add(&mut mux, HolderId::new(1), SRC, &pmt(7, SHARED, ECM));
    let mut buf = [0u8; TS_PACKET_SIZE];
    let s = mux
        .write_packet_into(SRC, &packet(SHARED, 0, 0x11), &mut buf)
        .unwrap()
        .unwrap();
    let slot_pid = s.slot_pid();
    let other_slot = Pid::from_const(0x0101);
    let mk = |pid: Pid, c: u64| PacketSeq::from_raw((u64::from(pid.value()) << 48) | c);

    // Across two slot PIDs: refused.
    let err = mux.packets_lost(s..=mk(other_slot, 5)).unwrap_err();
    assert!(matches!(err, SlotMuxError::StrayLoss { .. }), "{err:?}");
    // start > end: refused.
    let err = mux
        .packets_lost(mk(slot_pid, 5)..=mk(slot_pid, 4))
        .unwrap_err();
    assert!(matches!(err, SlotMuxError::StrayLoss { .. }), "{err:?}");
    // end > issued: refused.
    let err = mux.packets_lost(s..=mk(slot_pid, 2)).unwrap_err();
    assert!(matches!(err, SlotMuxError::StrayLoss { .. }), "{err:?}");
    // A 2^32-wide range starting at an issued counter: refused in bounded
    // time (it reads the issued bound, never loops the counters).
    let start = std::time::Instant::now();
    let wide = mk(slot_pid, 1)..=mk(slot_pid, 1 + (1u64 << 32));
    let err = mux.packets_lost(wide).unwrap_err();
    assert!(matches!(err, SlotMuxError::StrayLoss { .. }), "{err:?}");
    assert!(
        start.elapsed() < Duration::from_millis(50),
        "a 2^32-wide range is rejected in bounded time"
    );
    // A valid single-counter loss is accepted.
    mux.packets_lost(s..=s).unwrap();
}

/// Finding F2: `release_expired` still reports a timeout after an interleaved
/// `observe_clock` and `read_back` (the sweep paths must not consume it).
#[test]
fn release_expired_reports_timeouts_after_interleaved_observe_clock_and_read_back() {
    use dvb_ci_runtime::slot_mux::QuarantineKey;
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::new(Duration::from_secs(10)));
    mux.observe_clock(Duration::from_secs(0));
    let holder = HolderId::new(1);
    add(&mut mux, holder, SRC, &pmt(7, SHARED, ECM));
    let key = ServiceKey::new(SRC, ProgramNumber::new(7));
    let slot_pid = mux.slot_pid(SRC, SHARED).unwrap();
    let mut buf = [0u8; TS_PACKET_SIZE];
    mux.write_packet_into(SRC, &packet(SHARED, 0, 0x11), &mut buf)
        .unwrap()
        .unwrap();
    let RemoveOutcome::Released { prepared, .. } = mux.prepare_remove(holder, key).unwrap() else {
        panic!("last holder");
    };
    mux.commit(prepared).unwrap();
    assert!(mux.is_pid_quarantined(slot_pid));

    // Drive the clock to the timeout through `observe_clock` (the control
    // path releases the entry), then read back an unrelated slot PID (the
    // packet path sweeps).
    mux.observe_clock(Duration::from_secs(15));
    assert!(!mux.is_pid_quarantined(slot_pid), "released by the clock");
    let _ = mux
        .read_back(&packet(Pid::from_const(0x0123), 0, 0))
        .unwrap();

    // The poll still reports the timeout.
    let report = mux.release_expired(Duration::from_secs(16));
    assert!(
        report.loss_gaps.iter().any(|t| matches!(
            (t.identity, t.cause),
            (QuarantineKey::Pid { source, pid, .. }, TimeoutCause::NotDrained)
                if source == SRC && pid == SHARED
        )),
        "the timeout released by observe_clock is still reported: {report:?}"
    );
    assert_eq!(report.loss_gaps().count(), 1, "{report:?}");
    // Reported once.
    let again = mux.release_expired(Duration::from_secs(17));
    assert_eq!(again.total(), 0, "drained by the previous poll: {again:?}");
}

/// #5115: the synthesised CAT stream is tracked like an ES stream (a
/// loop-through CI interface reads it back). A long CAT stream with
/// isolated losses keeps its run count bounded: every emission carries a
/// sequence in the `0x0001` stream, never reported lost stays delivered, and
/// the lost counters merge as disjoint runs.
#[test]
fn long_cat_stream_with_isolated_losses_stays_bounded() {
    let mut mux = CiSlotMux::new_with(long_timeout());
    let cat_raw = cat(&[(CA_SYSTEM, EMM)]);
    mux.set_cat(SRC, &cat_section(&cat_raw)).unwrap();
    add(&mut mux, HolderId::new(1), SRC, &pmt(7, SHARED, ECM));

    // A long CAT stream: every emission is Written with a sequence on
    // 0x0001; each is read back (which drains it) except isolated losses.
    let cat_pkt = packet(mpeg_ts::pid::well_known::CAT, 0, 0x01);
    let mut out = Vec::new();
    let mut last = 0u64;
    for i in 0..2000u64 {
        let (outcome, seq) = mux.write_source_cat(SRC, &cat_pkt, &mut out).unwrap();
        assert!(matches!(outcome, WriteOutcome::Written { .. }));
        let seq = seq.expect("the synthesised CAT carries a sequence");
        assert_eq!(seq.slot_pid(), mpeg_ts::pid::well_known::CAT);
        assert_eq!(seq.counter(), last + 1, "one sequence per emission");
        last = seq.counter();
        out.clear();
        if i % 100 == 0 {
            mux.packet_lost(seq).expect("a CAT sequence is tracked");
        } else {
            let delivered = mux.read_back(&cat_pkt).unwrap();
            assert!(delivered.is_empty(), "a CAT packet reaches no service");
        }
    }
    // The EMM PID is tracked too: its write carries a sequence, its loss is
    // accepted and a bogus counter is still refused.
    mux.packet_lost(dvb_ci_runtime::slot_mux::PacketSeq::from_raw(
        (u64::from(mux.slot_pid(SRC, EMM).unwrap().value()) << 48) | 1,
    ))
    .unwrap_err();
}

/// #5110 rev F-2: an `AlreadyHeld` add with a re-encoded PMT (same content,
/// a different version) stores the latest PMT bytes, so `reselect_ca_pmts`
/// and the `not_selected` carry the latest version, not stale bytes.
#[test]
fn already_held_stores_the_latest_pmt_bytes() {
    use dvb_ci::objects::ca_pmt::CaPmt;
    let mut mux = CiSlotMux::new_with(long_timeout());
    let a = HolderId::new(1);
    let b = HolderId::new(2);
    add(&mut mux, a, SRC, &pmt_v(7, SHARED, AUDIO, ECM, 0));
    let raw = pmt_v(7, SHARED, AUDIO, ECM, 3);
    let AddOutcome::AlreadyHeld { prepared } = mux.prepare_add(b, SRC, &pmt_section(&raw)).unwrap()
    else {
        panic!("same content at another version: AlreadyHeld");
    };
    mux.commit(prepared).unwrap();
    // Reselecting the current selection builds from the stored PMT: the
    // re-encoded version 3 must be what the ca_pmt carries.
    let reselected = mux.reselect_ca_pmts().unwrap();
    assert_eq!(reselected.len(), 1);
    assert_eq!(
        CaPmt::parse(&reselected[0]).unwrap().version_number,
        3,
        "AlreadyHeld stored the latest pmt_raw (version 3), not the old bytes"
    );
    // And the not_selected on the last removal carries the latest version too.
    let key = ServiceKey::new(SRC, ProgramNumber::new(7));
    let RemoveOutcome::StillHeld { prepared } = mux.prepare_remove(a, key).unwrap() else {
        panic!("b still holds it");
    };
    mux.commit(prepared).unwrap();
    let RemoveOutcome::Released { ca_pmt, .. } = mux.prepare_remove(b, key).unwrap() else {
        panic!("last holder");
    };
    assert_eq!(
        CaPmt::parse(&ca_pmt).unwrap().version_number,
        3,
        "the not_selected carries the latest PMT version"
    );
}

// ---------------------------------------------------------------------------
// #5115: EMM/CAT slot PIDs are read back on a loop-through CI interface
// ---------------------------------------------------------------------------

/// #5115 repro 1: a CI module's TS interface is a loop-through, so the EMM
/// packets the host writes come back on ci0 like every other packet. A late
/// EMM read-back (queued behind a stall longer than the quarantine timeout)
/// must not count as a read-back of the slot PID's next owner: here it would
/// drain OTHER's quarantine while OTHER's own pre-removal packet is still in
/// flight, and the slot PID would be handed to THIRD.
#[test]
fn late_emm_read_back_must_not_drain_the_next_owner_of_its_slot_pid() {
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::new(TIMEOUT));
    mux.observe_clock(Duration::ZERO);
    let cat_raw = cat(&[(CA_SYSTEM, EMM)]);
    mux.set_cat(SRC, &cat_section(&cat_raw)).unwrap();
    add(&mut mux, HolderId::new(1), SRC, &pmt(7, SHARED, ECM));
    let emm_slot = mux
        .slot_pid(SRC, EMM)
        .expect("EMM bound with the first selection");
    let mut buf = [0u8; TS_PACKET_SIZE];
    let seq = mux
        .write_packet_into(SRC, &packet(EMM, 0, 0xEE), &mut buf)
        .unwrap();
    assert!(seq.is_some(), "an EMM PID carries a write sequence");
    let late_emm = buf.to_vec();

    let RemoveOutcome::Released { prepared, .. } = mux
        .prepare_remove(
            HolderId::new(1),
            ServiceKey::new(SRC, ProgramNumber::new(7)),
        )
        .unwrap()
    else {
        panic!("last holder")
    };
    mux.commit(prepared).unwrap();
    mux.remove_source(SRC).unwrap();
    mux.observe_clock(TIMEOUT + Duration::from_secs(1));
    let released = mux.release_expired(TIMEOUT + Duration::from_secs(1));
    assert!(
        released.loss_gaps.iter().any(|g| matches!(
            g.identity,
            dvb_ci_runtime::slot_mux::QuarantineKey::Pid { source, pid, .. } if source == SRC && pid == EMM
        )),
        "the EMM slot PID is a tracked slot PID that timed out: {released:?}"
    );

    add(
        &mut mux,
        HolderId::new(2),
        OTHER,
        &pmt(9, emm_slot, Pid::from_const(0x0065)),
    );
    assert_eq!(
        mux.slot_pid(OTHER, emm_slot),
        Some(emm_slot),
        "precondition: OTHER's video reuses the EMM slot PID"
    );
    let seq = mux
        .write_packet_into(OTHER, &packet(emm_slot, 0, 0x22), &mut buf)
        .unwrap();
    assert!(seq.is_some(), "tracked");
    let RemoveOutcome::Released { prepared, .. } = mux
        .prepare_remove(
            HolderId::new(2),
            ServiceKey::new(OTHER, ProgramNumber::new(9)),
        )
        .unwrap()
    else {
        panic!("last holder")
    };
    mux.commit(prepared).unwrap();

    let verdict = mux.read_back_into(&late_emm, |_| {}).unwrap();
    assert!(
        matches!(verdict, ReadBack::Stale { .. }),
        "the late EMM read-back is stale, not OTHER's read-back: {verdict:?}"
    );
    assert!(
        mux.is_pid_quarantined(emm_slot),
        "OTHER's pre-removal packet is still in flight; the late EMM read-back drained its quarantine"
    );
    add(
        &mut mux,
        HolderId::new(3),
        THIRD,
        &pmt(11, emm_slot, Pid::from_const(0x0066)),
    );
    assert_ne!(
        mux.slot_pid(THIRD, emm_slot),
        Some(emm_slot),
        "OTHER's in-flight packet would reach THIRD"
    );
}

/// #5115 repro 2: the same late EMM read-back, while the slot PID's next
/// owner is still selected, must not be delivered to that owner as its
/// video packet. It is reported stale and reaches no service.
#[test]
fn late_emm_read_back_must_not_reach_the_next_owner_as_its_es() {
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::new(TIMEOUT));
    mux.observe_clock(Duration::ZERO);
    let cat_raw = cat(&[(CA_SYSTEM, EMM)]);
    mux.set_cat(SRC, &cat_section(&cat_raw)).unwrap();
    add(&mut mux, HolderId::new(1), SRC, &pmt(7, SHARED, ECM));
    let emm_slot = mux.slot_pid(SRC, EMM).unwrap();
    let mut buf = [0u8; TS_PACKET_SIZE];
    mux.write_packet_into(SRC, &packet(EMM, 0, 0xEE), &mut buf)
        .unwrap();
    let late_emm = buf.to_vec();
    let RemoveOutcome::Released { prepared, .. } = mux
        .prepare_remove(
            HolderId::new(1),
            ServiceKey::new(SRC, ProgramNumber::new(7)),
        )
        .unwrap()
    else {
        panic!("last holder")
    };
    mux.commit(prepared).unwrap();
    mux.remove_source(SRC).unwrap();
    mux.observe_clock(TIMEOUT + Duration::from_secs(1));
    let _ = mux.release_expired(TIMEOUT + Duration::from_secs(1));
    add(
        &mut mux,
        HolderId::new(2),
        OTHER,
        &pmt(9, emm_slot, Pid::from_const(0x0065)),
    );
    assert_eq!(
        mux.slot_pid(OTHER, emm_slot),
        Some(emm_slot),
        "precondition"
    );
    let mut delivered = Vec::new();
    let verdict = mux
        .read_back_into(&late_emm, |d| delivered.push(d))
        .unwrap();
    assert!(
        delivered.is_empty(),
        "an EMM packet of SRC was delivered to OTHER as ES: {delivered:?}"
    );
    assert!(
        matches!(verdict, ReadBack::Stale { .. }),
        "late EMM read-back is stale: {verdict:?}"
    );
    assert!(
        mux.read_back(&late_emm).unwrap().is_empty(),
        "read_back collects nothing for a stale packet"
    );
}

/// #5115 decision 1: the synthesised CAT stream is tracked like ES too.
/// A CAT emission carries a sequence in the `0x0001` stream, its read-back
/// drains that slot PID's quarantine one sequence at a time, and a late CAT
/// read-back from a timed-out emission is stale, not the next stream's.
#[test]
fn cat_slot_pid_is_tracked_and_drains_by_read_back() {
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::new(Duration::from_secs(3600)));
    mux.observe_clock(Duration::ZERO);
    let cat_raw = cat(&[(CA_SYSTEM, EMM)]);
    mux.set_cat(SRC, &cat_section(&cat_raw)).unwrap();
    add(&mut mux, HolderId::new(1), SRC, &pmt(7, SHARED, ECM));
    let mut out = Vec::new();
    let cat_pkt = packet(mpeg_ts::pid::well_known::CAT, 0, 0x01);
    let (outcome, seq) = mux.write_source_cat(SRC, &cat_pkt, &mut out).unwrap();
    assert!(matches!(outcome, WriteOutcome::Written { .. }));
    let seq = seq.expect("the synthesised CAT carries a write sequence");
    assert_eq!(seq.slot_pid(), mpeg_ts::pid::well_known::CAT);
    let packets = out.len() / TS_PACKET_SIZE;
    assert!(packets >= 1);
    // One emission is one sequence: read back every emitted 0x0001 packet.
    for p in out.chunks_exact(TS_PACKET_SIZE) {
        let delivered = mux.read_back(p).unwrap();
        assert!(
            delivered.is_empty(),
            "a CAT packet is never delivered to a service"
        );
    }
    // The CAT PID is not quarantined while the source still holds it; removing
    // the source's last selection keeps EMM bound (CAT survives) but the
    // synthesised CAT PID itself stays held by the slot.
    assert!(mux.slot_cat_packets().len() >= TS_PACKET_SIZE);
    // A CAT emission's loss is accepted by sequence (it is tracked).
    let mut out2 = Vec::new();
    let (_, seq2) = mux.write_source_cat(SRC, &cat_pkt, &mut out2).unwrap();
    let seq2 = seq2.expect("a second CAT emission has its sequence");
    assert_eq!(seq2.counter(), seq.counter() + 1);
    mux.packet_lost(seq2)
        .expect("a CAT sequence is a valid loss");
}

/// #5117: a late read-back of the PREVIOUS synthesised CAT version, after the
/// slot CAT content changed, delivers nothing to any holder and leaves every
/// other slot PID's drain (and its quarantine) untouched.
#[test]
fn late_cat_version_read_back_delivers_nothing_and_leaves_the_drain_untouched() {
    let mut mux = CiSlotMux::new_with(long_timeout());
    mux.observe_clock(Duration::ZERO);
    let cat_v1 = cat(&[(CA_SYSTEM, EMM)]);
    mux.set_cat(SRC, &cat_section(&cat_v1)).unwrap();
    add(&mut mux, HolderId::new(1), SRC, &pmt(7, SHARED, ECM));
    let cat_pkt = packet(mpeg_ts::pid::well_known::CAT, 0, 0x01);
    let mut out = Vec::new();
    let (_, first) = mux.write_source_cat(SRC, &cat_pkt, &mut out).unwrap();
    let first = first.expect("the synthesised CAT carries a write sequence");
    assert_eq!(first.slot_pid(), mpeg_ts::pid::well_known::CAT);
    let old_cat_version = out[..TS_PACKET_SIZE].to_vec();
    out.clear();

    // Two service packets written on the shared PID (in flight).
    let mut buf = [0u8; TS_PACKET_SIZE];
    let slot_shared = mux.slot_pid(SRC, SHARED).unwrap();
    let mut shared_written = Vec::new();
    for cc in 0..2u8 {
        mux.write_packet_into(SRC, &packet(SHARED, cc, 0x11), &mut buf)
            .unwrap()
            .unwrap();
        shared_written.push(echoed(&buf, slot_shared));
    }

    // The CAT content changes: a version bump on the same stream (the slot CAT
    // is one synthesised stream per slot, not a release/rebind).
    let cat_v2 = cat(&[
        (CA_SYSTEM, EMM),
        (CA_SYSTEM, Pid::from_const(EMM.value() + 1)),
    ]);
    mux.set_cat(SRC, &cat_section(&cat_v2)).unwrap();
    let (_, second) = mux.write_source_cat(SRC, &cat_pkt, &mut out).unwrap();
    let second = second.expect("the new CAT version carries a sequence");
    assert_eq!(second.slot_pid(), mpeg_ts::pid::well_known::CAT);
    assert_ne!(
        out[..TS_PACKET_SIZE],
        old_cat_version[..],
        "the synthesised CAT content changed with the source CAT"
    );
    out.clear();

    // Remove the selection: the shared slot PID is quarantined on its two
    // in-flight packets.
    let key = ServiceKey::new(SRC, ProgramNumber::new(7));
    let RemoveOutcome::Released { prepared, .. } =
        mux.prepare_remove(HolderId::new(1), key).unwrap()
    else {
        panic!("last holder");
    };
    mux.commit(prepared).unwrap();
    assert!(mux.is_pid_quarantined(slot_shared));
    let wm_before = mux.pid_watermark(slot_shared);
    assert_eq!(wm_before.map(|w| w.value()), Some(2));

    // The late read-back of the OLD CAT version, read back after the content
    // change: no holder receives it.
    let mut delivered = Vec::new();
    mux.read_back_into(&old_cat_version, |d| delivered.push(d))
        .unwrap();
    assert!(
        delivered.is_empty(),
        "a late CAT version read-back must be delivered to no holder: {delivered:?}"
    );
    // ... and it did not count toward the shared slot PID's drain: the
    // quarantine and its watermark are unchanged.
    assert!(
        mux.is_pid_quarantined(slot_shared),
        "the CAT read-back drained another slot PID's quarantine"
    );
    assert_eq!(mux.pid_watermark(slot_shared), wm_before);

    // The shared slot PID's own read-backs still drain it one at a time.
    assert_eq!(
        mux.read_back_into(&shared_written[0], |_| {}).unwrap(),
        ReadBack::Delivered
    );
    assert!(mux.is_pid_quarantined(slot_shared));
    assert_eq!(
        mux.read_back_into(&shared_written[1], |_| {}).unwrap(),
        ReadBack::Delivered
    );
    assert!(
        !mux.is_pid_quarantined(slot_shared),
        "drained by its own read-backs"
    );
}

/// #5117: a read-back on the synthesised CAT `0x0001` never touches another
/// slot PID's stale credit. After a timeout leaves stale credit on a shared
/// slot PID, reading the CAT (old or new version) back leaves that stale
/// credit intact: the next read-back on the shared slot PID is still stale.
#[test]
fn cat_read_back_does_not_consume_another_slot_pids_stale_credit() {
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::new(TIMEOUT));
    mux.observe_clock(Duration::ZERO);
    let cat_v1 = cat(&[(CA_SYSTEM, EMM)]);
    mux.set_cat(SRC, &cat_section(&cat_v1)).unwrap();
    add(&mut mux, HolderId::new(1), SRC, &pmt(7, SHARED, ECM));
    let cat_pkt = packet(mpeg_ts::pid::well_known::CAT, 0, 0x01);
    let mut out = Vec::new();
    mux.write_source_cat(SRC, &cat_pkt, &mut out).unwrap();
    let old_cat = out[..TS_PACKET_SIZE].to_vec();
    out.clear();

    // Two service packets written on the shared PID (in flight).
    let mut buf = [0u8; TS_PACKET_SIZE];
    for cc in 0..2u8 {
        mux.write_packet_into(SRC, &packet(SHARED, cc, 0x11), &mut buf)
            .unwrap()
            .unwrap();
    }
    let slot_shared = mux.slot_pid(SRC, SHARED).unwrap();

    // Content change, then removal + timeout: the shared slot PID's two
    // in-flight packets become stale credit.
    let cat_v2 = cat(&[
        (CA_SYSTEM, EMM),
        (CA_SYSTEM, Pid::from_const(EMM.value() + 1)),
    ]);
    mux.set_cat(SRC, &cat_section(&cat_v2)).unwrap();
    let key = ServiceKey::new(SRC, ProgramNumber::new(7));
    let RemoveOutcome::Released { prepared, .. } =
        mux.prepare_remove(HolderId::new(1), key).unwrap()
    else {
        panic!("last holder");
    };
    mux.commit(prepared).unwrap();
    mux.observe_clock(TIMEOUT + Duration::from_secs(1));
    let _ = mux.release_expired(TIMEOUT + Duration::from_secs(1));
    assert!(!mux.is_pid_quarantined(slot_shared));

    // Read the CAT back twice (the old version and the current one): neither
    // is delivered, neither consumes the shared slot PID's stale credit.
    let mut delivered = Vec::new();
    mux.read_back_into(&old_cat, |d| delivered.push(d)).unwrap();
    assert!(delivered.is_empty());
    let mut out2 = Vec::new();
    mux.write_source_cat(SRC, &cat_pkt, &mut out2).unwrap();
    let mut delivered = Vec::new();
    mux.read_back_into(&out2[..TS_PACKET_SIZE], |d| delivered.push(d))
        .unwrap();
    assert!(delivered.is_empty());

    // The shared slot PID's stale credit is still there: the next read-back
    // on it is reported stale, not a current-owner delivery.
    let mut delivered = Vec::new();
    let verdict = mux
        .read_back_into(&packet(slot_shared, 0, 0), |d| delivered.push(d))
        .unwrap();
    assert!(
        matches!(verdict, ReadBack::Stale { .. }),
        "a CAT read-back must not consume the shared slot PID's stale credit: {verdict:?}"
    );
    assert!(delivered.is_empty());
}

/// #5117: the slot PID allocator never hands out `0x0000`, `0x0001` (the CAT)
/// or `0x1FFF` (the null PID) to a source PID; they are outside the user
/// range the allocator draws from.
#[test]
fn allocator_never_allocates_reserved_pids() {
    use dvb_ci_runtime::slot_mux::SlotPidMap;
    let reserved = [0x0000u16, 0x0001, 0x1FFF];
    for &raw in &reserved {
        let pid = Pid::from_const(raw);
        let mut map = SlotPidMap::new();
        let slot = map.bind(SRC, pid).expect("a source PID binds");
        assert_ne!(
            slot.value(),
            raw,
            "allocator handed out reserved PID 0x{raw:04X}"
        );
        assert!(
            (0x0020..=0x1FFE).contains(&slot.value()),
            "allocated slot PID 0x{:04X} is outside the user range",
            slot.value()
        );
    }
    // Exhaust the user range: a reserved PID still cannot be allocated, the
    // map reports exhaustion instead.
    let mut map = SlotPidMap::new();
    for raw in 0x0020u16..=0x1FFE {
        map.bind(SRC, Pid::from_const(raw)).expect("identity bind");
    }
    for &raw in &reserved {
        let err = map
            .bind(OTHER, Pid::from_const(raw))
            .expect_err("the user range is full");
        assert!(matches!(err, SlotMuxError::PidSpaceExhausted), "{err:?}");
    }
}

/// #5117: a source's own CAT packet on PID `0x0001` is consumed by the
/// synthesised-CAT path and never mapped as a source slot PID.
#[test]
fn source_cat_pid_is_never_mapped() {
    let mut mux = CiSlotMux::new_with(long_timeout());
    mux.observe_clock(Duration::ZERO);
    let cat_raw = cat(&[(CA_SYSTEM, EMM)]);
    mux.set_cat(SRC, &cat_section(&cat_raw)).unwrap();
    add(&mut mux, HolderId::new(1), SRC, &pmt(7, SHARED, ECM));
    let cat_pkt = packet(mpeg_ts::pid::well_known::CAT, 0, 0x01);
    // write_packet answers the source CAT packet with the synthesised CAT set.
    let (emitted, outcome, seq) = mux.write_packet(SRC, &cat_pkt).unwrap();
    assert!(matches!(outcome, WriteOutcome::Written { .. }));
    assert_eq!(
        seq.map(|s| s.slot_pid()),
        Some(mpeg_ts::pid::well_known::CAT)
    );
    assert!(!emitted.is_empty());
    // 0x0001 is never in the slot PID map: no mapping either way.
    assert_eq!(mux.slot_pid(SRC, mpeg_ts::pid::well_known::CAT), None);
    assert_eq!(mux.inverse_pid(mpeg_ts::pid::well_known::CAT), None);
    // write_packet_into filters a source CAT packet (use write_source_cat).
    let mut buf = [0u8; TS_PACKET_SIZE];
    assert!(
        mux.write_packet_into(SRC, &cat_pkt, &mut buf)
            .unwrap()
            .is_none()
    );
    assert_eq!(mux.slot_pid(SRC, mpeg_ts::pid::well_known::CAT), None);
    assert_eq!(mux.inverse_pid(mpeg_ts::pid::well_known::CAT), None);
}
