//! A `padding_stream` PES (`stream_id` 0xBE, ISO/IEC 13818-1 §2.4.3.7,
//! Table 2-22) carries stuffing bytes and no elementary-stream data, so the
//! TS demuxer drops it (issue #5037): it is never delivered as a sample and
//! never written back out by a TS to TS remux.
//!
//! Fixture: `fixtures/ts/france2.ts`. Its two DVB subtitle PIDs 0x8C and
//! 0x8E carry `0xBE` padding PES (8 bytes of `0xFF` each) interleaved with the
//! stamped `private_stream_1` subtitle PES on 0x8C; 0x8E carries nothing but
//! padding. Before the fix those padding units came out of the demuxer as
//! untimed data samples and the TS muxer wrote them as `private_stream_1`
//! (0xBD) PES. The oracle walks the raw TS packets itself and reassembles the
//! PES per PID with `mpeg_pes::PesAssembler`, independently of the demuxer.

use mpeg_pes::{PesAssembler, PesPacket, StreamId};
use transmux::pipeline::CodecConfig;

const TS_PACKET_LEN: usize = 188;
/// The capture's two DVB subtitle (data) PIDs.
const SUBTITLE_PIDS: [u16; 2] = [0x8C, 0x8E];
/// `stream_id` of `private_stream_1` (ISO/IEC 13818-1 Table 2-22).
const PRIVATE_STREAM_1: u8 = StreamId::PRIVATE_STREAM_1.get();
/// `stream_id` of `padding_stream` (ISO/IEC 13818-1 Table 2-22).
const PADDING_STREAM: u8 = StreamId::PADDING_STREAM.get();

/// One PES packet on a PID, reassembled from the raw TS bytes: its
/// `stream_id` and its payload (the bytes after the PES header).
struct WirePes {
    stream_id: u8,
    payload: Vec<u8>,
}

/// Reassemble every PES packet on `pid`, in stream order, straight from the
/// raw TS packets, with `PesAssembler` alone (no demuxer logic).
fn wire_pes(data: &[u8], pid: u16) -> Vec<WirePes> {
    let mut assembler = PesAssembler::new(1 << 24);
    let mut out = Vec::new();
    for chunk in data.chunks_exact(TS_PACKET_LEN) {
        let Ok(pkt) = mpeg_ts::ts::TsPacket::parse(chunk) else {
            continue;
        };
        if pkt.header.pid.value() != pid {
            continue;
        }
        let Some(payload) = pkt.payload else {
            continue;
        };
        assembler.feed(pkt.header.pusi, payload, None);
        while let Some(completed) = assembler.pop() {
            let Ok(pes) = PesPacket::parse(&completed) else {
                continue;
            };
            out.push(WirePes {
                stream_id: pes.stream_id.get(),
                payload: pes.payload.to_vec(),
            });
        }
    }
    if let Some(completed) = assembler.flush() {
        if let Ok(pes) = PesPacket::parse(&completed) {
            out.push(WirePes {
                stream_id: pes.stream_id.get(),
                payload: pes.payload.to_vec(),
            });
        }
    }
    out
}

/// Every TS payload of a PES-carried PID whose PES header starts with
/// `stream_id` (a PUSI packet whose payload opens `00 00 01 <stream_id>`).
fn pes_starts_with(data: &[u8], stream_id: u8) -> usize {
    data.chunks_exact(TS_PACKET_LEN)
        .filter_map(|chunk| mpeg_ts::ts::TsPacket::parse(chunk).ok())
        .filter(|pkt| pkt.header.pusi)
        .filter_map(|pkt| pkt.payload)
        .filter(|payload| payload.starts_with(&[0x00, 0x00, 0x01, stream_id]))
        .count()
}

#[test]
fn no_data_sample_comes_from_a_padding_pes_on_france2() {
    let data = test_fixtures::read("ts/france2.ts");
    let media = test_harness::collect::media_from_ts(&data).expect("demux france2.ts");

    let mut padding_pes = 0usize;
    for pid in SUBTITLE_PIDS {
        let wire = wire_pes(&data, pid);
        let padding: Vec<&WirePes> = wire
            .iter()
            .filter(|pes| pes.stream_id == PADDING_STREAM)
            .collect();
        assert!(
            !padding.is_empty(),
            "PID {pid:#06x} carries padding_stream PES in the capture"
        );
        padding_pes += padding.len();

        let track = media
            .tracks
            .iter()
            .find(|t| t.spec.source_pid.map(|p| p.value()) == Some(pid));
        let samples: Vec<&transmux::Sample> = track
            .into_iter()
            .filter(|t| matches!(t.spec.config, CodecConfig::Data { .. }))
            .flat_map(|t| t.samples.iter())
            .collect();
        for sample in &samples {
            assert!(
                !padding.iter().any(|pes| pes.payload == sample.data[..]),
                "PID {pid:#06x}: a sample is the payload of a 0xBE padding PES"
            );
            assert_ne!(
                sample.data.len(),
                padding[0].payload.len(),
                "PID {pid:#06x}: a sample has the padding PES's stuffing length"
            );
        }
        // The stamped `private_stream_1` PES on the PID are delivered: every
        // one of them, and nothing else.
        let delivered: Vec<Vec<u8>> = wire
            .iter()
            .filter(|pes| pes.stream_id == PRIVATE_STREAM_1)
            .map(|pes| pes.payload.clone())
            .collect();
        let got: Vec<Vec<u8>> = samples.iter().map(|s| s.data.to_vec()).collect();
        assert_eq!(
            got, delivered,
            "PID {pid:#06x}: exactly the private_stream_1 PES payloads are delivered"
        );
    }
    assert!(
        padding_pes == 9,
        "france2's subtitle PIDs carry nine padding PES (four on 0x8C, five on 0x8E)"
    );
    // 0x8E carries nothing but padding, so it must not be announced at all.
    assert!(
        media
            .tracks
            .iter()
            .all(|t| t.spec.source_pid.map(|p| p.value()) != Some(SUBTITLE_PIDS[1])),
        "PID 0x8E carries only padding PES, so it has no samples and no track"
    );
}

#[test]
fn ts_to_ts_remux_of_france2_writes_no_padding_as_private_stream_1() {
    let data = test_fixtures::read("ts/france2.ts");
    let source = test_harness::collect::media_from_ts(&data).expect("demux france2.ts");
    let remuxed = crate::ts_mux_stage::mux(&source);

    // Before: the 0xBE starts on the capture's subtitle PIDs, and the 0xBD
    // starts are the real private_stream_1 PES on them (two on 0x8C).
    let wire_bd: usize = SUBTITLE_PIDS
        .iter()
        .map(|&pid| {
            wire_pes(&data, pid)
                .iter()
                .filter(|pes| pes.stream_id == PRIVATE_STREAM_1)
                .count()
        })
        .sum();
    let remux_bd = pes_starts_with(&remuxed, PRIVATE_STREAM_1);
    let remux_be = pes_starts_with(&remuxed, PADDING_STREAM);
    assert_eq!(
        remux_be, 0,
        "the remux writes no padding_stream PES of its own"
    );
    assert_eq!(
        remux_bd, wire_bd,
        "the remux writes exactly the capture's real private_stream_1 PES ({wire_bd}), \
         none for the padding PES"
    );

    // Demuxing the remux back gives the same data tracks: no 8-byte 0xFF
    // stuffing sample comes back, and no subtitle PID carries one.
    let output = test_harness::collect::media_from_ts(&remuxed).expect("demux the remux");
    let mut remux_data_samples = 0usize;
    for track in output
        .tracks
        .iter()
        .filter(|t| matches!(t.spec.config, CodecConfig::Data { .. }))
    {
        for sample in &track.samples {
            remux_data_samples += 1;
            assert!(
                !(sample.data.len() == 8 && sample.data.iter().all(|&b| b == 0xFF)),
                "remuxed track {:?} carries a padding PES stuffing sample",
                track.spec.track_id
            );
        }
    }
    let source_data_samples: usize = SUBTITLE_PIDS
        .iter()
        .map(|&pid| {
            wire_pes(&data, pid)
                .iter()
                .filter(|pes| pes.stream_id == PRIVATE_STREAM_1)
                .count()
        })
        .sum();
    assert_eq!(
        remux_data_samples, source_data_samples,
        "the remux carries the capture's private_stream_1 data samples and none from padding"
    );
}
