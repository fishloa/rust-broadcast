//! The committed `m6-single.ts` capture joins the stream mid-PES and loses
//! TS packets throughout: every PES on PID 0x0082 hits a continuity gap before
//! its declared `PES_packet_length` is reached. Under ISO/IEC 13818-1 §2.4.3.3
//! a gap makes the packets that follow invalid for the unit in progress, so
//! `PesAssembler` discards every unit on that PID and reports each gap; a
//! spliced, truncated unit is never emitted (previously the assembler ran from
//! one PUSI to the next and emitted the short mix).
//!
//! The strict [`PesPacket::parse`] / lenient [`PesPacket::parse_unit`] pair on
//! a short unit is still pinned below — on the bytes the assembler would hand
//! out if a capture ended mid-PES (an end-of-stream flush), not on a splice.

use mpeg_pes::{Error, PesAssembler, PesPacket, Truncation};

const PES_PID: u16 = 0x0082;

#[test]
fn an_m6_pid_emits_no_spliced_unit_across_a_continuity_gap() {
    let ts = test_fixtures::read("ts/m6-single.ts");
    let mut asm = PesAssembler::new(1 << 24);
    let mut units = 0usize;
    let mut damage = 0usize;
    for p in ts.chunks(crate::support::PKT) {
        if let Some((pid, pusi, payload, continuity)) = crate::support::packet_feed(p)
            && pid == PES_PID
        {
            asm.feed(pusi, payload, continuity);
            while asm.pop().is_some() {
                units += 1;
            }
            damage += asm.take_damage().len();
        }
    }
    if asm.flush().is_some() {
        units += 1;
    }
    damage += asm.take_damage().len();
    assert_eq!(
        units, 0,
        "every PES on this PID crosses a lost packet; none is emitted (ISO/IEC 13818-1 §2.4.3.3)"
    );
    assert!(damage > 0, "each gap is reported");
}

#[test]
fn an_m6_unit_shorter_than_its_declared_length_is_a_truncated_packet() {
    // A unit received short of its declared `PES_packet_length` (a capture
    // that joined mid-PES): `parse` refuses it and `parse_unit` names the
    // shortfall (`PesAssembler` does not hand such a unit out at all, at a
    // PUSI or at end of stream).
    let mut raw = vec![0x00, 0x00, 0x01, 0xBD, 0x00, 0x50, 0x80, 0x00, 0x00];
    raw.extend_from_slice(&[0xAA; 4]);
    let declared = usize::from(u16::from_be_bytes([raw[4], raw[5]]));
    assert_eq!(
        PesPacket::parse(&raw).unwrap_err(),
        Error::BufferTooShort(broadcast_core::error::BufferTooShort::new(
            6 + declared,
            raw.len(),
            "PES_packet_length"
        )),
        "the strict parse reports a truncated unit, never returns it short"
    );
    let (packet, short) = PesPacket::parse_unit(&raw).expect("parse_unit takes a short unit");
    assert_eq!(
        short,
        Some(Truncation {
            declared,
            available: raw.len() - 6,
        }),
        "parse_unit names the declared shortfall"
    );
    let hdr_len = 9 + usize::from(raw[8]);
    assert_eq!(packet.payload, &raw[hdr_len..], "payload is as received");
}

#[test]
fn a_complete_unit_round_trips_through_parse_unit_without_a_truncation() {
    // A bounded packet whose declared length exactly covers its bytes.
    let b = [
        0x00, 0x00, 0x01, 0xE0, 0x00, 0x08, 0x80, 0x00, 0x00, 0xAA, 0xBB, 0xCC, 0xDD, 0xEE,
    ];
    let (packet, short) = PesPacket::parse_unit(&b).expect("a complete unit parses");
    assert_eq!(short, None, "a complete unit is not truncated");
    let mut out = vec![0u8; packet.serialized_len()];
    packet.serialize_into(&mut out).unwrap();
    assert_eq!(&out[..], &b[..], "a complete unit round-trips byte-exactly");
}
