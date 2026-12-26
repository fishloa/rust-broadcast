use test_fixtures as fx;
use ts_remux::{InputId, Selection};

use crate::support::*;

const CBR: u64 = 38_000_000;
const TRANSPORT_PRIORITY: u8 = 0x20;
const FIRST_ES_PID: u16 = 0x100;
const PUSI: u8 = 0x40;
const NULL_PID: u16 = 0x1FFF;

fn pid_of(pkt: &[u8]) -> u16 {
    (u16::from(pkt[1] & 0x1F) << 8) | u16::from(pkt[2])
}

fn marked(bytes: &[u8]) -> usize {
    packets(bytes)
        .filter(|p| {
            p[1] & TRANSPORT_PRIORITY != 0 && p[1] & PUSI == 0 && pid_of(*p) >= FIRST_ES_PID
        })
        .count()
}

#[test]
fn a_forwarded_packet_keeps_its_transport_priority_bit() {
    let mut capture = fx::read("ts/gulli-opengop.ts");
    for pkt in capture.chunks_exact_mut(188) {
        let pid = pid_of(pkt);
        if (FIRST_ES_PID..NULL_PID).contains(&pid) && pkt[1] & PUSI == 0 {
            pkt[1] |= TRANSPORT_PRIORITY;
        }
    }
    let before = marked(&capture);
    assert!(before > 0);
    let run = run_free(
        config(CBR),
        vec![(InputId::new(0), input(Selection::All), capture)],
    );
    assert_eq!(marked(&run.bytes), before);
}
