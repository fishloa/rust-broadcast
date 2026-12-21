//! #5122 read-back tests: what the drain does without packet identity.
//!
//! The read-back identity check those tests were written for (#5122) was
//! removed before release (#5126): the mux detects count and credit
//! anomalies only (a read-back beyond what a slot PID issued, a read-back
//! owed to stale credit), not packet substitution. A module that duplicates
//! one packet and drops another returns one read-back per write, and the
//! drain accepts it as a conforming return. The tests kept here gate the
//! surviving invariants with non-conforming and conforming streams.

use std::time::Duration;

use broadcast_core::Parse;
use dvb_ci_runtime::slot_mux::{
    AddOutcome, CiSlotMux, HolderId, ProgramNumber, QuarantineTimeout, ReadBack, RemoveOutcome,
    ServiceKey, SourceId,
};
use dvb_si::tables::pmt::PmtSection;
use mpeg_ts::pid::Pid;
use mpeg_ts::ts::{TS_PACKET_SIZE, TS_SYNC_BYTE, TsHeader};

const CA_SYSTEM: u16 = 0x183D;
const VIDEO: Pid = Pid::from_const(0x0100);
const AUDIO: Pid = Pid::from_const(0x0101);
const ECM: Pid = Pid::from_const(0x0064);

const SRC: SourceId = SourceId::new(1);
const SRC_B: SourceId = SourceId::new(2);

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

/// A packet with a payload (`adaptation_field_control` `'01'`).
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

/// A packet with an adaptation field only (`adaptation_field_control` `'10'`,
/// adaptation_field_length 183, no payload): carries a discontinuity flag.
fn packet_no_payload(pid: Pid, cc: u8, discontinuity: bool) -> Vec<u8> {
    let mut p = vec![0xFFu8; TS_PACKET_SIZE];
    let header = TsHeader::parse(&[
        TS_SYNC_BYTE,
        0x40 | ((pid.value() >> 8) as u8 & 0x1F),
        pid.value() as u8,
        0x20 | (cc & 0x0F),
    ])
    .unwrap();
    p[..4].copy_from_slice(&header.to_bytes());
    p[4] = 183;
    p[5] = if discontinuity { 0x80 } else { 0x00 };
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

/// #5126: the mux detects count and credit anomalies only, not packet
/// substitution. A module that duplicates one packet and drops another
/// returns one read-back per write (N for N writes): the drain accepts every
/// read-back in order as a conforming return, so the quarantine drains on
/// the Nth read-back and the module's substitution is invisible to the mux.
#[test]
fn a_duplicate_and_a_drop_that_keep_the_count_equal_drain_as_conforming() {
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
    let mut written = Vec::new();
    for cc in 0..4u8 {
        mux.write_packet_into(SRC, &packet(VIDEO, cc, 0x11), &mut buf)
            .unwrap()
            .unwrap();
        written.push(packet(slot, cc, 0x11));
    }
    remove_last(&mut mux, HolderId::new(1), key);
    assert!(mux.is_pid_quarantined(slot), "watermark 4");
    // The module duplicates packet 0 and drops packet 3: four read-backs for
    // four writes. Every one is accepted in order.
    for p in [&written[0], &written[1], &written[0], &written[2]] {
        assert_eq!(mux.read_back_into(p, |_| {}).unwrap(), ReadBack::Delivered);
    }
    assert!(
        !mux.is_pid_quarantined(slot),
        "one read-back per write drains the quarantine even when the module \
         substituted one packet for another"
    );
}

/// #5126: a module that returns more packets than it was issued is caught
/// by the count clamp, whatever the returned packets contain: the extra
/// read-back is `Overcount` and changes nothing.
#[test]
fn an_extra_read_back_beyond_what_was_written_is_an_overcount() {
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
    for cc in 0..2u8 {
        assert_eq!(
            mux.read_back_into(&packet(slot, cc, 0x11), |_| {}).unwrap(),
            ReadBack::Delivered
        );
    }
    assert!(!mux.is_pid_quarantined(slot));
    // With nothing outstanding, even a packet carrying the last counter is a
    // read-back beyond the issued position.
    assert_eq!(
        mux.read_back_into(&packet(slot, 1, 0x11), |_| {}).unwrap(),
        ReadBack::Overcount { slot_pid: slot }
    );
}

/// A duplicate the **writer** sends (two consecutive identical packets with
/// the same counter, ISO/IEC 13818-1 §2.4.3.3 "two, and only two") is a
/// conforming stream: each read-back is delivered in write order.
#[test]
fn a_writer_duplicate_with_the_same_counter_is_delivered() {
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
    // Two consecutive writes with the same counter 5, then counter 6.
    for cc in [5u8, 5, 6] {
        mux.write_packet_into(SRC, &packet(VIDEO, cc, 0x11), &mut buf)
            .unwrap()
            .unwrap();
    }
    for cc in [5u8, 5, 6] {
        assert_eq!(
            mux.read_back_into(&packet(slot, cc, 0x11), |_| {}).unwrap(),
            ReadBack::Delivered,
            "a writer-side duplicate is a conforming stream"
        );
    }
}

/// A packet with no payload (`adaptation_field_control` `'10'`) does not
/// increment the continuity counter (ISO/IEC 13818-1 §2.4.3.3). A conforming
/// stream with a no-payload packet between two payload packets is delivered
/// in write order.
#[test]
fn a_no_payload_packet_does_not_advance_the_counter() {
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
    // Write payload cc 4, then a no-payload packet with the same cc 4 (the
    // counter does not increment), then payload cc 5.
    mux.write_packet_into(SRC, &packet(VIDEO, 4, 0x11), &mut buf)
        .unwrap()
        .unwrap();
    mux.write_packet_into(SRC, &packet_no_payload(VIDEO, 4, false), &mut buf)
        .unwrap()
        .unwrap();
    mux.write_packet_into(SRC, &packet(VIDEO, 5, 0x11), &mut buf)
        .unwrap()
        .unwrap();
    // The same stream back (counter unchanged for the no-payload packet).
    assert_eq!(
        mux.read_back_into(&packet(slot, 4, 0x11), |_| {}).unwrap(),
        ReadBack::Delivered
    );
    assert_eq!(
        mux.read_back_into(&packet_no_payload(slot, 4, false), |_| {})
            .unwrap(),
        ReadBack::Delivered,
        "a conforming no-payload packet is delivered"
    );
    assert_eq!(
        mux.read_back_into(&packet(slot, 5, 0x11), |_| {}).unwrap(),
        ReadBack::Delivered
    );
}

/// A signalled `discontinuity_indicator` (ISO/IEC 13818-1 §2.4.3.3,
/// §2.4.3.5) permits the next counter to jump. A source that jumps after the
/// flag is delivered in write order.
#[test]
fn a_signalled_discontinuity_makes_the_next_counter_unconstrained() {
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
    // Write cc 3, then a payload packet carrying the discontinuity flag
    // (counter 4), then a payload packet whose counter jumps to 9.
    mux.write_packet_into(SRC, &packet(VIDEO, 3, 0x11), &mut buf)
        .unwrap()
        .unwrap();
    let disc = packet_with_discontinuity(VIDEO, 4);
    mux.write_packet_into(SRC, &disc, &mut buf)
        .unwrap()
        .unwrap();
    // The next packet after the discontinuity may carry any counter.
    mux.write_packet_into(SRC, &packet(VIDEO, 9, 0x11), &mut buf)
        .unwrap()
        .unwrap();
    assert_eq!(
        mux.read_back_into(&packet(slot, 3, 0x11), |_| {}).unwrap(),
        ReadBack::Delivered
    );
    assert_eq!(
        mux.read_back_into(&packet_with_discontinuity(slot, 4), |_| {})
            .unwrap(),
        ReadBack::Delivered,
        "the signalled discontinuity packet is delivered"
    );
    assert_eq!(
        mux.read_back_into(&packet(slot, 9, 0x11), |_| {}).unwrap(),
        ReadBack::Delivered,
        "the packet after a signalled discontinuity is delivered"
    );
}

/// A payload packet (`'11'`) with an adaptation field that sets
/// `discontinuity_indicator`: `adaptation_field_length` 1 (just the flags
/// byte), flags `0x80`, then the payload.
fn packet_with_discontinuity(pid: Pid, cc: u8) -> Vec<u8> {
    let mut p = vec![0x11u8; TS_PACKET_SIZE];
    let header = TsHeader::parse(&[
        TS_SYNC_BYTE,
        0x40 | ((pid.value() >> 8) as u8 & 0x1F),
        pid.value() as u8,
        0x30 | (cc & 0x0F),
    ])
    .unwrap();
    p[..4].copy_from_slice(&header.to_bytes());
    p[4] = 1;
    p[5] = 0x80;
    p
}

/// A slot PID is reused by a second owner after the quarantine releases on
/// its timeout. A's late packet must not be delivered to B: it is `Stale`,
/// and consumes the stale credit rather than answering B's write.
#[test]
fn a_late_packet_of_the_old_owner_never_reaches_the_new_owner() {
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
    mux.write_packet_into(SRC, &packet(VIDEO, 0, 0x11), &mut buf)
        .unwrap()
        .unwrap();
    remove_last(&mut mux, HolderId::new(1), key);
    // The timeout releases the quarantine and leaves stale credit.
    let released = mux.release_expired(TIMEOUT + Duration::from_secs(1));
    assert_eq!(released.loss_gaps.len(), 1);
    // B takes the slot PID (the deterministic in-place identity: same number
    // belongs to SRC_B now).
    add(
        &mut mux,
        HolderId::new(2),
        SRC_B,
        &pmt_bytes(9, VIDEO, AUDIO, ECM),
    );
    let slot_b = mux.slot_pid(SRC_B, VIDEO).unwrap();
    assert_eq!(slot_b, slot, "in-place identity");
    // B writes one packet with its own counter 0.
    mux.write_packet_into(SRC_B, &packet(VIDEO, 0, 0x22), &mut buf)
        .unwrap()
        .unwrap();
    // A's late packet (counter 0) arrives: it consumes the stale credit and
    // is delivered to no service.
    let mut delivered = Vec::new();
    assert_eq!(
        mux.read_back_into(&packet(slot, 0, 0x11), |d| delivered.push(d))
            .unwrap(),
        ReadBack::Stale {
            slot_pid: slot,
            origin: None
        }
    );
    assert!(
        delivered.iter().all(|d| d.service.source == SRC),
        "A's late packet reached B: {delivered:?}"
    );
    // B's own packet is then delivered to B.
    let mut delivered = Vec::new();
    assert_eq!(
        mux.read_back_into(&packet(slot, 0, 0x22), |d| delivered.push(d))
            .unwrap(),
        ReadBack::Delivered
    );
    assert!(delivered.iter().all(|d| d.service.source == SRC_B));
}
