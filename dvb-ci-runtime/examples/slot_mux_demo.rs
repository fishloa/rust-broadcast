//! Select a service from each of two sources into one CI slot with
//! `CiSlotMux`, loop the slot output straight back, and see every packet
//! restored to its own source and PID per service.
//!
//! Run: `cargo run -p dvb-ci-runtime --example slot_mux_demo`

use broadcast_core::Parse;
use dvb_ci_runtime::slot_mux::{
    AddOutcome, CiSlotMux, HolderId, ProgramNumber, QuarantineTimeout, ServiceKey, SourceId,
    WriteOutcome,
};
use dvb_si::tables::pmt::PmtSection;
use mpeg_ts::pid::Pid;
use mpeg_ts::ts::{TS_PACKET_SIZE, TS_SYNC_BYTE, TsHeader};

const VIDEO_PID: Pid = Pid::from_const(0x0100);
const ECM_PID: Pid = Pid::from_const(0x0064);
const CA_SYSTEM_ID: u16 = 0x183D;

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
    let ca = ca_descriptor(ECM_PID);
    let mut body = vec![0x02, 0, 0];
    body.extend_from_slice(&program_number.to_be_bytes());
    body.push(0xC1);
    body.push(0);
    body.push(0);
    body.push(0xE0 | ((VIDEO_PID.value() >> 8) as u8 & 0x1F));
    body.push(VIDEO_PID.value() as u8);
    body.push(0xF0 | ((ca.len() >> 8) as u8 & 0x0F));
    body.push(ca.len() as u8);
    body.extend_from_slice(&ca);
    body.push(0x1B);
    body.push(0xE0 | ((VIDEO_PID.value() >> 8) as u8 & 0x1F));
    body.push(VIDEO_PID.value() as u8);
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

fn packet(pid: Pid, cc: u8) -> [u8; TS_PACKET_SIZE] {
    let mut p = [0xFF; TS_PACKET_SIZE];
    let header = TsHeader::parse(&[
        TS_SYNC_BYTE,
        0x40 | ((pid.value() >> 8) as u8 & 0x1F),
        pid.value() as u8,
        0x10 | (cc & 0x0F),
    ])
    .expect("four header bytes");
    p[..4].copy_from_slice(&header.to_bytes());
    p
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let pmt_bytes = pmt(7);
    let pmt = PmtSection::parse(&pmt_bytes)?;
    let mut mux = CiSlotMux::new_with(QuarantineTimeout::never());
    let a = SourceId::new(1);
    let b = SourceId::new(2);
    let ha = HolderId::new(1);
    let hb = HolderId::new(2);
    let AddOutcome::Selected {
        ca_pmt: ca_a,
        prepared: ta,
    } = mux.prepare_add(ha, a, &pmt)?
    else {
        unreachable!("a fresh key is Selected");
    };
    mux.commit(ta)?;
    let AddOutcome::Selected {
        ca_pmt: ca_b,
        prepared: tb,
    } = mux.prepare_add(hb, b, &pmt)?
    else {
        unreachable!("a fresh key is Selected");
    };
    mux.commit(tb)?;
    println!(
        "ca_pmt A programme {}, {} bytes; B programme {}, {} bytes",
        mux.slot_program_number(ServiceKey::new(a, ProgramNumber::new(7)))
            .map_or(0, ProgramNumber::value),
        ca_a.len(),
        mux.slot_program_number(ServiceKey::new(b, ProgramNumber::new(7)))
            .map_or(0, ProgramNumber::value),
        ca_b.len()
    );

    let pkt = packet(VIDEO_PID, 0);
    for src in [a, b] {
        let (out, outcome, _seq) = mux.write_packet(src, &pkt)?;
        if let WriteOutcome::Written { slot_pid, .. } = outcome {
            println!("source {src:?}: slot PID {slot_pid}");
        }
        for d in mux.read_back(&out)? {
            println!("  delivered to {:?} as {}", d.service, d.pid);
        }
    }
    Ok(())
}
