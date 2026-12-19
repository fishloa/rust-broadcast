use crate::support;

use std::collections::BTreeMap;

use broadcast_client::Event;
use std::path::PathBuf;
use std::process::Command;
use support::rtsp_host::{
    BASE_URL, Host, MediaFixture, Server, channel_of, interleaved, sender_report_at,
};
use support::truth::Truth;
use transmux::AvSync;

use transmux::CodecConfig;
use transmux::rtp::RtpMediaKind;

const FRAME_STEP_US: u64 = 10_000;
const RTP_TIMESTAMP_AT: usize = 4;
const RTP_TIMESTAMP_LEN: usize = 4;
const VIDEO_BASE: u32 = 146_072_311;
const AUDIO_BASE: u32 = 3_448_381_561;
const VIDEO_RATE: f64 = 90_000.0;
const AUDIO_RATE: f64 = 44_100.0;
const WALL_ORIGIN_SECONDS: f64 = 3_900_000_000.0;
const SR_SSRC: u32 = 0x1234_5678;
/// Offset of the sender report body inside an interleaved RTSP frame (`$`, channel, length).
const SR_BODY_AT: usize = 4;
const NTP_FRACTION: f64 = 4_294_967_296.0;
const SR_AFTER_DIVISOR: usize = 3;
const MEASURE_AFTER_NUM: usize = 2;
const MEASURE_AFTER_DEN: usize = 3;
const AAC_FRAME_SECONDS: f64 = 1024.0 / 44_100.0;
const ARRIVAL_SKEW_BOUND_SECONDS: f64 = 0.025;
const WITHIN_TOLERANCE_SKEW_SECONDS: f64 = 0.060;
const BEYOND_TOLERANCE_SKEW_SECONDS: f64 = 0.600;
const RELAY_SR_BIAS_SECONDS: f64 = 0.260;
const SR_REANCHOR_AT_NUM: usize = 2;
const SR_REANCHOR_AT_DEN: usize = 5;
const SR_REANCHOR_MOVE_FRAMES: f64 = 3.0;

struct Lane {
    video: bool,
    frames: Vec<Vec<u8>>,
    packet_ts: Vec<u32>,
    base: u32,
    channel: u8,
}

fn lanes(fixture: &MediaFixture) -> Vec<Lane> {
    fixture
        .tracks
        .iter()
        .enumerate()
        .map(|(n, track)| {
            let video = track.kind == RtpMediaKind::H264;
            let base = if video { VIDEO_BASE } else { AUDIO_BASE };
            let at = RTP_TIMESTAMP_AT..RTP_TIMESTAMP_AT + RTP_TIMESTAMP_LEN;
            let first = u32::from_be_bytes(track.packets[0][at.clone()].try_into().expect("ts"));
            let mut packet_ts = Vec::new();
            let frames = track
                .packets
                .iter()
                .map(|packet| {
                    let mut packet = packet.clone();
                    let ts = u32::from_be_bytes(packet[at.clone()].try_into().expect("ts"));
                    let shifted = base.wrapping_add(ts.wrapping_sub(first));
                    packet[at.clone()].copy_from_slice(&shifted.to_be_bytes());
                    packet_ts.push(shifted);
                    interleaved(channel_of(n), &packet)
                })
                .collect();
            Lane {
                video,
                frames,
                packet_ts,
                base,
                channel: channel_of(n),
            }
        })
        .collect()
}

struct Outcome {
    audio: Vec<f64>,
    video: Vec<f64>,
    audio_rel_seconds: Vec<f64>,
    sync: Vec<AvSync>,
    discontinuities: usize,
    audio_timescale: f64,
    video_timescale: f64,
    samples: Vec<(bool, Vec<u8>, f64)>,
    audio_samples: Vec<(f64, u64)>,
    last_sr_us: u64,
    audio_skew_written: Option<f64>,
    rtcp_rejected: u64,
}

/// Writes one sender report per lane and returns each lane's `(video, written audio skew)`:
/// the skew is decoded back from the NTP/RTP pair actually put on the wire, so a test can
/// assert against what the sender said rather than against the variable that built it.
fn send_sender_reports(
    host: &mut Host,
    lanes: &[Lane],
    i: usize,
    audio_skew: f64,
) -> (bool, Option<f64>) {
    let mut written = None;
    for lane in lanes {
        let ts = lane.packet_ts[i.min(lane.packet_ts.len() - 1)];
        let rel = f64::from(ts.wrapping_sub(lane.base));
        let (rate, offset) = if lane.video {
            (VIDEO_RATE, 0.0)
        } else {
            (AUDIO_RATE, audio_skew)
        };
        let wall = WALL_ORIGIN_SECONDS + rel / rate + offset;
        let frame = sender_report_at(lane.channel + 1, SR_SSRC, wall, ts);
        if !lane.video {
            written = Some(sender_report_audio_skew(&frame, lane.base));
        }
        host.deliver(&frame);
        host.drain();
    }
    written.map_or((false, None), |skew| (true, Some(skew)))
}

/// The NTP-to-RTP mapping a sender report frame carries, as the audio skew it implies:
/// the NTP time of the report minus what `WALL_ORIGIN_SECONDS + (rtp_timestamp - base) / 44 100`
/// would make it with no skew. Decoded from the wire, not from the sender's intent.
fn sender_report_audio_skew(frame: &[u8], base: u32) -> f64 {
    let body = frame
        .get(SR_BODY_AT..)
        .expect("an interleaved sender report");
    let msw = u32::from_be_bytes(
        body.get(8..12)
            .expect("NTP MSW")
            .try_into()
            .expect("4 bytes"),
    );
    let lsw = u32::from_be_bytes(
        body.get(12..16)
            .expect("NTP LSW")
            .try_into()
            .expect("4 bytes"),
    );
    let ts = u32::from_be_bytes(
        body.get(16..20)
            .expect("RTP ts")
            .try_into()
            .expect("4 bytes"),
    );
    let ntp = f64::from(msw) + f64::from(lsw) / NTP_FRACTION;
    let rel = f64::from(ts.wrapping_sub(base));
    ntp - (WALL_ORIGIN_SECONDS + rel / AUDIO_RATE)
}

fn run(skew_seconds: Option<f64>) -> Outcome {
    run_at(
        &MediaFixture::load(),
        skew_seconds.map(SrMove::Skew),
        SrAt::Third,
    )
}

#[derive(Clone, Copy, Debug)]
enum SrAt {
    Third,
    BeforeFirstSample,
    Packet(usize),
    AfterFirstVideoAu,
}

#[derive(Clone, Copy, Debug)]
enum SrMove {
    /// An artificial, constant audio-versus-video skew.
    Skew(f64),
    /// The publisher's audio clock jumps at the second Sender Report, as a server clock
    /// adjustment would move that stream's NTP/RTP pairing: no skew before the re-anchor,
    /// `SR_REANCHOR_MOVE_FRAMES` of AAC afterwards. The early Sender Reports therefore anchor
    /// the emitted audio away from where the *last* one, whose mapping the test asserts
    /// against, says it belongs.
    Reanchor,
}

fn run_at(fixture: &MediaFixture, sr: Option<SrMove>, when: SrAt) -> Outcome {
    run_scenario(fixture, sr, None, when)
}

fn rtp_info_header(lanes: &[Lane], skew: f64) -> String {
    lanes
        .iter()
        .enumerate()
        .map(|(n, lane)| {
            let rtptime = if lane.video {
                lane.base
            } else {
                lane.base.wrapping_sub((skew * AUDIO_RATE) as i32 as u32)
            };
            format!("url={BASE_URL}trackID={};seq=1;rtptime={rtptime}", n + 1)
        })
        .collect::<Vec<_>>()
        .join(",")
}

fn run_scenario(
    fixture: &MediaFixture,
    sr: Option<SrMove>,
    rtp_info_skew: Option<f64>,
    when: SrAt,
) -> Outcome {
    let lanes = lanes(fixture);
    let mut server = Server::new(&fixture.sdp);
    server.rtp_info = rtp_info_skew.map(|skew| rtp_info_header(&lanes, skew));
    let mut host = Host::new(BASE_URL, test_harness::client::config(), server);
    host.connect();
    let longest = lanes.iter().map(|l| l.frames.len()).max().unwrap_or(0);
    let first_video_au_end = lanes
        .iter()
        .find(|l| l.video)
        .map(|l| {
            l.packet_ts
                .iter()
                .take_while(|t| **t == l.packet_ts[0])
                .count()
        })
        .unwrap_or(0);
    let sr_at = match when {
        SrAt::Third => longest / SR_AFTER_DIVISOR,
        SrAt::BeforeFirstSample => 0,
        SrAt::Packet(n) => n,
        SrAt::AfterFirstVideoAu => first_video_au_end,
    };
    let before_media = matches!(when, SrAt::BeforeFirstSample);
    let mut last_sr: Option<(u64, Option<f64>)> = None;
    let reanchor_at = longest * SR_REANCHOR_AT_NUM / SR_REANCHOR_AT_DEN;
    let skew_seconds = match sr {
        Some(SrMove::Skew(skew)) => Some(skew),
        Some(SrMove::Reanchor) => Some(0.0),
        None => None,
    };
    let mut all = Vec::new();
    for i in 0..longest {
        let mut drained = 0u64;
        if let (Some(skew), true, true) = (skew_seconds, before_media, i == 0) {
            let (_, written) = send_sender_reports(&mut host, &lanes, 0, skew);
            last_sr = Some((host.now, written));
        }
        for lane in &lanes {
            if let Some(frame) = lane.frames.get(i) {
                host.now += FRAME_STEP_US;
                host.deliver(frame);
                host.drain();
                drained = host.now;
            }
        }
        if let (Some(skew), false, true) = (skew_seconds, before_media, i == sr_at) {
            let (_, written) = send_sender_reports(&mut host, &lanes, i, skew);
            last_sr = Some((host.now, written));
        }
        if let (Some(SrMove::Reanchor), false, true) = (sr, before_media, i == reanchor_at) {
            let moved = SR_REANCHOR_MOVE_FRAMES * AAC_FRAME_SECONDS;
            let (_, written) = send_sender_reports(&mut host, &lanes, i, moved);
            last_sr = Some((host.now, written));
        }
        all.push((host.events(), drained));
    }

    let audio_lane = lanes.iter().find(|l| !l.video).expect("audio lane");
    let mut distinct = Vec::new();
    for ts in &audio_lane.packet_ts {
        if distinct.last() != Some(ts) {
            distinct.push(*ts);
        }
    }
    let audio_rel_seconds = distinct
        .iter()
        .map(|ts| f64::from(ts.wrapping_sub(AUDIO_BASE)) / AUDIO_RATE)
        .collect();
    let mut out = Outcome {
        audio: Vec::new(),
        video: Vec::new(),
        audio_rel_seconds,
        sync: Vec::new(),
        discontinuities: 0,
        audio_timescale: 0.0,
        video_timescale: 0.0,
        samples: Vec::new(),
        audio_samples: Vec::new(),
        last_sr_us: 0,
        audio_skew_written: None,
        rtcp_rejected: host.session.rtcp_rejected_count(),
    };
    let mut is_video = BTreeMap::new();
    let mut audio_samples = Vec::new();
    for (events, drained) in &all {
        let drained_as_of = *drained;
        for e in events {
            match e {
                Event::Tracks(specs) => {
                    for s in specs {
                        let video = matches!(s.config, CodecConfig::Avc { .. });
                        is_video.insert(s.track_id, video);
                        if video {
                            out.video_timescale = f64::from(s.timescale.get());
                        } else {
                            out.audio_timescale = f64::from(s.timescale.get());
                        }
                    }
                }
                Event::Sample { track, sample, .. } => {
                    let pts = sample.timing.and_then(|t| t.pts()).expect("pts") as f64;
                    let scale = if is_video[track] {
                        out.video_timescale
                    } else {
                        out.audio_timescale
                    };
                    out.samples
                        .push((is_video[track], sample.data.to_vec(), pts / scale));
                    if !is_video[track] {
                        audio_samples.push((pts / scale, drained_as_of));
                    }
                    if is_video[track] {
                        out.video.push(pts);
                    } else {
                        out.audio.push(pts);
                    }
                }
                Event::AvSync(state) => out.sync.push(*state),
                Event::Discontinuity => out.discontinuities += 1,
                _ => {}
            }
        }
    }
    assert!(
        out.audio.len() > 40 && out.video.len() > 40,
        "too few samples"
    );
    out.audio_samples = audio_samples;
    if let Some((last_sr_us, written)) = last_sr {
        out.last_sr_us = last_sr_us;
        out.audio_skew_written = written;
    }
    assert_eq!(out.audio_timescale, AUDIO_RATE);
    assert_eq!(out.video_timescale, VIDEO_RATE);
    out
}

fn seconds(o: &Outcome, ticks: f64, video: bool) -> f64 {
    ticks
        / if video {
            o.video_timescale
        } else {
            o.audio_timescale
        }
}

fn assert_audio_on_sender_report_timeline(o: &Outcome, skew: f64) {
    let video_first = seconds(o, o.video[0], true);
    let from = o.audio.len() * MEASURE_AFTER_NUM / MEASURE_AFTER_DEN;
    for k in from..o.audio.len() {
        let expected = video_first + o.audio_rel_seconds[k] + skew;
        let got = seconds(o, o.audio[k], false);
        assert!(
            (got - expected).abs() < AAC_FRAME_SECONDS,
            "audio sample {k}: {got} s, sender reports say {expected} s"
        );
    }
}

/// How long after the final Sender Report the emitted audio must follow its mapping. A
/// designed correction lands one sample after the re-anchor; this allows a few more for the
/// aligner's slew to converge, still far short of the re-anchor's own distance in the run.
const SETTLED_SAMPLES: usize = 16;

const WRONG_CLOCK_SKEW_SECONDS: f64 = 7_200.0;

#[test]
fn a_sender_report_clock_hours_off_is_counted_not_silent() {
    let skewed = run(Some(WRONG_CLOCK_SKEW_SECONDS));
    assert_eq!(skewed.rtcp_rejected, 1, "one fresh set, refused once");
    assert_eq!(skewed.discontinuities, 0);
    assert_eq!(run(None).rtcp_rejected, 0);
    assert_eq!(run(Some(0.0)).rtcp_rejected, 0);
}

#[test]
fn audio_follows_a_later_sender_report_that_moves_its_clock() {
    let o = run_at(&MediaFixture::load(), Some(SrMove::Reanchor), SrAt::Third);
    assert_audio_follows_the_last_sender_report("reanchor", &o);
    assert_monotonic(&o);
}

fn assert_audio_follows_the_last_sender_report(name: &str, o: &Outcome) {
    let (last_sr_us, last_audio_skew) = (
        o.last_sr_us,
        o.audio_skew_written
            .expect("the last sender reports carried an audio report"),
    );
    let Some(first_after) = o.audio_samples.iter().position(|(_, at)| *at > last_sr_us) else {
        return;
    };
    let settled = (first_after + SETTLED_SAMPLES).min(o.audio_samples.len());
    assert!(
        settled < o.audio_samples.len(),
        "{name}: no audio after the final sender report"
    );
    let audio_first = o.audio[0] / o.audio_timescale;
    for k in settled..o.audio_samples.len() {
        let (got, _) = o.audio_samples[k];
        let expected = audio_first + o.audio_rel_seconds[k] + last_audio_skew;
        assert!(
            (got - expected).abs() < AAC_FRAME_SECONDS,
            "{name}: audio sample {k}: {got} s, the last sender reports say {expected} s"
        );
    }
}

fn assert_monotonic(o: &Outcome) {
    for pair in o.audio.windows(2) {
        assert!(pair[1] > pair[0], "audio pts went backwards: {pair:?}");
    }
}

#[test]
fn before_sender_reports_first_audio_and_video_share_a_timeline() {
    let o = run(None);
    assert_eq!(o.video[0], f64::from(VIDEO_BASE), "video pts unchanged");
    let skew = seconds(&o, o.audio[0], false) - seconds(&o, o.video[0], true);
    assert!(
        skew.abs() <= ARRIVAL_SKEW_BOUND_SECONDS,
        "first audio is {skew} s from first video"
    );
    assert_monotonic(&o);
}

#[test]
fn sender_reports_set_the_true_audio_video_offset() {
    let o = run(Some(WITHIN_TOLERANCE_SKEW_SECONDS));
    assert_audio_on_sender_report_timeline(&o, WITHIN_TOLERANCE_SKEW_SECONDS);
    assert_eq!(
        o.discontinuities, 0,
        "a correction within tolerance is smooth"
    );
    assert_monotonic(&o);
}

#[test]
fn a_correction_beyond_tolerance_is_one_discontinuity() {
    let o = run(Some(BEYOND_TOLERANCE_SKEW_SECONDS));
    assert_eq!(o.discontinuities, 1);
    assert_audio_on_sender_report_timeline(&o, BEYOND_TOLERANCE_SKEW_SECONDS);
    assert_monotonic(&o);
}

#[test]
fn the_sync_state_goes_provisional_then_sender_report() {
    assert_eq!(run(None).sync, vec![AvSync::Provisional]);
    let expected = vec![AvSync::Provisional, AvSync::SenderReport];
    assert_eq!(run(Some(WITHIN_TOLERANCE_SKEW_SECONDS)).sync, expected);
    assert_eq!(run(Some(BEYOND_TOLERANCE_SKEW_SECONDS)).sync, expected);
}

#[test]
fn the_final_offset_is_the_true_offset_whenever_the_first_sender_report_arrives() {
    let fixture = MediaFixture::load();
    let whens = [
        SrAt::BeforeFirstSample,
        SrAt::Packet(3),
        SrAt::Packet(14),
        SrAt::AfterFirstVideoAu,
        SrAt::Third,
    ];
    for skew in [
        0.0,
        WITHIN_TOLERANCE_SKEW_SECONDS,
        -WITHIN_TOLERANCE_SKEW_SECONDS,
        BEYOND_TOLERANCE_SKEW_SECONDS,
    ] {
        for when in whens {
            let o = run_at(&fixture, Some(SrMove::Skew(skew)), when);
            assert_audio_on_sender_report_timeline(&o, skew);
            assert_monotonic(&o);
        }
    }
}

const GENERATED_SECONDS: &str = "12";
const GENERATED_LOOPS: &str = "6";
/// Hard deadline for generating the three-B-frame fixture with `ffmpeg`.
const TOOL_DEADLINE: std::time::Duration = std::time::Duration::from_secs(60);

fn three_b_frame_fixture() -> Option<(MediaFixture, test_harness::collect::Collected)> {
    let dir = test_fixtures::process::scratch_dir("rtsp-avsync-3b");
    let out: PathBuf = dir.join("source.ts");
    let mut cmd = Command::new(test_fixtures::process::tool("ffmpeg"));
    cmd.args(["-v", "error", "-y", "-stream_loop", GENERATED_LOOPS, "-i"])
        .arg(test_fixtures::path("ts/h264-aac.ts"))
        .args(["-t", GENERATED_SECONDS])
        .args(["-c:v", "libx264", "-preset", "veryfast", "-bf", "3"])
        .args(["-b_strategy", "0", "-g", "50", "-keyint_min", "50"])
        .args([
            "-sc_threshold",
            "0",
            "-r",
            "25",
            "-c:a",
            "aac",
            "-f",
            "mpegts",
        ])
        .arg(&out);
    let status = test_fixtures::process::output_bounded(&mut cmd, TOOL_DEADLINE).map(|o| o.status);
    let fixture = match status {
        Ok(s) if s.success() => {
            let data = std::fs::read(&out).expect("read generated source");
            let media = test_harness::collect::media_from_ts(&data[..]).expect("demux generated");
            Some((MediaFixture::from_media(&media), media))
        }
        _ => None,
    };
    let _ = std::fs::remove_dir_all(&dir);
    fixture
}

#[test]
fn a_three_b_frame_two_second_gop_source_lands_on_the_sender_report_timeline() {
    let Some((fixture, media)) = three_b_frame_fixture() else {
        test_fixtures::process::require_tool_probed(
            false,
            "ffmpeg with libx264",
            "REQUIRE_MEDIAMTX_E2E",
        );
        return;
    };
    let truth = Truth::from_media(&media);
    let video = fixture
        .tracks
        .iter()
        .find(|t| t.kind == RtpMediaKind::H264)
        .expect("video");
    let ts: Vec<u32> = video
        .packets
        .iter()
        .map(|p| {
            u32::from_be_bytes(
                p[RTP_TIMESTAMP_AT..RTP_TIMESTAMP_AT + RTP_TIMESTAMP_LEN]
                    .try_into()
                    .expect("ts"),
            )
        })
        .collect();
    assert!(
        ts.windows(2)
            .any(|w| w[1].wrapping_sub(w[0]) > u32::MAX / 2),
        "the generated video must carry reordered (B-frame) timestamps"
    );
    let whens = [
        SrAt::BeforeFirstSample,
        SrAt::Packet(3),
        SrAt::Packet(14),
        SrAt::AfterFirstVideoAu,
        SrAt::Third,
    ];
    for skew in [
        0.0,
        WITHIN_TOLERANCE_SKEW_SECONDS,
        BEYOND_TOLERANCE_SKEW_SECONDS,
    ] {
        for when in whens {
            let o = run_at(&fixture, Some(SrMove::Skew(skew)), when);
            assert_audio_on_sender_report_timeline(&o, skew);
            assert_monotonic(&o);
            assert_ground_truth_offset(
                &o,
                &truth,
                skew - (truth.audio.first().map_or(0.0, |s| s.1)
                    - truth.video.first().map_or(0.0, |s| s.1)),
                &format!("3b skew {skew} {when:?}"),
            );
        }
    }
    assert_scenario(
        &fixture,
        &truth,
        Some(RELAY_SR_BIAS_SECONDS),
        Some(0.0),
        0.0,
        "3b relay",
    );
    assert_scenario(&fixture, &truth, Some(0.0), Some(0.0), 0.0, "3b camera");
}

fn assert_ground_truth_offset(o: &Outcome, truth: &Truth, expected: f64, what: &str) {
    let mut seen = [0usize; 2];
    let total = [
        o.samples.iter().filter(|s| !s.0).count(),
        o.samples.iter().filter(|s| s.0).count(),
    ];
    let tail = o.samples.iter().filter(|s| {
        let k = usize::from(s.0);
        seen[k] += 1;
        seen[k] > total[k] * MEASURE_AFTER_NUM / MEASURE_AFTER_DEN
    });
    let m = truth.measure(tail.map(|s| (s.0, s.1.as_slice(), s.2)));
    eprintln!(
        "GROUNDTRUTH[{what}] audio_median_delta={:.4} video_median_delta={:.4} offset={:.4} expected={expected:.4} (matched a={} v={})",
        m.audio_median,
        m.video_median,
        m.offset(),
        m.audio_matched,
        m.video_matched
    );
    assert!(
        (m.offset() - expected).abs() < AAC_FRAME_SECONDS + 0.010,
        "{what}: ground-truth A/V offset {} s, expected {expected} s",
        m.offset()
    );
}

#[test]
fn emitted_samples_keep_their_source_audio_video_offset() {
    let truth = Truth::from_media(&MediaFixture::demux());
    let fixture = MediaFixture::load();
    for skew in [
        0.0,
        WITHIN_TOLERANCE_SKEW_SECONDS,
        BEYOND_TOLERANCE_SKEW_SECONDS,
    ] {
        for when in [SrAt::BeforeFirstSample, SrAt::Packet(14), SrAt::Third] {
            let o = run_at(&fixture, Some(SrMove::Skew(skew)), when);
            assert_ground_truth_offset(
                &o,
                &truth,
                skew - (truth.audio.first().map_or(0.0, |s| s.1)
                    - truth.video.first().map_or(0.0, |s| s.1)),
                &format!("fixture skew {skew} {when:?}"),
            );
        }
    }
}

fn assert_scenario(
    fixture: &MediaFixture,
    truth: &Truth,
    sr: Option<f64>,
    info: Option<f64>,
    expected_skew: f64,
    what: &str,
) {
    for when in [SrAt::BeforeFirstSample, SrAt::Packet(14), SrAt::Third] {
        let o = run_scenario(fixture, sr.map(SrMove::Skew), info, when);
        assert_audio_on_sender_report_timeline(&o, expected_skew);
        assert_monotonic(&o);
        assert_ground_truth_offset(
            &o,
            truth,
            expected_skew
                - (truth.audio.first().map_or(0.0, |s| s.1)
                    - truth.video.first().map_or(0.0, |s| s.1)),
            &format!("{what} {when:?}"),
        );
    }
}

#[test]
fn a_camera_with_correct_sender_reports_and_a_matching_rtp_info_is_on_the_true_timeline() {
    let fixture = MediaFixture::load();
    let truth = Truth::from_media(&MediaFixture::demux());
    for skew in [
        0.0,
        WITHIN_TOLERANCE_SKEW_SECONDS,
        BEYOND_TOLERANCE_SKEW_SECONDS,
    ] {
        assert_scenario(&fixture, &truth, Some(skew), Some(skew), skew, "camera");
    }
}

#[test]
fn rtp_info_alone_places_the_tracks_on_the_true_timeline() {
    let fixture = MediaFixture::load();
    let truth = Truth::from_media(&MediaFixture::demux());
    for skew in [
        0.0,
        WITHIN_TOLERANCE_SKEW_SECONDS,
        BEYOND_TOLERANCE_SKEW_SECONDS,
    ] {
        assert_scenario(&fixture, &truth, None, Some(skew), skew, "rtp-info only");
    }
}

#[test]
fn a_relay_with_biased_sender_reports_follows_the_correct_rtp_info() {
    let fixture = MediaFixture::load();
    let truth = Truth::from_media(&MediaFixture::demux());
    for (sr_bias, true_skew) in [
        (RELAY_SR_BIAS_SECONDS, 0.0),
        (RELAY_SR_BIAS_SECONDS, WITHIN_TOLERANCE_SKEW_SECONDS),
    ] {
        assert_scenario(
            &fixture,
            &truth,
            Some(true_skew + sr_bias),
            Some(true_skew),
            true_skew,
            "relay",
        );
    }
}

#[test]
fn rtp_info_reaches_the_rtp_info_sync_state_and_sender_reports_do_not_displace_it() {
    let fixture = MediaFixture::load();
    let o = run_scenario(
        &fixture,
        Some(SrMove::Skew(RELAY_SR_BIAS_SECONDS)),
        Some(0.0),
        SrAt::Third,
    );
    assert_eq!(o.sync, vec![AvSync::RtpInfo]);
    assert_eq!(o.discontinuities, 0);
}

#[test]
fn biased_sender_reports_alone_are_followed_as_they_are() {
    let fixture = MediaFixture::load();
    let o = run_scenario(
        &fixture,
        Some(SrMove::Skew(RELAY_SR_BIAS_SECONDS)),
        None,
        SrAt::Third,
    );
    assert_audio_on_sender_report_timeline(&o, RELAY_SR_BIAS_SECONDS);
}
