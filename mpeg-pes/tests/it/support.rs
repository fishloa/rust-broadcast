//! Shared test support: TS packet payload and continuity extraction, and a
//! per-PID drain of `PesAssembler` over a capture.

use std::collections::BTreeMap;

use mpeg_pes::PesAssembler;
use mpeg_ts::ts::{ContinuityCounter, TsPacket};
use mpeg_ts::unit::Continuity;

pub const PKT: usize = 188;

/// One TS packet's PID, PUSI, payload and continuity (with the adaptation
/// field's `discontinuity_indicator`). `None` for a packet without payload.
pub fn packet_feed(p: &[u8]) -> Option<(u16, bool, &[u8], Option<Continuity>)> {
    if p.len() != PKT || p[0] != 0x47 {
        return None;
    }
    let packet = TsPacket::parse(p).ok()?;
    let payload = packet.payload?;
    let discontinuity = packet
        .adaptation_field()
        .and_then(Result::ok)
        .is_some_and(|field| field.discontinuity_indicator);
    let continuity = Some(Continuity::new(
        packet.header.continuity_counter,
        discontinuity,
    ));
    Some((
        packet.header.pid.value(),
        packet.header.pusi,
        payload,
        continuity,
    ))
}

/// A `Continuity` for a bare counter with no discontinuity flag.
pub fn cc(value: u8) -> Option<Continuity> {
    ContinuityCounter::try_new(value)
        .ok()
        .map(|counter| Continuity::new(counter, false))
}

/// Feed every packet of `ts` to a per-PID assembler and collect the units,
/// in arrival order.
pub fn pes_packets_per_pid(ts: &[u8], cap: usize) -> Vec<Vec<u8>> {
    let mut asms: BTreeMap<u16, PesAssembler> = BTreeMap::new();
    let mut out = Vec::new();
    for p in ts.chunks_exact(PKT) {
        let Some((pid, pusi, payload, continuity)) = packet_feed(p) else {
            continue;
        };
        let asm = asms.entry(pid).or_insert_with(|| PesAssembler::new(cap));
        asm.feed(pusi, payload, continuity);
        while let Some(v) = asm.pop() {
            out.push(v);
        }
    }
    for (_, mut a) in asms {
        if let Some(v) = a.flush() {
            out.push(v);
        }
    }
    out
}
