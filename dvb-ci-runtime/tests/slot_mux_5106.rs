//! #5106 acceptance tests: the mux owns selection refcounts, two-phase
//! select/deselect, quarantine drain and source lifetime, so a host keeps no
//! per-key holder counts, drain counters, cached CATs or send-then-mutate
//! ordering of its own.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use broadcast_core::Parse;
use dvb_ci::objects::ca_pmt::{CaPmt, CaPmtCmdId, CaPmtListManagement};
use dvb_ci_runtime::slot_mux::{
    AddOutcome, ChangeOutcome, CiSlotMux, HolderId, PacketSeq, PreparedCaPmt, ProgramNumber,
    QuarantineTimeout, RemoveOutcome, ServiceKey, SlotMuxError, SourceId, TargetChange,
    WriteOutcome,
};
use dvb_si::tables::cat::CatSection;
use dvb_si::tables::pmt::PmtSection;
use mpeg_ts::pid::Pid;
use mpeg_ts::pid::well_known::CAT as CAT_PID;
use mpeg_ts::ts::{TS_PACKET_SIZE, TS_SYNC_BYTE, TsHeader};

const CA_SYSTEM: u16 = 0x183D;
const SHARED: Pid = Pid::from_const(0x0100);
const AUDIO: Pid = Pid::from_const(0x0101);
const ECM: Pid = Pid::from_const(0x0064);
const EMM: Pid = Pid::from_const(0x0A28);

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

#[test]
fn shared_key_rebind_keeps_selection_until_last_holder_leaves() {
    const SRC: SourceId = SourceId::new(1);
    let raw = pmt(7, SHARED, ECM);
    let section = pmt_section(&raw);
    let key = ServiceKey::new(SRC, ProgramNumber::new(7));
    let mut mux = CiSlotMux::new_with(long_timeout());

    // Two holders (a live service and a capacity probe on the same programme)
    // add the same key: the first gets the ca_pmt, the second is AlreadyHeld
    // with no ca_pmt.
    let live = HolderId::new(1);
    let probe = HolderId::new(2);
    let first = mux.prepare_add(live, SRC, &section).unwrap();
    let AddOutcome::Selected {
        ca_pmt,
        prepared: token,
    } = first
    else {
        panic!("first holder is Selected: {first:?}");
    };
    assert!(!ca_pmt.is_empty());
    mux.commit(token).unwrap();

    let second = mux.prepare_add(probe, SRC, &section).unwrap();
    let AddOutcome::AlreadyHeld { prepared: token2 } = second else {
        panic!("second holder of the same key is AlreadyHeld: {second:?}");
    };
    mux.commit(token2).unwrap();
    assert_eq!(mux.holders(key), vec![live, probe]);

    // The probe leaves: StillHeld, no ca_pmt, the selection and its slot
    // identity stay.
    let slot_es = mux.slot_pid(SRC, SHARED).unwrap();
    let removed = mux.prepare_remove(probe, key).unwrap();
    let RemoveOutcome::StillHeld { prepared: token3 } = removed else {
        panic!("removing one of two holders is StillHeld: {removed:?}");
    };
    assert!(matches!(
        mux.commit(token3).unwrap(),
        dvb_ci_runtime::slot_mux::CommitOutcome::StillHeld
    ));
    assert_eq!(mux.slot_pid(SRC, SHARED), Some(slot_es));
    assert_eq!(mux.holders(key), vec![live]);

    // The live holder leaves: Released with a not_selected ca_pmt; the slot
    // identity is quarantined.
    let removed = mux.prepare_remove(live, key).unwrap();
    let RemoveOutcome::Released {
        ca_pmt,
        prepared: token4,
    } = removed
    else {
        panic!("the last holder's removal is Released: {removed:?}");
    };
    let parsed = CaPmt::parse(&ca_pmt).unwrap();
    assert_eq!(parsed.cmd_id, Some(CaPmtCmdId::NotSelected));
    assert_eq!(parsed.list_management, CaPmtListManagement::Update);
    mux.commit(token4).unwrap();
    assert!(mux.services().collect::<Vec<_>>().is_empty());
    assert!(mux.is_pid_quarantined(slot_es));
}

#[test]
fn shared_key_rebind_second_holder_with_a_changed_pmt_is_an_update() {
    const SRC: SourceId = SourceId::new(1);
    let raw = pmt(7, SHARED, ECM);
    let changed = pmt_v(7, Pid::from_const(0x0110), AUDIO, ECM, 1);
    let mut mux = CiSlotMux::new_with(long_timeout());
    let live = HolderId::new(1);
    let probe = HolderId::new(2);
    add(&mut mux, live, SRC, &raw);

    let second = mux.prepare_add(probe, SRC, &pmt_section(&changed)).unwrap();
    let AddOutcome::Updated {
        ca_pmt,
        prepared: token,
    } = second
    else {
        panic!("a changed PMT on the same key is Updated: {second:?}");
    };
    assert_eq!(
        CaPmt::parse(&ca_pmt).unwrap().list_management,
        CaPmtListManagement::Update
    );
    mux.commit(token).unwrap();
    // The selection now names the new video PID and both holders still hold it.
    let key = ServiceKey::new(SRC, ProgramNumber::new(7));
    assert_eq!(mux.holders(key), vec![live, probe]);
    assert!(mux.slot_pid(SRC, Pid::from_const(0x0110)).is_some());
}

// ---------------------------------------------------------------------------
// 2. Two-phase select/deselect: failed send (full and closed), abort, and a
//    programme-number change (success + abort)
// ---------------------------------------------------------------------------

/// A prepared change whose token is dropped mutates nothing.
#[test]
fn dropped_token_mutates_nothing() {
    const SRC: SourceId = SourceId::new(1);
    let raw = pmt(7, SHARED, ECM);
    let section = pmt_section(&raw);
    let key = ServiceKey::new(SRC, ProgramNumber::new(7));
    let mut mux = CiSlotMux::new_with(long_timeout());
    let holder = HolderId::new(1);

    // Prepare add, then drop the token (the host's send failed).
    let outcome = mux.prepare_add(holder, SRC, &section).unwrap();
    let AddOutcome::Selected {
        ca_pmt,
        prepared: token,
    } = outcome
    else {
        panic!("fresh key is Selected");
    };
    assert!(matches!(
        CaPmt::parse(&ca_pmt).unwrap().list_management,
        CaPmtListManagement::Only
    ));
    drop(token);
    // Nothing changed: no selection, no bound PID, no bound programme number.
    assert!(mux.services().next().is_none());
    assert!(mux.slot_pid(SRC, SHARED).is_none());
    assert!(mux.slot_num_probe(key).is_none());

    // Prepare add again with the same holder works (nothing was recorded).
    let AddOutcome::Selected {
        prepared: token, ..
    } = mux.prepare_add(holder, SRC, &section).unwrap()
    else {
        panic!("fresh key is still Selected after an abort");
    };
    mux.commit(token).unwrap();
    let slot_es = mux.slot_pid(SRC, SHARED).unwrap();

    // Prepare a removal, drop it: the selection and its quarantine state are
    // untouched.
    let removed = mux.prepare_remove(holder, key).unwrap();
    let RemoveOutcome::Released {
        prepared: token, ..
    } = removed
    else {
        panic!("last holder is Released");
    };
    drop(token);
    assert_eq!(mux.slot_pid(SRC, SHARED), Some(slot_es));
    assert_eq!(mux.holders(key), vec![holder]);
    assert!(!mux.is_pid_quarantined(slot_es));
}

/// A token superseded by a later prepare is refused by commit, applies
/// nothing, and the later transition stands.
#[test]
fn superseded_token_commit_is_stale_and_applies_nothing() {
    const SRC: SourceId = SourceId::new(1);
    let raw = pmt(7, SHARED, ECM);
    let section = pmt_section(&raw);
    let mut mux = CiSlotMux::new_with(long_timeout());
    let holder = HolderId::new(1);

    let AddOutcome::Selected {
        prepared: first, ..
    } = mux.prepare_add(holder, SRC, &section).unwrap()
    else {
        panic!("fresh key is Selected");
    };
    let AddOutcome::Selected {
        prepared: second, ..
    } = mux.prepare_add(holder, SRC, &section).unwrap()
    else {
        panic!("fresh key is Selected");
    };
    let err = mux.commit(first).unwrap_err();
    assert!(matches!(err, SlotMuxError::StaleToken), "{err:?}");
    assert!(
        mux.services().next().is_none(),
        "the stale commit applied nothing"
    );
    mux.commit(second).unwrap();
    assert_eq!(mux.services().count(), 1);
}

/// A failed CA_PMT send over the host's io layer leaves the mux unchanged;
/// this mirrors the host's channel-full refusal (`CaError::NotSent` from a
/// zero-length outbound queue).
#[test]
fn failed_ca_pmt_send_channel_full_leaves_the_mux_unchanged() {
    use dvb_ci_runtime::CaError;
    use dvb_ci_runtime::device::MockCaDevice;
    use dvb_ci_runtime::driver::{Driver, DriverBounds};
    use dvb_ci_runtime::slot_mux::SlotMuxIo;
    use dvb_ci_runtime::stack::StackBounds;
    use dvb_ci_runtime::transport::TransportBounds;

    let bounds = DriverBounds::en50221_host().with_stack(
        StackBounds::en50221_host()
            .with_transport(TransportBounds::en50221_host().with_max_outbound_queue(0)),
    );
    let driver: Driver<MockCaDevice> =
        Driver::new(MockCaDevice::new([]), bounds, Arc::new(|| None));
    let mut io = SlotMuxIo::new(
        driver,
        LoopbackDevice::default(),
        1,
        QuarantineTimeout::never(),
    );
    let raw = pmt(7, SHARED, ECM);
    let section = pmt_section(&raw);
    let holder = HolderId::new(1);
    let err = io
        .add_service(holder, SourceId::new(1), &section)
        .unwrap_err();
    assert!(
        matches!(err, SlotMuxError::Ca(CaError::NotSent { .. })),
        "{err:?}"
    );
    assert!(
        io.mux().services().next().is_none(),
        "a refused ca_pmt leaves no selection behind"
    );
    assert!(io.mux().slot_pid(SourceId::new(1), SHARED).is_none());
}

/// A failed CA_PMT send over a closed channel (no open CA session) leaves
/// the mux unchanged, and a later add after the channel opens succeeds.
#[test]
fn failed_ca_pmt_send_closed_leaves_the_mux_unchanged() {
    use dvb_ci_runtime::CaError;
    use dvb_ci_runtime::device::MockCaDevice;
    use dvb_ci_runtime::driver::{Driver, DriverBounds};
    use dvb_ci_runtime::slot_mux::SlotMuxIo;

    // A driver with no handshake performed: no CA session is open, so
    // send_ca_pmt_checked reports NotSent.
    let driver: Driver<MockCaDevice> = Driver::new(
        MockCaDevice::new([]),
        DriverBounds::en50221_host(),
        Arc::new(|| None),
    );
    let mut io = SlotMuxIo::new(
        driver,
        LoopbackDevice::default(),
        1,
        QuarantineTimeout::never(),
    );
    let raw = pmt(7, SHARED, ECM);
    let section = pmt_section(&raw);
    let holder = HolderId::new(1);
    let err = io
        .add_service(holder, SourceId::new(1), &section)
        .unwrap_err();
    assert!(
        matches!(err, SlotMuxError::Ca(CaError::NotSent { .. })),
        "{err:?}"
    );
    assert!(io.mux().services().next().is_none());
    assert!(io.mux().slot_pid(SourceId::new(1), SHARED).is_none());
    // The failed attempt did not consume the holder: the same holder can add
    // once the channel is available.
    let outcome = io
        .mux_mut()
        .prepare_add(holder, SourceId::new(1), &section)
        .unwrap();
    let AddOutcome::Selected {
        prepared: token, ..
    } = outcome
    else {
        panic!("the failed send left the holder unused: {outcome:?}");
    };
    io.mux_mut().commit(token).unwrap();
}

/// A programme-number change on a selected key: commit applies both the old
/// `not_selected` and the new `add` atomically.
#[test]
fn program_number_change_success_is_atomic() {
    const SRC: SourceId = SourceId::new(1);
    let old = pmt(7, SHARED, ECM);
    let new = pmt(8, SHARED, ECM);
    let mut mux = CiSlotMux::new_with(long_timeout());
    let holder = HolderId::new(1);
    add(&mut mux, holder, SRC, &old);
    let old_key = ServiceKey::new(SRC, ProgramNumber::new(7));
    let old_slot_pid = mux.slot_pid(SRC, SHARED).unwrap();
    let old_prog = mux.slot_program_number(old_key).unwrap();

    let outcome = mux
        .prepare_reprogram(holder, old_key, ProgramNumber::new(8), &pmt_section(&new))
        .unwrap();
    let ChangeOutcome::Reprogrammed {
        ca_pmts,
        target: TargetChange::Added,
        prepared: token,
    } = outcome
    else {
        panic!("sole holder: Reprogrammed: {outcome:?}");
    };
    assert_eq!(ca_pmts.len(), 2, "old not_selected then new add");
    assert_eq!(
        CaPmt::parse(&ca_pmts[0]).unwrap().cmd_id,
        Some(CaPmtCmdId::NotSelected)
    );
    // Nothing changed before commit.
    assert!(
        mux.slot_program_number(ServiceKey::new(SRC, ProgramNumber::new(8)))
            .is_none()
    );
    assert_eq!(mux.slot_program_number(old_key), Some(old_prog));

    mux.commit(token).unwrap();
    let new_key = ServiceKey::new(SRC, ProgramNumber::new(8));
    assert_eq!(
        mux.slot_program_number(old_key),
        None,
        "old programme released"
    );
    assert!(
        mux.is_program_quarantined(old_prog.value()),
        "the old slot programme number is quarantined (its ca_pmt is in flight)"
    );
    let _ = old_slot_pid;
    assert!(
        mux.slot_program_number(new_key).is_some(),
        "new programme selected"
    );
    assert_eq!(mux.holders(new_key), vec![holder]);
}

/// A programme-number change token dropped leaves the old selection intact.
#[test]
fn program_number_change_abort_leaves_the_old_selection() {
    const SRC: SourceId = SourceId::new(1);
    let old = pmt(7, SHARED, ECM);
    let new = pmt(8, SHARED, ECM);
    let mut mux = CiSlotMux::new_with(long_timeout());
    let holder = HolderId::new(1);
    add(&mut mux, holder, SRC, &old);
    let old_key = ServiceKey::new(SRC, ProgramNumber::new(7));
    let old_slot_pid = mux.slot_pid(SRC, SHARED).unwrap();
    let old_prog = mux.slot_program_number(old_key).unwrap();

    let ChangeOutcome::Reprogrammed {
        prepared: token, ..
    } = mux
        .prepare_reprogram(holder, old_key, ProgramNumber::new(8), &pmt_section(&new))
        .unwrap()
    else {
        panic!("sole holder: Reprogrammed");
    };
    drop(token);
    assert_eq!(mux.slot_program_number(old_key), Some(old_prog));
    assert_eq!(mux.slot_pid(SRC, SHARED), Some(old_slot_pid));
    assert!(!mux.is_pid_quarantined(old_slot_pid));
    assert!(
        mux.slot_program_number(ServiceKey::new(SRC, ProgramNumber::new(8)))
            .is_none()
    );
}

/// A programme-number change is preparable while the old key is still shared
/// and then reports "old stays held, no not_selected".
#[test]
fn program_number_change_while_old_key_is_shared_keeps_old_held() {
    const SRC: SourceId = SourceId::new(1);
    let old = pmt(7, SHARED, ECM);
    let new = pmt(8, SHARED, ECM);
    let mut mux = CiSlotMux::new_with(long_timeout());
    let live = HolderId::new(1);
    let probe = HolderId::new(2);
    add(&mut mux, live, SRC, &old);
    add(&mut mux, probe, SRC, &old);
    let old_key = ServiceKey::new(SRC, ProgramNumber::new(7));

    let outcome = mux
        .prepare_reprogram(live, old_key, ProgramNumber::new(8), &pmt_section(&new))
        .unwrap();
    let ChangeOutcome::OldStaysHeld {
        ca_pmt,
        target: TargetChange::Added,
        prepared: token,
    } = outcome
    else {
        panic!("old key shared: OldStaysHeld: {outcome:?}");
    };
    // The single ca_pmt is the add for the new programme, not a not_selected.
    let parsed = CaPmt::parse(&ca_pmt).unwrap();
    assert_eq!(parsed.program_number, 8);
    assert_ne!(parsed.cmd_id, Some(CaPmtCmdId::NotSelected));
    mux.commit(token).unwrap();
    // Old selection still held by the probe; new selection held by live.
    assert_eq!(mux.holders(old_key), vec![probe]);
    let new_key = ServiceKey::new(SRC, ProgramNumber::new(8));
    assert_eq!(mux.holders(new_key), vec![live]);
}

// ---------------------------------------------------------------------------
// 3. Quarantine drain tracked by the mux
// ---------------------------------------------------------------------------

/// A loss reported after a removal cannot release that removal's quarantine
/// early while its own packets are still queued.
#[test]
fn post_removal_loss_cannot_release_quarantine_early() {
    const SRC: SourceId = SourceId::new(1);
    let raw = pmt(7, SHARED, ECM);
    let mut mux = CiSlotMux::new_with(long_timeout());
    let holder = HolderId::new(1);
    add(&mut mux, holder, SRC, &raw);
    let key = ServiceKey::new(SRC, ProgramNumber::new(7));
    let slot_pid = mux.slot_pid(SRC, SHARED).unwrap();

    // Write two packets to the slot; neither has come back yet (the module is
    // stalled). Sequence the first, keep the second in flight.
    let mut buf = [0u8; TS_PACKET_SIZE];
    let p1 = packet(SHARED, 0, 0x11);
    let p2 = packet(SHARED, 1, 0x22);
    let s1 = mux.write_packet_into(SRC, &p1, &mut buf).unwrap().unwrap();
    let s2 = mux.write_packet_into(SRC, &p2, &mut buf).unwrap().unwrap();
    assert!(s2 > s1);

    // Remove the last holder: the removal stamps its watermark at the last
    // issued sequence (`s2`) and quarantines the slot PID.
    let RemoveOutcome::Released {
        prepared: token, ..
    } = mux.prepare_remove(holder, key).unwrap()
    else {
        panic!("last holder is Released");
    };
    mux.commit(token).unwrap();
    assert!(mux.is_pid_quarantined(slot_pid));
    assert_eq!(
        mux.pid_watermark(slot_pid).map(|w| w.value()),
        Some(s2.value() & 0xFFFF_FFFF)
    );
    assert!(mux.pid_watermark(slot_pid).is_some());

    // Report s1 (the earlier packet) lost and drive a sweep: the removal's
    // watermark is s2, and s2 is still in flight, so the quarantine must NOT
    // release. (A sweep is what makes this bite: without one, an `is_drained`
    // that treats any loss on the slot PID as draining never runs.)
    mux.packet_lost(s1).unwrap();
    mux.observe_clock(Duration::from_secs(1));
    assert!(
        mux.is_pid_quarantined(slot_pid),
        "a loss after the removal cannot release its quarantine while its own packet is queued"
    );
    // Also sweep on the `&self` data paths: a read-back of an unrelated
    // slot PID (the slot CAT or any other) must not release it either.
    let _ = mux.release_expired(Duration::from_secs(2));
    assert!(
        mux.is_pid_quarantined(slot_pid),
        "the quarantined PID still holds after the loss of an earlier packet"
    );

    // Now the mux reads the removed service's slot output back (the stalled
    // packet finally returns): delivery drains the watermark to s2, so the
    // quarantine releases. s1 was reported lost, so the read-back answers
    // s2, whose written packet carried continuation counter 1 (#5122); a
    // packet with the wrong counter would be an identity anomaly. The
    // read-back must echo the written packet exactly (its PID, flags, counter
    // and adaptation field, #5123), so it is built from `p2` with the slot
    // PID.
    let mut slot_packet = p2.clone();
    slot_packet[1] = (slot_packet[1] & 0xE0) | ((slot_pid.value() >> 8) as u8 & 0x1F);
    slot_packet[2] = slot_pid.value() as u8;
    let _ = mux.read_back(&slot_packet).unwrap();
    assert!(!mux.is_pid_quarantined(slot_pid), "drained by read-back");
}

/// When the removal's own packet is reported lost (the host refused it at
/// submit) and nothing else is in flight, the quarantine drains on the next
/// sweep.
#[test]
fn loss_of_the_removals_own_write_drains_its_quarantine() {
    const SRC: SourceId = SourceId::new(1);
    let raw = pmt(7, SHARED, ECM);
    let mut mux = CiSlotMux::new_with(long_timeout());
    let holder = HolderId::new(1);
    add(&mut mux, holder, SRC, &raw);
    let key = ServiceKey::new(SRC, ProgramNumber::new(7));
    let slot_pid = mux.slot_pid(SRC, SHARED).unwrap();
    let mut buf = [0u8; TS_PACKET_SIZE];
    let s1 = mux
        .write_packet_into(SRC, &packet(SHARED, 0, 0x11), &mut buf)
        .unwrap()
        .unwrap();
    let RemoveOutcome::Released {
        prepared: token, ..
    } = mux.prepare_remove(holder, key).unwrap()
    else {
        panic!("last holder is Released");
    };
    mux.commit(token).unwrap();
    assert!(mux.is_pid_quarantined(slot_pid));
    mux.packet_lost(s1).unwrap();
    mux.observe_clock(Duration::from_secs(1));
    assert!(
        !mux.is_pid_quarantined(slot_pid),
        "the removal's own packet was lost, so its watermark is drained"
    );
}

/// The timeout fallback releases a quarantine entry whose packet never comes
/// back (a module that swallows packets with no signal).
#[test]
fn quarantine_timeout_fallback_releases_a_swallowed_packet() {
    const SRC: SourceId = SourceId::new(1);
    let raw = pmt(7, SHARED, ECM);
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::new(Duration::from_secs(10)));
    mux.observe_clock(Duration::from_secs(100));
    let holder = HolderId::new(1);
    add(&mut mux, holder, SRC, &raw);
    let key = ServiceKey::new(SRC, ProgramNumber::new(7));
    let slot_pid = mux.slot_pid(SRC, SHARED).unwrap();
    let mut buf = [0u8; TS_PACKET_SIZE];
    mux.write_packet_into(SRC, &packet(SHARED, 0, 0x11), &mut buf)
        .unwrap()
        .unwrap();
    let RemoveOutcome::Released {
        prepared: token, ..
    } = mux.prepare_remove(holder, key).unwrap()
    else {
        panic!("last holder is Released");
    };
    mux.commit(token).unwrap();
    assert!(mux.is_pid_quarantined(slot_pid));
    // Before the timeout: the written slot PID is still quarantined (a slot
    // PID with no packet written drains at once, so only `slot_pid` has a
    // non-empty watermark here).
    let _ = mux.release_expired(Duration::from_secs(105));
    assert!(
        mux.is_pid_quarantined(slot_pid),
        "the written slot PID waits for its packet until the timeout"
    );
    // At/after the timeout: released even though the packet was swallowed.
    let _ = mux.release_expired(Duration::from_secs(110));
    assert!(!mux.is_pid_quarantined(slot_pid));
}

/// `update_service` and `set_cat` removals stamp a watermark and so cannot
/// leak slot PID space to `PidSpaceExhausted`: an ES or EMM change followed
/// by drain and PID reuse recycles the released slot PIDs.
#[test]
fn es_and_emm_change_drain_and_pid_reuse() {
    const SRC: SourceId = SourceId::new(1);
    let v0 = pmt(7, SHARED, ECM);
    let v1 = pmt_v(7, Pid::from_const(0x0200), AUDIO, ECM, 1);
    let mut mux = CiSlotMux::new_with(long_timeout());
    let holder = HolderId::new(1);
    add(&mut mux, holder, SRC, &v0);
    let key = ServiceKey::new(SRC, ProgramNumber::new(7));
    let slot_shared = mux.slot_pid(SRC, SHARED).unwrap();

    // Write a packet on SHARED before the update; it is in flight (no
    // read-back yet).
    let mut buf = [0u8; TS_PACKET_SIZE];
    let seq_before_update = mux
        .write_packet_into(SRC, &packet(SHARED, 0, 0x11), &mut buf)
        .unwrap()
        .unwrap();

    // Update removes the old ES PID 0x0100 and adds 0x0200.
    let AddOutcome::Updated {
        prepared: token, ..
    } = mux.prepare_update(holder, SRC, &pmt_section(&v1)).unwrap()
    else {
        panic!("changed PMT is Updated");
    };
    mux.commit(token).unwrap();
    assert!(mux.slot_pid(SRC, SHARED).is_none());
    assert!(
        mux.is_pid_quarantined(slot_shared),
        "an update's dropped ES PID is quarantined with a watermark"
    );
    // The watermark is the value of the write issued before the update, not
    // an empty watermark: a zero stamp would let the very next control call
    // or write sweep free the slot PID while its packet is still in flight.
    let wm_shared = mux
        .pid_watermark(slot_shared)
        .expect("quarantined update removal has a watermark");
    assert_ne!(
        wm_shared.value(),
        0,
        "the update path must stamp the issued write, not Watermark::EMPTY"
    );
    assert_eq!(
        wm_shared.value(),
        seq_before_update.value() & 0xFFFF_FFFF,
        "the watermark is the counter of the last write issued before the removal"
    );
    // A benign control call sweeps the quarantine: with a zero watermark it
    // would release `slot_shared` while the pre-update packet is undrained.
    mux.observe_clock(Duration::from_secs(1));
    assert!(
        mux.is_pid_quarantined(slot_shared),
        "the update's quarantine holds until its write drains"
    );

    // Drain: read back the in-flight slot packet for the removed PID (the
    // written packet echoes back exactly, #5123); the removed slot PID is
    // released and reusable.
    let mut slot_packet = packet(SHARED, 0, 0x11);
    slot_packet[1] = (slot_packet[1] & 0xE0) | ((slot_shared.value() >> 8) as u8 & 0x1F);
    slot_packet[2] = slot_shared.value() as u8;
    let _ = mux.read_back(&slot_packet).unwrap();
    assert!(!mux.is_pid_quarantined(slot_shared), "drained");
    // Reuse: an update back to SHARED takes the identity again (not
    // exhausted).
    let v2 = pmt_v(7, SHARED, AUDIO, ECM, 2);
    let AddOutcome::Updated {
        prepared: token, ..
    } = mux.prepare_update(holder, SRC, &pmt_section(&v2)).unwrap()
    else {
        panic!("changed PMT is Updated");
    };
    mux.commit(token).unwrap();
    assert_eq!(mux.slot_pid(SRC, SHARED), Some(SHARED));

    // CAT change: an EMM PID removed by set_cat is quarantined. An EMM slot
    // PID is tracked like an ES PID (#5115): its write carries a sequence, a
    // loop-through CI reads it back, and one read-back drains it one
    // sequence at a time.
    let cat_a = cat(&[(CA_SYSTEM, EMM)]);
    mux.set_cat(SRC, &cat_section(&cat_a)).unwrap();
    let slot_emm = mux.slot_pid(SRC, EMM).unwrap();
    let mut buf = [0u8; TS_PACKET_SIZE];
    let emm_seq = mux
        .write_packet_into(SRC, &packet(EMM, 0, 0x33), &mut buf)
        .unwrap()
        .expect("an EMM PID is tracked");
    assert_eq!(emm_seq.slot_pid(), slot_emm);
    assert_eq!(emm_seq.counter(), 1);
    let cat_b = cat(&[(CA_SYSTEM, Pid::from_const(0x0A29))]);
    mux.set_cat(SRC, &cat_section(&cat_b)).unwrap();
    assert!(mux.slot_pid(SRC, EMM).is_none());
    assert!(
        mux.is_pid_quarantined(slot_emm),
        "a set_cat removal quarantines"
    );
    assert_eq!(
        mux.pid_watermark(slot_emm).map(|w| w.value()),
        Some(1),
        "the set_cat removal stamps the EMM stream's issued count"
    );
    // The EMM packet written before the removal comes back: it is the
    // removed owner's own drain (the slot PID is quarantined, so it is not
    // stale) and drainage releases the quarantine at once. The returned
    // packet echoes the written one (the slot PID, the written header and
    // adaptation field, #5123), so it is built from the written packet.
    let mut echoed = packet(EMM, 0, 0x33);
    echoed[1] = (echoed[1] & 0xE0) | ((slot_emm.value() >> 8) as u8 & 0x1F);
    echoed[2] = slot_emm.value() as u8;
    assert_eq!(
        mux.read_back_into(&echoed, |_| {}).unwrap(),
        dvb_ci_runtime::slot_mux::ReadBack::Delivered
    );
    assert!(
        !mux.is_pid_quarantined(slot_emm),
        "an EMM slot PID drains on read-back"
    );
    let _ = key;
}

// ---------------------------------------------------------------------------
// 4. Source lifetime, CAT kept across last deselect, module pull
// ---------------------------------------------------------------------------

/// A source's CAT survives its last service leaving: the next service on
/// that source regains its EMM PIDs without waiting for a CAT version change.
#[test]
fn cat_kept_across_last_deselect() {
    const SRC: SourceId = SourceId::new(1);
    let raw = pmt(7, SHARED, ECM);
    let mut mux = CiSlotMux::new_with(long_timeout());
    let cat_bytes = cat(&[(CA_SYSTEM, EMM)]);
    mux.set_cat(SRC, &cat_section(&cat_bytes)).unwrap();
    let holder = HolderId::new(1);
    add(&mut mux, holder, SRC, &raw);
    let key = ServiceKey::new(SRC, ProgramNumber::new(7));
    let slot_emm = mux.slot_pid(SRC, EMM).unwrap();
    let cat_packets_before = mux.slot_cat_packets();
    assert!(!cat_packets_before.is_empty());

    // Deselect the last service: the CAT, its EMM PIDs and the synthesised
    // CAT entry stay.
    let RemoveOutcome::Released {
        prepared: token, ..
    } = mux.prepare_remove(holder, key).unwrap()
    else {
        panic!("last holder is Released");
    };
    mux.commit(token).unwrap();
    assert!(mux.services().next().is_none());
    assert_eq!(
        mux.slot_pid(SRC, EMM),
        Some(slot_emm),
        "EMM PID stays bound"
    );
    assert!(
        mux.required_pids(SRC).contains(&EMM),
        "the source still wants its EMM PID"
    );
    assert!(mux.source_wants(SRC, EMM));
    assert_eq!(
        mux.slot_cat_packets().len(),
        cat_packets_before.len(),
        "the synthesised CAT keeps its entries"
    );

    // Next service on the source regains the EMM PIDs with no CAT re-send;
    // a source CAT packet still emits the synthesised CAT.
    let holder2 = HolderId::new(2);
    add(&mut mux, holder2, SRC, &raw);
    assert_eq!(mux.slot_pid(SRC, EMM), Some(slot_emm));
    let mut out = Vec::new();
    let (outcome, seq) = mux
        .write_source_cat(SRC, &packet(CAT_PID, 0, 0x01), &mut out)
        .unwrap();
    assert!(
        matches!(outcome, WriteOutcome::Written { .. }),
        "{outcome:?}"
    );
    let seq = seq.expect("the synthesised CAT is tracked like an ES PID (#5115)");
    assert_eq!(seq.slot_pid(), CAT_PID);
    assert!(
        out.chunks_exact(TS_PACKET_SIZE)
            .all(|p| pid_of(p) == CAT_PID)
    );
}

/// `remove_source` marks the source closing; it stops taking writes and stops
/// answering its CAT PID; the mux drops it when its last selection leaves.
#[test]
fn remove_source_closes_then_drops_when_last_selection_leaves() {
    const SRC: SourceId = SourceId::new(1);
    let raw = pmt(7, SHARED, ECM);
    let mut mux = CiSlotMux::new_with(long_timeout());
    mux.set_cat(SRC, &cat_section(&cat(&[(CA_SYSTEM, EMM)])))
        .unwrap();
    let holder = HolderId::new(1);
    add(&mut mux, holder, SRC, &raw);
    let key = ServiceKey::new(SRC, ProgramNumber::new(7));

    // Mark closing while it still has a selection: it stays registered and
    // its selection is still deselectable by the same source id.
    mux.remove_source(SRC).unwrap();
    assert!(
        mux.services().any(|k| k == key),
        "still selected after closing"
    );
    // Writes are refused.
    let mut buf = [0u8; TS_PACKET_SIZE];
    let err = mux
        .write_packet_into(SRC, &packet(SHARED, 0, 0x11), &mut buf)
        .unwrap_err();
    assert!(matches!(err, SlotMuxError::StrayPacket { .. }), "{err:?}");

    // Deselect the last service: the source is dropped (CAT gone too).
    let RemoveOutcome::Released {
        prepared: token, ..
    } = mux.prepare_remove(holder, key).unwrap()
    else {
        panic!("last holder is Released");
    };
    mux.commit(token).unwrap();
    assert!(mux.slot_pid(SRC, SHARED).is_none());
    assert!(
        mux.slot_pid(SRC, EMM).is_none(),
        "the CAT was dropped with the source"
    );
    assert!(mux.slot_cat_packets().is_empty(), "no source CAT remains");
    let err = mux
        .write_packet_into(SRC, &packet(SHARED, 0, 0x11), &mut buf)
        .unwrap_err();
    assert!(matches!(err, SlotMuxError::UnknownSource { .. }), "{err:?}");
}

/// A module pull: `force_remove_source` clears every selection of a closing
/// source with no CA_PMTs applied (returns them), dropping source, CAT and
/// selections at once.
#[test]
fn module_pull_force_removes_a_closing_source() {
    const SRC: SourceId = SourceId::new(1);
    let a = pmt(7, SHARED, ECM);
    let b = pmt(8, Pid::from_const(0x0200), ECM);
    let mut mux = CiSlotMux::new_with(long_timeout());
    mux.set_cat(SRC, &cat_section(&cat(&[(CA_SYSTEM, EMM)])))
        .unwrap();
    add(&mut mux, HolderId::new(1), SRC, &a);
    add(&mut mux, HolderId::new(2), SRC, &b);
    mux.remove_source(SRC).unwrap();

    // Not closing -> the forced removal is refused (retryable).
    let err = mux
        .force_remove_source(SourceId::new(99))
        .expect_err("unknown source");
    assert!(matches!(err, SlotMuxError::UnknownSource { .. }), "{err:?}");

    let pulled = mux.force_remove_source(SRC).unwrap();
    assert_eq!(pulled.len(), 2, "one not_selected per remaining selection");
    assert!(mux.services().next().is_none());
    assert!(mux.slot_pid(SRC, SHARED).is_none());
    assert!(mux.slot_pid(SRC, EMM).is_none());
    assert!(mux.slot_cat_packets().is_empty());
    let err = mux
        .force_remove_source(SRC)
        .expect_err("source gone after pull");
    assert!(matches!(err, SlotMuxError::UnknownSource { .. }), "{err:?}");
}

/// `force_remove_source` on a registered but not-closing source is refused
/// with `NotAClosingSource` (retryable after `remove_source`).
#[test]
fn force_remove_source_refuses_a_closing_source_not_marked() {
    const SRC: SourceId = SourceId::new(1);
    let mut mux = CiSlotMux::new_with(long_timeout());
    mux.set_cat(SRC, &cat_section(&cat(&[(CA_SYSTEM, EMM)])))
        .unwrap();
    add(&mut mux, HolderId::new(1), SRC, &pmt(7, SHARED, ECM));
    let err = mux.force_remove_source(SRC).unwrap_err();
    assert!(
        matches!(err, SlotMuxError::NotAClosingSource { .. }),
        "{err:?}"
    );
    assert_eq!(mux.services().count(), 1, "nothing was pulled");
}

/// `packets_lost` marks a contiguous run lost when every sequence in it was
/// issued and still pending; a run out of range (or a huge invalid range) is
/// a `StrayLoss` refused without allocating for it, and `packet_lost` names
/// an unissued sequence `StrayLoss` too.
#[test]
fn loss_reporting_validates_sequences_and_ranges() {
    const SRC: SourceId = SourceId::new(1);
    let raw = pmt(7, SHARED, ECM);
    let mut mux = CiSlotMux::new_with(long_timeout());
    add(&mut mux, HolderId::new(1), SRC, &raw);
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
    assert_eq!(s1.slot_pid(), slot_pid);
    assert_eq!(s1.counter(), 1);
    assert_eq!(s2.counter(), 2);

    // A sequence this mux never issued is a StrayLoss.
    let never = PacketSeq::from_raw(s1.value() + 100);
    let err = mux.packet_lost(never).unwrap_err();
    assert!(matches!(err, SlotMuxError::StrayLoss { .. }), "{err:?}");

    // A huge range sharing a slot PID (top 13 bits) but far beyond the
    // issued counter is refused without trying to allocate for it.
    let huge = PacketSeq::from_raw(((u64::from(slot_pid.value())) << 48) | 0xFFFF_FFFF_FFFF);
    let err = mux.packets_lost(s1..=huge).unwrap_err();
    assert!(matches!(err, SlotMuxError::StrayLoss { .. }), "{err:?}");

    // A valid run marks both lost. A duplicate report of a counter that is
    // still a pending loss is StrayLoss; one already settled past (folded
    // into the drain position: a reader/writer race) is accepted as a no-op
    // (#5110).
    mux.packets_lost(s1..=s2).unwrap();
    // s1 was issued and the run drained the stream to 2: a late report is Ok.
    assert!(
        mux.packet_lost(s1).is_ok(),
        "a late report of a delivered counter is a no-op"
    );
    // A counter still pending as a loss cannot be reported lost again.
    let mut mux2 = CiSlotMux::new_with(long_timeout());
    add(&mut mux2, HolderId::new(1), SRC, &raw);
    let mut buf2 = [0u8; TS_PACKET_SIZE];
    let a1 = mux2
        .write_packet_into(SRC, &packet(SHARED, 0, 0x11), &mut buf2)
        .unwrap()
        .unwrap();
    let a2 = mux2
        .write_packet_into(SRC, &packet(SHARED, 1, 0x22), &mut buf2)
        .unwrap()
        .unwrap();
    // Counter a2 is ahead of the drain position (0), so it stays a pending
    // run: repeating it is StrayLoss.
    mux2.packet_lost(a2).unwrap();
    let err = mux2.packet_lost(a2).unwrap_err();
    assert!(matches!(err, SlotMuxError::StrayLoss { .. }), "{err:?}");
    mux2.packet_lost(a1).unwrap();

    // After both are reported lost, the removal's watermark is drained.
    let RemoveOutcome::Released {
        prepared: token, ..
    } = mux.prepare_remove(HolderId::new(1), key).unwrap()
    else {
        panic!("last holder is Released");
    };
    mux.commit(token).unwrap();
    mux.observe_clock(Duration::from_secs(1));
    assert!(!mux.is_pid_quarantined(slot_pid));
}

// ---------------------------------------------------------------------------
// 5. Per-source wanted-PID query
// ---------------------------------------------------------------------------

#[test]
fn source_wants_is_the_required_pid_set() {
    const SRC: SourceId = SourceId::new(1);
    const OTHER: SourceId = SourceId::new(2);
    let raw = pmt(7, SHARED, ECM);
    let mut mux = CiSlotMux::new_with(long_timeout());
    mux.set_cat(SRC, &cat_section(&cat(&[(CA_SYSTEM, EMM)])))
        .unwrap();
    add(&mut mux, HolderId::new(1), SRC, &raw);
    let required: BTreeSet<Pid> = mux.required_pids(SRC).into_iter().collect();
    assert!(required.contains(&SHARED));
    assert!(required.contains(&ECM));
    assert!(required.contains(&EMM));
    assert!(required.contains(&CAT_PID));
    for pid in 0..0x1FFF_u16 {
        let pid = Pid::from_const(pid);
        assert_eq!(
            mux.source_wants(SRC, pid),
            required.contains(&pid),
            "source_wants matches required_pids for {pid}"
        );
    }
    assert!(
        !mux.source_wants(OTHER, SHARED),
        "unknown source wants nothing"
    );
}

// ---------------------------------------------------------------------------
// Test data device: loopback (CAM modelled as identity)
// ---------------------------------------------------------------------------

#[derive(Default)]
struct LoopbackDevice {
    buf: Vec<u8>,
}

impl dvb_ci_runtime::CiDataDevice for LoopbackDevice {
    fn write(&mut self, ts: &[u8]) -> std::io::Result<()> {
        self.buf.extend_from_slice(ts);
        Ok(())
    }
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = buf.len().min(self.buf.len());
        buf[..n].copy_from_slice(&self.buf[..n]);
        self.buf.drain(..n);
        Ok(n)
    }
    fn poll(&mut self, _timeout: Duration) -> std::io::Result<bool> {
        Ok(!self.buf.is_empty())
    }
}

// A helper method referenced by the abort test: a slot programme number for a
// key, or `None`.
trait SlotNumProbe {
    fn slot_num_probe(&self, key: ServiceKey) -> Option<ProgramNumber>;
}

impl SlotNumProbe for CiSlotMux {
    fn slot_num_probe(&self, key: ServiceKey) -> Option<ProgramNumber> {
        self.slot_program_number(key)
    }
}

// Keep `PreparedCaPmt` referenced for the doc test of its must_use/send.
fn _prepared_is_send(p: PreparedCaPmt) -> impl Send {
    p
}
