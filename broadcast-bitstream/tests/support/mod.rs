//! The transport-layer helper the real-capture tests share: one file's PES
//! payloads per PID, assembled through `mpeg-ts` / `mpeg-pes`.

use mpeg_pes::{PesAssembler, PesPacket};
use mpeg_ts::ts::TsPacket;
use std::collections::BTreeMap;

/// One TS packet is 188 bytes (ISO/IEC 13818-1 §2.4.3.2).
const TS_PACKET_SIZE: usize = 188;

/// The packet's continuity for `PesAssembler`: `continuity_counter` and the
/// adaptation-field `discontinuity_indicator` (ISO/IEC 13818-1 §2.4.3.3).
pub fn continuity(ts: &TsPacket<'_>) -> Option<mpeg_ts::unit::Continuity> {
    let discontinuity = ts
        .adaptation_field()
        .and_then(Result::ok)
        .is_some_and(|af| af.discontinuity_indicator);
    Some(mpeg_ts::unit::Continuity::new(
        ts.header.continuity_counter,
        discontinuity,
    ))
}

/// Every PID's assembled PES payloads, in file order.
pub fn pes_payloads(file: &[u8]) -> BTreeMap<u16, Vec<u8>> {
    let mut assemblers: BTreeMap<u16, PesAssembler> = BTreeMap::new();
    let mut out: BTreeMap<u16, Vec<u8>> = BTreeMap::new();
    for packet in file.chunks_exact(TS_PACKET_SIZE) {
        let Ok(ts) = TsPacket::parse(packet) else {
            continue;
        };
        let Some(payload) = ts.payload else {
            continue;
        };
        let pid = ts.header.pid.value();
        let assembler = assemblers
            .entry(pid)
            .or_insert_with(|| mpeg_pes::PesAssembler::new(1 << 24));
        assembler.feed(ts.header.pusi, payload, continuity(&ts));
        while let Some(pes) = assembler.pop() {
            let Ok(packet) = PesPacket::parse(&pes) else {
                continue;
            };
            out.entry(pid)
                .or_default()
                .extend_from_slice(packet.payload);
        }
        let _ = assembler.take_damage();
    }
    for (pid, mut assembler) in assemblers {
        let Some(pes) = assembler.flush() else {
            continue;
        };
        let Ok(packet) = PesPacket::parse(&pes) else {
            continue;
        };
        out.entry(pid)
            .or_default()
            .extend_from_slice(packet.payload);
    }
    out
}
