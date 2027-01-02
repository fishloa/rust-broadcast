//! A live DVB subtitle PES reaches the host with the TS packet that completes
//! it, with no stated duration (issue #5419).

use std::collections::BTreeMap;

use broadcast_core::ids::TrackId;
use transmux::pipeline::CodecConfig;
use transmux::ts_demux::{DemuxEvent, StreamingTsDemux};

const TS_PACKET_LEN: usize = 188;
const PES_PAYLOAD_START: usize = 6;
const PES_HEADER_DATA_LEN: usize = 8;
const PES_OPTIONAL: usize = 9;
const PADDING_STREAM_ID: u8 = 0xBE;
const PRIVATE_STREAM_2: u8 = 0xBF;
const STREAM_ID_AT: usize = 3;

struct WirePes {
    stream_id: u8,
    payload: Vec<u8>,
    complete_packet: usize,
}

fn finish(unit: Option<Vec<u8>>, packet: usize, out: &mut Vec<WirePes>) {
    let Some(pes) = unit else {
        return;
    };
    let stream_id = pes[STREAM_ID_AT];
    let start = if stream_id == PADDING_STREAM_ID || stream_id == PRIVATE_STREAM_2 {
        PES_PAYLOAD_START
    } else if pes.len() > PES_HEADER_DATA_LEN {
        PES_OPTIONAL + usize::from(pes[PES_HEADER_DATA_LEN])
    } else {
        pes.len()
    };
    let declared = usize::from(u16::from_be_bytes([pes[4], pes[5]]));
    let end = if declared == 0 {
        pes.len()
    } else {
        (PES_PAYLOAD_START + declared).min(pes.len())
    };
    out.push(WirePes {
        stream_id,
        payload: pes.get(start..end).unwrap_or_default().to_vec(),
        complete_packet: packet,
    });
}

fn wire_pes(data: &[u8], pid: u16) -> Vec<WirePes> {
    let mut out = Vec::new();
    let mut unit: Option<Vec<u8>> = None;
    for (index, chunk) in data.chunks_exact(TS_PACKET_LEN).enumerate() {
        let packet_no = index + 1;
        let Ok(packet) = mpeg_ts::ts::TsPacket::parse(chunk) else {
            continue;
        };
        if packet.header.pid.value() != pid {
            continue;
        }
        let Some(payload) = packet.payload else {
            continue;
        };
        if packet.header.pusi {
            finish(unit.take(), packet_no, &mut out);
            unit = Some(Vec::new());
        }
        let Some(bytes) = unit.as_mut() else {
            continue;
        };
        bytes.extend_from_slice(payload);
        let declared = if bytes.len() >= PES_PAYLOAD_START {
            usize::from(u16::from_be_bytes([bytes[4], bytes[5]]))
        } else {
            0
        };
        if declared != 0 && bytes.len() >= PES_PAYLOAD_START + declared {
            finish(unit.take(), packet_no, &mut out);
        }
    }
    finish(unit.take(), data.len() / TS_PACKET_LEN, &mut out);
    out
}

struct Emitted {
    packet: usize,
    data: Vec<u8>,
    duration: Option<u32>,
}

#[test]
fn every_live_subtitle_reaches_the_host_when_its_pes_completes() {
    let Some(bytes) =
        test_fixtures::require_bytes("ts/live-channels/arte-8-mb.ts", "subtitle_timing")
    else {
        return;
    };
    let total_packets = bytes.len() / TS_PACKET_LEN;
    let mut demux = StreamingTsDemux::new(test_harness::collect::ts_limits());
    let mut pids: BTreeMap<TrackId, u16> = BTreeMap::new();
    let mut emitted: BTreeMap<TrackId, Vec<Emitted>> = BTreeMap::new();
    let mut added_at: BTreeMap<TrackId, usize> = BTreeMap::new();
    for (index, chunk) in bytes.chunks_exact(TS_PACKET_LEN).enumerate() {
        let packet = index + 1;
        demux.feed(chunk).expect("a valid TS feed");
        while let Some(event) = demux.poll_event() {
            match event {
                DemuxEvent::TrackAdded(spec) => {
                    added_at.insert(spec.track_id, packet);
                    if matches!(spec.config, CodecConfig::Data { .. })
                        && let Some(pid) = spec.source_pid
                    {
                        pids.insert(spec.track_id, pid.value());
                        emitted.entry(spec.track_id).or_default();
                    }
                }
                DemuxEvent::Sample {
                    track_id, sample, ..
                } if pids.contains_key(&track_id) => {
                    emitted.entry(track_id).or_default().push(Emitted {
                        packet,
                        data: sample.data.to_vec(),
                        duration: sample.timing.and_then(|t| t.duration()),
                    });
                }
                _ => {}
            }
        }
    }
    demux.finish().expect("a valid TS finish");
    while let Some(event) = demux.poll_event() {
        if let DemuxEvent::Sample {
            track_id, sample, ..
        } = event
            && pids.contains_key(&track_id)
        {
            emitted.entry(track_id).or_default().push(Emitted {
                packet: total_packets,
                data: sample.data.to_vec(),
                duration: sample.timing.and_then(|t| t.duration()),
            });
        }
    }
    assert!(
        !pids.is_empty(),
        "the capture announces subtitle data tracks"
    );
    let mut subtitles = 0usize;
    for (track, pid) in &pids {
        let samples = &emitted[track];
        subtitles += samples.len();
        let wire: Vec<WirePes> = wire_pes(&bytes, *pid)
            .into_iter()
            .filter(|p| p.stream_id != PADDING_STREAM_ID && p.stream_id != PRIVATE_STREAM_2)
            .collect();
        assert!(!samples.is_empty(), "track {track} has subtitle samples");
        let mut cursor = 0usize;
        for (i, sample) in samples.iter().enumerate() {
            let at = wire[cursor..]
                .iter()
                .position(|p| p.payload == sample.data)
                .unwrap_or_else(|| panic!("track {track} sample {i} is not a wire PES payload"));
            let pes = &wire[cursor + at];
            cursor += at + 1;
            assert_eq!(
                sample.duration, None,
                "track {track} sample {i} states no duration"
            );
            let ready = pes
                .complete_packet
                .max(added_at.get(track).copied().unwrap_or(0));
            assert_eq!(
                sample.packet, ready,
                "track {track} sample {i} reaches the host when its PES completes and the track exists"
            );
        }
    }
    assert!(
        subtitles >= 6,
        "the capture carries subtitle samples: {subtitles}"
    );
}

/// A subtitle block muxed to Matroska keeps the length it had: its decoded
/// duration is the distance to the next block of the track (or to the
/// previous block for the last one), never zero or a guessed value.
#[test]
fn a_subtitle_block_keeps_its_length_through_mkv() {
    use transmux::MkvMuxStage;
    use transmux::ir::DataIdentity;

    let data = test_fixtures::read("ts/france2.ts");
    let media = test_harness::collect::media_from_ts(&data).expect("demux france2.ts");
    let mut mapped = media.clone();
    let data_index = mapped
        .tracks
        .iter()
        .position(|t| matches!(t.spec.config, CodecConfig::Data { .. }))
        .expect("a data track");
    mapped.tracks[data_index].spec.config = CodecConfig::Data {
        identity: DataIdentity::Matroska {
            codec_id: String::from("S_DVBSUB"),
            codec_private: bytes::Bytes::new(),
        },
    };
    let mkv = crate::mux_bytes::mux_bytes(
        &mut MkvMuxStage::new(core::time::Duration::from_millis(5_000)),
        &mapped,
    );
    let remuxed = test_harness::collect::media_from_matroska(
        &mkv,
        test_harness::collect::CollectMode::Seekable,
    )
    .expect("re-demux the Matroska output");
    let track = &remuxed.tracks[data_index];
    let pts: Vec<i64> = track
        .samples
        .iter()
        .map(|s| s.timing.and_then(|t| t.pts()).expect("timed block"))
        .collect();
    assert!(pts.len() >= 2, "the capture carries subtitle blocks");
    for (i, sample) in track.samples.iter().enumerate() {
        let expected = if let Some(next) = pts.get(i + 1) {
            next - pts[i]
        } else {
            pts[i] - pts[i - 1]
        };
        assert!(expected > 0, "block {i} has a positive length");
        assert_eq!(
            sample.timing.and_then(|t| t.duration()),
            Some(u32::try_from(expected).expect("fits u32")),
            "subtitle block {i} keeps its length"
        );
    }
}
