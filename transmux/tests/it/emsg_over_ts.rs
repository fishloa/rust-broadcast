//! Payload-unit reassembly of a DASH emsg box carried on TS PID 0x0004
//! (ISO/IEC 23009-1 §5.10.3.3.5): the real one-packet capture
//! `ts/emsg-pid4.ts` (PUSI set, adaptation-field stuffed) reassembles
//! byte-for-byte into the known 98-byte emsg and parses and re-serialises
//! through `isobmff`.

use broadcast_core::timescale::Timescale;
use mpeg_pes::PesAssembler;
use mpeg_ts::OwnedTsPacket;
use mpeg_ts::pid::Pid;

const TS_FIXTURE: &str = "ts/emsg-pid4.ts";
const EMSG_FIXTURE: &str = "scte35/emsg-v1-scte35-livesim.bin";
const EMSG_PID: u16 = 0x0004;
const EMSG_LEN: usize = 98;
const LIVESIM_TIMESCALE: u32 = 90_000;
const UNIT_CAP: usize = 1 << 16;

fn emsg_packet() -> OwnedTsPacket {
    let data = std::fs::read(test_fixtures::path(TS_FIXTURE)).expect("TS fixture");
    let raw: [u8; mpeg_ts::TS_PACKET_SIZE] = data.as_slice().try_into().expect("one packet");
    OwnedTsPacket::parse(raw).expect("TS packet")
}

#[test]
fn reassemble_emsg_from_ts() {
    let pkt = emsg_packet();
    assert_eq!(pkt.pid(), Pid::from_const(EMSG_PID));
    assert!(pkt.pusi());
    assert!(pkt.has_adaptation());
    let payload = pkt.payload().expect("payload bytes");

    let expected = std::fs::read(test_fixtures::path(EMSG_FIXTURE)).expect("emsg fixture");
    assert_eq!(expected.len(), EMSG_LEN);

    let mut reassembler = PesAssembler::new(UNIT_CAP);
    reassembler.feed(true, payload, crate::common::continuity_of(pkt.raw()));
    let reassembled = reassembler
        .pop()
        .or_else(|| reassembler.flush())
        .expect("the unit");
    assert_eq!(reassembled, expected);

    let emsg = isobmff::emsg::EmsgBox::parse(&reassembled).expect("emsg box");
    assert_eq!(
        emsg.timescale,
        Some(Timescale::try_new(LIVESIM_TIMESCALE).expect("non-zero"))
    );
    assert_eq!(emsg.to_vec().expect("serialise"), reassembled);
}
