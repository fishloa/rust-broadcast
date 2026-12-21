//! #5117 acceptance tests: the drain accounting never advances past what was
//! issued. The CI specs do not guarantee a slot PID's packets come back
//! one-for-one in write order (base EN 50221 states no order; TS 103 205 §5.2
//! permits a watermarking or transcoding CICAM to insert, delete or change
//! packets). A module returning more packets than it was given is an anomaly
//! reported as [`ReadBack::Overcount`]: delivered to no service, the drain
//! advancing nothing, and a quarantine it would otherwise have released
//! stays held.

use std::time::Duration;

use broadcast_core::Parse;
use dvb_ci_runtime::slot_mux::{
    AddOutcome, CiSlotMux, HolderId, ProgramNumber, QuarantineTimeout, ReadBack, RemoveOutcome,
    ServiceKey, SourceId, TimeoutCause,
};
use dvb_si::tables::pmt::PmtSection;
use mpeg_ts::pid::Pid;
use mpeg_ts::ts::{TS_PACKET_SIZE, TS_SYNC_BYTE, TsHeader};

const CA_SYSTEM: u16 = 0x183D;
const VIDEO: Pid = Pid::from_const(0x0100);
const AUDIO: Pid = Pid::from_const(0x0101);
const ECM: Pid = Pid::from_const(0x0064);

const SRC: SourceId = SourceId::new(1);

const TIMEOUT: Duration = Duration::from_secs(10);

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

fn pmt_bytes(program_number: u16, video: Pid, audio: Pid, ecm: Pid) -> Vec<u8> {
    let prog_ca = ca_descriptor(CA_SYSTEM, ecm);
    let es_ca = ca_descriptor(CA_SYSTEM, ecm);
    let mut body = vec![0x02, 0, 0];
    body.extend_from_slice(&program_number.to_be_bytes());
    body.push(0xC1);
    body.push(0x00);
    body.push(0x00);
    body.push(0xE0 | ((video.value() >> 8) as u8 & 0x1F));
    body.push(video.value() as u8);
    body.push(0xF0);
    body.push(prog_ca.len() as u8);
    body.extend_from_slice(&prog_ca);
    body.push(0x1B);
    body.push(0xE0 | ((video.value() >> 8) as u8 & 0x1F));
    body.push(video.value() as u8);
    body.push(0xF0);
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

fn add(mux: &mut CiSlotMux, holder: HolderId, src: SourceId, raw: &[u8]) {
    let section = PmtSection::parse(raw).unwrap();
    match mux.prepare_add(holder, src, &section).unwrap() {
        AddOutcome::Selected { prepared, .. } | AddOutcome::Updated { prepared, .. } => {
            mux.commit(prepared).unwrap();
        }
        AddOutcome::AlreadyHeld { prepared } => {
            mux.commit(prepared).unwrap();
        }
        _ => unreachable!(),
    }
}

fn remove_last(mux: &mut CiSlotMux, holder: HolderId, key: ServiceKey) {
    let RemoveOutcome::Released { prepared, .. } = mux.prepare_remove(holder, key).unwrap() else {
        panic!("last holder");
    };
    mux.commit(prepared).unwrap();
}

/// #5117: the pre-change failure, stated without naming the new variant so it
/// compiles against both: after both writes are delivered and the selection
/// removed, a module that returns one packet more than it was given must not
/// have the quarantine released by that extra read-back. (Before #5117 this
/// read-back was `Undelivered` and still ran the quarantine drain test,
/// releasing the quarantine on a packet that was never written.)
#[test]
fn an_inserted_read_back_must_not_release_a_quarantine() {
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::new(TIMEOUT));
    mux.observe_clock(Duration::ZERO);
    add(
        &mut mux,
        HolderId::new(1),
        SRC,
        &pmt_bytes(7, VIDEO, AUDIO, ECM),
    );
    let key = ServiceKey::new(SRC, ProgramNumber::new(7));
    let slot = mux.slot_pid(SRC, VIDEO).unwrap();
    let mut buf = [0u8; TS_PACKET_SIZE];
    for cc in 0..2u8 {
        mux.write_packet_into(SRC, &packet(VIDEO, cc, 0x11), &mut buf)
            .unwrap()
            .unwrap();
    }
    for cc in 0..2u8 {
        assert_eq!(
            mux.read_back_into(&packet(slot, cc, 0x11), |_| {}).unwrap(),
            ReadBack::Delivered
        );
    }
    remove_last(&mut mux, HolderId::new(1), key);
    assert!(mux.is_pid_quarantined(slot));
    let mut delivered = Vec::new();
    let _ = mux
        .read_back_into(&packet(slot, 0, 0x11), |d| delivered.push(d))
        .unwrap();
    assert!(
        delivered.is_empty(),
        "an inserted read-back is delivered to no service"
    );
    assert!(
        mux.is_pid_quarantined(slot),
        "the inserted read-back released the quarantine"
    );
}

/// #5117: a module that returns **one more packet than it was given** (an
/// inserted packet, TS 103 205 §5.2). Both writes are delivered and the
/// selection removed, so the quarantine is drained; a further read-back on
/// the quarantined slot PID has no write behind it. It must be reported as an
/// overcount, delivered to no service, and must not release the quarantine
/// itself: the quarantine is the host's only sign that the module returned
/// more than it was issued.
///
/// Before #5117 this read-back was `ReadBack::Undelivered` and still ran the
/// quarantine drain test, releasing the quarantine on a packet that was never
/// written.
#[test]
fn an_inserted_read_back_does_not_release_a_quarantine() {
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::new(TIMEOUT));
    mux.observe_clock(Duration::ZERO);
    add(
        &mut mux,
        HolderId::new(1),
        SRC,
        &pmt_bytes(7, VIDEO, AUDIO, ECM),
    );
    let key = ServiceKey::new(SRC, ProgramNumber::new(7));
    let slot = mux.slot_pid(SRC, VIDEO).unwrap();
    let mut buf = [0u8; TS_PACKET_SIZE];
    for cc in 0..2u8 {
        mux.write_packet_into(SRC, &packet(VIDEO, cc, 0x11), &mut buf)
            .unwrap()
            .unwrap();
    }
    // Both writes are delivered: the drain position is at the issued position.
    for cc in 0..2u8 {
        assert_eq!(
            mux.read_back_into(&packet(slot, cc, 0x11), |_| {}).unwrap(),
            ReadBack::Delivered
        );
    }
    remove_last(&mut mux, HolderId::new(1), key);
    assert!(
        mux.is_pid_quarantined(slot),
        "watermark 2, carried until a sweep"
    );

    // The module returns one packet more than it was given: a read-back with
    // nothing outstanding behind it, on the still-quarantined slot PID.
    let mut delivered = Vec::new();
    let verdict = mux
        .read_back_into(&packet(slot, 0, 0x11), |d| delivered.push(d))
        .unwrap();
    assert_eq!(
        verdict,
        ReadBack::Overcount { slot_pid: slot },
        "a read-back beyond the issued position is an anomaly, not a delivery"
    );
    assert!(
        delivered.is_empty(),
        "an overcount read-back delivered to no service: {delivered:?}"
    );
    assert!(
        mux.is_pid_quarantined(slot),
        "an overcount read-back must not release the quarantine"
    );
}

/// #5117: the API-level contract of the anomaly. A read-back beyond the issued
/// position returns [`ReadBack::Overcount`] carrying its slot PID, delivered
/// to no service, and leaves the drain position unchanged (the next read-back
/// is still an overcount; a fresh write after it is delivered normally).
#[test]
fn read_back_beyond_issued_is_an_overcount() {
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::new(TIMEOUT));
    mux.observe_clock(Duration::ZERO);
    add(
        &mut mux,
        HolderId::new(1),
        SRC,
        &pmt_bytes(7, VIDEO, AUDIO, ECM),
    );
    let slot = mux.slot_pid(SRC, VIDEO).unwrap();
    let mut buf = [0u8; TS_PACKET_SIZE];
    mux.write_packet_into(SRC, &packet(VIDEO, 0, 0x11), &mut buf)
        .unwrap()
        .unwrap();
    assert_eq!(
        mux.read_back_into(&packet(slot, 0, 0x11), |_| {}).unwrap(),
        ReadBack::Delivered
    );
    for _ in 0..3 {
        let mut delivered = Vec::new();
        let verdict = mux
            .read_back_into(&packet(slot, 0, 0x11), |d| delivered.push(d))
            .unwrap();
        assert_eq!(verdict, ReadBack::Overcount { slot_pid: slot });
        assert!(delivered.is_empty(), "overcount delivered to {delivered:?}");
        assert_eq!(verdict.name(), "overcount");
    }
    // A fresh write on the same bound slot PID is delivered normally: the
    // anomaly did not move the drain position.
    mux.write_packet_into(SRC, &packet(VIDEO, 1, 0x22), &mut buf)
        .unwrap()
        .unwrap();
    assert_eq!(
        mux.read_back_into(&packet(slot, 1, 0x22), |_| {}).unwrap(),
        ReadBack::Delivered
    );
}

/// #5117: a slot PID nothing was ever written to stays `Undelivered` on a
/// read-back: the module cannot be returning a write the mux never issued, and
/// there is no quarantine a stray read-back could release.
#[test]
fn a_never_written_slot_pid_read_back_stays_undelivered() {
    let mux = CiSlotMux::new_with(QuarantineTimeout::new(TIMEOUT));
    let unknown = Pid::from_const(0x1F00);
    let mut delivered = Vec::new();
    let verdict = mux
        .read_back_into(&packet(unknown, 0, 0x00), |d| delivered.push(d))
        .unwrap();
    assert_eq!(verdict, ReadBack::Undelivered);
    assert!(delivered.is_empty());
}

/// #5117: the safe direction is unchanged. A module that **drops** a packet
/// (returns fewer than it was given) leaves the quarantine to time out: the
/// watermark is never reached, the release is the `NotDrained` timeout gap and
/// the packet reaches no owner.
#[test]
fn a_dropped_packet_keeps_the_quarantine_until_the_timeout() {
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::new(TIMEOUT));
    mux.observe_clock(Duration::ZERO);
    add(
        &mut mux,
        HolderId::new(1),
        SRC,
        &pmt_bytes(7, VIDEO, AUDIO, ECM),
    );
    let key = ServiceKey::new(SRC, ProgramNumber::new(7));
    let slot = mux.slot_pid(SRC, VIDEO).unwrap();
    let mut buf = [0u8; TS_PACKET_SIZE];
    for cc in 0..2u8 {
        mux.write_packet_into(SRC, &packet(VIDEO, cc, 0x11), &mut buf)
            .unwrap()
            .unwrap();
    }
    remove_last(&mut mux, HolderId::new(1), key);
    // The module returns one of the two: the other is dropped.
    assert_eq!(
        mux.read_back_into(&packet(slot, 0, 0x11), |_| {}).unwrap(),
        ReadBack::Delivered
    );
    assert!(
        mux.is_pid_quarantined(slot),
        "the dropped packet keeps the quarantine"
    );
    let released = mux.release_expired(TIMEOUT + Duration::from_secs(1));
    assert_eq!(
        released.loss_gaps.len(),
        1,
        "one NotDrained gap: {released:?}"
    );
    assert_eq!(released.loss_gaps[0].cause, TimeoutCause::NotDrained);
    assert!(!mux.is_pid_quarantined(slot));
}

/// #5117 and #5122: what counting alone cannot detect, and what the
/// continuity-counter identity check then catches. A module that duplicates
/// one packet and drops another returns exactly one read-back per write on
/// the slot PID -- three read-backs for three writes -- and the counting
/// clamp has no packet identity to tell the duplicate from the genuine next
/// write. The returned packet carries the counter it was written with: the
/// duplicate (counter 0) is not the counter written for the next sequence
/// (counter 2), so the continuity check sees it: the read-back is
/// `ReadBack::Identity` (#5122), delivered to no service, the drain
/// advancing nothing, so the quarantine stays held.
#[test]
fn a_duplicate_inside_the_issued_count_is_caught_by_the_continuity_counter() {
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::new(TIMEOUT));
    mux.observe_clock(Duration::ZERO);
    add(
        &mut mux,
        HolderId::new(1),
        SRC,
        &pmt_bytes(7, VIDEO, AUDIO, ECM),
    );
    let key = ServiceKey::new(SRC, ProgramNumber::new(7));
    let slot = mux.slot_pid(SRC, VIDEO).unwrap();
    let mut buf = [0u8; TS_PACKET_SIZE];
    for cc in 0..3u8 {
        mux.write_packet_into(SRC, &packet(VIDEO, cc, 0x11), &mut buf)
            .unwrap()
            .unwrap();
    }
    remove_last(&mut mux, HolderId::new(1), key);
    // Three writes carry counters 0, 1, 2. The module returns packet 0
    // (counter 0), packet 1 (counter 1), then duplicates packet 0 (counter 0
    // again) where write 2 carried counter 2: counter 0 is not the counter
    // written for the third sequence.
    let mut delivered = Vec::new();
    let first = mux
        .read_back_into(&packet(slot, 0, 0x11), |d| delivered.push(d))
        .unwrap();
    assert_eq!(first, ReadBack::Delivered);
    let second = mux
        .read_back_into(&packet(slot, 1, 0x11), |d| delivered.push(d))
        .unwrap();
    assert_eq!(second, ReadBack::Delivered);
    assert!(mux.is_pid_quarantined(slot), "one write still outstanding");
    // The module duplicates write 0: counter 0 where write 2 carried
    // counter 2. The identity check catches it.
    let mut delivered = Vec::new();
    let third = mux
        .read_back_into(&packet(slot, 0, 0x11), |d| delivered.push(d))
        .unwrap();
    assert_eq!(
        third,
        ReadBack::Identity {
            slot_pid: slot,
            expected: mpeg_ts::ts::ContinuityCounter::try_new(2).unwrap(),
            got: mpeg_ts::ts::ContinuityCounter::try_new(0).unwrap(),
        },
        "the duplicate shows a repeated counter and is not write 2's delivery"
    );
    assert!(
        delivered.is_empty(),
        "an identity anomaly is delivered to no service: {delivered:?}"
    );
    assert!(
        mux.is_pid_quarantined(slot),
        "three read-backs for three writes no longer drain the quarantine when \
         one repeats a counter"
    );
    // Write 2's own packet (counter 2) then comes back and drains.
    assert_eq!(
        mux.read_back_into(&packet(slot, 2, 0x11), |_| {}).unwrap(),
        ReadBack::Delivered
    );
    assert!(!mux.is_pid_quarantined(slot));
}
