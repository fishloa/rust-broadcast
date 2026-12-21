//! #5082: the slot mux data paths do not allocate per packet. A counting
//! `GlobalAlloc` records this thread's allocations around N identity-path
//! writes and N read-backs of a shared-PID packet.

use std::sync::Arc;

use broadcast_core::Parse;
use dvb_ci_runtime::slot_mux::{
    AddOutcome, CiSlotMux, HolderId, QuarantineTimeout, ServiceDelivery, SourceId, WriteOutcome,
};

#[track_caller]
fn add(mux: &mut CiSlotMux, holder: u64, src: SourceId, pmt: &PmtSection<'_>) {
    match mux.prepare_add(HolderId::new(holder), src, pmt).unwrap() {
        AddOutcome::Selected {
            prepared: token, ..
        }
        | AddOutcome::AlreadyHeld { prepared: token } => {
            mux.commit(token).unwrap();
        }
        AddOutcome::Updated {
            prepared: token, ..
        } => {
            mux.commit(token).unwrap();
        }
        _ => unreachable!(),
    }
}
use dvb_si::tables::pmt::PmtSection;
use mpeg_ts::pid::Pid;
use mpeg_ts::ts::{TS_PACKET_SIZE, TS_SYNC_BYTE, TsHeader};

#[global_allocator]
static A: test_alloc::ThreadCounting = test_alloc::ThreadCounting::new();

const CA_SYSTEM_ID: u16 = 0x183D;
const SHARED: Pid = Pid::from_const(0x0100);
const ECM: Pid = Pid::from_const(0x0064);
const PACKETS: usize = 64;

fn ca_descriptor(pid: Pid) -> [u8; 6] {
    [
        0x09,
        0x04,
        (CA_SYSTEM_ID >> 8) as u8,
        CA_SYSTEM_ID as u8,
        0xE0 | ((pid.value() >> 8) as u8 & 0x1F),
        pid.value() as u8,
    ]
}

fn pmt(program_number: u16) -> Vec<u8> {
    let ca = ca_descriptor(ECM);
    let mut body = vec![0x02, 0, 0];
    body.extend_from_slice(&program_number.to_be_bytes());
    body.extend_from_slice(&[0xC1, 0x00, 0x00]);
    body.push(0xE0 | ((SHARED.value() >> 8) as u8 & 0x1F));
    body.push(SHARED.value() as u8);
    body.push(0xF0 | ((ca.len() >> 8) as u8 & 0x0F));
    body.push(ca.len() as u8);
    body.extend_from_slice(&ca);
    body.push(0x1B);
    body.push(0xE0 | ((SHARED.value() >> 8) as u8 & 0x1F));
    body.push(SHARED.value() as u8);
    body.push(0xF0 | ((ca.len() >> 8) as u8 & 0x0F));
    body.push(ca.len() as u8);
    body.extend_from_slice(&ca);
    let section_length = body.len() - 3 + 4;
    body[1] = 0xB0 | ((section_length >> 8) as u8 & 0x0F);
    body[2] = (section_length & 0xFF) as u8;
    let crc = broadcast_common::crc32_mpeg2::compute(&body);
    body.extend_from_slice(&crc.to_be_bytes());
    body
}

/// A packet on `pid` with `pusi` set for the first byte of each source packet.
fn packet(pid: Pid, cc: u8, fill: u8) -> [u8; TS_PACKET_SIZE] {
    let mut p = [fill; TS_PACKET_SIZE];
    let mut header = TsHeader::parse(&[
        TS_SYNC_BYTE,
        ((pid.value() >> 8) as u8 & 0x1F),
        pid.value() as u8,
        0x10 | (cc & 0x0F),
    ])
    .unwrap();
    header.pusi = cc == 0;
    p[..4].copy_from_slice(&header.to_bytes());
    p
}

/// Two services of one source share the source's PID `SHARED` (one PID, one
/// copy on the slot). After warm-up, N identity-path writes and N read-backs
/// of that packet perform zero allocations on the write path and at most one
/// (the shared `Arc<[u8]>`) per read-back.
#[test]
fn identity_write_and_shared_pid_read_back_do_not_allocate_per_packet() {
    let src = SourceId::new(1);
    let pmt_a = pmt(1);
    let pmt_b = pmt(2);
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::never());
    add(&mut mux, 1, src, &PmtSection::parse(&pmt_a).unwrap());
    add(&mut mux, 2, src, &PmtSection::parse(&pmt_b).unwrap());
    let slot_pid = mux.slot_pid(src, SHARED).unwrap();
    assert_eq!(slot_pid, SHARED, "identity path: the source PID is free");

    let pkt = packet(SHARED, 0, 0x55);
    let mut out = [0u8; TS_PACKET_SIZE];

    // Warm-up: populate any lazily built caches before measuring.
    let seq = mux.write_packet_into(src, &pkt, &mut out).unwrap();
    assert!(seq.is_some(), "a forwarded packet has a sequence");
    let mut delivered = 0usize;
    mux.read_back_with(&out, |_| delivered += 1).unwrap();
    assert_eq!(delivered, 2, "both services see the shared PID");
    let mut kept: Vec<ServiceDelivery> = Vec::with_capacity(2);
    mux.read_back_with(&out, |d| kept.push(d)).unwrap();
    drop(kept);

    let ((), writes) = test_alloc::ThreadCounting::measure(|| {
        for i in 0..PACKETS {
            let p = packet(SHARED, i as u8 & 0x0F, 0x55);
            let seq = mux.write_packet_into(src, &p, &mut out).unwrap();
            assert!(seq.is_some());
        }
    });
    assert_eq!(
        writes.allocs, 0,
        "an identity-path write must not allocate ({} allocs over {PACKETS} packets)",
        writes.allocs
    );

    // The read-back identity check (`#5122`) compares each returned packet
    // with the counter written for its sequence: the `PACKETS` writes above
    // carried the counters `0..PACKETS` (mod 16) and the read-backs run in
    // write order, so each returns the counter written for it.
    let (seen, reads) = test_alloc::ThreadCounting::measure(|| {
        let mut count = 0usize;
        for i in 0..PACKETS {
            let returned = packet(SHARED, i as u8 & 0x0F, 0x55);
            mux.read_back_with(&returned, |d| {
                count += 1;
                let _ = d;
            })
            .unwrap();
        }
        count
    });
    assert_eq!(seen, PACKETS * 2, "two deliveries per read-back");
    assert_eq!(
        reads.allocs, PACKETS,
        "one shared Arc<[u8]> per read-back ({} allocs over {PACKETS} packets)",
        reads.allocs
    );
}

/// The allocating wrappers agree byte for byte with the caller-buffer and
/// callback forms.
#[test]
fn caller_buffer_and_callback_forms_match_the_vec_wrappers() {
    let src = SourceId::new(1);
    let pmt_a = pmt(1);
    let pmt_b = pmt(2);
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::never());
    add(&mut mux, 1, src, &PmtSection::parse(&pmt_a).unwrap());
    add(&mut mux, 2, src, &PmtSection::parse(&pmt_b).unwrap());
    let pkt = packet(SHARED, 3, 0x77);
    let (vec_out, vec_outcome, vec_seq) = mux.write_packet(src, &pkt).unwrap();
    assert!(matches!(vec_outcome, WriteOutcome::Written { .. }));
    let mut buf = [0u8; TS_PACKET_SIZE];
    let seq = mux.write_packet_into(src, &pkt, &mut buf).unwrap();
    assert!(seq.is_some() && vec_seq.is_some());
    assert_eq!(buf.as_slice(), vec_out.as_slice());
    let mut again = [0u8; TS_PACKET_SIZE];
    let seq2 = mux.write_packet_into(src, &pkt, &mut again).unwrap();
    assert!(seq2 > seq);

    // Each read-back answers the write it follows (`#5122`: the returned
    // packet carries the counter written for the sequence); read back
    // `buf` (the first write) then `again` (the second).
    let mut called: Vec<ServiceDelivery> = Vec::new();
    mux.read_back_with(&buf, |d| called.push(d)).unwrap();
    let collected = mux.read_back(&again).unwrap();
    assert_eq!(collected.len(), 2);
    assert_eq!(called.len(), 2);
    assert!(Arc::ptr_eq(&collected[0].packet, &collected[1].packet));
    assert!(Arc::ptr_eq(&called[0].packet, &called[1].packet));
    assert!(called.iter().all(|d| d.pid == SHARED));
}

/// A filtered packet leaves the caller's buffer untouched; a source CAT
/// packet is `Filtered` on `write_packet_into` and goes through
/// `write_source_cat`, byte-identical to `write_packet`.
#[test]
fn filtered_write_leaves_buffer_and_cat_goes_through_write_source_cat() {
    let src = SourceId::new(1);
    let pmt_a = pmt(1);
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::never());
    add(&mut mux, 1, src, &PmtSection::parse(&pmt_a).unwrap());
    let unwanted = packet(Pid::from_const(0x0999), 0, 0x11);
    let mut buf = [0xAAu8; TS_PACKET_SIZE];
    assert_eq!(
        mux.write_packet_into(src, &unwanted, &mut buf).unwrap(),
        None
    );
    assert_eq!(buf, [0xAAu8; TS_PACKET_SIZE], "out untouched when filtered");

    let mut body = vec![0x01, 0, 0, 0xFF, 0xFF, 0xC1, 0x00, 0x00];
    body.extend_from_slice(&ca_descriptor(ECM));
    let section_length = body.len() - 3 + 4;
    body[1] = 0xB0 | ((section_length >> 8) as u8 & 0x0F);
    body[2] = (section_length & 0xFF) as u8;
    let crc = broadcast_common::crc32_mpeg2::compute(&body);
    body.extend_from_slice(&crc.to_be_bytes());
    mux.set_cat(src, &dvb_si::tables::cat::CatSection::parse(&body).unwrap())
        .unwrap();

    let source_cat = packet(mpeg_ts::pid::well_known::CAT, 0, 0x01);
    let mut cat_packets = Vec::new();
    let (outcome, seq) = mux
        .write_source_cat(src, &source_cat, &mut cat_packets)
        .unwrap();
    assert!(matches!(
        outcome,
        WriteOutcome::Written { slot_pid: p, .. } if p == mpeg_ts::pid::well_known::CAT
    ));
    let seq = seq.expect("the synthesised CAT is tracked like an ES PID (#5115)");
    assert_eq!(
        seq.slot_pid(),
        mpeg_ts::pid::well_known::CAT,
        "the CAT sequence is in the 0x0001 stream"
    );
    let (vec_cat, vec_outcome, _seq) = mux.write_packet(src, &source_cat).unwrap();
    assert_eq!(vec_outcome, outcome);
    let mut expected = cat_packets.clone();
    expected[3] = expected[3].wrapping_add(1) & 0x0F | 0x10;
    assert_eq!(
        vec_cat, expected,
        "write_packet emits the same set, CC advanced by one emission"
    );
    let mut buf = [0u8; TS_PACKET_SIZE];
    let outcome = mux.write_packet_into(src, &source_cat, &mut buf).unwrap();
    assert_eq!(outcome, None);
}
