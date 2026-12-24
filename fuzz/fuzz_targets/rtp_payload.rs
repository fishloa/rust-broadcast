#![no_main]

use broadcast_core::{Parse, Serialize};
use libfuzzer_sys::fuzz_target;
use rtp_packet::payload::{aac, h264, h265, klv, mp2t};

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
    let _ = h265::reassemble(&packets);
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
    if let Ok(fragments) = h265::fu(body, budget) {
        let packets: Vec<Vec<u8>> = fragments
            .iter()
            .enumerate()
            .map(|(n, fragment)| {
                let mut packet = vec![0x80, 0x60, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
                packet[2..4].copy_from_slice(&(n as u16).to_be_bytes());
                packet.extend_from_slice(&fragment.head);
                packet.extend_from_slice(&body[fragment.range.clone()]);
                packet
            })
            .collect();
        let units = h265::reassemble(&packets).unwrap();
        assert_eq!(units.len(), 1);
        assert_eq!(units[0].nals, [body]);
    }
    if let Ok(payload) = h265::ap(&packets) {
        assert!(h265::Payload::parse(&payload).is_ok());
    }
    if let Ok(parsed) = h265::Payload::parse(body) {
        assert_eq!(parsed.try_to_bytes().unwrap(), body);
    }
    let mut packet = vec![0x80, 0xE0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    packet.extend_from_slice(body);
    let _ = h265::reassemble(&[packet]);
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
