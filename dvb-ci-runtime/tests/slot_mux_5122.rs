//! #5122 acceptance tests: a substituted read-back is caught by the
//! continuity counter.
//!
//! The #5117 clamp bounds a net excess of read-backs only. A module that
//! duplicates one packet and drops another returns one read-back per write,
//! so counting cannot tell the substitution from a conforming return. The
//! returned packet carries what counting lacks: its `continuity_counter`
//! (ISO/IEC 13818-1 §2.4.3.3), which descrambling leaves untouched. Per
//! slot PID the drain compares each read-back with the counter the stream
//! **wrote** for the sequence it would deliver; a repeated counter (a
//! duplicate) or a skipped one (a drop) is [`ReadBack::Identity`], an
//! anomaly that advances nothing and releases no quarantine.
//!
//! The check honours the construction rules that keep a conforming stream
//! quiet:
//! - a packet with no payload (`adaptation_field_control` `'10'`) does not
//!   increment the counter;
//! - a duplicate packet with the same counter is legal once ("two, and only
//!   two", §2.4.3.3);
//! - the null PID (`0x1FFF`) has no continuity;
//! - a signalled `discontinuity_indicator` makes the next counter
//!   unconstrained.

use std::time::Duration;

use broadcast_core::Parse;
use dvb_ci_runtime::slot_mux::{
    AddOutcome, CiSlotMux, HolderId, ProgramNumber, QuarantineTimeout, ReadBack, RemoveOutcome,
    ServiceKey, SourceId,
};
use dvb_si::tables::pmt::PmtSection;
use mpeg_ts::pid::Pid;
use mpeg_ts::ts::{ContinuityCounter, TS_PACKET_SIZE, TS_SYNC_BYTE, TsHeader};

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

/// #5122: the defeating sequence that #5117's count clamp cannot see.
///
/// Source A selects a service; its slot PID is the source PID (in place).
/// A writes N packets (CCs 0..N), and a module **duplicates one and drops
/// another**: it returns N read-backs for N writes. Counting accepts every
/// one of them as a delivery and the quarantine drains -> before #5122 the
/// quarantine released, the slot PID went to B, and A's genuinely late
/// packet was delivered to B as B's data. The continuity counter exposes the
/// duplicate: one returned packet repeats a delivered counter, so the mux
/// reports `ReadBack::Identity`, advances nothing, and the quarantine stays
/// held until its timeout.
#[test]
fn a_duplicate_and_drop_that_keep_the_count_equal_is_caught() {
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
    // A writes 4 packets with counters 0,1,2,3.
    let mut written = Vec::new();
    for cc in 0..4u8 {
        mux.write_packet_into(SRC, &packet(VIDEO, cc, 0x11), &mut buf)
            .unwrap()
            .unwrap();
        written.push(packet(slot, cc, 0x11));
    }
    remove_last(&mut mux, HolderId::new(1), key);
    assert!(mux.is_pid_quarantined(slot), "watermark 4");

    // The module duplicates packet 0 (counter 0) and drops packet 3
    // (counter 3): it returns packet 0, packet 1, packet 0 again (its counter
    // 0 is not the counter written for the third sequence, 2), packet 2. N
    // read-backs for N writes -- the count clamp sees nothing.
    let mut delivered = Vec::new();
    let v0 = mux
        .read_back_into(&written[0], |d| delivered.push(d))
        .unwrap();
    assert_eq!(v0, ReadBack::Delivered);
    let v1 = mux
        .read_back_into(&written[1], |d| delivered.push(d))
        .unwrap();
    assert_eq!(v1, ReadBack::Delivered);
    // The duplicate: counter 0 again for the write that carried counter 2.
    let dup = mux
        .read_back_into(&written[0], |d| delivered.push(d))
        .unwrap();
    assert_ne!(
        dup,
        ReadBack::Delivered,
        "a repeated counter must not be accepted as a delivery"
    );
    assert!(
        delivered
            .iter()
            .all(|d| d.service.program_number == ProgramNumber::new(7)),
        "the anomaly must not have been delivered to any service"
    );
    // Whatever the module returns next (the dropped packet's counter 3, the
    // duplicate's counter 0 again, ...) the quarantine is NOT released
    // early: the drain stopped at the anomaly.
    for _ in 0..6 {
        let _ = mux
            .read_back_into(&written[2], |d| delivered.push(d))
            .unwrap();
    }
    assert!(
        mux.is_pid_quarantined(slot),
        "an identity anomaly must keep the quarantine held"
    );
    // The quarantine is released only by its timeout: a loss gap is recorded.
    let released = mux.release_expired(TIMEOUT + Duration::from_secs(1));
    assert_eq!(
        released.loss_gaps.len(),
        1,
        "one NotDrained gap: {released:?}"
    );
    assert!(!mux.is_pid_quarantined(slot));
}

/// #5122: a duplicate the writer did not send is detected.
///
/// The writer sends two distinct packets (counters 5 and 6). The module
/// returns the first twice: the second carries counter 5 again where write 2
/// carried counter 6, an identity anomaly. A duplicate the *writer* sends
/// (two consecutive identical packets, same counter, ISO/IEC 13818-1 §2.4.3.3
/// "two, and only two") is the written stream's own and is delivered: both
/// writes carry the same counter, so both read-backs match their written
/// counter.
#[test]
fn a_module_duplicate_is_an_identity_anomaly() {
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
    mux.write_packet_into(SRC, &packet(VIDEO, 5, 0x11), &mut buf)
        .unwrap()
        .unwrap();
    mux.write_packet_into(SRC, &packet(VIDEO, 6, 0x11), &mut buf)
        .unwrap()
        .unwrap();
    let pkt = packet(slot, 5, 0x11);
    assert_eq!(
        mux.read_back_into(&pkt, |_| {}).unwrap(),
        ReadBack::Delivered
    );
    // The module repeats the first packet: counter 5 where write 2 carried
    // counter 6. A duplicate the writer did not send is an anomaly.
    assert_eq!(
        mux.read_back_into(&pkt, |_| {}).unwrap(),
        ReadBack::Identity {
            slot_pid: slot,
            expected: ContinuityCounter::try_new(6).unwrap(),
            got: ContinuityCounter::try_new(5).unwrap(),
        }
    );
    // The next fresh packet is still delivered: the anomaly did not move the
    // drain position.
    assert_eq!(
        mux.read_back_into(&packet(slot, 6, 0x11), |_| {}).unwrap(),
        ReadBack::Delivered
    );
}

/// #5122: a duplicate the **writer** sends (two consecutive identical
/// packets with the same counter, ISO/IEC 13818-1 §2.4.3.3 "two, and only
/// two") is a conforming stream: both read-backs carry the counter written
/// for their sequence and both are delivered.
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
            "writer-side duplicate with the same counter is a faithful stream"
        );
    }
}

/// #5122: a packet with no payload (`adaptation_field_control` `'10'`) does
/// not increment the continuity counter (ISO/IEC 13818-1 §2.4.3.3). A
/// conforming stream with a no-payload packet between two payload packets is
/// quiet: no false identity anomaly.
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
        "a conforming no-payload packet is not an identity anomaly"
    );
    assert_eq!(
        mux.read_back_into(&packet(slot, 5, 0x11), |_| {}).unwrap(),
        ReadBack::Delivered
    );
}

/// #5122: a signalised `discontinuity_indicator` (ISO/IEC 13818-1 §2.4.3.3,
/// §2.4.3.5) permits the next counter to jump. The counter is compared with
/// the one **written** for the sequence, so a source that jumps after the
/// flag is written as-is and its returned stream is not an anomaly.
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
        "the signalled discontinuity packet itself is faithful"
    );
    assert_eq!(
        mux.read_back_into(&packet(slot, 9, 0x11), |_| {}).unwrap(),
        ReadBack::Delivered,
        "the counter after a signalled discontinuity is written as-is and matched"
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

/// #5122: a slot PID is reused by a second owner after the quarantine
/// releases on its timeout. A's late packet (its counter belongs to A's
/// written stream) must not be delivered to B: it is `Stale`, and the
/// identity check never sees B's stream's counters confused with A's.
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
