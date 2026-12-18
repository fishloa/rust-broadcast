//! Real-capture proof of `PesAssembler`'s continuity and bounded-length rules
//! (issue #5048, ISO/IEC 13818-1 §2.4.3.2, §2.4.3.3, §2.4.3.6, §2.4.3.7).
//!
//! Two subtitle PIDs are pinned:
//! - `ts/m6-single.ts` PID 0x008C (public): two PES are spliced across lost
//!   TS packets (pkt 305 -> 306 and pkt 684 -> 687) and must not be emitted;
//!   a bounded PES stating `PES_packet_length` 42 is emitted at 48 bytes;
//! - `ts/france-tnt-uhf32-si-audio.ts` PID 0x0096 (private): the same shape
//!   for the two gap-spliced PES (pkt 21824 -> 21837 and pkt 25150 -> 25156).
//!
//! Every unit emitted on those PIDs has `len == 6 + PES_packet_length` when
//! that field is non-zero, and every loss is a `Damage` report.

use mpeg_pes::PesAssembler;
use mpeg_ts::ts::TsPacket;
use mpeg_ts::unit::Continuity;

const PKT: usize = 188;
const M6: &str = "ts/m6-single.ts";
const M6_PID: u16 = 0x008C;
const FRANCE_TNT: &str = "ts/france-tnt-uhf32-si-audio.ts";
const TNT_PID: u16 = 0x0096;

#[derive(Default, Debug, PartialEq, Eq)]
struct Run {
    emitted: usize,
    gaps: usize,
    damage: usize,
    trailing: usize,
    lengths: Vec<(usize, usize)>,
}

fn run(ts: &[u8], pid: u16) -> Run {
    let mut asm = PesAssembler::new(1 << 24);
    let mut out = Run::default();
    let take = |asm: &mut PesAssembler, out: &mut Run| {
        let damage = asm.take_damage();
        out.damage += damage.len();
        out.gaps += damage.iter().filter(|d| d.what().contains("gap")).count();
        out.trailing += damage
            .iter()
            .filter(|d| d.what().contains("trailing"))
            .count();
        while let Some(raw) = asm.pop() {
            out.emitted += 1;
            let declared = if raw.len() >= 6 {
                usize::from(u16::from_be_bytes([raw[4], raw[5]]))
            } else {
                0
            };
            out.lengths.push((raw.len(), declared));
        }
    };
    for p in ts.chunks_exact(PKT) {
        if p[0] != 0x47 {
            continue;
        }
        let Ok(packet) = TsPacket::parse(p) else {
            continue;
        };
        if packet.header.pid.value() != pid {
            continue;
        }
        let Some(payload) = packet.payload else {
            continue;
        };
        let discontinuity = packet
            .adaptation_field()
            .and_then(Result::ok)
            .is_some_and(|f| f.discontinuity_indicator);
        let continuity = Some(Continuity::new(
            packet.header.continuity_counter,
            discontinuity,
        ));
        asm.feed(packet.header.pusi, payload, continuity);
        take(&mut asm, &mut out);
    }
    if let Some(raw) = asm.flush() {
        out.emitted += 1;
        let declared = if raw.len() >= 6 {
            usize::from(u16::from_be_bytes([raw[4], raw[5]]))
        } else {
            0
        };
        out.lengths.push((raw.len(), declared));
    }
    out
}

#[test]
fn m6_subtitle_pid_drops_gap_spliced_pes_and_closes_the_42_byte_unit() {
    let ts = test_fixtures::read(M6);
    let r = run(&ts, M6_PID);
    assert_eq!(r.emitted, 6, "the two gap-spliced PES are not emitted");
    assert_eq!(r.gaps, 2, "each of the two gap-spliced PES is reported");
    assert_eq!(
        r.trailing, 90,
        "payload bytes after a completed bounded PES and before the next PUSI are dropped and reported"
    );
    assert_eq!(r.damage, 92);
    for &(len, declared) in &r.lengths {
        if declared != 0 {
            assert_eq!(len, 6 + declared, "bounded PES emitted at its length");
        }
    }
    assert!(
        r.lengths
            .iter()
            .any(|&(len, declared)| declared == 36 && len == 42),
        "the unit stating PES_packet_length 36 is emitted at 42 bytes: {:?}",
        r.lengths
    );
}

#[test]
fn private_subtitle_pid_drops_its_two_gap_spliced_pes() {
    let Some(ts) = test_fixtures::require_bytes(FRANCE_TNT, "pes_continuity") else {
        eprintln!(
            "SKIP: private fixture {FRANCE_TNT} not checked out (SKIP_PRIVATE_FIXTURES or no private/)"
        );
        return;
    };
    let r = run(&ts, TNT_PID);
    assert_eq!(
        r.emitted, 134,
        "the two gap-spliced PES (pkt 21824 -> 21837 and 25150 -> 25156) are not emitted"
    );
    assert_eq!(r.gaps, 2, "each gap-spliced PES is reported");
    assert_eq!(
        r.trailing, 43,
        "padding_stream PES past their stated length leave trailing bytes, each reported"
    );
    assert_eq!(
        r.damage, 45,
        "the 2 gap reports and the 43 trailing reports"
    );
    for &(len, declared) in &r.lengths {
        if declared != 0 {
            assert_eq!(len, 6 + declared, "bounded PES emitted at its length");
        }
    }
}
