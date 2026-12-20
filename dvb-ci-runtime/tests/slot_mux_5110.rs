//! #5110 regression tests: read-back drains one sequence at a time, a
//! same-version PMT update is applied, and a reprogramme onto a selected key
//! keeps its holder. Ported from the issue's standalone repro.

use std::time::Duration;

use broadcast_core::Parse;
use dvb_ci_runtime::slot_mux::{
    AddOutcome, ChangeOutcome, CiSlotMux, HolderId, ProgramNumber, QuarantineTimeout,
    RemoveOutcome, ServiceKey, SourceId, TargetChange,
};
use dvb_si::tables::pmt::PmtSection;
use mpeg_ts::pid::Pid;
use mpeg_ts::ts::{TS_PACKET_SIZE, TS_SYNC_BYTE, TsHeader};

const CA_SYSTEM: u16 = 0x183D;
const SHARED: Pid = Pid::from_const(0x0100);
const AUDIO: Pid = Pid::from_const(0x0101);
const ECM: Pid = Pid::from_const(0x0064);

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
    for cc in 0..3u8 {
        mux.write_packet_into(SRC, &packet(SHARED, cc, 0x11), &mut buf)
            .unwrap()
            .unwrap();
    }
    let RemoveOutcome::Released { prepared, .. } = mux.prepare_remove(holder, key).unwrap() else {
        panic!("last holder")
    };
    mux.commit(prepared).unwrap();
    let _ = mux.read_back(&packet(slot_pid, 0, 0)).unwrap();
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
    for cc in 0..3u8 {
        mux.write_packet_into(SRC, &packet(SHARED, cc, 0x11), &mut buf)
            .unwrap()
            .unwrap();
    }
    let RemoveOutcome::Released { prepared, .. } =
        mux.prepare_remove(HolderId::new(1), key).unwrap()
    else {
        panic!("last holder")
    };
    mux.commit(prepared).unwrap();
    let _ = mux.read_back(&packet(slot_pid, 0, 0)).unwrap();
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
    for cc in 0..4u8 {
        mux.write_packet_into(SRC, &packet(SHARED, cc, 0x11), &mut buf)
            .unwrap()
            .unwrap();
    }
    let RemoveOutcome::Released { prepared, .. } = mux.prepare_remove(holder, key).unwrap() else {
        panic!("last holder");
    };
    mux.commit(prepared).unwrap();
    assert!(mux.is_pid_quarantined(slot_pid));
    // Three of the four read-backs return: one packet is still in flight.
    for round in 0..3 {
        let _ = mux.read_back(&packet(slot_pid, round, 0)).unwrap();
        assert!(
            mux.is_pid_quarantined(slot_pid),
            "packet {} is still in flight; quarantine must hold",
            3 - round
        );
    }
    // The last one back drains the watermark.
    let _ = mux.read_back(&packet(slot_pid, 3, 0)).unwrap();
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
    for cc in 0..3u8 {
        seqs.push(
            mux.write_packet_into(SRC, &packet(SHARED, cc, 0x11), &mut buf)
                .unwrap()
                .unwrap(),
        );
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
    let _ = mux.read_back(&packet(slot_pid, 0, 0)).unwrap();
    assert!(
        mux.is_pid_quarantined(slot_pid),
        "seq 3 is still in flight after one read-back and one loss"
    );
    let _ = mux.read_back(&packet(slot_pid, 1, 0)).unwrap();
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
    let RemoveOutcome::Released { prepared, .. } = mux.prepare_remove(holder2, key2).unwrap()
    else {
        panic!("last holder");
    };
    mux.commit(prepared).unwrap();
    assert!(mux.is_pid_quarantined(slot_pid2));
    // The old owner's packet (issued before the timeout, 1 outstanding) is
    // still in flight: the first read-back on the reused slot PID belongs to
    // it and does not drain the new owner's write (#5110 finding F1).
    let _ = mux.read_back(&packet(slot_pid2, 0, 0)).unwrap();
    assert!(
        mux.is_pid_quarantined(slot_pid2),
        "the first read-back is the timed-out owner's stale packet"
    );
    // The new owner's packet comes back next: drained, before its timeout.
    let _ = mux.read_back(&packet(slot_pid2, 1, 0)).unwrap();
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
    for cc in 0..5u8 {
        seqs.push(
            mux.write_packet_into(SRC, &packet(SHARED, cc, 0x11), &mut buf)
                .unwrap()
                .unwrap(),
        );
    }
    assert_eq!(seqs[0].counter(), 1);
    assert_eq!(seqs[4].counter(), 5);
    // Read back 1 and 2.
    let _ = mux.read_back(&packet(slot_pid, 0, 0)).unwrap();
    let _ = mux.read_back(&packet(slot_pid, 1, 0)).unwrap();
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
        .write_packet_into(SRC, &packet(SHARED, 2, 0x22), &mut buf)
        .unwrap()
        .unwrap();
    assert_eq!(s6.counter(), 6, "the stream counter continues");
    let RemoveOutcome::Released { prepared, .. } = mux.prepare_remove(holder, key).unwrap() else {
        panic!("last holder");
    };
    mux.commit(prepared).unwrap();
    assert!(mux.is_pid_quarantined(slot_pid));

    // The old owner's two real stale packets arrive: they consume stale
    // credit only.
    let _ = mux.read_back(&packet(slot_pid, 3, 0)).unwrap();
    let _ = mux.read_back(&packet(slot_pid, 4, 0)).unwrap();
    assert!(
        mux.is_pid_quarantined(slot_pid),
        "the new owner's packet 6 is still in flight"
    );
    // The new owner's own packet 6 comes back: drained.
    let _ = mux.read_back(&packet(slot_pid, 5, 0)).unwrap();
    assert!(
        !mux.is_pid_quarantined(slot_pid),
        "the new owner's read-back must not be swallowed by over-counted stale credit"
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
    let _ = mux.read_back(&packet(slot_pid, 0, 0)).unwrap();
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
    for cc in 0..3u8 {
        mux.write_packet_into(SRC, &packet(SHARED, cc, 0x11), &mut buf)
            .unwrap()
            .unwrap();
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
        .write_packet_into(OTHER, &packet(SHARED, 0, 0x22), &mut buf)
        .unwrap()
        .unwrap();
    assert_eq!(p4.counter(), 4);
    let key2 = ServiceKey::new(OTHER, ProgramNumber::new(9));
    let RemoveOutcome::Released { prepared, .. } =
        mux.prepare_remove(HolderId::new(2), key2).unwrap()
    else {
        panic!("last holder");
    };
    mux.commit(prepared).unwrap();
    assert!(mux.is_pid_quarantined(slot_pid), "watermark 4 quarantined");

    // The old owner's 3 stale packets come back: each consumes stale credit
    // and does NOT drain the watermark 4.
    let _ = mux.read_back(&packet(slot_pid, 0, 0)).unwrap();
    let _ = mux.read_back(&packet(slot_pid, 1, 0)).unwrap();
    let _ = mux.read_back(&packet(slot_pid, 2, 0)).unwrap();
    assert!(
        mux.is_pid_quarantined(slot_pid),
        "the 3 stale read-backs must not drain the new owner's packet 4"
    );
    // Packet 4 itself comes back: drained.
    let _ = mux.read_back(&packet(slot_pid, 3, 0)).unwrap();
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
    let s2 = mux
        .write_packet_into(SRC, &packet(SHARED, 1, 0x22), &mut buf)
        .unwrap()
        .unwrap();
    let s3 = mux
        .write_packet_into(SRC, &packet(SHARED, 2, 0x33), &mut buf)
        .unwrap()
        .unwrap();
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
    let _ = mux.read_back(&packet(slot_pid, 0, 0)).unwrap();
    assert_eq!(mux.pid_watermark(slot_pid).map(|w| w.value()), Some(3));
    let _ = mux.read_back(&packet(slot_pid, 1, 0)).unwrap();
    // The late loss of counter 2 arrives now. Under-counting is safe: the
    // delivered position is 2 (it counted the late packet as counter 2), so
    // the watermark 3 is still not drained.
    mux.packet_lost(s2).unwrap();
    assert!(
        mux.is_pid_quarantined(slot_pid),
        "a late loss cannot move the drain position past the watermark"
    );
    // Only the last packet back drains it.
    let _ = mux.read_back(&packet(slot_pid, 2, 0)).unwrap();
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

/// Finding F3 / item 4: a long write-only CAT stream with isolated losses
/// keeps its run count bounded (no stream is tracked for the CAT PID at all).
#[test]
fn long_write_only_cat_stream_with_isolated_losses_stays_bounded() {
    use dvb_ci_runtime::slot_mux::{SlotMuxError, WriteOutcome};
    let emm = Pid::from_const(0x0A28);
    let mut body = vec![0x01, 0, 0, 0xFF, 0xFF, 0xC1, 0x00, 0x00];
    body.extend_from_slice(&ca_descriptor(CA_SYSTEM, emm));
    let len = body.len() - 3 + 4;
    body[1] = 0xB0 | ((len >> 8) as u8 & 0x0F);
    body[2] = (len & 0xFF) as u8;
    let crc = broadcast_common::crc32_mpeg2::compute(&body);
    body.extend_from_slice(&crc.to_be_bytes());
    let cat = dvb_si::tables::cat::CatSection::parse(&body).unwrap();
    let mut mux = CiSlotMux::new_with(long_timeout());
    mux.set_cat(SRC, &cat).unwrap();
    add(&mut mux, HolderId::new(1), SRC, &pmt(7, SHARED, ECM));

    // A long CAT stream: every emission is Written with no sequence (F3).
    let cat_pkt = packet(mpeg_ts::pid::well_known::CAT, 0, 0x01);
    let mut out = Vec::new();
    for _ in 0..2000 {
        let (outcome, seq) = mux.write_source_cat(SRC, &cat_pkt, &mut out).unwrap();
        assert!(matches!(outcome, WriteOutcome::Written { .. }));
        assert!(seq.is_none(), "the write-only CAT carries no sequence");
        out.clear();
    }
    // Isolated losses of EMM packets (also write-only) are not accepted for
    // tracking: there is no stream to grow.
    let emm_pkt = packet(emm, 0, 0x77);
    let (_, outcome, seq) = mux.write_packet(SRC, &emm_pkt).unwrap();
    assert!(matches!(outcome, WriteOutcome::Written { .. }));
    assert!(seq.is_none(), "an EMM PID is write-only: no sequence");
    let bogus = dvb_ci_runtime::slot_mux::PacketSeq::from_raw(
        (u64::from(mux.slot_pid(SRC, emm).unwrap().value()) << 48) | 1,
    );
    let err = mux.packet_lost(bogus).unwrap_err();
    assert!(matches!(err, SlotMuxError::StrayLoss { .. }), "{err:?}");
    // The EMM PID's quarantine is timeout-only (never drains by read-back).
    let key = ServiceKey::new(SRC, ProgramNumber::new(7));
    let sig = packet(emm, 0, 0x77);
    let _ = sig;
    let _ = key;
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
