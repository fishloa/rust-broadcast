//! Validate `mpeg-pes` against a real broadcast capture: the committed
//! `ts/h264-aac.ts` fixture (a TSDuck-built stream with an intact
//! `PES_packet_length = 0` video PID and exact-length audio PID). Asserts
//! every reassembled PES with a PTS carries a 33-bit-bounded value.
//!
//! (`ts/m6-single.ts` was the original target, but every PES on its PES PIDs
//! crosses a lost packet and is discarded on the continuity gap — ISO/IEC
//! 13818-1 §2.4.3.3 — so it holds no intact PES to check.)

use mpeg_pes::{PesAssembler, PesPacket};

fn capture() -> Vec<u8> {
    test_fixtures::read("ts/h264-aac.ts")
}

#[test]
fn extracts_pts_from_the_intact_capture() {
    let ts = capture();
    let mut asm = PesAssembler::new(1 << 24);
    let mut pes_bytes: Vec<Vec<u8>> = Vec::new();

    for pkt in ts.chunks(crate::support::PKT) {
        if let Some((_pid, pusi, payload, continuity)) = crate::support::packet_feed(pkt) {
            asm.feed(pusi, payload, continuity);
            while let Some(v) = asm.pop() {
                pes_bytes.push(v);
            }
        }
    }
    if let Some(v) = asm.flush() {
        pes_bytes.push(v);
    }

    let mut pts_list = Vec::new();
    for raw in &pes_bytes {
        if raw.len() < 6 || raw[..3] != mpeg_pes::PACKET_START_CODE_PREFIX {
            continue;
        }
        let pkt = PesPacket::parse(raw).expect("a reassembled PES parses whole");
        let declared = usize::from(u16::from_be_bytes([raw[4], raw[5]]));
        assert!(
            declared == 0 || raw.len() == 6 + declared,
            "a bounded PES is emitted at exactly 6 + PES_packet_length"
        );
        if let Some(h) = &pkt.header
            && let Some(pts) = h.pts
        {
            assert!(pts.ticks() < (1 << 33), "PTS exceeds 33 bits");
            pts_list.push(pts.ticks());
        }
    }

    assert!(
        pts_list.len() >= 2,
        "expected multiple PES with PTS, got {}",
        pts_list.len()
    );
    let min = *pts_list.iter().min().expect("non-empty");
    let max = *pts_list.iter().max().expect("non-empty");
    eprintln!(
        "fixture_pes: {} PES, {} with PTS, range {min}..={max}",
        pes_bytes.len(),
        pts_list.len(),
    );
}
