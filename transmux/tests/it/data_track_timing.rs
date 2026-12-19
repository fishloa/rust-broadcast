//! Data-track sample timing out of the streaming TS demux (issue #5035).
//!
//! A data PES that carries a PTS keeps it; one that carries none (a private
//! PES with `PTS_DTS_flags = '00'`) is delivered untimed (`Sample::timing ==
//! None`): ISO/IEC 13818-1 §2.4.3.7 makes the PTS optional, and an opaque data
//! stream has no frame period to carry a stamp forward with, so any stamp
//! given to it would be invented. No data sample is stamped 0 unless its PES
//! said 0.
//!
//! A `padding_stream` PES (`stream_id` 0xBE) is not a data sample at all: it
//! carries stuffing and no elementary-stream data (§2.4.3.7, Table 2-22) and
//! the demuxer drops it (issue #5037), so a PID that carries nothing else (as
//! `france2.ts`'s `0x8E` does) announces no track.
//!
//! Fixture: `fixtures/ts/france2.ts` (see its provenance file): PCR on the
//! video PID `0x78`, DVB subtitles on `0x8C`/`0x8E`, whose PES interleave the
//! stamped `private_stream_1` subtitle units with `padding_stream` ones.
//! The oracle walks the PES on each PID itself and times their arrival with
//! `mpeg_ts::pcr::PcrTimeline`, independently of the demuxer.

use core::time::Duration;
use mpeg_ts::pcr::PcrTimeline;
use mpeg_ts::pid::Pid;
use mpeg_ts::ts::TsPacket;
use transmux::pipeline::CodecConfig;

const TS_PACKET_LEN: usize = 188;
const PCR_PID: u16 = 0x78;
const SUBTITLE_PIDS: [u16; 2] = [0x8C, 0x8E];
/// ISO/IEC 13818-1 §2.4.3.6: `PES_packet_length`, then flags, then
/// `PES_header_data_length` at byte 8; the optional PTS starts at byte 9.
const PES_FLAGS2: usize = 7;
const PES_HEADER_DATA_LEN: usize = 8;
const PES_OPTIONAL: usize = 9;
const PTS_FLAG: u8 = 0x80;
const PADDING_STREAM_ID: u8 = 0xBE;
/// `PES_packet_data_byte` stuffing a padding PES carries on the capture's
/// subtitle PIDs.
const PADDING_STUFFING_LEN: usize = 8;
const PRIVATE_STREAM_2: u8 = 0xBF;
const TS_WRAP: u64 = 1 << 33;
/// 27 MHz ticks per 90 kHz tick.
const PCR_PER_PTS: i128 = 300;
const PTS_HZ: i128 = 90_000;
/// TR 101 290 indicator 2.3b's PCR step, for the oracle's timeline.
const PCR_MAX_STEP: Duration = Duration::from_millis(100);
/// A DVB subtitle display set is presented within seconds of its arrival
/// (`france2.ts` measures 2.04 s); a stamp further than this from the PCR at
/// its PES's arrival is not that PES's time.
const ARRIVAL_WINDOW_S: i128 = 10;

/// One PES on a PID, from the wire: its payload, its PTS when it carried
/// one, and the byte position of its first packet.
struct WirePes {
    stream_id: u8,
    payload: Vec<u8>,
    pts: Option<u64>,
    pos: u64,
}

fn decode_pts(b: &[u8]) -> u64 {
    (u64::from(b[0] >> 1) & 0x07) << 30
        | u64::from(b[1]) << 22
        | u64::from(b[2] >> 1) << 15
        | u64::from(b[3]) << 7
        | u64::from(b[4] >> 1)
}

fn finish(unit: Option<(Vec<u8>, u64)>, out: &mut Vec<WirePes>) {
    let Some((pes, pos)) = unit else { return };
    if pes.len() < PES_OPTIONAL {
        return;
    }
    let stream_id = pes[3];
    let (pts, start) = if stream_id == PADDING_STREAM_ID || stream_id == PRIVATE_STREAM_2 {
        (None, 6)
    } else {
        let pts = (pes[PES_FLAGS2] & PTS_FLAG != 0).then(|| decode_pts(&pes[PES_OPTIONAL..]));
        (pts, PES_OPTIONAL + usize::from(pes[PES_HEADER_DATA_LEN]))
    };
    let declared = usize::from(u16::from_be_bytes([pes[4], pes[5]]));
    let end = if declared == 0 {
        pes.len()
    } else {
        (6 + declared).min(pes.len())
    };
    out.push(WirePes {
        stream_id,
        payload: pes.get(start..end).unwrap_or_default().to_vec(),
        pts,
        pos,
    });
}

fn wire_pes(data: &[u8], pid: u16) -> Vec<WirePes> {
    let mut out = Vec::new();
    let mut unit: Option<(Vec<u8>, u64)> = None;
    for (index, chunk) in data.chunks_exact(TS_PACKET_LEN).enumerate() {
        let Ok(packet) = TsPacket::parse(chunk) else {
            continue;
        };
        if packet.header.pid.value() != pid {
            continue;
        }
        let Some(payload) = packet.payload else {
            continue;
        };
        if packet.header.pusi {
            finish(unit.take(), &mut out);
            unit = Some((Vec::new(), (index * TS_PACKET_LEN) as u64));
        }
        if let Some((bytes, _)) = unit.as_mut() {
            bytes.extend_from_slice(payload);
        }
    }
    finish(unit, &mut out);
    out
}

#[test]
fn data_samples_carry_their_own_pes_pts_or_none() {
    let data = test_fixtures::read("ts/france2.ts");
    let media = test_harness::collect::media_from_ts(&data).expect("demux france2.ts");
    let mut timeline = PcrTimeline::new(Pid::try_new(PCR_PID).expect("pid"), PCR_MAX_STEP);
    timeline.push(&data, |_| {});

    // A padding_stream PES is never delivered as a sample: the demuxer drops
    // it (issue #5037). Its 8-byte `0xFF` stuffing payload is not the payload
    // of any data sample on the capture.
    let stuffing = [0xFFu8; PADDING_STUFFING_LEN];
    for track in media
        .tracks
        .iter()
        .filter(|t| matches!(t.spec.config, CodecConfig::Data { .. }))
    {
        for sample in &track.samples {
            assert_ne!(
                &sample.data[..],
                &stuffing[..],
                "track {:?}: a sample is the stuffing of a padding_stream PES",
                track.spec.track_id
            );
        }
    }

    let mut stamped = 0usize;
    let mut padding = 0usize;
    for pid in SUBTITLE_PIDS {
        let pes = wire_pes(&data, pid);
        let padding_on_pid = pes
            .iter()
            .filter(|p| p.stream_id == PADDING_STREAM_ID)
            .count();
        padding += padding_on_pid;
        let track = media
            .tracks
            .iter()
            .find(|t| t.spec.source_pid.map(Pid::value) == Some(pid));
        if pes.len() == padding_on_pid {
            assert!(
                track.is_none(),
                "PID {pid:#06x} carries only padding_stream PES, so it announces no track"
            );
            continue;
        }
        let track = track.unwrap_or_else(|| panic!("a track for PID {pid:#06x}"));
        assert!(
            matches!(track.spec.config, CodecConfig::Data { .. }),
            "PID {pid:#06x} is an opaque data track"
        );
        // Only the elementary-stream PES: a padding_stream PES is stuffing,
        // dropped by the demuxer (issue #5037).
        let pes: Vec<&WirePes> = pes
            .iter()
            .filter(|p| p.stream_id != PADDING_STREAM_ID)
            .collect();
        let mut cursor = 0usize;
        for (i, sample) in track.samples.iter().enumerate() {
            let at = pes[cursor..]
                .iter()
                .position(|p| p.payload == sample.data)
                .unwrap_or_else(|| panic!("PID {pid:#06x} sample {i} is a whole PES payload"));
            let wire = pes[cursor + at];
            cursor += at + 1;
            let pts = sample.timing.and_then(|t| t.pts());
            match (wire.pts, pts) {
                (Some(wire_pts), Some(pts)) => {
                    stamped += 1;
                    let pts = u64::try_from(pts).expect("non-negative pts");
                    assert_eq!(
                        pts % TS_WRAP,
                        wire_pts,
                        "PID {pid:#06x} sample {i} keeps its PES's PTS"
                    );
                    let arrival = timeline.time_at(wire.pos).expect("a PCR precedes the PES");
                    let lead = i128::from(wire_pts) * PCR_PER_PTS
                        - arrival.rem_euclid(i128::from(TS_WRAP) * PCR_PER_PTS);
                    assert!(
                        lead.abs() <= ARRIVAL_WINDOW_S * PTS_HZ * PCR_PER_PTS,
                        "PID {pid:#06x} sample {i}: PTS {wire_pts} lies {lead} 27 MHz ticks from the PCR at its arrival"
                    );
                }
                (Some(wire_pts), None) => {
                    panic!("PID {pid:#06x} sample {i}: its PES carried PTS {wire_pts}")
                }
                (None, _) => panic!(
                    "PID {pid:#06x} sample {i} (byte {}): its PES carried no PTS, so the stamp {pts:?} was invented",
                    wire.pos
                ),
            }
            assert_ne!(
                pts,
                Some(0),
                "no data sample is stamped 0 unless its PES said 0"
            );
        }
        assert_eq!(
            cursor,
            pes.len(),
            "PID {pid:#06x}: every elementary-stream PES is delivered, and nothing else"
        );
    }
    assert!(stamped > 0, "the capture carries stamped subtitle PES");
    assert!(
        padding > 0,
        "the capture carries padding_stream PES that must be dropped"
    );
}

/// #5022 carry-over: `TsMuxStage` writes an untimed sample of generic
/// private data as a PES with no PTS (`PTS_DTS_flags = '00'`, ISO/IEC
/// 13818-1 §2.4.3.7; the PTS spacing rule of §2.7.4 binds audio and video
/// only), so an unstamped source PES comes back out of a TS to TS remux
/// unstamped. france2's stamped subtitle PES (`private_stream_1`, PID 0x8C)
/// lose their `subtitling_descriptor` here and become generic private data:
/// cleared of their stamp they come back out unstamped, and every stamped
/// one keeps its stamp. Left as DVB subtitles they keep a running-time PTS,
/// which ETSI EN 300 743 §5.1.2 requires on every subtitle PES. (france2's
/// unstamped PES are `padding_stream` PES, which the demuxer drops —
/// issue #5037 — so the unstamped samples of the capture are made here by
/// clearing the stamp of one stamped subtitle sample.)
#[test]
fn a_remuxed_untimed_data_pes_carries_no_invented_pts() {
    use transmux::ir::DataIdentity;
    let data = test_fixtures::read("ts/france2.ts");
    let source = test_harness::collect::media_from_ts(&data).expect("demux france2.ts");
    let data_tracks = |media: &test_harness::collect::Collected| -> Vec<(usize, usize)> {
        media
            .tracks
            .iter()
            .filter(|t| matches!(t.spec.config, CodecConfig::Data { .. }))
            .map(|t| {
                let untimed = t.samples.iter().filter(|s| s.timing.is_none()).count();
                (untimed, t.samples.len() - untimed)
            })
            .collect()
    };
    let stamped_only = data_tracks(&source);
    assert!(
        stamped_only
            .iter()
            .all(|&(untimed, timed)| untimed == 0 && timed > 0),
        "the capture's delivered data samples are its stamped subtitle PES: {stamped_only:?}"
    );

    let mut generic = test_harness::collect::media_from_ts(&data).expect("demux france2.ts");
    for track in &mut generic.tracks {
        if let CodecConfig::Data {
            identity: DataIdentity::Ts { descriptors, .. },
        } = &mut track.spec.config
        {
            descriptors.clear();
            track.spec.es_info_descriptors.clear();
        }
    }
    let before = data_tracks(&generic);
    assert!(
        before.iter().any(|&(_, timed)| timed > 0),
        "the source carries stamped data samples"
    );

    let remuxed = crate::ts_mux_stage::mux(&generic);
    let output = test_harness::collect::media_from_ts(&remuxed).expect("demux the remux");
    assert_eq!(
        data_tracks(&output),
        before,
        "as generic private data, each track keeps its (untimed, timed) counts through the remux"
    );

    // Clear the stamp of the first stamped sample on every data track: as
    // generic private data they come back out untimed, the rest stamped.
    let mut cleared = 0usize;
    for track in &mut generic.tracks {
        if !matches!(track.spec.config, CodecConfig::Data { .. }) {
            continue;
        }
        for sample in &mut track.samples {
            if sample.timing.is_some() {
                sample.timing = None;
                cleared += 1;
                break;
            }
        }
    }
    assert!(cleared > 0, "a stamped data sample was cleared");
    let remuxed = crate::ts_mux_stage::mux(&generic);
    let output = test_harness::collect::media_from_ts(&remuxed).expect("demux the remux");
    let after = data_tracks(&output);
    assert_eq!(
        after.iter().map(|&(untimed, _)| untimed).sum::<usize>(),
        cleared,
        "as generic private data, each untimed PES comes back out untimed: {after:?}"
    );
    for (&(untimed_before, timed), &(untimed_after, timed_after)) in before.iter().zip(&after) {
        if untimed_before == 0 {
            assert_eq!(
                (untimed_after, timed_after),
                (1, timed - 1),
                "the cleared sample and only it is untimed in the remux"
            );
        }
    }

    let remuxed = crate::ts_mux_stage::mux(&source);
    let output = test_harness::collect::media_from_ts(&remuxed).expect("demux the remux");
    assert!(
        data_tracks(&output)
            .iter()
            .all(|&(untimed, _)| untimed == 0),
        "as DVB subtitles every PES keeps a PTS (EN 300 743 §5.1.2)"
    );
}

/// A data track whose carriage requires a PTS on every PES keeps a running
/// time stamp for an untimed sample; generic private data does not. One case
/// per descriptor that marks such a carriage (VBI_data, VBI_teletext,
/// teletext, ST 2038 ANC with its "VANC" registration, DVB-TTML, Dolby
/// Vision, DVB subtitling), and three that do not: no descriptor, a bare
/// 0xC4 tag without the "VANC" registration, and a language descriptor.
#[test]
fn an_untimed_sample_keeps_a_pts_only_where_the_carriage_requires_one() {
    let cases: [(&str, Vec<u8>, bool); 10] = [
        ("VBI_data", vec![0x45, 2, 0x02, 0x00], true),
        (
            "VBI_teletext",
            vec![0x46, 5, b'e', b'n', b'g', 0x09, 0x00],
            true,
        ),
        (
            "teletext",
            vec![0x56, 5, b'e', b'n', b'g', 0x09, 0x00],
            true,
        ),
        (
            "ST 2038 ANC",
            vec![0x05, 4, b'V', b'A', b'N', b'C', 0xC4, 0],
            true,
        ),
        (
            "TTML_subtitling",
            vec![0x7F, 6, 0x20, b'e', b'n', b'g', 0x01, 0x00],
            true,
        ),
        ("DOVI", vec![0xB0, 5, 1, 0, 0x10, 0x35, 0x00], true),
        (
            "subtitling",
            vec![0x59, 8, b'f', b'r', b'a', 0x10, 0x00, 0x01, 0x00, 0x01],
            true,
        ),
        ("generic private data", Vec::new(), false),
        ("0xC4 without VANC", vec![0xC4, 0], false),
        (
            "ISO 639 language only",
            vec![0x0A, 4, b'e', b'n', b'g', 0],
            false,
        ),
    ];
    for (name, descriptors, stamped) in cases {
        let (untimed, timed) = remux_untimed(descriptors);
        if stamped {
            assert!(
                untimed == 0 && timed > 0,
                "{name}: every PES keeps a PTS ({untimed} untimed, {timed} timed)"
            );
        } else {
            assert!(
                untimed > 0 && timed == 0,
                "{name}: no PTS is invented ({untimed} untimed, {timed} timed)"
            );
        }
    }
}

/// Mux untimed samples of a private data track with `descriptors` between
/// video frames, demux the output, and count the data track's (untimed,
/// timed) samples.
fn remux_untimed(descriptors: Vec<u8>) -> (usize, usize) {
    use broadcast_core::ids::TrackId;
    use broadcast_core::stage::{Instant, Stage};
    use transmux::ir::{DataCarriage, DataIdentity};
    use transmux::mux_stage::{MuxInput, MuxOutput};
    use transmux::{DEFAULT_PSI_INTERVAL, Sample, TrackSpec, TsMuxStage};

    const FRAMES: i64 = 25;
    const FRAME_TICKS: i64 = 3_600;
    let video = test_harness::collect::media_from_ts(&test_fixtures::read("ts/h264-aac.ts"))
        .expect("demux h264-aac.ts")
        .tracks
        .into_iter()
        .find(|t| t.spec.config.is_video())
        .expect("a video track")
        .spec;
    let data = TrackSpec::new(
        TrackId::new(video.track_id.value() + 1),
        test_harness::values::timescale(90_000),
        CodecConfig::Data {
            identity: DataIdentity::Ts {
                stream_type: 0x06,
                descriptors: descriptors.clone(),
                carriage: DataCarriage::Pes,
            },
        },
    );
    let mut stage = TsMuxStage::new(
        Some(DEFAULT_PSI_INTERVAL),
        u64::MAX,
        Duration::from_secs(10),
    );
    let mut bytes = Vec::new();
    let mut feed = |stage: &mut TsMuxStage, input: MuxInput| {
        Stage::feed(stage, input, Instant::ZERO).expect("feed");
        while let Some(output) = Stage::poll(stage) {
            if let MuxOutput::Bytes(chunk) = output {
                bytes.extend_from_slice(&chunk);
            }
        }
    };
    feed(&mut stage, MuxInput::Track(Box::new(video.clone())));
    feed(&mut stage, MuxInput::Track(Box::new(data.clone())));
    for frame in 0..FRAMES {
        let dts = frame * FRAME_TICKS;
        feed(
            &mut stage,
            MuxInput::Sample {
                track: video.track_id,
                sample: Sample::new(
                    vec![0, 0, 0, 2, 0x65, 0xAA],
                    Some(dts),
                    Some(dts),
                    Some(3_600),
                    true,
                )
                .expect("video timing"),
            },
        );
        feed(
            &mut stage,
            MuxInput::Sample {
                track: data.track_id,
                sample: Sample::new(vec![0xAB; 46], None, None, None, true).expect("untimed"),
            },
        );
    }
    Stage::finish(&mut stage).expect("finish");
    while let Some(output) = Stage::poll(&mut stage) {
        if let MuxOutput::Bytes(chunk) = output {
            bytes.extend_from_slice(&chunk);
        }
    }
    let output = test_harness::collect::media_from_ts(&bytes).expect("demux the mux");
    let track = output
        .tracks
        .iter()
        .find(|t| t.spec.track_id != video.track_id && !t.spec.config.is_video())
        .expect("the data track comes back");
    let untimed = track.samples.iter().filter(|s| s.timing.is_none()).count();
    (untimed, track.samples.len() - untimed)
}
