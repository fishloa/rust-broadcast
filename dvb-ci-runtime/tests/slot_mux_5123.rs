//! #5123 read-back tests: the multi-packet CAT emission and conforming
//! streams, after the read-back identity check was removed (#5126).
//!
//! The identity check these tests were written for (#5123) is gone. What
//! survives is the drain model: a multi-packet write sequence (the synthesised
//! CAT set) is consumed one packet per read-back, in order, and advances the
//! drain when its last packet arrives; a read-back beyond what the slot PID
//! issued is an overcount. The mux detects count and credit anomalies only,
//! not packet substitution: the tests asserting a mismatch was detected are
//! gone, and the surviving ones gate the drain model.

use std::time::Duration;

use broadcast_core::Parse;
use dvb_ci_runtime::slot_mux::{
    AddOutcome, CiSlotMux, HolderId, QuarantineTimeout, ReadBack, SourceId, WriteOutcome,
};
use dvb_si::tables::cat::CatSection;
use dvb_si::tables::pmt::PmtSection;
use mpeg_ts::pid::Pid;
use mpeg_ts::pid::well_known::CAT as CAT_PID;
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

/// A CAT section carrying `entries`, with one `CA_descriptor` per entry.
fn cat_bytes(entries: &[(u16, Pid)]) -> Vec<u8> {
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

/// A source CAT packet (PID 0x0001, PUSI set, no payload needed by the mux).
fn source_cat_packet() -> Vec<u8> {
    packet(CAT_PID, 0, 0x01)
}

/// Make the slot's synthesised CAT span several 0x0001 packets: a large
/// number of CA_descriptor entries (6 bytes each) forces one CAT section past
/// the 183-byte packet payload. The slot CAT set is packetised as the union
/// of every source's descriptors, so enough entries is enough.
fn multi_packet_cat_mux() -> CiSlotMux {
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::new(TIMEOUT));
    mux.observe_clock(Duration::ZERO);
    // 60 entries: 60 * 6 = 360 bytes of descriptors plus the section header,
    // well past one 183-byte payload -> at least 2 packets.
    let entries: Vec<(u16, Pid)> = (0..60)
        .map(|i| (CA_SYSTEM, Pid::from_const(0x0B00 + i)))
        .collect();
    let raw = cat_bytes(&entries);
    let section = CatSection::parse(&raw).unwrap();
    mux.set_cat(SRC, &section).unwrap();
    add(
        &mut mux,
        HolderId::new(1),
        SRC,
        &pmt_bytes(7, VIDEO, AUDIO, ECM),
    );
    mux
}

/// A conforming module that returns the whole multi-packet CAT emission
/// (every 0x0001 packet, in order) is delivered packet by packet: each
/// read-back consumes one packet of the write sequence, in order, and the
/// last one advances the drain.
#[test]
fn a_conforming_multi_packet_cat_emission_drains_packet_by_packet() {
    let mux = multi_packet_cat_mux();
    let mut out = Vec::new();
    let (outcome, seq) = mux
        .write_source_cat(SRC, &source_cat_packet(), &mut out)
        .unwrap();
    assert!(
        matches!(outcome, WriteOutcome::Written { .. }),
        "{outcome:?}"
    );
    assert!(seq.is_some(), "the synthesised CAT carries a sequence");
    let packets = out.len() / TS_PACKET_SIZE;
    assert!(
        packets >= 2,
        "the CAT emission must span several packets to exercise the sequence, got {packets}"
    );
    for (i, p) in out.chunks_exact(TS_PACKET_SIZE).enumerate() {
        let verdict = mux.read_back_into(p, |_| {}).unwrap();
        assert_eq!(
            verdict,
            ReadBack::Delivered,
            "packet {i} of a multi-packet CAT emission is Delivered"
        );
    }
    assert_eq!(
        mux.read_back_into(&out[..TS_PACKET_SIZE], |_| {}).unwrap(),
        ReadBack::Overcount { slot_pid: CAT_PID },
        "the emission drained on its last packet: one more is an overcount"
    );
}

/// A multi-packet CAT emission is one write sequence on the CAT stream: its
/// first packet carries the sequence and all its packets drain as that
/// sequence, in order.
#[test]
fn a_multi_packet_cat_emission_drains_as_one_sequence() {
    let mux = multi_packet_cat_mux();
    let mut out = Vec::new();
    let (_, seq) = mux
        .write_source_cat(SRC, &source_cat_packet(), &mut out)
        .unwrap();
    let seq = seq.expect("CAT sequence");
    let first_counter = seq.counter();
    let packets = (out.len() / TS_PACKET_SIZE) as u64;
    assert!(packets >= 2, "{packets}");
    // A second emission is the next sequence, and its first packet's counter
    // continues the CAT stream's counter across the multi-packet set.
    let mut out2 = Vec::new();
    let (_, seq2) = mux
        .write_source_cat(SRC, &source_cat_packet(), &mut out2)
        .unwrap();
    let seq2 = seq2.expect("second CAT sequence");
    assert_eq!(
        seq2.counter(),
        first_counter + 1,
        "the emission is one write sequence on the CAT stream"
    );
    // Every packet of the first emission answers its sequence, in order.
    for (i, p) in out.chunks_exact(TS_PACKET_SIZE).enumerate() {
        assert_eq!(
            mux.read_back_into(p, |_| {}).unwrap(),
            ReadBack::Delivered,
            "first emission packet {i}"
        );
    }
    for (i, p) in out2.chunks_exact(TS_PACKET_SIZE).enumerate() {
        assert_eq!(
            mux.read_back_into(p, |_| {}).unwrap(),
            ReadBack::Delivered,
            "second emission packet {i}"
        );
    }
}

/// A packet carrying an adaptation field with a PCR.
fn packet_with_pcr(pid: Pid, cc: u8, pcr_bytes: [u8; 6]) -> Vec<u8> {
    let mut p = vec![0xFFu8; TS_PACKET_SIZE];
    let header = TsHeader::parse(&[
        TS_SYNC_BYTE,
        0x40 | ((pid.value() >> 8) as u8 & 0x1F),
        pid.value() as u8,
        0x30 | (cc & 0x0F),
    ])
    .unwrap();
    p[..4].copy_from_slice(&header.to_bytes());
    // adaptation_field_length = 7: flags byte + 6-byte PCR.
    p[4] = 7;
    p[5] = 0x10; // PCR_flag
    p[6..12].copy_from_slice(&pcr_bytes);
    p
}

/// A PCR-only packet (`adaptation_field_control` `'10'`, adaptation field
/// only, no payload): the adaptation field carries a 6-byte PCR.
fn packet_pcr_only(pid: Pid, cc: u8, pcr_bytes: [u8; 6]) -> Vec<u8> {
    let mut p = vec![0xFFu8; TS_PACKET_SIZE];
    let header = TsHeader::parse(&[
        TS_SYNC_BYTE,
        0x40 | ((pid.value() >> 8) as u8 & 0x1F),
        pid.value() as u8,
        0x20 | (cc & 0x0F),
    ])
    .unwrap();
    p[..4].copy_from_slice(&header.to_bytes());
    // adaptation_field_length = 183: flags byte + 6-byte PCR + stuffing.
    p[4] = 183;
    p[5] = 0x10; // PCR_flag
    p[6..12].copy_from_slice(&pcr_bytes);
    p
}

/// A conforming stream: no-payload, discontinuity-signalled and PCR-bearing
/// packets, and a writer-side duplicate, all drain in write order.
#[test]
fn every_conforming_construct_drains_in_write_order() {
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::new(TIMEOUT));
    mux.observe_clock(Duration::ZERO);
    add(
        &mut mux,
        HolderId::new(1),
        SRC,
        &pmt_bytes(7, VIDEO, AUDIO, ECM),
    );
    let mut buf = [0u8; TS_PACKET_SIZE];

    // 1. A no-payload packet (`adaptation_field_control` '10').
    // Write a no-payload packet on the source.
    let mut src_np = vec![0xFFu8; TS_PACKET_SIZE];
    src_np[..4].copy_from_slice(
        &TsHeader::parse(&[
            TS_SYNC_BYTE,
            0x40 | ((VIDEO.value() >> 8) as u8 & 0x1F),
            VIDEO.value() as u8,
            0x20,
        ])
        .unwrap()
        .to_bytes(),
    );
    src_np[4] = 183;
    src_np[5] = 0x00;
    mux.write_packet_into(SRC, &src_np, &mut buf)
        .unwrap()
        .unwrap();
    // The module returns it unchanged (same slot PID): Delivered.
    assert_eq!(
        mux.read_back_into(&buf, |_| {}).unwrap(),
        ReadBack::Delivered
    );

    // 2. Continuity counter wrap 15 -> 0.
    for i in 0..17u8 {
        let cc = if i == 0 { 15 } else { (15 + i) & 0x0F };
        let pkt = packet(VIDEO, cc, 0x11);
        mux.write_packet_into(SRC, &pkt, &mut buf).unwrap().unwrap();
        assert_eq!(
            mux.read_back_into(&buf, |_| {}).unwrap(),
            ReadBack::Delivered
        );
    }

    // 3. A signalled discontinuity_indicator (`pusi`, adaptation field with
    //    flags 0x80) and a counter jump after it.
    let mut disc = vec![0x11u8; TS_PACKET_SIZE];
    disc[..4].copy_from_slice(
        &TsHeader::parse(&[
            TS_SYNC_BYTE,
            0x40 | ((VIDEO.value() >> 8) as u8 & 0x1F),
            VIDEO.value() as u8,
            0x30,
        ])
        .unwrap()
        .to_bytes(),
    );
    disc[4] = 1;
    disc[5] = 0x80;
    mux.write_packet_into(SRC, &disc, &mut buf)
        .unwrap()
        .unwrap();
    assert_eq!(
        mux.read_back_into(&buf, |_| {}).unwrap(),
        ReadBack::Delivered
    );
    let jump = packet(VIDEO, 9, 0x11);
    mux.write_packet_into(SRC, &jump, &mut buf)
        .unwrap()
        .unwrap();
    assert_eq!(
        mux.read_back_into(&buf, |_| {}).unwrap(),
        ReadBack::Delivered
    );

    // 4. A PCR-only packet (`adaptation_field_control` '10', with a PCR):
    //    does not increment the counter and returns quiet.
    let pcr_only = packet_pcr_only(VIDEO, 9, [1, 2, 3, 4, 5, 6]);
    mux.write_packet_into(SRC, &pcr_only, &mut buf)
        .unwrap()
        .unwrap();
    assert_eq!(
        mux.read_back_into(&buf, |_| {}).unwrap(),
        ReadBack::Delivered
    );

    // 5. An adaptation field mid-stream, then back to payload-only.
    let adapt = packet_with_pcr(VIDEO, 11, [7, 8, 9, 10, 11, 12]);
    mux.write_packet_into(SRC, &adapt, &mut buf)
        .unwrap()
        .unwrap();
    assert_eq!(
        mux.read_back_into(&buf, |_| {}).unwrap(),
        ReadBack::Delivered
    );
    let plain = packet(VIDEO, 12, 0x22);
    mux.write_packet_into(SRC, &plain, &mut buf)
        .unwrap()
        .unwrap();
    assert_eq!(
        mux.read_back_into(&buf, |_| {}).unwrap(),
        ReadBack::Delivered
    );

    // 6. The one legitimate writer duplicate (ISO/IEC 13818-1 §2.4.3.3 "two,
    //    and only two"): two consecutive identical packets with the same
    //    counter are a conforming stream, both delivered.
    for _ in 0..2 {
        let dup = packet(VIDEO, 13, 0x33);
        mux.write_packet_into(SRC, &dup, &mut buf).unwrap().unwrap();
        assert_eq!(
            mux.read_back_into(&buf, |_| {}).unwrap(),
            ReadBack::Delivered,
            "a writer-side duplicate with the same counter is faithful"
        );
    }

    // 7. A nonzero starting counter on a fresh stream: a stream whose first
    //    packet carries counter 7 is conforming (the counter need not start
    //    at 0) and its read-back is quiet.
    let mut fresh = CiSlotMux::new_with(QuarantineTimeout::new(TIMEOUT));
    fresh.observe_clock(Duration::ZERO);
    add(
        &mut fresh,
        HolderId::new(1),
        SRC,
        &pmt_bytes(7, VIDEO, AUDIO, ECM),
    );
    let mut start = [0u8; TS_PACKET_SIZE];
    fresh
        .write_packet_into(SRC, &packet(VIDEO, 7, 0x44), &mut start)
        .unwrap()
        .unwrap();
    assert_eq!(
        fresh.read_back_into(&start, |_| {}).unwrap(),
        ReadBack::Delivered,
        "a nonzero starting continuity counter is conforming"
    );

    // 8. A module that restamps the PCR of every PCR-bearing packet: ISO/IEC
    //    13818-1 §2.4.3.5 permits a PCR to be rewritten, and every restamped
    //    packet is Delivered.
    for i in 0..8u8 {
        let pkt = if i % 2 == 0 {
            packet_with_pcr(VIDEO, i & 0x0F, [i + 1, 1, 2, 3, 4, 5])
        } else {
            packet_pcr_only(VIDEO, i & 0x0F, [i + 1, 1, 2, 3, 4, 5])
        };
        mux.write_packet_into(SRC, &pkt, &mut buf).unwrap().unwrap();
        let mut returned = buf;
        // Restamp the PCR (offset 6..12 in both adaptation-field shapes).
        returned[6..12].copy_from_slice(&[0x9A, 0xBC, 0xDE, 0xF0, 0x12, 0x34]);
        assert_eq!(
            mux.read_back_into(&returned, |_| {}).unwrap(),
            ReadBack::Delivered,
            "a restamped PCR is delivered"
        );
    }

    // 9. A multi-packet sequence read back late, after other emissions were
    //    written unread: its remaining packets drain in order.
    let cat_mux = multi_packet_cat_mux();
    let mut emission = Vec::new();
    cat_mux
        .write_source_cat(SRC, &source_cat_packet(), &mut emission)
        .unwrap();
    assert!(emission.len() / TS_PACKET_SIZE >= 2);
    // Read the first packet, write six more emissions unread (aging the
    // first emission out of the window), then return the conforming stream
    // in order.
    assert_eq!(
        cat_mux
            .read_back_into(&emission[..TS_PACKET_SIZE], |_| {})
            .unwrap(),
        ReadBack::Delivered
    );
    let mut next_emission = Vec::new();
    for k in 0..6u8 {
        let mut out = Vec::new();
        let pkt = packet(CAT_PID, k + 1, 0x01);
        cat_mux.write_source_cat(SRC, &pkt, &mut out).unwrap();
        if k == 0 {
            next_emission = out;
        }
    }
    for (i, p) in emission.chunks_exact(TS_PACKET_SIZE).enumerate().skip(1) {
        assert_eq!(
            cat_mux.read_back_into(p, |_| {}).unwrap(),
            ReadBack::Delivered,
            "late emission packet {i} is Delivered"
        );
    }
    for (i, p) in next_emission.chunks_exact(TS_PACKET_SIZE).enumerate() {
        assert_eq!(
            cat_mux.read_back_into(p, |_| {}).unwrap(),
            ReadBack::Delivered,
            "the next emission packet {i} is Delivered"
        );
    }
}

/// Descrambling changes the payload and clears `transport_scrambling_control`;
/// a module returning a descrambled packet is delivered.
#[test]
fn a_descrambled_payload_is_delivered() {
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::new(TIMEOUT));
    mux.observe_clock(Duration::ZERO);
    add(
        &mut mux,
        HolderId::new(1),
        SRC,
        &pmt_bytes(7, VIDEO, AUDIO, ECM),
    );
    let mut buf = [0u8; TS_PACKET_SIZE];
    // A scrambled (odd-key, `transport_scrambling_control` 11) source packet.
    let mut scrambled = vec![0xAAu8; TS_PACKET_SIZE];
    scrambled[..4].copy_from_slice(
        &TsHeader::parse(&[
            TS_SYNC_BYTE,
            0x40 | ((VIDEO.value() >> 8) as u8 & 0x1F),
            VIDEO.value() as u8,
            0x30, // scrambling 11, adaptation+payload? no: this is scrambling bits 11, afc 00
        ])
        .unwrap()
        .to_bytes(),
    );
    // Fix header: scrambling 11 (`(3 << 6)`), payload only (`0x10`), cc 0.
    scrambled[3] = 0xD0;
    mux.write_packet_into(SRC, &scrambled, &mut buf)
        .unwrap()
        .unwrap();
    let cc = TsHeader::parse(&buf[..4]).unwrap().continuity_counter;
    // The module descrambles: clears `transport_scrambling_control` (to 00)
    // and rewrites the payload. Nothing else changes.
    let mut descrambled = buf;
    descrambled[3] &= 0x3F; // clear scrambling control bits
    for b in &mut descrambled[4..] {
        *b = 0x55;
    }
    assert_eq!(
        TsHeader::parse(&descrambled[..4])
            .unwrap()
            .continuity_counter,
        cc
    );
    assert_eq!(
        mux.read_back_into(&descrambled, |_| {}).unwrap(),
        ReadBack::Delivered,
        "a descrambled packet is delivered"
    );
}
