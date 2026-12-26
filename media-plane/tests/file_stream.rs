//! The bounded-memory streaming file session (`StreamingFileSession`) against
//! the whole-file reference path (`probe_and_demux` + `FileIngestSession`), plus
//! the behaviour decisions the session owns: start window, merge order, hold
//! bounds, loop bookkeeping and 33-bit wrap handling (issue #4057).

#![cfg(feature = "std")]

use std::collections::BTreeMap;
use std::time::Duration;

use broadcast_core::ids::TrackId;
use broadcast_core::stage::{self, Stage};
use media_plane::file_source::{FileReaderError, PassRange, advance_offsets};
use media_plane::file_stream::{
    FileDemand, FileInput, FileStreamLimits, Looping, StreamContainer, StreamingFileSession,
};
use media_plane::ingress::{ProgramId, SessionEvent};
use test_harness::collect::CollectedTrack as Track;
use test_harness::collect::{Collected as Media, CollectedTrack as IrTrack};
use test_harness::file_playout::{FileIngestSession, probe_and_demux};
use transmux::Sample;
use transmux::ir::TrackSpec;
use transmux::pipeline::{CodecConfig, DataCarriage, DataIdentity};

const MIB: usize = 1 << 20;

fn limits() -> FileStreamLimits {
    FileStreamLimits::for_profile(broadcast_core::Profile::Headend)
        .with_matroska(
            transmux::matroska_demux::MatroskaDemuxConfig::for_profile(
                broadcast_core::Profile::Headend,
            )
            .with_limits(test_harness::collect::matroska_limits())
            .with_max_held_bytes(64 * MIB)
            .with_max_unspaced_hold_bytes(64 * MIB),
        )
        .with_max_queued_bytes(8 * MIB)
        .with_read_ahead(std::time::Duration::from_secs(2))
        .with_interleave_skew(std::time::Duration::from_secs(1))
        .with_start_window(std::time::Duration::from_secs(10))
        .with_start_window_bytes(16 * MIB)
        .with_pts_window(64)
        .with_max_samples_per_drain(std::num::NonZeroUsize::MIN.saturating_add(255))
        .with_mp4(transmux::mp4_demux::Mp4DemuxConfig::new(
            test_harness::isobmff_limits(),
        ))
        .with_ts(
            transmux::TsDemuxLimits::for_profile(broadcast_core::Profile::Headend)
                .with_max_pes_unit_bytes(core::num::NonZeroUsize::MAX)
                .with_max_probe_backlog_bytes(4 * MIB)
                .with_max_probe_backlog_total_bytes(64 * MIB)
                .with_max_unattributed_bytes(4 * MIB)
                .with_max_degraded_events(1 << 20)
                .with_max_programs(512)
                .with_max_es_pids(2048)
                .with_max_pes_total_bytes(64 << 20)
                .with_damaged_units(transmux::UnitLossPolicy::Drop),
        )
        .with_ps(
            transmux::ps_demux::PsDemuxLimits::for_profile(broadcast_core::Profile::Headend)
                .with_max_probe_bytes(MIB)
                .with_max_held_samples(4096)
                .with_max_held_bytes(256 * MIB)
                .with_max_total_held_bytes(512 << 20)
                .with_max_streams(256)
                .with_max_unit_bytes(64 * MIB)
                .with_fallback_frame_duration(3600)
                .with_scanner(
                    mpeg_ps::PsLimits::for_profile(broadcast_core::Profile::Headend)
                        .with_max_pes_bytes(mpeg_ps::MAX_PES_BYTES),
                ),
        )
        .with_flv(test_harness::flv_demux_limits())
}

const CHUNK: usize = 64 << 10;
const PASSES: u32 = 3;
/// The whole-file session needs two drain calls per pass: setup, then data.
const DRAINS_PER_PASS: usize = 2;

/// One emitted sample, in the exact shape both paths are compared on.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Emitted {
    track: u32,
    pts: i64,
    dts: i64,
    duration: Option<u32>,
    sync: bool,
    data: Vec<u8>,
}

/// Mux a whole `Media` through one TS muxer stage.
fn mux_ts(media: &Media) -> Vec<u8> {
    let mut stage = transmux::TsMuxStage::new(
        Some(transmux::DEFAULT_PSI_INTERVAL),
        u64::MAX,
        test_harness::limits::ts_max_pcr_fill(),
    );
    let out =
        test_harness::collect::drive(&mut stage, media, stage::Instant::ZERO).expect("mux to TS");
    let mut bytes = Vec::new();
    for output in out {
        if let transmux::mux_stage::MuxOutput::Bytes(chunk) = output {
            bytes.extend_from_slice(&chunk);
        }
    }
    bytes
}

fn emitted(event: SessionEvent) -> Option<Emitted> {
    let SessionEvent::Sample {
        track_id, sample, ..
    } = event
    else {
        return None;
    };
    let timing = sample.timing?;
    Some(Emitted {
        track: track_id.value(),
        pts: timing.pts()?,
        dts: timing.dts()?,
        duration: timing.duration(),
        sync: sample.flags.is_sync,
        data: sample.data.to_vec(),
    })
}

/// The reference path: demux the whole buffer, then replay it three passes.
fn old_path(bytes: &[u8]) -> Vec<Emitted> {
    let parsed =
        probe_and_demux(bytes, test_harness::collect::ts_limits()).expect("whole-file demux");
    let mut session = FileIngestSession::new(parsed, ProgramId::new(0), true, false)
        .expect("the fixture has playable samples");
    let mut out = Vec::new();
    for _pass in 0..PASSES {
        session
            .feed((), stage::Instant::ZERO)
            .expect("whole-file session feed");
        // The first poll call ends after `NewProgram` (the driver's
        // `advance_route` step sits between it and the first sample), so the
        // data is in the second call.
        for _drain in 0..DRAINS_PER_PASS {
            while let Some(event) = session.poll() {
                if let Some(item) = emitted(event) {
                    out.push(item);
                }
            }
        }
    }
    out
}

/// Drive the streaming session from a byte buffer, applying its demands.
fn drive_passes(
    bytes: &[u8],
    container: StreamContainer,
    passes: u32,
    chunk: usize,
) -> Vec<Emitted> {
    let mut session = StreamingFileSession::new(
        container,
        ProgramId::new(0),
        Looping::Passes(passes),
        false,
        limits(),
    );
    drive(&mut session, bytes, chunk)
}

/// Drive the session until `Done`. Every iteration must make progress: feed
/// bytes, send end of input, rewind, drain an event, or change the session's
/// demand; anything else is the stall the loop budget catches.
fn drive(session: &mut StreamingFileSession, bytes: &[u8], chunk: usize) -> Vec<Emitted> {
    let mut out = Vec::new();
    let mut offset = 0usize;
    let mut eof_sent = false;
    let budget = (bytes.len() + bytes.len() / chunk.max(1) + 8) * 4;
    for _iteration in 0..budget {
        let demand = session.file_demand();
        if demand == FileDemand::Done {
            return out;
        }
        let before_offset = offset;
        let before_eof = eof_sent;
        let before_events = out.len();
        match demand {
            FileDemand::Bytes => {
                if offset >= bytes.len() {
                    session
                        .feed(FileInput::Eof, broadcast_core::stage::Instant::ZERO)
                        .expect("end of input");
                } else {
                    offset = feed_chunk(
                        session,
                        bytes,
                        offset,
                        chunk,
                        broadcast_core::stage::Instant::ZERO,
                    );
                }
            }
            FileDemand::BytesAt { offset: at, len } => {
                let start = usize::try_from(at).unwrap_or(usize::MAX).min(bytes.len());
                let end = start.saturating_add(len).min(bytes.len());
                session
                    .feed(
                        FileInput::At {
                            offset: at,
                            bytes: bytes[start..end].to_vec().into(),
                        },
                        stage::Instant::ZERO,
                    )
                    .expect("byte range");
            }
            FileDemand::Rewind => {
                offset = feed_chunk(
                    session,
                    bytes,
                    0,
                    chunk,
                    broadcast_core::stage::Instant::ZERO,
                );
            }
            FileDemand::Eof => {
                session
                    .feed(FileInput::Eof, stage::Instant::ZERO)
                    .expect("end of input");
            }
            FileDemand::Wait => {
                eof_sent = eof_when_exhausted(
                    session,
                    offset,
                    bytes.len(),
                    eof_sent,
                    broadcast_core::stage::Instant::ZERO,
                );
            }
            _ => {}
        }
        while let Some(event) = session.poll() {
            if let Some(item) = emitted(event) {
                out.push(item);
            }
        }
        let progressed = offset != before_offset
            || eof_sent != before_eof
            || out.len() != before_events
            || session.file_demand() != demand;
        assert!(
            progressed,
            "drive stalled: demand {demand:?}, offset {offset} of {}, chunk {chunk}, \
             samples {}",
            bytes.len(),
            out.len()
        );
    }
    panic!(
        "drive exceeded its budget for {} bytes in {chunk}-byte chunks ({} samples)",
        bytes.len(),
        out.len()
    );
}

/// The session's hold can fill before its start window closes (a short
/// container whose tracks all appear at the start); the caller's only
/// remaining input is then end of file.
fn eof_when_exhausted(
    session: &mut StreamingFileSession,
    offset: usize,
    len: usize,
    sent: bool,
    now: stage::Instant,
) -> bool {
    if offset >= len && !sent {
        session.feed(FileInput::Eof, now).expect("end of input");
        return true;
    }
    sent
}

fn feed_chunk(
    session: &mut StreamingFileSession,
    bytes: &[u8],
    offset: usize,
    chunk: usize,
    now: stage::Instant,
) -> usize {
    let end = offset.saturating_add(chunk).min(bytes.len());
    session
        .feed(FileInput::Bytes(&bytes[offset..end]), now)
        .expect("session feed");
    end
}

/// Compare two emitted sequences, reporting the first divergence compactly
/// (the payload bytes are too large to print).
fn assert_same(label: &str, new: &[Emitted], old: &[Emitted]) {
    let mut index = 0usize;
    while index < new.len() && index < old.len() && new[index] == old[index] {
        index += 1;
    }
    if index == new.len() && index == old.len() {
        return;
    }
    let summary = |items: &[Emitted]| {
        items.get(index).map(|item| {
            (
                item.track,
                item.pts,
                item.dts,
                item.duration,
                item.data.len(),
            )
        })
    };
    panic!(
        "{label}: {index} equal of new {} / old {}; new {:?}, old {:?}",
        new.len(),
        old.len(),
        summary(new),
        summary(old)
    );
}

type TrackSequence = Vec<(i64, i64, Option<u32>, Vec<u8>)>;

/// Each track's emitted samples in output order, keyed by track id.
fn per_track(items: &[Emitted]) -> BTreeMap<u32, TrackSequence> {
    let mut out: BTreeMap<u32, TrackSequence> = BTreeMap::new();
    for item in items {
        out.entry(item.track).or_default().push((
            item.pts,
            item.dts,
            item.duration,
            item.data.clone(),
        ));
    }
    out
}

/// Compare the per-track sequences without printing their payload bytes.
fn assert_per_track_same(label: &str, new: &[Emitted], old: &[Emitted]) {
    let new_map = per_track(new);
    let old_map = per_track(old);
    assert_eq!(
        new_map.keys().collect::<Vec<_>>(),
        old_map.keys().collect::<Vec<_>>(),
        "{label}: track set"
    );
    for (track, new_seq) in &new_map {
        let old_seq = old_map.get(track).expect("track present in both");
        if new_seq == old_seq {
            continue;
        }
        let index = new_seq
            .iter()
            .zip(old_seq)
            .position(|(a, b)| a != b)
            .unwrap_or(new_seq.len().min(old_seq.len()));
        let summary = |seq: &[(i64, i64, Option<u32>, Vec<u8>)]| {
            seq.get(index)
                .map(|item| (item.0, item.1, item.2, item.3.len()))
        };
        panic!(
            "{label}: track {track} differs at {index} of {} new / {} old: \
             new {:?}, old {:?}",
            new_seq.len(),
            old_seq.len(),
            summary(new_seq),
            summary(old_seq)
        );
    }
}

fn new_path(bytes: &[u8], container: StreamContainer) -> Vec<Emitted> {
    drive_passes(bytes, container, PASSES, CHUNK)
}

#[test]
fn ts_streaming_session_matches_the_whole_file_session() {
    // `m6-single.ts` is not here: no access unit in it carries a time, so it
    // is not playable as a file.
    for name in [
        "ts/h264-aac.ts",
        "ts/h264-aac-40s.ts",
        "ts/france-pcr-discontinuity.ts",
    ] {
        let bytes = test_fixtures::read(name);
        assert_same(
            name,
            &new_path(&bytes, StreamContainer::MpegTs),
            &old_path(&bytes),
        );
    }
    if let Some((path, _)) = test_fixtures::find("ts/france-tnt-m6-eac3-zenith.ts") {
        let bytes = std::fs::read(path).expect("read private fixture");
        let new = new_path(&bytes, StreamContainer::MpegTs);
        let old = old_path(&bytes);
        // This capture carries track 5 at pts 0 beside media at real 90 kHz
        // timestamps: the whole-file sort puts those samples first, while a
        // streaming merge cannot know a late-arriving zero belongs at the
        // front. Per-track order and the timed-track interleave are the
        // invariants that survive every ordering.
        assert_per_track_same("zenith", &new, &old);
        let timed_new: Vec<&Emitted> = new.iter().filter(|item| item.pts != 0).collect();
        let timed_old: Vec<&Emitted> = old.iter().filter(|item| item.pts != 0).collect();
        assert_eq!(timed_new, timed_old, "zenith: timed-track interleave");
    }
}

#[test]
fn flv_streaming_session_matches_the_whole_file_session() {
    for name in ["flv/av.flv", "flv/aac-7-1.flv"] {
        let bytes = test_fixtures::read(name);
        assert_same(
            name,
            &new_path(&bytes, StreamContainer::Flv),
            &old_path(&bytes),
        );
    }
}

#[test]
fn a_matroska_file_streams_from_disk_ranges() {
    let bytes = test_fixtures::read("mkv/h264-aac.mkv");
    let total = u64::try_from(bytes.len()).expect("length fits u64");
    let limits = limits().with_matroska(limits().matroska.with_total_len(Some(total)));
    let mut session = StreamingFileSession::new(
        StreamContainer::Matroska,
        ProgramId::new(0),
        Looping::Once,
        false,
        limits,
    );
    let got = drive(&mut session, &bytes, CHUNK);
    let want = test_harness::collect::media_from_matroska(
        &bytes,
        test_harness::collect::CollectMode::Seekable,
    )
    .expect("whole-file demux");
    let expected: usize = want.tracks.iter().map(|track| track.samples.len()).sum();
    assert_eq!(got.len(), expected, "every sample streamed");
    assert_eq!(
        session.queued_sample_bytes(),
        0,
        "the last released sample leaves nothing held"
    );
}

#[test]
fn chunk_size_does_not_change_the_output() {
    for (name, container) in [
        ("ts/h264-aac.ts", StreamContainer::MpegTs),
        ("flv/av.flv", StreamContainer::Flv),
    ] {
        let bytes = test_fixtures::read(name);
        let reference = drive_passes(&bytes, container, 1, CHUNK);
        for chunk in [1usize, 187, 188, 4096, 1 << 20] {
            assert_same(
                &format!("{name} with a {chunk}-byte chunk"),
                &drive_passes(&bytes, container, 1, chunk),
                &reference,
            );
        }
    }
}

use test_harness::values::timescale;
/// A `CodecConfig::Data` track carrying `samples` on a 90 kHz grid.
fn data_track(id: u32, samples: Vec<Sample>) -> IrTrack {
    Track::new(
        TrackSpec::new(
            TrackId::new(id),
            timescale(90_000),
            CodecConfig::Data {
                identity: DataIdentity::Ts {
                    stream_type: 0x06,
                    descriptors: Vec::new(),
                    carriage: DataCarriage::Pes,
                },
            },
        ),
        samples,
    )
}

fn timed_sample(tag: u8, index: usize, dts: i64, duration: u32) -> Sample {
    Sample::new(
        vec![tag, index as u8, 0xAB, 0xCD],
        Some(dts),
        Some(dts),
        Some(duration),
        true,
    )
    .expect("valid timing")
}

/// A TS whose first track runs at 25 fps and whose second carries one sample
/// every 60 s, so the merge must not wait for the sparse track.
fn sparse_ts() -> Vec<u8> {
    let frame = 3_600u32;
    let video = (0..1_875)
        .map(|i| timed_sample(1, i, i as i64 * i64::from(frame), frame))
        .collect::<Vec<_>>();
    let sparse = [0i64, 5_400_000, 10_800_000]
        .iter()
        .enumerate()
        .map(|(i, &dts)| timed_sample(2, i, dts, frame))
        .collect::<Vec<_>>();
    let media = Media::new(
        vec![data_track(1, video), data_track(2, sparse)],
        timescale(90_000),
    );
    mux_ts(&media)
}

/// A TS whose video runs at real 90 kHz presentation times (0..5 s) and whose
/// data track carries pts 0 while arriving at 1 s, 2 s and 6 s in decode
/// order: a timestamp far behind the presentation frontier by the time the
/// demuxer releases it.
fn out_of_range_pts_ts() -> Vec<u8> {
    let frame = 3_600u32;
    let start = 0i64;
    let video = (0..125)
        .map(|i| timed_sample(1, i, start + i as i64 * i64::from(frame), frame))
        .collect::<Vec<_>>();
    let data = (0..10u32)
        .map(|i| {
            let dts = 90_000 + i64::from(i) * 45_000;
            Sample::new(
                vec![7, i as u8, 0xAB, 0xCD],
                Some(start + dts),
                Some(0),
                Some(1_024),
                true,
            )
            .expect("valid timing")
        })
        .collect::<Vec<_>>();
    let media = Media::new(
        vec![data_track(1, video), data_track(2, data)],
        timescale(90_000),
    );
    mux_ts(&media)
}

/// A TS with a PAT/PMT (one declared track) and no access units at all.
fn psi_only_ts() -> Vec<u8> {
    let media = Media::new(vec![data_track(1, Vec::new())], timescale(90_000));
    mux_ts(&media)
}

/// The PES timestamp fields in `bytes` as `(byte offset, 5-byte field)`.
fn pes_stamps(bytes: &[u8]) -> Vec<usize> {
    let mut offsets = Vec::new();
    for (index, packet) in bytes.chunks_exact(188).enumerate() {
        let base = index * 188;
        if packet.first() != Some(&0x47) {
            continue;
        }
        let payload_start = packet[1] & 0x40 != 0;
        let afc = (packet[3] >> 4) & 0x3;
        if !payload_start || afc & 0x1 == 0 {
            continue;
        }
        let mut payload = 4;
        if afc & 0x2 != 0 {
            payload += 1 + usize::from(packet[4]);
        }
        let pes = payload;
        let Some(header) = packet.get(pes..pes + 9) else {
            continue;
        };
        if header[..3] != [0, 0, 1] {
            continue;
        }
        match header[7] & 0xC0 {
            0x80 => offsets.push(base + pes + 9),
            0xC0 => {
                offsets.push(base + pes + 9);
                offsets.push(base + pes + 14);
            }
            _ => {}
        }
    }
    offsets
}

/// Shift every PES PTS/DTS so each track's presentation span straddles the
/// 33-bit wrap, exercising the demuxer's unroll in both paths.
fn restamp_across_wrap(bytes: &[u8]) -> Vec<u8> {
    use broadcast_common::clock33::{WRAP_33BIT, add, unpack_marked};
    let offsets = pes_stamps(bytes);
    let stamps: Vec<u64> = offsets
        .iter()
        .map(|offset| {
            unpack_marked(bytes[*offset..*offset + 5].try_into().expect("5 bytes")).timestamp
        })
        .collect();
    let min = stamps.iter().copied().min().unwrap_or(0);
    let max = stamps.iter().copied().max().unwrap_or(min);
    let half = (max - min) / 2;
    let delta = (i128::from(WRAP_33BIT) - i128::from(half) - i128::from(min % WRAP_33BIT))
        .rem_euclid(i128::from(WRAP_33BIT));
    let delta = u64::try_from(delta).expect("a value below the wrap");
    let mut out = bytes.to_vec();
    for offset in offsets {
        let field: [u8; 5] = out[offset..offset + 5].try_into().expect("5 bytes");
        let marked = unpack_marked(&field);
        let shifted = add(marked.timestamp, delta);
        let packed =
            broadcast_common::clock33::pack_marked_with(shifted, marked.prefix, marked.markers);
        out[offset..offset + 5].copy_from_slice(&packed);
    }
    out
}

#[test]
fn events_start_established_then_new_program_then_samples() {
    let bytes = test_fixtures::read("ts/h264-aac.ts");
    let mut session = StreamingFileSession::new(
        StreamContainer::MpegTs,
        ProgramId::new(7),
        Looping::Once,
        false,
        limits(),
    );
    let mut events = Vec::new();
    let mut offset = 0usize;
    let mut eof_sent = false;
    let mut done = false;
    let budget = (bytes.len() + bytes.len() / CHUNK + 8) * 4;
    for _iteration in 0..budget {
        let before = (offset, eof_sent, events.len(), session.file_demand());
        match session.file_demand() {
            FileDemand::Bytes => {
                if offset >= bytes.len() {
                    session
                        .feed(FileInput::Eof, stage::Instant::ZERO)
                        .expect("end of input");
                } else {
                    offset = feed_chunk(
                        &mut session,
                        &bytes,
                        offset,
                        CHUNK,
                        broadcast_core::stage::Instant::ZERO,
                    );
                }
            }
            FileDemand::Wait => {
                eof_sent = eof_when_exhausted(
                    &mut session,
                    offset,
                    bytes.len(),
                    eof_sent,
                    broadcast_core::stage::Instant::ZERO,
                );
            }
            FileDemand::Rewind => panic!("a non-looping session never rewinds"),
            FileDemand::Done => {
                done = true;
                break;
            }
            _ => {}
        }
        while let Some(event) = session.poll() {
            events.push(event);
        }
        assert!(
            offset != before.0
                || eof_sent != before.1
                || events.len() != before.2
                || session.file_demand() != before.3,
            "events drive stalled at offset {offset}"
        );
    }
    assert!(done, "events drive exhausted its budget");
    assert!(matches!(events.first(), Some(SessionEvent::Established)));
    let Some(SessionEvent::NewProgram { program, tracks }) = events.get(1) else {
        panic!(
            "second event must be the program announcement, got {:?}",
            events.get(1)
        );
    };
    assert_eq!(*program, ProgramId::new(7));
    assert!(!tracks.is_empty());
    assert!(
        events[2..]
            .iter()
            .any(|event| matches!(event, SessionEvent::Sample { .. })),
        "samples follow the announcement"
    );
}

#[test]
fn sparse_track_does_not_stall_the_merge_and_stays_in_order() {
    let bytes = sparse_ts();
    let out = drive_passes(&bytes, StreamContainer::MpegTs, 1, 4096);
    let video: Vec<i64> = out.iter().filter(|e| e.track == 1).map(|e| e.pts).collect();
    assert_eq!(video.len(), 1_875, "every video sample is released");
    assert!(video.windows(2).all(|pair| pair[0] < pair[1]));
    let sparse: Vec<i64> = out.iter().filter(|e| e.track == 2).map(|e| e.pts).collect();
    assert_eq!(sparse.len(), 3, "every sparse sample is released");
    assert!(
        sparse.windows(2).all(|pair| pair[1] - pair[0] == 5_400_000),
        "sparse samples keep their one-per-60-s cadence: {sparse:?}"
    );
    assert_eq!(
        out.len(),
        1_878,
        "every video sample is released without waiting for the sparse track"
    );
}

#[test]
fn an_untimed_data_track_is_released_in_arrival_order_and_does_not_stall() {
    let bytes = out_of_range_pts_ts();
    let limits = limits()
        .with_max_queued_bytes(4 << 10)
        .with_read_ahead(Duration::from_secs(600))
        .with_start_window(Duration::from_secs(600))
        .with_start_window_bytes(4 << 10);
    let chunk = 1 << 10;
    let mut session = StreamingFileSession::new(
        StreamContainer::MpegTs,
        ProgramId::new(0),
        Looping::Once,
        false,
        limits.clone(),
    );
    let mut out = Vec::new();
    let mut offset = 0usize;
    let mut eof_sent = false;
    let budget = (bytes.len() + bytes.len() / chunk + 8) * 4;
    for _iteration in 0..budget {
        let demand = session.file_demand();
        if demand == FileDemand::Done {
            break;
        }
        let before_offset = offset;
        let before_eof = eof_sent;
        let before_events = out.len();
        match demand {
            FileDemand::Bytes => {
                if offset >= bytes.len() {
                    session
                        .feed(FileInput::Eof, stage::Instant::ZERO)
                        .expect("end of input");
                } else {
                    offset = feed_chunk(
                        &mut session,
                        &bytes,
                        offset,
                        chunk,
                        broadcast_core::stage::Instant::ZERO,
                    );
                    assert!(
                        session.queued_sample_bytes() <= limits.max_queued_bytes + chunk,
                        "held {} bytes after one {chunk}-byte chunk",
                        session.queued_sample_bytes()
                    );
                }
            }
            FileDemand::Wait => {
                eof_sent = eof_when_exhausted(
                    &mut session,
                    offset,
                    bytes.len(),
                    eof_sent,
                    broadcast_core::stage::Instant::ZERO,
                );
            }
            _ => {}
        }
        while let Some(event) = session.poll() {
            if let Some(item) = emitted(event) {
                out.push(item);
            }
        }
        let progressed = offset != before_offset
            || eof_sent != before_eof
            || out.len() != before_events
            || session.file_demand() != demand;
        assert!(
            progressed,
            "stalled: demand {demand:?}, offset {offset}, {} samples",
            out.len()
        );
    }

    let video = out.iter().filter(|item| item.track == 1).count();
    assert_eq!(video, 125, "every video sample is released");
    let data: Vec<(usize, i64, i64)> = out
        .iter()
        .enumerate()
        .filter(|(_, item)| item.track == 2)
        .map(|(index, item)| (index, item.pts, item.dts))
        .collect();
    assert_eq!(data.len(), 10, "every data sample is released");
    assert!(
        data.iter().all(|entry| entry.1 == data[0].1),
        "every data sample keeps its out-of-range presentation time"
    );
    assert!(
        data.windows(2).all(|pair| pair[0].2 < pair[1].2),
        "data samples keep arrival (decode) order"
    );
    for pair in data.windows(2) {
        let (position, _, _) = pair[0];
        let arrival = pair[1].2;
        if let Some(after) = out
            .iter()
            .position(|later| later.track == 1 && later.dts > arrival)
        {
            assert!(
                position < after,
                "data sample at {position} was held past video arriving at {after}"
            );
        }
    }
}

#[test]
fn no_playable_samples_is_a_typed_error_after_the_first_pass() {
    let bytes = psi_only_ts();
    let mut session = StreamingFileSession::new(
        StreamContainer::MpegTs,
        ProgramId::new(0),
        Looping::Passes(2),
        false,
        limits(),
    );
    session
        .feed(FileInput::Bytes(&bytes), stage::Instant::ZERO)
        .expect("feed PSI-only TS");
    while session.poll().is_some() {}
    let err = session
        .feed(FileInput::Eof, stage::Instant::ZERO)
        .expect_err("a file with no timed samples fails");
    assert!(matches!(err, FileReaderError::NoPlayableSamples));
    assert_ne!(session.file_demand(), FileDemand::Rewind);
}

#[test]
fn truncated_tail_plays_whole_samples_and_loops_cleanly() {
    let bytes = test_fixtures::read("ts/h264-aac.ts");
    let cut = bytes.len() - 100;
    let mut session = StreamingFileSession::new(
        StreamContainer::MpegTs,
        ProgramId::new(0),
        Looping::Passes(2),
        false,
        limits(),
    );
    let mut passes: Vec<Vec<Emitted>> = Vec::new();
    let mut current = Vec::new();
    let mut offset = 0usize;
    let mut eof_sent = false;
    let mut done = false;
    let budget = (cut + cut / 4096 + 8) * 8;
    for _iteration in 0..budget {
        let before = (
            offset,
            eof_sent,
            current.len(),
            passes.len(),
            session.file_demand(),
        );
        match session.file_demand() {
            FileDemand::Bytes => {
                if offset >= cut {
                    session
                        .feed(FileInput::Eof, stage::Instant::ZERO)
                        .expect("end of input");
                } else {
                    offset = feed_chunk(
                        &mut session,
                        &bytes[..cut],
                        offset,
                        4096,
                        broadcast_core::stage::Instant::ZERO,
                    );
                }
            }
            FileDemand::Rewind => {
                passes.push(std::mem::take(&mut current));
                offset = feed_chunk(
                    &mut session,
                    &bytes[..cut],
                    0,
                    4096,
                    broadcast_core::stage::Instant::ZERO,
                );
                eof_sent = false;
            }
            FileDemand::Wait => {
                eof_sent = eof_when_exhausted(
                    &mut session,
                    offset,
                    cut,
                    eof_sent,
                    broadcast_core::stage::Instant::ZERO,
                );
            }
            FileDemand::Done => {
                passes.push(std::mem::take(&mut current));
                done = true;
                break;
            }
            _ => {}
        }
        while let Some(event) = session.poll() {
            if let Some(item) = emitted(event) {
                current.push(item);
            }
        }
        assert!(
            offset != before.0
                || eof_sent != before.1
                || current.len() != before.2
                || passes.len() != before.3
                || session.file_demand() != before.4,
            "looped drive stalled at offset {offset}"
        );
    }
    assert!(done, "looped drive exhausted its budget");
    assert_eq!(passes.len(), 2, "two passes");
    let (first, second) = (&passes[0], &passes[1]);
    assert!(!first.is_empty() && !second.is_empty());
    let mut tracks: Vec<u32> = first.iter().map(|e| e.track).collect();
    tracks.sort_unstable();
    tracks.dedup();
    for track in tracks {
        let mut pts: Vec<i64> = first
            .iter()
            .filter(|e| e.track == track)
            .map(|e| e.pts)
            .collect();
        pts.sort_unstable();
        pts.dedup();
        let frame = pts
            .windows(2)
            .filter_map(|pair| pair[1].checked_sub(pair[0]))
            .filter(|gap| *gap > 0)
            .min()
            .expect("a timeline with a positive gap");
        let first_second = second
            .iter()
            .find(|e| e.track == track)
            .expect("the track plays pass 2")
            .pts;
        assert_eq!(
            first_second,
            pts.last().copied().expect("pass 1 has samples") + frame,
            "pass 2 continues one frame past pass 1 on track {track}"
        );
    }
}

#[test]
fn pts_wrap_inside_a_pass_keeps_the_timeline_increasing() {
    let bytes = restamp_across_wrap(&test_fixtures::read("ts/h264-aac.ts"));
    assert_same(
        "wrap restamp",
        &drive_passes(&bytes, StreamContainer::MpegTs, PASSES, CHUNK),
        &old_path(&bytes),
    );
    let out = drive_passes(&bytes, StreamContainer::MpegTs, 1, CHUNK);
    let wrap = broadcast_common::clock33::WRAP_33BIT as i64;
    let mut tracks: Vec<u32> = out.iter().map(|e| e.track).collect();
    tracks.sort_unstable();
    tracks.dedup();
    let mut crossed = Vec::new();
    for track in tracks {
        let pts: Vec<i64> = out
            .iter()
            .filter(|e| e.track == track)
            .map(|e| e.pts)
            .collect();
        let min = pts.iter().copied().min().expect("samples");
        let max = pts.iter().copied().max().expect("samples");
        if min < wrap && max > wrap {
            crossed.push(track);
        }
    }
    assert!(
        !crossed.is_empty(),
        "the restamped 90 kHz timeline crosses 2^33"
    );
}

#[test]
fn demand_is_wait_once_the_read_ahead_is_full_and_bytes_after_draining() {
    let bytes = test_fixtures::read("ts/h264-aac-40s.ts");
    let mut session = StreamingFileSession::new(
        StreamContainer::MpegTs,
        ProgramId::new(0),
        Looping::Once,
        false,
        limits(),
    );
    let mut offset = 0usize;
    while session.file_demand() == FileDemand::Bytes {
        if offset >= bytes.len() {
            break;
        }
        offset = feed_chunk(
            &mut session,
            &bytes,
            offset,
            4096,
            broadcast_core::stage::Instant::ZERO,
        );
    }
    assert_eq!(
        session.file_demand(),
        FileDemand::Wait,
        "the read-ahead hold stops the feed before the file is exhausted"
    );
    while session.poll().is_some() {}
    assert_eq!(
        session.file_demand(),
        FileDemand::Bytes,
        "draining the queues re-opens the demand"
    );
}

#[test]
fn a_track_set_change_between_passes_is_reannounced() {
    let first = test_fixtures::read("ts/h264-aac.ts");
    let second = test_fixtures::read("ts/france-pcr-discontinuity.ts");
    let mut session = StreamingFileSession::new(
        StreamContainer::MpegTs,
        ProgramId::new(0),
        Looping::Passes(2),
        false,
        limits(),
    );
    let mut announced: Vec<Vec<TrackSpec>> = Vec::new();
    let mut bytes: &[u8] = &first;
    let mut offset = 0usize;
    let mut eof_sent = false;
    let mut done = false;
    let budget = (first.len() + second.len() + 8) * 4;
    for _iteration in 0..budget {
        let before = (offset, eof_sent, announced.len(), session.file_demand());
        match session.file_demand() {
            FileDemand::Bytes => {
                if offset >= bytes.len() {
                    session
                        .feed(FileInput::Eof, stage::Instant::ZERO)
                        .expect("end of input");
                } else {
                    offset = feed_chunk(
                        &mut session,
                        bytes,
                        offset,
                        CHUNK,
                        broadcast_core::stage::Instant::ZERO,
                    );
                }
            }
            FileDemand::Rewind => {
                bytes = &second;
                offset = feed_chunk(
                    &mut session,
                    bytes,
                    0,
                    CHUNK,
                    broadcast_core::stage::Instant::ZERO,
                );
                eof_sent = false;
            }
            FileDemand::Wait => {
                eof_sent = eof_when_exhausted(
                    &mut session,
                    offset,
                    bytes.len(),
                    eof_sent,
                    broadcast_core::stage::Instant::ZERO,
                );
            }
            FileDemand::Done => {
                done = true;
                break;
            }
            _ => {}
        }
        while let Some(event) = session.poll() {
            if let SessionEvent::NewProgram { tracks, .. } = event {
                announced.push(tracks);
            }
        }
        assert!(
            offset != before.0
                || eof_sent != before.1
                || announced.len() != before.2
                || session.file_demand() != before.3,
            "track-set drive stalled at offset {offset}"
        );
    }
    assert!(done, "track-set drive exhausted its budget");
    assert!(announced.len() >= 2, "the second pass re-announces");
    assert_ne!(announced.first(), announced.last());
}

#[test]
fn loop_offsets_overflow_is_a_typed_error() {
    let huge = PassRange {
        span_ticks: i64::MAX,
        frame_ticks: 1,
        span: Duration::ZERO,
        frame: Duration::ZERO,
    };
    let mut offsets = [0i64];
    assert!(matches!(
        advance_offsets(&mut offsets, std::slice::from_ref(&huge)),
        Err(FileReaderError::OffsetOverflow)
    ));
    let step = PassRange {
        span_ticks: 1,
        frame_ticks: 1,
        span: Duration::ZERO,
        frame: Duration::ZERO,
    };
    let mut offsets = [i64::MAX];
    assert!(matches!(
        advance_offsets(&mut offsets, std::slice::from_ref(&step)),
        Err(FileReaderError::OffsetOverflow)
    ));
}

#[test]
fn paced_sample_is_not_released_before_it_is_due() {
    let bytes = test_fixtures::read("ts/h264-aac.ts");
    let mut now = stage::Instant::ZERO;
    let mut session = StreamingFileSession::new(
        StreamContainer::MpegTs,
        ProgramId::new(0),
        Looping::Once,
        true,
        limits(),
    );
    let mut offset = 0usize;
    let mut eof_sent = false;
    let mut samples = 0usize;
    let budget = (bytes.len() + bytes.len() / CHUNK + 8) * 4;
    for _iteration in 0..budget {
        if samples > 0 {
            break;
        }
        let before = (offset, eof_sent, samples, session.file_demand());
        match session.file_demand() {
            FileDemand::Bytes => {
                if offset >= bytes.len() {
                    session.feed(FileInput::Eof, now).expect("end of input");
                } else {
                    offset = feed_chunk(&mut session, &bytes, offset, CHUNK, now);
                }
            }
            FileDemand::Wait => {
                eof_sent = eof_when_exhausted(&mut session, offset, bytes.len(), eof_sent, now);
            }
            FileDemand::Rewind | FileDemand::Done => panic!("a one-pass paced session"),
            _ => {}
        }
        while let Some(event) = session.poll() {
            if matches!(event, SessionEvent::Sample { .. }) {
                samples += 1;
                break;
            }
        }
        assert!(
            offset != before.0
                || eof_sent != before.1
                || samples != before.2
                || session.file_demand() != before.3,
            "paced drive stalled at offset {offset}"
        );
    }
    assert_eq!(samples, 1, "the first sample is due immediately");
    let due = session.next_due().expect("a paced session has a deadline");
    assert!(due > now, "the next sample is not due yet");
    assert!(
        !matches!(session.poll(), Some(SessionEvent::Sample { .. })),
        "polling before the deadline releases nothing"
    );
    now = due;
    session.on_stage_now(now);
    assert!(
        (0..64).any(|_| matches!(session.poll(), Some(SessionEvent::Sample { .. }))),
        "advancing the injected stage clock to the deadline releases the next sample"
    );
}

/// Drive the MP4 session over an in-memory image, answering its byte-range
/// requests from the slice.
fn drive_mp4(bytes: &[u8], limits: FileStreamLimits) -> Vec<Emitted> {
    let mut session = StreamingFileSession::new(
        StreamContainer::Mp4,
        ProgramId::new(0),
        Looping::Once,
        false,
        limits,
    );
    let mut out = Vec::new();
    for _iteration in 0..(bytes.len() + 4096) {
        match session.file_demand() {
            FileDemand::Done => break,
            FileDemand::BytesAt { offset, len } => {
                let start = usize::try_from(offset).expect("offset fits");
                let end = start.saturating_add(len).min(bytes.len());
                let slice = bytes.get(start..end).unwrap_or(&[]);
                session
                    .feed(
                        FileInput::At {
                            offset,
                            bytes: bytes::Bytes::copy_from_slice(slice),
                        },
                        stage::Instant::ZERO,
                    )
                    .expect("MP4 range feed");
            }
            FileDemand::Eof => {
                session
                    .feed(FileInput::Eof, stage::Instant::ZERO)
                    .expect("MP4 end of input");
            }
            FileDemand::Wait => {}
            other => panic!("unexpected MP4 demand {other:?}"),
        }
        while let Some(event) = session.poll() {
            if let Some(item) = emitted(event) {
                out.push(item);
            }
        }
    }
    out
}

type SampleShape = (i64, i64, Option<u32>, bool, Vec<u8>);

fn per_track_emitted(items: &[Emitted]) -> BTreeMap<u32, Vec<SampleShape>> {
    let mut out: BTreeMap<u32, Vec<SampleShape>> = BTreeMap::new();
    for item in items {
        out.entry(item.track).or_default().push((
            item.pts,
            item.dts,
            item.duration,
            item.sync,
            item.data.clone(),
        ));
    }
    out
}

fn expected_from_media(media: &Media) -> BTreeMap<u32, Vec<SampleShape>> {
    let mut out: BTreeMap<u32, Vec<SampleShape>> = BTreeMap::new();
    for track in &media.tracks {
        let entry = out.entry(track.track_id().value()).or_default();
        for sample in &track.samples {
            let timing = sample.timing.expect("MP4 samples carry timing");
            entry.push((
                timing.pts().expect("MP4 samples carry a pts"),
                timing.dts().expect("MP4 samples carry a dts"),
                timing.duration(),
                sample.flags.is_sync,
                sample.data.to_vec(),
            ));
        }
    }
    out
}

#[test]
fn mp4_streaming_session_matches_the_stage() {
    for name in [
        "mp4/h264-high.mp4",
        "mp4/progressive/av-prog.mp4",
        "mp4/h264-aac-frag.mp4",
        "mp4/cmaf/av-frag.mp4",
    ] {
        let bytes = test_fixtures::read(name);
        let total = u64::try_from(bytes.len()).expect("fixture fits u64");
        let mp4 = transmux::mp4_demux::Mp4DemuxConfig::new(test_harness::isobmff_limits())
            .with_total_len(Some(total));
        let limits = limits()
            .with_start_window(Duration::ZERO)
            .with_start_window_bytes(0)
            .with_mp4(mp4);
        let got = drive_mp4(&bytes, limits);
        let media = test_harness::collect::media_from_mp4(
            &bytes,
            test_harness::collect::CollectMode::Seekable,
        )
        .expect("stage demux");
        assert_eq!(
            per_track_emitted(&got),
            expected_from_media(&media),
            "{name}: streaming MP4 session sample mismatch"
        );
    }
}

const REMOVED_TRACK: u32 = 2;
const SAMPLES_PER_TRACK: usize = 60;
const FRAME_TICKS: u32 = 3_600;

/// A TS of three data tracks whose second is removed from the programme half
/// way through (the muxer re-signals the PMT without its PID).
fn ts_with_a_track_removed() -> (Vec<u8>, usize) {
    let tracks: Vec<IrTrack> = (1..=3u32)
        .map(|id| {
            data_track(
                id,
                (0..SAMPLES_PER_TRACK)
                    .map(|i| {
                        timed_sample(id as u8, i, i as i64 * i64::from(FRAME_TICKS), FRAME_TICKS)
                    })
                    .collect(),
            )
        })
        .collect();
    let mut stage = transmux::TsMuxStage::new(
        Some(transmux::DEFAULT_PSI_INTERVAL),
        u64::MAX,
        test_harness::limits::ts_max_pcr_fill(),
    );
    let mut bytes = Vec::new();
    let mut collect = |stage: &mut transmux::TsMuxStage| {
        while let Some(output) = stage.poll() {
            if let transmux::mux_stage::MuxOutput::Bytes(chunk) = output {
                bytes.extend_from_slice(&chunk);
            }
        }
    };
    for track in &tracks {
        stage
            .feed(
                transmux::mux_stage::MuxInput::Track(Box::new(track.spec.clone())),
                stage::Instant::ZERO,
            )
            .expect("announce");
    }
    let half = SAMPLES_PER_TRACK / 2;
    for index in 0..SAMPLES_PER_TRACK {
        if index == half {
            stage
                .feed(
                    transmux::mux_stage::MuxInput::TrackRemoved {
                        track: TrackId::new(REMOVED_TRACK),
                    },
                    stage::Instant::ZERO,
                )
                .expect("remove");
        }
        for track in &tracks {
            if track.spec.track_id.value() == REMOVED_TRACK && index >= half {
                continue;
            }
            stage
                .feed(
                    transmux::mux_stage::MuxInput::Sample {
                        track: track.spec.track_id,
                        sample: track.samples[index].clone(),
                    },
                    stage::Instant::ZERO,
                )
                .expect("sample");
        }
        collect(&mut stage);
    }
    stage.finish().expect("finish");
    collect(&mut stage);
    (bytes, half)
}

#[test]
fn samples_queued_for_a_removed_track_are_delivered_before_the_removal() {
    let (bytes, removed_samples) = ts_with_a_track_removed();
    let mut session = StreamingFileSession::new(
        StreamContainer::MpegTs,
        ProgramId::new(0),
        Looping::Once,
        false,
        limits(),
    );
    session
        .feed(FileInput::Bytes(&bytes), stage::Instant::ZERO)
        .expect("feed");
    session
        .feed(FileInput::Eof, stage::Instant::ZERO)
        .expect("eof");
    let mut announced: Vec<Vec<u32>> = Vec::new();
    let mut per_track: BTreeMap<u32, usize> = BTreeMap::new();
    let mut damage = 0usize;
    while let Some(event) = session.poll() {
        match event {
            SessionEvent::NewProgram { tracks, .. } => {
                announced.push(tracks.iter().map(|t| t.track_id.value()).collect());
            }
            SessionEvent::Sample { track_id, .. } => {
                assert!(
                    announced
                        .last()
                        .is_some_and(|set| set.contains(&track_id.value())),
                    "a sample of track {track_id:?} outside the announced set {announced:?}"
                );
                *per_track.entry(track_id.value()).or_default() += 1;
            }
            SessionEvent::Damage { .. } => damage += 1,
            _ => {}
        }
    }
    assert_eq!(
        per_track.get(&REMOVED_TRACK).copied().unwrap_or(0) + damage,
        removed_samples,
        "every sample of the removed track is delivered or reported: {per_track:?}"
    );
    assert_eq!(per_track.get(&1), Some(&SAMPLES_PER_TRACK));
    assert_eq!(per_track.get(&3), Some(&SAMPLES_PER_TRACK));
}

/// What a paced host run produced.
struct Played {
    samples: Vec<Emitted>,
    damage: usize,
    drained: bool,
    iterations: u32,
    busy_peak: u32,
    peak_queued: usize,
}

const HOST_BUDGET: u32 = 2_000_000;
const HOST_BUSY_LIMIT: u32 = 4;

/// Play `bytes` paced, the way a multimux route does: set the clock, act on
/// the demand, drain, and while the session waits move the clock to the
/// next due instant (or a millisecond when none is given). Virtual time, so
/// it ends when the file does or after `run_for` of media time.
fn play_host(
    bytes: &[u8],
    container: StreamContainer,
    looping: Looping,
    limits: FileStreamLimits,
    chunk: usize,
    run_for: Duration,
) -> Played {
    let by_range = matches!(container, StreamContainer::Mp4 | StreamContainer::Matroska);
    let mut session =
        StreamingFileSession::new(container, ProgramId::new(0), looping, true, limits);
    let mut played = Played {
        samples: Vec::new(),
        damage: 0,
        drained: false,
        iterations: 0,
        busy_peak: 0,
        peak_queued: 0,
    };
    let (mut at, mut now, mut busy) = (0usize, stage::Instant::ZERO, 0u32);
    let end = stage::Instant::after_epoch(run_for);
    while !session.drained() && now < end && played.iterations < HOST_BUDGET {
        played.iterations += 1;
        session.on_stage_now(now);
        let mut acted = false;
        match session.file_demand() {
            FileDemand::Bytes => {
                let stop = (at + chunk).min(bytes.len());
                let input = if at == stop {
                    FileInput::Eof
                } else {
                    FileInput::Bytes(&bytes[at..stop])
                };
                session.feed(input, now).expect("feed");
                at = stop;
                acted = true;
            }
            FileDemand::BytesAt { offset, len } => {
                let start = usize::try_from(offset).expect("offset").min(bytes.len());
                let stop = start.saturating_add(len).min(bytes.len());
                session
                    .feed(
                        FileInput::At {
                            offset,
                            bytes: bytes::Bytes::copy_from_slice(&bytes[start..stop]),
                        },
                        now,
                    )
                    .expect("range");
                acted = true;
            }
            FileDemand::Eof => {
                session.feed(FileInput::Eof, now).expect("eof");
                acted = true;
            }
            FileDemand::Rewind => {
                at = 0;
                if by_range {
                    session.rewound();
                } else {
                    let stop = chunk.min(bytes.len());
                    session
                        .feed(FileInput::Bytes(&bytes[..stop]), now)
                        .expect("rewind feed");
                    at = stop;
                }
                acted = true;
            }
            FileDemand::Wait => {}
            FileDemand::Done => break,
            _ => {}
        }
        let before = (played.samples.len(), played.damage);
        while let Some(event) = session.poll() {
            match event {
                SessionEvent::Damage { .. } => played.damage += 1,
                other => {
                    if let Some(item) = emitted(other) {
                        played.samples.push(item);
                    }
                }
            }
        }
        played.peak_queued = played.peak_queued.max(session.queued_sample_bytes());
        let released = (played.samples.len(), played.damage) != before;
        let moved = if !acted && !released && !session.drained() {
            let target = session.next_due().map_or(
                now.checked_add(Duration::from_millis(1)).expect("clock"),
                |due| due.max(now),
            );
            let moved = target > now;
            now = target;
            moved
        } else {
            true
        };
        busy = if acted || released || moved {
            0
        } else {
            busy + 1
        };
        played.busy_peak = played.busy_peak.max(busy);
        assert!(
            busy <= HOST_BUSY_LIMIT,
            "the host spins: {busy} iterations with nothing fed, released or waited ({} samples released)",
            played.samples.len()
        );
    }
    played.drained = session.drained();
    played
}

fn drain_cap(cap: usize) -> FileStreamLimits {
    limits().with_max_samples_per_drain(std::num::NonZeroUsize::new(cap).expect("cap"))
}

const LONG_RUN: Duration = Duration::from_secs(3_600);

fn assert_whole(played: &Played, expected: usize, what: &str) {
    assert!(
        played.drained,
        "{what}: stuck after {} samples ({} iterations)",
        played.samples.len(),
        played.iterations
    );
    assert_eq!(played.samples.len(), expected, "{what}: samples released");
}

#[test]
fn a_paced_file_plays_to_its_end_when_a_drain_holds_more_than_its_sample_cap() {
    let dir = test_fixtures::process::scratch_dir("paced-flv");
    let path = dir.path().join("av.flv");
    let big = test_harness::big_media::write_big_flv(
        &path,
        &test_fixtures::path("flv/av.flv"),
        2 * MIB as u64,
    );
    let bytes = std::fs::read(&path).expect("read");
    let expected: u64 = big.samples_per_track.iter().map(|(_, n)| n).sum();
    assert!(expected > 256 * 2, "the file must pass the default cap");
    let played = play_host(
        &bytes,
        StreamContainer::Flv,
        Looping::Once,
        limits(),
        bytes.len(),
        LONG_RUN,
    );
    assert_whole(
        &played,
        usize::try_from(expected).expect("count"),
        "big flv",
    );
}

/// The second pass continues each track's timeline: it starts after the
/// first one's last presentation time, and the step across the seam is no
/// larger than twice the widest step inside the first pass.
fn assert_continuous(samples: &[Emitted], per_pass: usize, what: &str) {
    let tracks: std::collections::BTreeSet<u32> = samples.iter().map(|s| s.track).collect();
    for track in tracks {
        let pts: Vec<i64> = samples
            .iter()
            .filter(|s| s.track == track)
            .map(|s| s.pts)
            .collect();
        let (first, second) = pts.split_at(pts.len() / 2);
        let mut sorted = first.to_vec();
        sorted.sort_unstable();
        let widest = sorted.windows(2).map(|p| p[1] - p[0]).max().unwrap_or(0);
        let last = *sorted.last().expect("a pass has samples");
        let next = *second.iter().min().expect("a second pass");
        assert!(
            next > last,
            "{what}: track {track} restarts at {next}, before {last}, at the loop point"
        );
        assert!(
            next - last <= widest * 2,
            "{what}: track {track} jumps {} at the loop point, widest step {widest} ({per_pass} samples a pass)",
            next - last
        );
    }
}

#[test]
fn every_container_plays_paced_past_the_cap_to_its_end_and_through_one_loop() {
    let cases: [(&str, StreamContainer); 5] = [
        ("ts/h264-aac.ts", StreamContainer::MpegTs),
        ("flv/av.flv", StreamContainer::Flv),
        ("mp4/progressive/av-prog.mp4", StreamContainer::Mp4),
        ("ps/ffmpeg-mpeg2video-mp2.ps", StreamContainer::MpegPs),
        ("mkv/h264-aac.mkv", StreamContainer::Matroska),
    ];
    const CAP: usize = 8;
    for (name, container) in cases {
        let bytes = test_fixtures::read(name);
        let total = u64::try_from(bytes.len()).expect("len");
        let configured = drain_cap(CAP)
            .with_mp4(
                transmux::mp4_demux::Mp4DemuxConfig::new(test_harness::isobmff_limits())
                    .with_total_len(Some(total)),
            )
            .with_matroska(
                transmux::matroska_demux::MatroskaDemuxConfig::for_profile(
                    broadcast_core::Profile::Headend,
                )
                .with_limits(test_harness::collect::matroska_limits())
                .with_total_len(Some(total)),
            );
        let once = play_host(
            &bytes,
            container,
            Looping::Once,
            configured.clone(),
            bytes.len(),
            LONG_RUN,
        );
        assert!(
            once.samples.len() > CAP * 4,
            "{name}: needs more than the cap"
        );
        assert!(once.drained, "{name}: stuck after {}", once.samples.len());
        let looped = play_host(
            &bytes,
            container,
            Looping::Passes(2),
            configured,
            bytes.len(),
            LONG_RUN,
        );
        assert_whole(&looped, once.samples.len() * 2, name);
        assert_continuous(&looped.samples, once.samples.len(), name);
        assert_eq!(looped.damage, 0, "{name}: damage on a real file");
    }
}

#[test]
fn a_paced_mpeg2_program_stream_with_a_low_bitrate_plays_past_the_default_cap() {
    let dir = test_fixtures::process::scratch_dir("paced-ps");
    let path = dir.path().join("mpeg2.ps");
    let big = test_harness::big_media::write_big_ps(
        &path,
        &test_fixtures::path("ps/ffmpeg-mpeg2video-mp2.ps"),
        2 * MIB as u64,
    );
    let bytes = std::fs::read(&path).expect("read");
    let expected: u64 = big.samples_per_track.iter().map(|(_, n)| n).sum();
    assert!(expected > 256 * 2);
    let played = play_host(
        &bytes,
        StreamContainer::MpegPs,
        Looping::Once,
        limits(),
        bytes.len(),
        LONG_RUN,
    );
    assert!(
        played.drained,
        "stuck after {} samples",
        played.samples.len()
    );
    assert!(played.samples.len() > 256 * 2);
}

#[test]
fn a_session_held_by_the_drain_cap_asks_to_be_polled_again_at_once() {
    let bytes = test_fixtures::read("ts/h264-aac.ts");
    let mut session = StreamingFileSession::new(
        StreamContainer::MpegTs,
        ProgramId::new(0),
        Looping::Once,
        true,
        drain_cap(4),
    );
    session
        .feed(FileInput::Bytes(&bytes), stage::Instant::ZERO)
        .expect("feed");
    session
        .feed(FileInput::Eof, stage::Instant::ZERO)
        .expect("eof");
    let count = |session: &mut StreamingFileSession| {
        let mut released = 0;
        while let Some(event) = session.poll() {
            released += usize::from(matches!(event, SessionEvent::Sample { .. }));
        }
        released
    };
    assert_eq!(count(&mut session), 1, "only the first sample is due at 0");
    let later = stage::Instant::from_millis(100_000);
    session.on_stage_now(later);
    assert_eq!(count(&mut session), 3, "one drain stops at the cap of 4");
    assert_eq!(
        session.next_due(),
        Some(later),
        "held by the cap, not by the clock: due now"
    );
    assert_eq!(count(&mut session), 4, "the next drain has a fresh budget");
}

fn one_sample_ts(duration: u32) -> Vec<u8> {
    let track = data_track(1, vec![timed_sample(1, 0, 0, duration)]);
    let mut stage = transmux::TsMuxStage::new(
        Some(transmux::DEFAULT_PSI_INTERVAL),
        u64::MAX,
        test_harness::limits::ts_max_pcr_fill(),
    );
    let mut bytes = Vec::new();
    stage
        .feed(
            transmux::mux_stage::MuxInput::Track(Box::new(track.spec.clone())),
            stage::Instant::ZERO,
        )
        .expect("announce");
    stage
        .feed(
            transmux::mux_stage::MuxInput::Sample {
                track: track.spec.track_id,
                sample: track.samples[0].clone(),
            },
            stage::Instant::ZERO,
        )
        .expect("sample");
    stage.finish().expect("finish");
    while let Some(output) = stage.poll() {
        if let transmux::mux_stage::MuxOutput::Bytes(chunk) = output {
            bytes.extend_from_slice(&chunk);
        }
    }
    bytes
}

#[test]
fn a_looped_file_of_one_sample_without_a_duration_ends_its_loop_with_damage() {
    let bytes = one_sample_ts(3_600);
    let played = play_host(
        &bytes,
        StreamContainer::MpegTs,
        Looping::Forever,
        limits(),
        bytes.len(),
        Duration::from_secs(60),
    );
    assert!(played.drained, "the loop must end, not run on");
    assert_eq!(played.samples.len(), 1, "one pass of one sample");
    assert_eq!(played.damage, 1, "the end of the loop is reported once");
}

#[test]
fn a_looped_file_of_one_frame_takes_the_time_of_that_frame_per_pass() {
    let bytes = test_fixtures::read("mp4/one-frame.mp4");
    let total = u64::try_from(bytes.len()).expect("len");
    let configured = limits().with_mp4(
        transmux::mp4_demux::Mp4DemuxConfig::new(test_harness::isobmff_limits())
            .with_total_len(Some(total)),
    );
    const RUN_SECS: u64 = 20;
    let played = play_host(
        &bytes,
        StreamContainer::Mp4,
        Looping::Forever,
        configured,
        bytes.len(),
        Duration::from_secs(RUN_SECS),
    );
    let per_second = 90_000 / 3_600;
    let video = played.samples.len();
    let expected = usize::try_from(RUN_SECS).expect("secs") * per_second;
    assert!(
        video <= expected + per_second && video + per_second >= expected,
        "one frame of 40 ms per pass: {video} passes in {RUN_SECS} s, expected about {expected}"
    );
    assert!(
        played.peak_queued < MIB,
        "memory stays flat: {}",
        played.peak_queued
    );
    assert_eq!(played.damage, 0);
}
