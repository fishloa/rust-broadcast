//! Issue #5105: opt-in source-PID preservation (`PidPolicy::Preserve`) and
//! declared-but-idle components carried into the PMT.
//!
//! Real captures (private tier, loaded through `test_fixtures`):
//! - `ts/live-channels/arte-8-mb.ts`: video 0x140; E-AC-3 0x14A..0x14D; DVB
//!   subtitles 0x154, 0x155, 0x156; section data 0x172 (stream_type 0x05) and
//!   0x173 (0x0B) declared in the PMT with no packets at all.
//! - `ts/live-channels/tf-1-8-mb.ts`: video 0x78; E-AC-3 0x82..0x84; DVB
//!   subtitles 0x96, 0x97.

use std::collections::{BTreeMap, BTreeSet};

use broadcast_core::damage::DamageKind;
use broadcast_core::ids::TrackId;
use broadcast_core::stage::{Instant, Stage};
use broadcast_core::timescale::{Rounding, Timescale, rescale_i64};
use dvb_si::tables::pmt::StreamType;
use mpeg_ts::pid::Pid;
use transmux::mux_stage::{MuxInput, MuxOutput};
use transmux::pipeline::{CodecConfig, DataCarriage, DataIdentity, Sample, TrackSpec};
use transmux::ts_demux::{DemuxEvent, StreamingTsDemux};
use transmux::{DeclaredComponent, PidPolicy, StreamingTsHlsSegmenter, TsMuxStage};

const ARTE: &str = "ts/live-channels/arte-8-mb.ts";
const TF1: &str = "ts/live-channels/tf-1-8-mb.ts";
const WHO: &str = "ts_pid_preserve";

const ARTE_VIDEO_PID: u16 = 0x140;
const ARTE_AUDIO_PIDS: [u16; 4] = [0x14A, 0x14B, 0x14C, 0x14D];
const ARTE_SUBTITLE_PIDS: [u16; 3] = [0x154, 0x155, 0x156];
const ARTE_IDLE_PIDS: [u16; 2] = [0x172, 0x173];

const TF1_VIDEO_PID: u16 = 0x78;
const TF1_AUDIO_PIDS: [u16; 3] = [0x82, 0x83, 0x84];
const TF1_SUBTITLE_PIDS: [u16; 2] = [0x96, 0x97];

const TS_PACKET: usize = 188;
const PMT_PID: u16 = 0x1000;
const TS_CHUNK: usize = 1 << 16;
const DTS_UNIT: u32 = 1;
const SEGMENT_TARGET_SECS: u64 = 2;

fn load(rel: &str) -> Vec<u8> {
    test_fixtures::require_bytes(rel, WHO)
        .unwrap_or_else(|| panic!("{rel} must be committed in the private tier"))
}

fn source_pids(capture: &str) -> BTreeSet<u16> {
    let mut set = BTreeSet::new();
    match capture {
        ARTE => {
            set.insert(ARTE_VIDEO_PID);
            set.extend(ARTE_AUDIO_PIDS);
            set.extend(ARTE_SUBTITLE_PIDS);
        }
        TF1 => {
            set.insert(TF1_VIDEO_PID);
            set.extend(TF1_AUDIO_PIDS);
            set.extend(TF1_SUBTITLE_PIDS);
        }
        _ => panic!("unknown capture {capture}"),
    }
    set
}

struct Source {
    specs: Vec<TrackSpec>,
    declared: Vec<DeclaredComponent>,
    samples: Vec<(TrackId, Sample)>,
    /// Source sample counts per PID.
    counts: BTreeMap<u16, usize>,
}

fn demux_source(bytes: &[u8], keep: &BTreeSet<u16>) -> Source {
    let mut demux = StreamingTsDemux::new(test_harness::collect::ts_limits());
    let mut source = Source {
        specs: Vec::new(),
        declared: Vec::new(),
        samples: Vec::new(),
        counts: BTreeMap::new(),
    };
    let mut seen = BTreeSet::new();
    let mut pid_of_track: BTreeMap<u32, u16> = BTreeMap::new();
    let drain = |demux: &mut StreamingTsDemux,
                 source: &mut Source,
                 seen: &mut BTreeSet<u32>,
                 pid_of_track: &mut BTreeMap<u32, u16>| {
        while let Some(event) = demux.poll_event() {
            match event {
                DemuxEvent::TrackAdded(spec) => {
                    if let Some(pid) = spec.source_pid {
                        pid_of_track.insert(spec.track_id.value(), pid.value());
                        if keep.contains(&pid.value()) && seen.insert(spec.track_id.value()) {
                            source.specs.push(spec);
                        }
                    }
                }
                DemuxEvent::Sample {
                    track_id, sample, ..
                } if specs_has(&source.specs, track_id) => {
                    if let Some(&pid) = pid_of_track.get(&track_id.value()) {
                        *source.counts.entry(pid).or_default() += 1;
                    }
                    source.samples.push((track_id, sample));
                }
                DemuxEvent::ProgramDeclared { components, .. } => {
                    source.declared = components;
                }
                _ => {}
            }
        }
    };
    for chunk in bytes.chunks(TS_CHUNK) {
        demux.feed(chunk).expect("valid timing");
        drain(&mut demux, &mut source, &mut seen, &mut pid_of_track);
    }
    demux.finish().expect("valid timing");
    drain(&mut demux, &mut source, &mut seen, &mut pid_of_track);
    source
}

fn specs_has(specs: &[TrackSpec], track_id: TrackId) -> bool {
    specs.iter().any(|s| s.track_id == track_id)
}

struct ReadBack {
    /// Output sample count per output PID.
    samples_by_pid: BTreeMap<u16, usize>,
    /// Every output sample's PTS per output PID, in arrival order.
    pts_by_pid: BTreeMap<u16, Vec<i64>>,
    /// The last PMT's declared components, as the demuxer applied them.
    declared: Vec<DeclaredComponent>,
}

fn read_back(ts: &[u8]) -> ReadBack {
    let mut demux = StreamingTsDemux::new(test_harness::collect::ts_limits());
    let mut out = ReadBack {
        samples_by_pid: BTreeMap::new(),
        pts_by_pid: BTreeMap::new(),
        declared: Vec::new(),
    };
    let mut pid_of_track: BTreeMap<u32, u16> = BTreeMap::new();
    let drain = |demux: &mut StreamingTsDemux,
                 out: &mut ReadBack,
                 pid_of_track: &mut BTreeMap<u32, u16>| {
        while let Some(event) = demux.poll_event() {
            match event {
                DemuxEvent::TrackAdded(spec) => {
                    let pid = spec.source_pid.expect("TS demux sets source_pid").value();
                    pid_of_track.insert(spec.track_id.value(), pid);
                }
                DemuxEvent::Sample {
                    track_id, sample, ..
                } => {
                    if let Some(&pid) = pid_of_track.get(&track_id.value()) {
                        *out.samples_by_pid.entry(pid).or_default() += 1;
                        if let Some(pts) = sample.timing.and_then(|t| t.pts()) {
                            out.pts_by_pid.entry(pid).or_default().push(pts);
                        }
                    }
                }
                DemuxEvent::ProgramDeclared { components, .. } => {
                    out.declared = components;
                }
                _ => {}
            }
        }
    };
    for chunk in ts.chunks(TS_CHUNK) {
        demux.feed(chunk).expect("valid timing");
        drain(&mut demux, &mut out, &mut pid_of_track);
    }
    demux.finish().expect("valid timing");
    drain(&mut demux, &mut out, &mut pid_of_track);
    out
}

/// Every PMT section's `version_number` read straight from the packets on
/// [`PMT_PID`], so the witness does not depend on the demuxer's tracking.
fn pmt_versions(ts: &[u8]) -> Vec<u8> {
    let mut versions = Vec::new();
    let mut assembly: Vec<u8> = Vec::new();
    let mut expected_len: Option<usize> = None;
    for packet in ts.chunks_exact(TS_PACKET) {
        let pid = (u16::from(packet[1] & 0x1F) << 8) | u16::from(packet[2]);
        if pid != PMT_PID {
            continue;
        }
        let afc = (packet[3] >> 4) & 0x03;
        if afc & 0x01 == 0 {
            continue;
        }
        let payload_offset = if afc & 0x02 != 0 {
            4 + 1 + usize::from(packet[4])
        } else {
            4
        };
        let pusi = packet[1] & 0x40 != 0;
        let payload = &packet[payload_offset.min(TS_PACKET)..];
        if pusi {
            let pointer = usize::from(payload[0]);
            assembly.clear();
            expected_len = None;
            let section_start = payload[1 + pointer..].to_vec();
            assembly.extend_from_slice(&section_start);
        } else {
            assembly.extend_from_slice(payload);
        }
        if expected_len.is_none() && assembly.len() >= 3 {
            let section_length =
                ((usize::from(assembly[1] & 0x0F)) << 8) | usize::from(assembly[2]);
            expected_len = Some(3 + section_length);
        }
        if let Some(len) = expected_len
            && assembly.len() >= len
        {
            versions.push((assembly[5] >> 1) & 0x1F);
            assembly.clear();
            expected_len = None;
        }
    }
    versions
}

fn run_segmenter(bytes: &[u8], source: &Source, policy: PidPolicy) -> Vec<u8> {
    run_segmenter_at(
        bytes,
        source,
        policy,
        core::time::Duration::from_secs(SEGMENT_TARGET_SECS),
    )
    .0
}

fn run_segmenter_at(
    bytes: &[u8],
    source: &Source,
    policy: PidPolicy,
    target: core::time::Duration,
) -> (Vec<u8>, usize) {
    let mut seg = StreamingTsHlsSegmenter::new(
        source.specs.clone(),
        target,
        usize::MAX,
        test_harness::pending_limits(),
        test_harness::limits::ts_hls_timings(),
    )
    .expect("segmenter")
    .with_pid_policy(policy)
    .with_declared_components(source.declared.clone());
    let mut first_dts = BTreeMap::new();
    for (track, sample) in &source.samples {
        if let Some(dts) = sample.timing.and_then(|t| t.dts()) {
            first_dts.entry(*track).or_insert(dts);
        }
    }
    let clock = Timescale::try_new(90_000).expect("timescale");
    let anchor = source.specs.iter().find(|s| s.config.is_video());
    if let Some(anchor) = anchor
        && let Some(&anchor_first) = first_dts.get(&anchor.track_id)
    {
        let anchor_first = rescale_i64(anchor_first, anchor.timescale, clock, Rounding::Floor);
        for spec in &source.specs {
            if let Some(&first) = first_dts.get(&spec.track_id) {
                let first = rescale_i64(first, spec.timescale, clock, Rounding::Floor);
                let delta = first.saturating_sub(anchor_first);
                if delta > 0 {
                    let base = rescale_i64(delta, clock, spec.timescale, Rounding::Floor);
                    seg.set_start_decode_time(spec.track_id, u64::try_from(base).unwrap_or(0))
                        .expect("start");
                }
            }
        }
    }
    for (track, sample) in &source.samples {
        Stage::feed(
            &mut seg,
            MuxInput::Sample {
                track: *track,
                sample: sample.clone(),
            },
            Instant::ZERO,
        )
        .expect("feed sample");
    }
    Stage::finish(&mut seg).expect("finish");
    let mut out = Vec::new();
    let mut segments = 0usize;
    while let Some(item) = Stage::poll(&mut seg) {
        if let MuxOutput::Segment(segment) = item {
            segments += 1;
            out.extend_from_slice(&segment.bytes);
        }
    }
    let _ = bytes;
    (out, segments)
}

fn assert_output_set(capture: &str, read: &ReadBack, sources: &BTreeSet<u16>) {
    let output: BTreeSet<u16> = read
        .samples_by_pid
        .keys()
        .copied()
        .filter(|pid| *pid != PMT_PID)
        .collect();
    assert_eq!(
        &output, sources,
        "{capture}: output elementary PIDs must equal the source set"
    );
}

#[test]
fn preserve_keeps_every_source_pid_arte() {
    let bytes = load(ARTE);
    let sources = source_pids(ARTE);
    let source = demux_source(&bytes, &sources);
    let out = run_segmenter(&bytes, &source, PidPolicy::Preserve);
    let read = read_back(&out);
    assert_output_set(ARTE, &read, &sources);
    for pid in ARTE_SUBTITLE_PIDS {
        assert!(
            read.samples_by_pid.contains_key(&pid),
            "subtitle PID {pid:#x} must come back as itself"
        );
    }
}

#[test]
fn preserve_keeps_every_source_pid_tf1() {
    let bytes = load(TF1);
    let sources = source_pids(TF1);
    let source = demux_source(&bytes, &sources);
    let out = run_segmenter(&bytes, &source, PidPolicy::Preserve);
    let read = read_back(&out);
    assert_output_set(TF1, &read, &sources);
    for pid in TF1_SUBTITLE_PIDS {
        assert!(
            read.samples_by_pid.contains_key(&pid),
            "subtitle PID {pid:#x} must come back as itself"
        );
    }
}

#[test]
fn subtitle_pid_mapping_is_the_identity() {
    for (capture, subtitle_pids) in [
        (ARTE, &ARTE_SUBTITLE_PIDS[..]),
        (TF1, &TF1_SUBTITLE_PIDS[..]),
    ] {
        let bytes = load(capture);
        let sources = source_pids(capture);
        let source = demux_source(&bytes, &sources);
        let out = run_segmenter(&bytes, &source, PidPolicy::Preserve);
        let read = read_back(&out);
        for &pid in subtitle_pids {
            assert_eq!(
                read.samples_by_pid.get(&pid).copied(),
                source.counts.get(&pid).copied(),
                "{capture}: subtitle PID {pid:#x} must map to itself (sample count)"
            );
        }
    }
}

#[test]
fn allocate_still_numbers_from_es_pid_base() {
    let bytes = load(ARTE);
    let sources = source_pids(ARTE);
    let source = demux_source(&bytes, &sources);
    let out = run_segmenter(&bytes, &source, PidPolicy::Allocate);
    let read = read_back(&out);
    let allocated: BTreeSet<u16> = read
        .samples_by_pid
        .keys()
        .copied()
        .filter(|pid| *pid != PMT_PID)
        .collect();
    assert!(
        allocated.contains(&0x0100),
        "Allocate numbers from ES_PID_BASE: {allocated:?}"
    );
    let mut sorted: Vec<u16> = allocated.into_iter().collect();
    sorted.sort_unstable();
    for (expected, pid) in (0x0100u16..).zip(sorted.iter()) {
        assert_eq!(
            *pid, expected,
            "Allocate gives consecutive PIDs from 0x0100: {sorted:?}"
        );
    }
}

fn video_spec(capture: &str) -> TrackSpec {
    let bytes = load(capture);
    let sources = source_pids(capture);
    let source = demux_source(&bytes, &sources);
    let video_pid = if capture == ARTE {
        ARTE_VIDEO_PID
    } else {
        TF1_VIDEO_PID
    };
    source
        .specs
        .into_iter()
        .find(|s| s.source_pid.map(Pid::value) == Some(video_pid))
        .expect("video track")
}

fn mux_with_specs(
    specs: Vec<TrackSpec>,
    policy: PidPolicy,
    declared: Vec<DeclaredComponent>,
) -> (Vec<u8>, Vec<broadcast_core::damage::Damage>) {
    let mut stage = TsMuxStage::new(
        Some(transmux::DEFAULT_PSI_INTERVAL),
        u64::MAX,
        test_harness::limits::ts_max_pcr_fill(),
    )
    .with_pid_policy(policy)
    .with_declared_components(declared);
    for spec in specs {
        Stage::feed(&mut stage, MuxInput::Track(Box::new(spec)), Instant::ZERO).expect("announce");
    }
    let _ = Stage::finish(&mut stage);
    let mut bytes = Vec::new();
    while let Some(item) = Stage::poll(&mut stage) {
        if let MuxOutput::Bytes(chunk) = item {
            bytes.extend_from_slice(&chunk);
        }
    }
    let mut damages = Vec::new();
    while let Some(damage) = stage.take_damage() {
        damages.push(damage);
    }
    (bytes, damages)
}

#[test]
fn unusable_source_pid_is_reported_not_hidden() {
    let video = video_spec(ARTE);
    let mut colliding = video.clone();
    colliding.track_id = TrackId::new(98);
    let mut pmt_named = video.clone();
    pmt_named.track_id = TrackId::new(99);
    pmt_named.source_pid = Some(Pid::from_const(PMT_PID));

    let (bytes, damages) = mux_with_specs(
        vec![video, colliding, pmt_named],
        PidPolicy::Preserve,
        Vec::new(),
    );
    let reported: BTreeSet<u32> = damages
        .iter()
        .filter_map(|d| d.location().track().map(TrackId::value))
        .collect();
    assert!(
        reported.contains(&98),
        "colliding source_pid must be reported: {damages:?}"
    );
    assert!(
        reported.contains(&99),
        "PMT-named source_pid must be reported: {damages:?}"
    );
    let fallbacks = damages
        .iter()
        .filter(|d| d.kind() == DamageKind::MetadataSkipped)
        .count();
    assert_eq!(fallbacks, 2, "two fallback reports: {damages:?}");

    // Both tracks were given an allocated PID instead of the unusable source
    // PIDs (the mux did not refuse input): the PMT lists 0x140 once and the
    // two fallbacks at allocated values, never 0x1000 or another 0x140.
    let read = read_back(&bytes);
    let listed: BTreeSet<u16> = read
        .declared
        .iter()
        .map(|c| c.elementary_pid().value())
        .collect();
    assert!(
        listed.contains(&ARTE_VIDEO_PID),
        "first track keeps its source PID {ARTE_VIDEO_PID:#x}: {listed:?}"
    );
    assert!(
        !listed.contains(&PMT_PID),
        "the PMT PID must never be used as an elementary PID: {listed:?}"
    );
    let others: Vec<u16> = listed
        .iter()
        .copied()
        .filter(|pid| *pid != ARTE_VIDEO_PID)
        .collect();
    assert_eq!(
        others.len(),
        2,
        "two tracks allocated fresh PIDs: {listed:?}"
    );
    for pid in others {
        assert!(
            pid >= 0x0100,
            "allocated PID {pid:#x} comes from ES_PID_BASE"
        );
    }
}

#[test]
fn declared_but_idle_component_survives_in_pmt_arte() {
    let bytes = load(ARTE);
    let sources = source_pids(ARTE);
    let source = demux_source(&bytes, &sources);
    let idle: Vec<u16> = source
        .declared
        .iter()
        .map(|c| c.elementary_pid().value())
        .filter(|pid| !sources.contains(pid))
        .collect();
    assert!(
        idle.contains(&0x172) && idle.contains(&0x173),
        "arte declares 0x172/0x173 idle, got {idle:?}"
    );

    let out = run_segmenter(&bytes, &source, PidPolicy::Preserve);
    let read = read_back(&out);
    for &pid in &ARTE_IDLE_PIDS {
        let source_component = source
            .declared
            .iter()
            .find(|c| c.elementary_pid().value() == pid)
            .expect("source component");
        let out_component = read
            .declared
            .iter()
            .find(|c| c.elementary_pid().value() == pid)
            .unwrap_or_else(|| panic!("idle PID {pid:#x} must survive in the PMT"));
        assert_eq!(
            out_component.stream_type(),
            source_component.stream_type(),
            "stream_type preserved for {pid:#x}"
        );
        assert_eq!(
            out_component.es_info_descriptors(),
            source_component.es_info_descriptors(),
            "ES_info descriptor loop verbatim for {pid:#x}"
        );
    }
    // The source's subtitling entries survive on the output PMT.
    let out_subtitles: BTreeSet<u16> = read
        .declared
        .iter()
        .filter(|c| !c.subtitling().is_empty())
        .map(|c| c.elementary_pid().value())
        .collect();
    for pid in ARTE_SUBTITLE_PIDS {
        assert!(
            out_subtitles.contains(&pid),
            "subtitle service {pid:#x} listed with its subtitling descriptor"
        );
    }
    let idle_component = read
        .declared
        .iter()
        .find(|c| c.elementary_pid().value() == 0x172)
        .expect("idle 0x172 component");
    assert_eq!(
        idle_component.stream_type(),
        StreamType::from_u8(0x05),
        "0x172 is stream_type 0x05"
    );
}

#[test]
fn declared_component_is_ignored_under_allocate() {
    let bytes = load(ARTE);
    let sources = source_pids(ARTE);
    let source = demux_source(&bytes, &sources);
    let out = run_segmenter(&bytes, &source, PidPolicy::Allocate);
    let read = read_back(&out);
    let declared_out: BTreeSet<u16> = read
        .declared
        .iter()
        .map(|c| c.elementary_pid().value())
        .collect();
    for pid in ARTE_IDLE_PIDS {
        assert!(
            !declared_out.contains(&pid),
            "Allocate ignores the declared list, so {pid:#x} must not appear"
        );
    }
}

#[test]
fn announcing_a_declared_pid_later_does_not_bump_pmt_version() {
    let bytes = load(ARTE);
    let sources = source_pids(ARTE);
    let source = demux_source(&bytes, &sources);
    let idle_pid = Pid::from_const(ARTE_IDLE_PIDS[0]);
    let component = source
        .declared
        .iter()
        .find(|c| c.elementary_pid() == idle_pid)
        .cloned()
        .expect("0x172 declared");
    let video = source
        .specs
        .iter()
        .find(|s| s.source_pid.map(Pid::value) == Some(ARTE_VIDEO_PID))
        .cloned()
        .expect("video track");

    let mut stage = TsMuxStage::new(
        Some(transmux::DEFAULT_PSI_INTERVAL),
        u64::MAX,
        test_harness::limits::ts_max_pcr_fill(),
    )
    .with_pid_policy(PidPolicy::Preserve)
    .with_declared_components(source.declared.clone());
    Stage::feed(&mut stage, MuxInput::Track(Box::new(video)), Instant::ZERO).expect("announce");
    Stage::finish(&mut stage).expect("first PMT");
    let mut bytes_before = Vec::new();
    while let Some(item) = Stage::poll(&mut stage) {
        if let MuxOutput::Bytes(chunk) = item {
            bytes_before.extend_from_slice(&chunk);
        }
    }
    let versions_before = pmt_versions(&bytes_before);
    assert!(!versions_before.is_empty(), "the first PMT must be written");
    let last_before = *versions_before.last().expect("a PMT version");

    let idle_spec = TrackSpec::new(
        TrackId::new(50),
        test_harness::values::timescale(DTS_UNIT),
        CodecConfig::Data {
            identity: DataIdentity::Ts {
                stream_type: component.stream_type().to_u8(),
                descriptors: component.es_info_descriptors().to_vec(),
                carriage: DataCarriage::Sections,
            },
        },
    )
    .with_source(idle_pid, component.es_info_descriptors().to_vec());
    Stage::feed(
        &mut stage,
        MuxInput::Track(Box::new(idle_spec)),
        Instant::ZERO,
    )
    .expect("announce idle track");
    let _ = Stage::finish(&mut stage);
    let mut bytes_after = Vec::new();
    while let Some(item) = Stage::poll(&mut stage) {
        if let MuxOutput::Bytes(chunk) = item {
            bytes_after.extend_from_slice(&chunk);
        }
    }
    let versions_after = pmt_versions(&bytes_after);
    for version in &versions_after {
        assert_eq!(
            *version, last_before,
            "announcing the declared PID must not bump the PMT version"
        );
    }
}

#[test]
fn live_subtitle_pts_keep_their_distance_to_video_in_one_ts_hls_segment() {
    let segments = subtitles_keep_their_distance_to_video(core::time::Duration::from_secs(30));
    assert_eq!(segments, 1, "all subtitles share one segment");
}

#[test]
fn live_subtitle_pts_keep_their_distance_to_video_across_ts_hls_segments() {
    let segments = subtitles_keep_their_distance_to_video(core::time::Duration::from_secs(1));
    assert!(
        segments > 2,
        "the subtitles are spread over {segments} segments"
    );
}

fn subtitles_keep_their_distance_to_video(target: core::time::Duration) -> usize {
    let bytes = load(ARTE);
    let sources = source_pids(ARTE);
    let source = demux_source(&bytes, &sources);
    let pid_of = |track: TrackId| -> Option<u16> {
        source
            .specs
            .iter()
            .find(|spec| spec.track_id == track)
            .and_then(|spec| spec.source_pid)
            .map(Pid::value)
    };
    let source_first_video = source
        .samples
        .iter()
        .find(|(track, _)| pid_of(*track) == Some(ARTE_VIDEO_PID))
        .and_then(|(_, sample)| sample.timing.and_then(|t| t.pts()))
        .expect("source video PTS");
    let source_subtitles: BTreeMap<u16, Vec<i64>> = ARTE_SUBTITLE_PIDS
        .iter()
        .map(|&pid| {
            let pts = source
                .samples
                .iter()
                .filter(|(track, _)| pid_of(*track) == Some(pid))
                .filter_map(|(_, sample)| sample.timing.and_then(|t| t.pts()))
                .collect();
            (pid, pts)
        })
        .collect();
    let (out, segments) = run_segmenter_at(&bytes, &source, PidPolicy::Preserve, target);
    let read = read_back(&out);
    let out_first_video = *read
        .pts_by_pid
        .get(&ARTE_VIDEO_PID)
        .and_then(|pts| pts.first())
        .expect("output video PTS");
    let mut total = 0usize;
    for (&pid, wanted) in &source_subtitles {
        let got = read
            .pts_by_pid
            .get(&pid)
            .unwrap_or_else(|| panic!("subtitle PID {pid:#x}"));
        assert_eq!(got.len(), wanted.len(), "subtitle PID {pid:#x} count");
        total += got.len();
        for (i, (source_pts, out_pts)) in wanted.iter().zip(got).enumerate() {
            assert_eq!(
                out_pts - out_first_video,
                source_pts - source_first_video,
                "subtitle PID {pid:#x} sample {i}: distance to the first video PTS"
            );
        }
    }
    assert!(total >= 2, "at least two subtitles");
    assert!(
        source_subtitles[&ARTE_SUBTITLE_PIDS[0]].len() >= 2,
        "one subtitle track has at least two timed samples in the segment"
    );
    segments
}
