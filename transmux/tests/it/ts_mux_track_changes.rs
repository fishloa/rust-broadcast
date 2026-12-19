//! A track set that changes mid-stream (a track removed, another announced):
//! every surviving track keeps its PID and `stream_id` for its whole life, a
//! retired PID is never handed to another stream, the changed PMT is signalled
//! before any packet that depends on it whatever the repetition interval, and
//! each PID's continuity counter stays unbroken (ISO/IEC 13818-1 §2.4.3.3,
//! §2.4.4.9; `private/specs-verified/mpeg/iso/13818-1`).

use crate::ts_psi::{parse_pmt, payload_offset, pes_packets, pid_of, pusi_of};
use broadcast_core::ids::TrackId;
use broadcast_core::stage::{Instant, Stage};
use core::time::Duration;
use test_fixtures::process::output_bounded;
use transmux::mux_stage::{MuxInput, MuxOutput};
use transmux::{DEFAULT_PSI_INTERVAL, Sample, TrackSpec, TsMuxStage};

/// Hard deadline for one `tsanalyze` / `ffprobe` oracle run.
const TOOL_DEADLINE: Duration = Duration::from_secs(60);
const PMT_PID: u16 = 0x1000;
const VIDEO: u32 = 1;
const AUDIO_ONE: u32 = 101;
const AUDIO_TWO: u32 = 102;
const AUDIO_THREE: u32 = 103;
const FIRST_ES_PID: u16 = 0x100;

struct Scenario {
    bytes: Vec<u8>,
    audio_one: usize,
    audio_two: usize,
    audio_three: usize,
}

fn audio_clone(spec: &TrackSpec, id: u32) -> TrackSpec {
    let mut clone = spec.clone();
    clone.track_id = TrackId::new(id);
    clone
}

fn feed(stage: &mut TsMuxStage, input: MuxInput) {
    Stage::feed(stage, input, Instant::ZERO).expect("feed");
}

fn sample_input(track: u32, sample: &Sample) -> MuxInput {
    MuxInput::Sample {
        track: TrackId::new(track),
        sample: sample.clone(),
    }
}

fn run(psi_interval: Option<Duration>) -> Scenario {
    let source = test_fixtures::read("ts/h264-aac.ts");
    let media = test_harness::collect::media_from_ts(source.as_slice()).expect("demux");
    let video = media
        .tracks
        .iter()
        .find(|t| matches!(t.spec.config, transmux::CodecConfig::Avc { .. }))
        .expect("video track");
    let audio = media
        .tracks
        .iter()
        .find(|t| matches!(t.spec.config, transmux::CodecConfig::Aac { .. }))
        .expect("audio track");
    let mut video_spec = video.spec.clone();
    video_spec.track_id = TrackId::new(VIDEO);

    let mut items: Vec<(i128, bool, &Sample)> = Vec::new();
    for (tracks_samples, is_audio) in [(&video.samples, false), (&audio.samples, true)] {
        let scale = i128::from(if is_audio {
            audio.spec.timescale.get()
        } else {
            video.spec.timescale.get()
        });
        for sample in tracks_samples {
            let dts = i128::from(sample.timing.and_then(|t| t.dts()).unwrap_or(0)) * 90_000 / scale;
            items.push((dts, is_audio, sample));
        }
    }
    items.sort_by_key(|(dts, is_audio, _)| (*dts, *is_audio));

    let mut stage = TsMuxStage::new(
        psi_interval,
        u64::MAX,
        test_harness::limits::ts_max_pcr_fill(),
    );
    feed(&mut stage, MuxInput::Track(Box::new(video_spec)));
    feed(
        &mut stage,
        MuxInput::Track(Box::new(audio_clone(&audio.spec, AUDIO_ONE))),
    );
    feed(
        &mut stage,
        MuxInput::Track(Box::new(audio_clone(&audio.spec, AUDIO_TWO))),
    );

    let removal_at = items.len() / 3;
    let addition_at = 2 * items.len() / 3;
    let mut scenario = Scenario {
        bytes: Vec::new(),
        audio_one: 0,
        audio_two: 0,
        audio_three: 0,
    };
    for (position, (_, is_audio, sample)) in items.iter().enumerate() {
        if position == removal_at {
            feed(
                &mut stage,
                MuxInput::TrackRemoved {
                    track: TrackId::new(AUDIO_ONE),
                },
            );
        }
        if position == addition_at {
            feed(
                &mut stage,
                MuxInput::Track(Box::new(audio_clone(&audio.spec, AUDIO_THREE))),
            );
        }
        if !is_audio {
            feed(&mut stage, sample_input(VIDEO, sample));
            continue;
        }
        if position < removal_at {
            feed(&mut stage, sample_input(AUDIO_ONE, sample));
            scenario.audio_one += 1;
        }
        feed(&mut stage, sample_input(AUDIO_TWO, sample));
        scenario.audio_two += 1;
        if position >= addition_at {
            feed(&mut stage, sample_input(AUDIO_THREE, sample));
            scenario.audio_three += 1;
        }
    }
    Stage::finish(&mut stage).expect("finish");
    while let Some(output) = Stage::poll(&mut stage) {
        if let MuxOutput::Bytes(chunk) = output {
            scenario.bytes.extend_from_slice(&chunk);
        }
    }
    scenario
}

fn pmt_sections(ts: &[u8]) -> Vec<(usize, Vec<u8>)> {
    ts.chunks_exact(188)
        .enumerate()
        .filter(|(_, p)| pid_of(p) == PMT_PID && pusi_of(p))
        .filter_map(|(at, p)| {
            let payload = &p[payload_offset(p)..];
            let section = payload.get(1 + usize::from(payload[0])..)?;
            let len = (usize::from(section[1] & 0x0F) << 8) | usize::from(section[2]);
            section.get(..3 + len).map(|s| (at, s.to_vec()))
        })
        .collect()
}

fn pmt_version(section: &[u8]) -> u8 {
    (section[5] >> 1) & 0x1F
}

fn pmt_pids(section: &[u8]) -> Vec<u16> {
    parse_pmt(section).into_iter().map(|(_, pid)| pid).collect()
}

fn assert_continuity(ts: &[u8]) {
    let mut last: std::collections::HashMap<u16, u8> = std::collections::HashMap::new();
    for packet in ts.chunks_exact(188) {
        let pid = pid_of(packet);
        let counter = packet[3] & 0x0F;
        let has_payload = packet[3] & 0x10 != 0;
        let discontinuous = packet[3] & 0x20 != 0 && packet[4] > 0 && packet[5] & 0x80 != 0;
        if let Some(&previous) = last.get(&pid)
            && !discontinuous
        {
            let expected = if has_payload {
                (previous + 1) & 0x0F
            } else {
                previous
            };
            assert_eq!(counter, expected, "continuity break on PID {pid:#x}");
        }
        last.insert(pid, counter);
    }
}

fn assert_stable_ids(scenario: &Scenario) {
    let ts = &scenario.bytes;
    assert_eq!(ts.len() % 188, 0);
    let pmts = pmt_sections(ts);
    let first = &pmts.first().expect("a PMT").1;
    assert_eq!(
        pmt_pids(first),
        vec![FIRST_ES_PID, FIRST_ES_PID + 1, FIRST_ES_PID + 2]
    );
    let last = &pmts.last().expect("a PMT").1;
    assert_eq!(
        pmt_pids(last),
        vec![FIRST_ES_PID, FIRST_ES_PID + 2, FIRST_ES_PID + 3],
        "video and the second audio keep their PIDs, the new audio gets a fresh one"
    );
    assert!(pmt_version(last) > pmt_version(first));

    let count = |pid: u16| pes_packets(ts, pid).len();
    assert_eq!(count(FIRST_ES_PID + 1), scenario.audio_one);
    assert_eq!(count(FIRST_ES_PID + 2), scenario.audio_two);
    assert_eq!(count(FIRST_ES_PID + 3), scenario.audio_three);
    let stream_id = |pid: u16| pes_packets(ts, pid)[0][3];
    let all_stream_ids = |pid: u16| {
        pes_packets(ts, pid)
            .iter()
            .map(|pes| pes[3])
            .collect::<std::collections::BTreeSet<u8>>()
    };
    assert_eq!(
        all_stream_ids(FIRST_ES_PID + 1),
        [stream_id(FIRST_ES_PID + 1)].into()
    );
    assert_eq!(all_stream_ids(FIRST_ES_PID + 2), [0xC1].into());
    assert_eq!(all_stream_ids(FIRST_ES_PID + 3), [0xC2].into());
    assert_continuity(ts);
}

#[test]
fn removing_a_track_keeps_every_other_track_on_its_pid_and_stream_id() {
    assert_stable_ids(&run(Some(DEFAULT_PSI_INTERVAL)));
}

#[test]
fn a_changed_track_set_is_signalled_with_no_repetition_interval() {
    let scenario = run(None);
    assert_stable_ids(&scenario);
    assert_psi_precedes_first_use(&scenario.bytes);
}

#[test]
fn a_changed_track_set_is_signalled_ahead_of_a_long_interval() {
    let scenario = run(Some(Duration::from_secs(3600)));
    assert_stable_ids(&scenario);
    assert_psi_precedes_first_use(&scenario.bytes);
}

fn tsanalyze_unexpected_packets(ts: &[u8]) -> Option<Vec<String>> {
    if !test_fixtures::process::tool_available("tsanalyze", "--version") {
        eprintln!("SKIP ts_mux_track_changes tsanalyze oracle: tsanalyze not on PATH");
        return None;
    }
    let dir = test_fixtures::process::scratch_dir("ts-mux-track-changes");
    let path = dir.join("changes.ts");
    std::fs::write(&path, ts).expect("write scratch stream");
    let out = output_bounded(
        std::process::Command::new(test_fixtures::process::tool("tsanalyze")).arg(&path),
        TOOL_DEADLINE,
    )
    .expect("spawn tsanalyze");
    let report = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    Some(
        report
            .lines()
            .filter(|line| line.contains("Unexpect:"))
            .filter(|line| {
                line.split("Unexpect:")
                    .nth(1)
                    .map(|rest| rest.trim_start_matches(['.', ' ']))
                    .and_then(|rest| rest.split_whitespace().next())
                    .and_then(|n| n.parse::<u64>().ok())
                    != Some(0)
            })
            .map(str::to_owned)
            .collect(),
    )
}

#[test]
fn tsanalyze_finds_no_continuity_error_across_the_track_changes() {
    let scenario = run(Some(DEFAULT_PSI_INTERVAL));
    if let Some(bad) = tsanalyze_unexpected_packets(&scenario.bytes) {
        assert!(
            bad.is_empty(),
            "tsanalyze reports continuity errors: {bad:?}"
        );
    }
}

#[test]
fn ffprobe_counts_every_audio_packet_of_the_changed_stream() {
    if !test_fixtures::process::tool_available("ffprobe", "-version") {
        eprintln!("SKIP ts_mux_track_changes ffprobe oracle: ffprobe not on PATH");
        return;
    }
    let scenario = run(Some(DEFAULT_PSI_INTERVAL));
    let dir = test_fixtures::process::scratch_dir("ts-mux-track-changes-ffprobe");
    let path = dir.join("changes.ts");
    std::fs::write(&path, &scenario.bytes).expect("write scratch stream");
    let out = output_bounded(
        std::process::Command::new(test_fixtures::process::tool("ffprobe"))
            .args([
                "-v",
                "error",
                "-show_entries",
                "packet=stream_index:stream=index,codec_type",
                "-of",
                "csv",
            ])
            .arg(&path),
        TOOL_DEADLINE,
    )
    .expect("spawn ffprobe");
    let listing = String::from_utf8_lossy(&out.stdout);
    let mut per_stream: std::collections::BTreeMap<u32, usize> = std::collections::BTreeMap::new();
    let mut audio_streams: Vec<u32> = Vec::new();
    for line in listing.lines() {
        let fields: Vec<&str> = line.split(',').collect();
        match fields.as_slice() {
            ["packet", index, ..] => {
                *per_stream
                    .entry(index.parse().expect("stream index"))
                    .or_default() += 1;
            }
            ["stream", index, "audio"] => audio_streams.push(index.parse().expect("stream index")),
            _ => {}
        }
    }
    let audio_counts: Vec<usize> = audio_streams
        .iter()
        .map(|index| per_stream.get(index).copied().unwrap_or(0))
        .collect();
    assert_eq!(
        audio_counts,
        vec![scenario.audio_one, scenario.audio_two, scenario.audio_three],
        "ffprobe finds every sample of each audio track on its own stream"
    );
}

fn assert_psi_precedes_first_use(ts: &[u8]) {
    let new_pid = FIRST_ES_PID + 3;
    let first_use = ts
        .chunks_exact(188)
        .position(|p| pid_of(p) == new_pid)
        .expect("the new track is on the wire");
    let describing = pmt_sections(ts)
        .into_iter()
        .find(|(_, section)| pmt_pids(section).contains(&new_pid))
        .expect("a PMT describes the new track");
    assert!(
        describing.0 < first_use,
        "PMT at packet {} after the first packet of its track at {first_use}",
        describing.0
    );
    let removed = FIRST_ES_PID + 1;
    let after_removal = pmt_sections(ts)
        .into_iter()
        .find(|(_, section)| !pmt_pids(section).contains(&removed))
        .expect("a PMT without the removed track");
    assert!(
        ts.chunks_exact(188)
            .skip(after_removal.0)
            .all(|p| pid_of(p) != removed),
        "the retired PID carries nothing after the PMT that drops it"
    );
}

struct Lcg(u64);

impl Lcg {
    fn next(&mut self, bound: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) as usize) % bound
    }
}

const SEEDS: u64 = 300;
const STEPS: usize = 60;
const TRACK_LIMIT: u32 = 12;

#[test]
fn random_announce_and_remove_sequences_never_move_a_track_to_another_pid() {
    let source = test_fixtures::read("ts/h264-aac.ts");
    let media = test_harness::collect::media_from_ts(source.as_slice()).expect("demux");
    let audio = media
        .tracks
        .iter()
        .find(|t| matches!(t.spec.config, transmux::CodecConfig::Aac { .. }))
        .expect("audio track");

    for seed in 0..SEEDS {
        let mut rng = Lcg(seed);
        let mut stage = TsMuxStage::new(
            [None, Some(DEFAULT_PSI_INTERVAL)][rng.next(2)],
            u64::MAX,
            test_harness::limits::ts_max_pcr_fill(),
        );
        let mut live: Vec<u32> = vec![1];
        let mut next_id = 2u32;
        let mut fed: std::collections::BTreeMap<u32, usize> = std::collections::BTreeMap::new();
        feed(
            &mut stage,
            MuxInput::Track(Box::new(audio_clone(&audio.spec, 1))),
        );
        let mut cursor = 0usize;
        for _ in 0..STEPS {
            match rng.next(6) {
                0 if next_id <= TRACK_LIMIT => {
                    feed(
                        &mut stage,
                        MuxInput::Track(Box::new(audio_clone(&audio.spec, next_id))),
                    );
                    live.push(next_id);
                    next_id += 1;
                }
                1 if live.len() > 1 => {
                    let gone = live.remove(rng.next(live.len()));
                    feed(
                        &mut stage,
                        MuxInput::TrackRemoved {
                            track: TrackId::new(gone),
                        },
                    );
                }
                _ => {
                    let track = live[rng.next(live.len())];
                    let mut sample = audio.samples[cursor % audio.samples.len()].clone();
                    cursor += 1;
                    sample.data = bytes::Bytes::from(vec![track as u8; 8]);
                    feed(&mut stage, sample_input(track, &sample));
                    *fed.entry(track).or_default() += 1;
                }
            }
        }
        Stage::finish(&mut stage).expect("finish");
        let mut ts = Vec::new();
        while let Some(output) = Stage::poll(&mut stage) {
            if let MuxOutput::Bytes(chunk) = output {
                ts.extend_from_slice(&chunk);
            }
        }
        assert_continuity(&ts);

        let mut pid_of_track: std::collections::BTreeMap<u32, u16> = Default::default();
        let mut stream_ids: std::collections::BTreeMap<u16, u8> = Default::default();
        // A PID whose packets are all PCR-only fills (the PCR carrier of a
        // track removed before it sent anything) carries no track.
        let pids: std::collections::BTreeSet<u16> = ts
            .chunks_exact(188)
            .filter(|packet| packet[3] & 0x10 != 0)
            .map(pid_of)
            .filter(|pid| (FIRST_ES_PID..PMT_PID).contains(pid))
            .collect();
        for pid in pids {
            let mut counts: std::collections::BTreeMap<u32, usize> = Default::default();
            for pes in pes_packets(&ts, pid) {
                let marker = u32::from(*pes.last().expect("PES bytes"));
                *counts.entry(marker).or_default() += 1;
                let id = stream_ids.entry(pid).or_insert(pes[3]);
                assert_eq!(*id, pes[3], "seed {seed}: PID {pid:#x} changed stream_id");
            }
            assert_eq!(
                counts.len(),
                1,
                "seed {seed}: PID {pid:#x} carried tracks {counts:?}"
            );
            let (&track, &count) = counts.iter().next().expect("one track");
            assert_eq!(
                count, fed[&track],
                "seed {seed}: track {track} sample count"
            );
            assert!(
                pid_of_track.insert(track, pid).is_none(),
                "seed {seed}: track {track} on two PIDs"
            );
        }
        assert_eq!(
            pid_of_track.len(),
            fed.len(),
            "seed {seed}: every fed track is on the wire"
        );
    }
}

#[test]
fn a_sample_decoding_before_the_stream_origin_is_reported() {
    let source = test_fixtures::read("ts/h264-aac.ts");
    let media = test_harness::collect::media_from_ts(source.as_slice()).expect("demux");
    let audio = media
        .tracks
        .iter()
        .find(|t| matches!(t.spec.config, transmux::CodecConfig::Aac { .. }))
        .expect("audio track");
    let mut stage = TsMuxStage::new(
        Some(DEFAULT_PSI_INTERVAL),
        u64::MAX,
        test_harness::limits::ts_max_pcr_fill(),
    );
    feed(&mut stage, MuxInput::Track(Box::new(audio.spec.clone())));
    let track = audio.spec.track_id.value();
    feed(&mut stage, sample_input(track, &audio.samples[5]));
    assert!(stage.take_damage().is_none(), "in order: nothing to report");
    feed(&mut stage, sample_input(track, &audio.samples[0]));
    let damage = stage.take_damage().expect("the early sample is reported");
    assert_eq!(
        damage.kind(),
        broadcast_core::damage::DamageKind::TimelineRepaired
    );
    assert_eq!(damage.location().track(), Some(audio.spec.track_id));
    assert!(stage.take_damage().is_none(), "taken once");
}
