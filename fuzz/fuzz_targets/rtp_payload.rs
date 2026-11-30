#![no_main]

use libfuzzer_sys::fuzz_target;
use rtp_packet::payload::{aac, h264, klv, mp2t};

fn packets(data: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut rest = data;
    while let Some((&len, tail)) = rest.split_first() {
        let len = usize::from(len).min(tail.len());
        out.push(tail[..len].to_vec());
        rest = &tail[len..];
    }
    out
}

fuzz_target!(|data: &[u8]| {
    let Some((&budget, body)) = data.split_first() else {
        return;
    };
    let packets = packets(body);
    let _ = h264::reassemble(&packets);
    let _ = aac::reassemble(&packets);
    let _ = klv::reassemble(&packets);

    let budget = usize::from(budget);
    if let Ok(fragments) = h264::fu_a(body, budget) {
        let mut covered = 0;
        for fragment in &fragments {
            assert!(fragment.range.end <= body.len());
            covered += fragment.range.len();
        }
        assert_eq!(covered, body.len() - 1);
    }
    if let Ok(ranges) = aac::fragments(body.len(), budget) {
        assert_eq!(ranges.iter().map(|r| r.len()).sum::<usize>(), body.len());
    }
    if let Ok(ranges) = klv::fragments(body.len(), budget) {
        assert_eq!(ranges.iter().map(|r| r.len()).sum::<usize>(), body.len());
    }
    let _ = h264::stap_a(&packets);
    let _ = aac::au_headers_section(body.len());

    for check in [mp2t::SyncCheck::First, mp2t::SyncCheck::Every] {
        if let Some((offset, len)) = mp2t::ts_payload(body, check) {
            assert!(offset + len <= body.len());
            assert!(mp2t::is_aligned_ts(&body[offset..offset + len], check));
        }
    }
    let mut packetiser = mp2t::Packetiser::new(1, u16::from(budget as u8));
    let _ = packetiser.packetise(body, 0);
    let _ = packetiser.rows(body, 0, || 0);
});
