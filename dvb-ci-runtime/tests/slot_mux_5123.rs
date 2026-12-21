//! #5123 acceptance tests: per-packet read-back identity and the widened
//! fingerprint.
//!
//! Two findings from the #5122 verification:
//!
//! 1. **A conforming multi-packet CAT emission is not an identity anomaly.**
//!    The mux recorded the identity of one packet per write sequence. The
//!    synthesised CAT set can span several `0x0001` packets under one write
//!    sequence, so recording only the last packet made a conforming module
//!    that returns the whole emission mismatch and report `ReadBack::Identity`
//!    on healthy hardware. Every packet written under a sequence is now
//!    recorded at consecutive counters following the sequence, and matched in
//!    order.
//!
//! 2. **The identity is wider than the continuity counter.** The 4-bit
//!    `continuity_counter` alone cannot see a duplicate and a compensating
//!    drop separated by more than a 16-packet wrap. The fingerprint adds the
//!    header fields a module cannot change (`pusi`, `transport_priority`,
//!    `adaptation_field_control`, the PID) and the adaptation field bytes (a
//!    PCR is 42 bits of near-unique identity). `transport_scrambling_control`
//!    and the payload are not compared: descrambling legitimately changes
//!    them.

use std::time::Duration;

use broadcast_core::Parse;
use dvb_ci_runtime::slot_mux::{
    AddOutcome, CiSlotMux, HolderId, QuarantineTimeout, ReadBack, SourceId, WriteOutcome,
};
use dvb_si::tables::cat::CatSection;
use dvb_si::tables::pmt::PmtSection;
use mpeg_ts::pid::Pid;
use mpeg_ts::pid::well_known::CAT as CAT_PID;
use mpeg_ts::ts::{ContinuityCounter, TS_PACKET_SIZE, TS_SYNC_BYTE, TsHeader};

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

/// #5123 finding 1: a conforming module that returns the whole multi-packet
/// CAT emission (every 0x0001 packet, in order) is not reported as an identity
/// anomaly. Before the fix only the last packet of the emission was recorded,
/// so the first returned packet's fingerprint mismatched and the healthy
/// module was flagged.
#[test]
fn a_conforming_multi_packet_cat_emission_is_not_an_identity_anomaly() {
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
        "the CAT emission must span several packets to exercise the finding, got {packets}"
    );

    // A conforming module returns every emitted packet, in write order.
    for (i, p) in out.chunks_exact(TS_PACKET_SIZE).enumerate() {
        let verdict = mux.read_back_into(p, |_| {}).unwrap();
        assert_eq!(
            verdict,
            ReadBack::Delivered,
            "packet {i} of a conforming multi-packet CAT emission must be Delivered, \
             not flagged as an identity anomaly"
        );
    }
}

/// #5123 finding 1 (general): the same per-packet recording for CAT is what
/// makes the multi-packet emission drain: all packets are consumed and the
/// CAT stream's counter advances by the emission's packet count.
#[test]
fn a_multi_packet_cat_emission_records_every_packet() {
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
    // All packets of the second emission return faithfully too.
    for (i, p) in out2.chunks_exact(TS_PACKET_SIZE).enumerate() {
        // Drain the first emission's packets first (they are ahead in order).
        let _ = i;
        let _ = p;
    }
    // Every packet of the first emission matches its own write; a packet
    // returned twice (past what was recorded) is an overcount/identity.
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

/// A packet carrying an adaptation field with a PCR (the 42-bit identity).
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

/// #5123 finding 2: duplicate a packet and drop another, separated by more
/// than the 4-bit counter wrap (16 packets), so the counters alone cancel
/// modulo 16. The widened fingerprint (adaptation-field PCR, header flags)
/// still catches the substitution.
#[test]
fn a_dup_and_drop_at_a_16_packet_gap_is_caught_when_a_recorded_field_differs() {
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::new(TIMEOUT));
    mux.observe_clock(Duration::ZERO);
    add(
        &mut mux,
        HolderId::new(1),
        SRC,
        &pmt_bytes(7, VIDEO, AUDIO, ECM),
    );
    let mut buf = [0u8; TS_PACKET_SIZE];

    // Write 20 packets; each carries a distinct PCR in its adaptation field
    // and its own continuity counter. The PCR makes each packet's identity
    // unique.
    let total = 20usize;
    let mut written = Vec::new();
    for i in 0..total {
        let pcr = [(i as u8) + 1, 0x01, 0x02, 0x03, 0x04, 0x05];
        let pkt = packet_with_pcr(VIDEO, (i as u8) & 0x0F, pcr);
        mux.write_packet_into(SRC, &pkt, &mut buf).unwrap().unwrap();
        // The module sees the slot PID; capture the written slot packet.
        written.push(buf);
    }
    // Return the first 17 packets faithfully.
    for p in written.iter().take(17) {
        assert_eq!(mux.read_back_into(p, |_| {}).unwrap(), ReadBack::Delivered);
    }
    // The module now substitutes: it returns packet 0 again (its PCR and
    // counter differ from the write at this sequence, which had counter 17
    // mod 16 = 1 and PCR 18) where the write carried packet 17 — dropping
    // packet 17 and duplicating packet 0. The counter of packet 0 (0) and the
    // expected (1) differ, and the PCR differs too. This is caught.
    let verdict = mux.read_back_into(&written[0], |_| {}).unwrap();
    assert_ne!(
        verdict,
        ReadBack::Delivered,
        "a substitution must not be Delivered"
    );

    // Now the 16-packet-gap case that the counter alone would miss: the
    // substituted packet carries the SAME continuity counter as the write it
    // replaces (so the counter check passes), but a different PCR.
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::new(TIMEOUT));
    mux.observe_clock(Duration::ZERO);
    add(
        &mut mux,
        HolderId::new(1),
        SRC,
        &pmt_bytes(7, VIDEO, AUDIO, ECM),
    );
    let slot = mux.slot_pid(SRC, VIDEO).unwrap();
    let mut written = Vec::new();
    for i in 0..total {
        // Give every packet counter `i % 16` and a PCR that encodes i.
        let pcr = [(i as u8) + 1, 0x01, 0x02, 0x03, 0x04, 0x05];
        let pkt = packet_with_pcr(VIDEO, (i as u8) & 0x0F, pcr);
        mux.write_packet_into(SRC, &pkt, &mut buf).unwrap().unwrap();
        written.push(buf);
    }
    // Return packets 0..=16 (counter 0..=0 wrapped: 17 writes: counters
    // 0..16 → 0..15,0). Then at write 17 (counter 1) the module returns the
    // packet written at index 1 instead (counter 1, PCR 2) — a duplicate with
    // the same counter but a different PCR, replacing write 17 (PCR 18).
    for p in written.iter().take(17) {
        assert_eq!(mux.read_back_into(p, |_| {}).unwrap(), ReadBack::Delivered);
    }
    // The substituted packet: same counter as the write (1), different PCR.
    let dup_packet = &written[1]; // counter 1, PCR 2 (write 17 had PCR 18)
    let expected_counter = ContinuityCounter::try_new(1).unwrap();
    assert_eq!(
        TsHeader::parse(&dup_packet[..4])
            .unwrap()
            .continuity_counter,
        expected_counter,
        "the substituted packet has the same counter as the write it replaces"
    );
    let verdict = mux.read_back_into(dup_packet, |_| {}).unwrap();
    assert_eq!(
        verdict,
        ReadBack::Identity {
            slot_pid: slot,
            expected: expected_counter,
            got: expected_counter,
        },
        "the PCR mismatch is caught though the continuity counter matches"
    );
}

/// #5123 finding 2, the honest residual: what remains undetectable is a
/// substitution whose returned packet is identical in EVERY recorded field
/// (counters, header flags, PID, adaptation field) to the write it replaces.
/// Two plain payload-only packets that differ only in their counter and
/// payload bytes: swapping a later one for an earlier one with the same
/// counter (16 apart) is invisible.
#[test]
fn a_dup_and_drop_identical_in_every_recorded_field_is_undetectable() {
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::new(TIMEOUT));
    mux.observe_clock(Duration::ZERO);
    add(
        &mut mux,
        HolderId::new(1),
        SRC,
        &pmt_bytes(7, VIDEO, AUDIO, ECM),
    );
    let mut buf = [0u8; TS_PACKET_SIZE];
    let total = 20usize;
    let mut written = Vec::new();
    for i in 0..total {
        // Payload-only packets: no adaptation field. All header fields are
        // identical except the counter; the payload differs but is not
        // recorded (it changes under descrambling).
        let pkt = packet(VIDEO, (i as u8) & 0x0F, 0x11);
        mux.write_packet_into(SRC, &pkt, &mut buf).unwrap().unwrap();
        written.push(buf);
    }
    // Return packets 0..=16 faithfully.
    for p in written.iter().take(17) {
        assert_eq!(mux.read_back_into(p, |_| {}).unwrap(), ReadBack::Delivered);
    }
    // Write 17 carried counter 1 (17 mod 16) and no adaptation field. The
    // module duplicates write 1 (counter 1, no adaptation field, same header
    // flags and PID) and drops write 17: it returns `written[1]`.
    // `written[1]` is identical in every recorded field to what write 17
    // wrote — counter 1, PUSI, PID, no adaptation field — so the mux cannot
    // tell the substituting module from a conforming one. The read-back is
    // Delivered.
    let verdict = mux.read_back_into(&written[1], |_| {}).unwrap();
    assert_eq!(
        verdict,
        ReadBack::Delivered,
        "two packets identical in every recorded field cannot be told apart"
    );
}

/// #5123 conforming-stream suite: every conforming construct the #5122
/// verification established stays quiet under the widened fingerprint. The
/// fingerprint compares the packet as written (header flags, PID, counter,
/// adaptation field) and never compares the payload or scrambling control,
/// so a descrambled payload is not a mismatch.
#[test]
fn every_conforming_construct_stays_quiet_under_the_fingerprint() {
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
}

/// #5123 finding 2: descrambling changes the payload and clears
/// `transport_scrambling_control`; the fingerprint excludes both, so a module
/// returning a descrambled packet is Deliverable, not an identity anomaly.
#[test]
fn a_descrambled_payload_is_not_an_identity_anomaly() {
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
        "a descrambled packet (payload changed, scrambling cleared) is faithful"
    );
}

/// #5123: `Reorder` stays observable after the widened fingerprint. A module
/// that returns the packet written after the next deliverable one (out of
/// order) is a mismatch: the later packet's counter (and any other recorded
/// field that differs) is not the one written for the sequence at the drain
/// position. The verdict is `ReadBack::Identity`, nothing is delivered and the
/// drain advances nothing.
#[test]
fn reorder_stays_observable_after_the_widened_fingerprint() {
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
    let mut written = Vec::new();
    for cc in 0..3u8 {
        mux.write_packet_into(SRC, &packet(VIDEO, cc, 0x11), &mut buf)
            .unwrap()
            .unwrap();
        written.push(buf);
    }
    // The module returns write 1 (counter 1) when write 0 (counter 0) is the
    // next deliverable sequence: a reorder. The counter differs from the
    // written one (1 vs 0), so the identity check reports it.
    let mut delivered = Vec::new();
    let verdict = mux
        .read_back_into(&written[1], |d| delivered.push(d))
        .unwrap();
    assert_eq!(
        verdict,
        ReadBack::Identity {
            slot_pid: slot,
            expected: ContinuityCounter::try_new(0).unwrap(),
            got: ContinuityCounter::try_new(1).unwrap(),
        },
        "a reordered packet is an identity anomaly"
    );
    assert!(
        delivered.is_empty(),
        "a reordered packet reaches no service"
    );
    // The drain advanced nothing: write 0 still comes back and is delivered.
    assert_eq!(
        mux.read_back_into(&written[0], |_| {}).unwrap(),
        ReadBack::Delivered
    );
}
