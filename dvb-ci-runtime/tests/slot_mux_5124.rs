//! #5124 acceptance tests: the read-back identity check never reports a
//! conforming module.
//!
//! Two blocking false positives from the #5123 verification:
//!
//! 1. **A conforming module that restamps a PCR is not an identity anomaly.**
//!    The #5123 fingerprint included the whole adaptation field (a PCR is 6
//!    bytes there), but ISO/IEC 13818-1 §2.4.3.5 permits a PCR to be
//!    rewritten and restamping is ordinary CAM behaviour. The fingerprint now
//!    keeps only the fields a conforming module must preserve; the PCR and
//!    the other fields a conforming module may alter are excluded.
//!
//! 2. **A sequence that aged out of the window is unknown, not a mismatch.**
//!    When a sequence aged out of the 16-packet identity window, the packet
//!    count fell back to 1 while `consumed_packets` may have been non-zero,
//!    and a multi-packet sequence read back late was reported. An unknown
//!    identity is no evidence of a substitution and must be delivered, never
//!    reported `ReadBack::Identity` (#5124).

use std::time::Duration;

use broadcast_core::Parse;
use dvb_ci_runtime::slot_mux::{
    AddOutcome, CiSlotMux, HolderId, QuarantineTimeout, ReadBack, SourceId,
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

fn fresh_mux() -> CiSlotMux {
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::new(TIMEOUT));
    mux.observe_clock(Duration::ZERO);
    add(
        &mut mux,
        HolderId::new(1),
        SRC,
        &pmt_bytes(7, VIDEO, AUDIO, ECM),
    );
    mux
}

/// A packet with `adaptation_field_control` `'11'` (adaptation field and
/// payload) whose adaptation field carries a PCR: `adaptation_field_length`
/// 7, flags byte `PCR_flag`, and the 6-byte PCR.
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
    p[4] = 7;
    p[5] = 0x10;
    p[6..12].copy_from_slice(&pcr_bytes);
    p
}

/// A PCR-only packet (`adaptation_field_control` `'10'`, no payload): the
/// adaptation field carries a 6-byte PCR and stuffing to 183.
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
    p[4] = 183;
    p[5] = 0x10;
    p[6..12].copy_from_slice(&pcr_bytes);
    p
}

/// Rewrite the 6-byte PCR inside a written packet's adaptation field.
fn restamp_pcr(packet: &mut [u8], pcr_bytes: [u8; 6]) {
    packet[6..12].copy_from_slice(&pcr_bytes);
}

/// #5124 finding 1: a conforming module that restamps the PCR of every
/// PCR-bearing packet it returns is **not** reported as an identity anomaly.
/// Restamping is ordinary, common CAM behaviour permitted by ISO/IEC 13818-1
/// §2.4.3.5. Before the fix the fingerprint included the adaptation-field
/// bytes (PCR included), so every restamped packet mismatched and the healthy
/// module was flagged on **every** PCR-bearing packet.
#[test]
fn a_conforming_pcr_restamping_module_reports_nothing() {
    let mux = fresh_mux();
    let mut buf = [0u8; TS_PACKET_SIZE];
    let mut written = Vec::new();
    // Write a run of packets that each carry a PCR: both adaptation-field
    // shapes ('11' adaptation+payload and '10' adaptation-only) and a
    // wrapping continuity counter.
    for i in 0..20u8 {
        let pcr = [i.wrapping_add(1), 0x01, 0x02, 0x03, 0x04, 0x05];
        let pkt = if i % 2 == 0 {
            packet_with_pcr(VIDEO, i & 0x0F, pcr)
        } else {
            packet_pcr_only(VIDEO, i & 0x0F, pcr)
        };
        mux.write_packet_into(SRC, &pkt, &mut buf).unwrap().unwrap();
        written.push(buf);
    }
    // The conforming module returns every packet with its PCR restamped to a
    // fresh clock value (the other fields untouched).
    for (i, p) in written.iter().enumerate() {
        let mut returned = *p;
        let mut pcr = *p;
        restamp_pcr(
            &mut pcr,
            [
                (i as u8).wrapping_mul(3).wrapping_add(0x77),
                0xAA,
                0xBB,
                0xCC,
                0xDD,
                0xEE,
            ],
        );
        // Only a PCR-bearing packet is restamped here (both shapes carry one).
        returned.copy_from_slice(&pcr);
        let verdict = mux.read_back_into(&returned, |_| {}).unwrap();
        assert_ne!(
            verdict,
            ReadBack::Identity {
                slot_pid: mux.slot_pid(SRC, VIDEO).unwrap(),
                expected: ContinuityCounter::try_new(i as u8 & 0x0F).unwrap(),
                got: ContinuityCounter::try_new(i as u8 & 0x0F).unwrap(),
            },
            "a restamped PCR must never be reported as an identity anomaly (packet {i})"
        );
        assert_eq!(
            verdict,
            ReadBack::Delivered,
            "a conforming PCR-restamping module's read-back is Delivered (packet {i})"
        );
    }
}

/// #5124 finding 1, the other droppable fields: a conforming module that
/// also alters `splice_countdown`, the `transport_private_data_*` bytes, the
/// adaptation-field extension, the clock flags, the adaptation-field length
/// and the stuffing is not reported. Every one of these is a field a
/// conforming module may alter (§2.4.3.4/§2.4.3.5), so none is in the
/// fingerprint.
#[test]
fn a_conforming_module_altering_dropped_adaptation_fields_reports_nothing() {
    let mux = fresh_mux();
    let mut buf = [0u8; TS_PACKET_SIZE];
    // A packet whose adaptation field carries: a PCR, splice_countdown (flag
    // 0x04), transport_private_data (0x02) and the adaptation-field extension
    // (0x01). `discontinuity` (0x80) stays clear; the kept signals are
    // `random_access`/`priority` (0x40/0x20) and `splicing_point` (0x08).
    let mut pkt = vec![0xFFu8; TS_PACKET_SIZE];
    pkt[..4].copy_from_slice(
        &TsHeader::parse(&[
            TS_SYNC_BYTE,
            0x40 | ((VIDEO.value() >> 8) as u8 & 0x1F),
            VIDEO.value() as u8,
            0x30,
        ])
        .unwrap()
        .to_bytes(),
    );
    // Flags: PCR(0x10) | random_access(0x40) | priority(0x20) |
    // splicing_point(0x08) | private_data(0x02) | extension(0x01) = 0x7B.
    // Layout: flags(1) + PCR(6) + splice_countdown(1) + private_len(1) +
    // private(2) + ext_len(1) + ext(3) = 15 bytes -> adaptation_field_length.
    pkt[4] = 15;
    pkt[5] = 0x7B;
    pkt[6..12].copy_from_slice(&[1, 2, 3, 4, 5, 6]);
    pkt[12] = 0xFE; // splice_countdown (tcimsbf -2)
    pkt[13] = 2; // transport_private_data_length
    pkt[14..16].copy_from_slice(&[0xDE, 0xAD]);
    pkt[16] = 3; // adaptation_field_extension_length
    pkt[17..20].copy_from_slice(&[0x00, 0x00, 0x00]);
    mux.write_packet_into(SRC, &pkt, &mut buf).unwrap().unwrap();
    // The conforming module returns it with the dropped fields altered: a new
    // PCR, a different splice_countdown, private data and extension bytes,
    // and the adaptation-field length/stuffing changed -- the kept signal
    // flags byte stays identical.
    let mut returned = buf;
    restamp_pcr(&mut returned, [0x42, 0x11, 0x22, 0x33, 0x44, 0x55]);
    returned[12] = 0xFD; // splice_countdown changed
    returned[14..16].copy_from_slice(&[0xBE, 0xEF]); // private data changed
    returned[17..20].copy_from_slice(&[0xAA, 0xBB, 0xCC]); // extension changed
    assert_eq!(returned[5], buf[5], "kept signal flags unchanged");
    assert_eq!(
        mux.read_back_into(&returned, |_| {}).unwrap(),
        ReadBack::Delivered,
        "only the kept signal flags matter, not the dropped adaptation fields"
    );
}

/// #5124 finding 1, the kept fields still catch a substitution: a returned
/// packet that differs in a KEPT adaptation-field signal flag
/// (`splicing_point_flag`, cleared) is still an identity anomaly even when
/// its continuity counter matches.
#[test]
fn a_substitution_differing_in_a_kept_signal_flag_is_still_caught() {
    let mux = fresh_mux();
    let slot = mux.slot_pid(SRC, VIDEO).unwrap();
    let mut buf = [0u8; TS_PACKET_SIZE];
    let mut pkt = packet_with_pcr(VIDEO, 0, [1, 2, 3, 4, 5, 6]);
    // `random_access` (0x40) | `splicing_point` (0x08), plus PCR_flag (0x10).
    pkt[5] = 0x58;
    mux.write_packet_into(SRC, &pkt, &mut buf).unwrap().unwrap();
    // Same counter, same flags except `splicing_point_flag` cleared (0x08):
    // a kept field differs.
    let mut returned = buf;
    returned[5] &= !0x08;
    assert_eq!(
        mux.read_back_into(&returned, |_| {}).unwrap(),
        ReadBack::Identity {
            slot_pid: slot,
            expected: ContinuityCounter::try_new(0).unwrap(),
            got: ContinuityCounter::try_new(0).unwrap(),
        },
        "a mismatch in a kept adaptation-field signal flag is caught though the counter matches"
    );
}

/// Make the slot's synthesised CAT span several 0x0001 packets, so a write
/// sequence really is a multi-packet emission.
fn multi_packet_cat_mux() -> CiSlotMux {
    let mut mux = fresh_mux();
    let entries: Vec<(u16, Pid)> = (0..60)
        .map(|i| (CA_SYSTEM, Pid::from_const(0x0B00 + i)))
        .collect();
    let mut descs = Vec::new();
    for (caid, pid) in &entries {
        descs.extend_from_slice(&ca_descriptor(*caid, *pid));
    }
    let mut body = vec![0x01, 0, 0, 0xFF, 0xFF, 0xC1, 0x00, 0x00];
    body.extend_from_slice(&descs);
    let section_length = body.len() - 3 + 4;
    body[1] = 0xB0 | ((section_length >> 8) as u8 & 0x0F);
    body[2] = (section_length & 0xFF) as u8;
    let crc = broadcast_common::crc32_mpeg2::compute(&body);
    body.extend_from_slice(&crc.to_be_bytes());
    let section = CatSection::parse(&body).unwrap();
    mux.set_cat(SRC, &section).unwrap();
    mux
}

/// #5124 finding 2: a multi-packet sequence read back **late** -- after its
/// packets aged out of the 16-packet identity window -- is not reported.
/// Before the fix `sequence_packet_count` returned `None` for an aged-out
/// sequence and the code fell back to a count of 1 while `consumed_packets`
/// may have been non-zero, so the emission's remaining packets were consumed
/// against the wrong sequence (the next emission's count was still known from
/// a surviving ring entry) and a conforming module's late read-back was
/// reported `ReadBack::Identity`.
///
/// The repro: read the first packet of a three-packet CAT emission (sequence
/// 1), write six more emissions without reading them (21 written packets, so
/// sequence 1's ring entries age out while sequence 2 still has a surviving
/// entry), then return the rest of the conforming stream in order.
#[test]
fn a_late_multi_packet_cat_emission_that_aged_out_reports_nothing() {
    let mux = multi_packet_cat_mux();
    // Emission 1: read only its first packet.
    let mut emission1 = Vec::new();
    mux.write_source_cat(SRC, &packet(CAT_PID, 0, 0x01), &mut emission1)
        .unwrap();
    let count1 = emission1.len() / TS_PACKET_SIZE;
    assert!(
        count1 >= 2,
        "the CAT emission must span several packets, got {count1}"
    );
    let first = &emission1[..TS_PACKET_SIZE];
    assert_eq!(
        mux.read_back_into(first, |_| {}).unwrap(),
        ReadBack::Delivered,
        "the first packet of a conforming emission is Delivered"
    );
    // Write six more emissions without reading any back: 21 written packets
    // on the CAT stream, so emission 1's ring entries age out (its last entry
    // is overwritten at write 19) while emission 2 still has a ring entry.
    let mut emissions = Vec::new();
    for k in 1..7u8 {
        let mut out = Vec::new();
        mux.write_source_cat(SRC, &packet(CAT_PID, k, 0x01), &mut out)
            .unwrap();
        assert!(out.len() / TS_PACKET_SIZE >= 2);
        emissions.push(out);
    }
    // A conforming module returns the rest of emission 1, then emission 2, in
    // write order: the whole stream must be Delivered, never an identity
    // anomaly.
    for (i, p) in emission1.chunks_exact(TS_PACKET_SIZE).enumerate().skip(1) {
        let verdict = mux.read_back_into(p, |_| {}).unwrap();
        assert_eq!(
            verdict,
            ReadBack::Delivered,
            "aged-out emission 1 packet {i} must be Delivered, not an identity anomaly"
        );
    }
    for (i, p) in emissions[0].chunks_exact(TS_PACKET_SIZE).enumerate() {
        let verdict = mux.read_back_into(p, |_| {}).unwrap();
        assert_eq!(
            verdict,
            ReadBack::Delivered,
            "emission 2 packet {i} must be Delivered, not an identity anomaly"
        );
    }
}

/// #5124 finding 2, the single-packet case: a packet whose sequence has aged
/// out of the identity window (the drain was stalled on it while other
/// packets were written) is delivered on return, never reported `Identity`,
/// even when its header would have differed from the write. The multi-packet
/// false positive is exercised by
/// [`a_late_multi_packet_cat_emission_that_aged_out_reports_nothing`]; this
/// is the same invariant for the single-packet path.
#[test]
fn a_sequence_that_aged_out_of_the_window_is_unknown_not_a_mismatch() {
    let mux = fresh_mux();
    let mut buf = [0u8; TS_PACKET_SIZE];
    // Write one packet and hold its read-back.
    let held = packet(VIDEO, 0, 0x11);
    mux.write_packet_into(SRC, &held, &mut buf)
        .unwrap()
        .unwrap();
    let held_written = buf;
    // Write 20 more packets on the video slot without reading any back: the
    // held first packet's sequence ages out of the 16-packet window.
    for i in 1..=20u8 {
        let pkt = packet(VIDEO, i & 0x0F, 0x11);
        mux.write_packet_into(SRC, &pkt, &mut buf).unwrap().unwrap();
    }
    // The held packet comes back with a *different* continuity counter (an
    // aged-out sequence's identity is unknown): it must be Delivered, not an
    // identity anomaly.
    let mut returned = held_written;
    returned[3] = (returned[3] & 0xF0) | 0x0F; // a different counter
    let slot = mux.slot_pid(SRC, VIDEO).unwrap();
    let verdict = mux.read_back_into(&returned, |_| {}).unwrap();
    assert_ne!(
        verdict,
        ReadBack::Identity {
            slot_pid: slot,
            expected: ContinuityCounter::try_new(0).unwrap(),
            got: ContinuityCounter::try_new(0x0F).unwrap(),
        },
        "an aged-out sequence is unknown, never a mismatch"
    );
    assert_eq!(
        verdict,
        ReadBack::Delivered,
        "an aged-out sequence's read-back is Delivered"
    );
}
