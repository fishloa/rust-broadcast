//! Issue #5022 follow-up: the TS push path's muxer takes samples in decode
//! order. `TsPushMux` feeds its `TsMuxStage` through the one decode-order
//! interleave (`InterleaveStage`), so a demuxer's emission order (one track
//! ahead of another) never makes the PCR-only fills overshoot and the next
//! PCR step back.

use super::*;
use broadcast_common::clock33::pcr_signed_distance;
use media_plane::trunk::SampleCursorItem;
use mpeg_ts::TsPacket;
use transmux::ir::TrackSpec;
use transmux::{DemuxEvent, StreamingTsDemux};

/// One TS packet.
const PKT: usize = 188;
/// `adaptation_field_control` value of a payload-free packet.
const ADAPTATION_ONLY_BITS: u8 = 2;
/// Shift of the `adaptation_field_control` field in the header byte.
const AFC_SHIFT: u8 = 4;
/// Width of the `adaptation_field_control` field.
const AFC_WIDTH: u8 = 3;
/// The captures replayed through the push path in `StreamingTsDemux`'s
/// emission order.
const REPLAYED: [&str; 3] = ["ts/h264-aac.ts", "ts/france2.ts", "ts/h264-aac-40s.ts"];
/// The PMT PID `TsMuxStage` gives the one programme it carries.
const PMT_PID: u16 = 0x1000;

/// What `main` (79b020235, the push muxer without an interleave) wrote for one
/// replayed capture through the same egress sequence, ended with its muxer
/// flush, and what the branch writes beyond it.
struct MainReplay {
    rel: &'static str,
    /// Total bytes `main` wrote.
    bytes: usize,
    /// PCR-only fill packets `main` wrote, none of them after the last
    /// sample's PCR.
    fills: usize,
    /// PAT and PMT packets `main` wrote.
    psi: usize,
    /// PCR-only fills the branch writes after the last PCR-carrying sample:
    /// the audio that outlasts the last video frame is owed a PCR every
    /// maximum PCR interval (ISO/IEC 13818-1 §2.7.2), which `main` never
    /// emitted because it filled only between two PCR-carrying samples.
    tail_fills: usize,
    /// PCR-only packets the branch writes ahead of the PCR track's first
    /// sample: a stream whose first sample is not on the PCR PID opens its
    /// clock there, so no PES precedes the first PCR (T-STD timing, §2.4.2), and the
    /// clock is filled every maximum PCR interval until the PCR track starts
    /// (§2.7.2); `main` wrote those PES with no PCR at all.
    opening_fills: usize,
    /// PAT and PMT packets the branch writes: the decode-ordered input keeps
    /// the 100 ms PSI repetition over the whole stream, the audio tail and the
    /// opened clock included (`main`'s audio fed ahead of video skipped
    /// repetitions, leaving a 480 ms PAT gap in france2.ts, and its tail and
    /// opening had none).
    psi_branch: usize,
}

const MAIN_REPLAYS: [MainReplay; 3] = [
    MainReplay {
        rel: "ts/h264-aac.ts",
        bytes: 90_992,
        fills: 0,
        psi: 52,
        tail_fills: 2,
        opening_fills: 0,
        psi_branch: 56,
    },
    MainReplay {
        rel: "ts/france2.ts",
        // Re-pinned for #5053: the demux (Drop, `ts_limits`) now also delivers
        // the CRC-valid E-AC-3 syncframes salvaged from damaged units, so
        // the replayed stream carries more media packets.
        // Re-pinned for #5037: the padding_stream PES on the subtitle PIDs
        // 0x8C/0x8E are dropped at demux, so the replay no longer carries
        // those data samples: nine fewer 188-byte TS packets on 0x8C/0x8E
        // (3_002_360 -> 3_000_668 for `main`'s media bytes; the whole replayed
        // stream is 3_014_956 bytes with its opening fills, tail fills and
        // PSI repetitions).
        bytes: 3_000_668,
        fills: 0,
        psi: 40,
        tail_fills: 23,
        opening_fills: 19,
        psi_branch: 74,
    },
    MainReplay {
        rel: "ts/h264-aac-40s.ts",
        bytes: 1_401_352,
        fills: 45,
        psi: 812,
        tail_fills: 2,
        opening_fills: 0,
        psi_branch: 882,
    },
];
/// 90 kHz ticks in one 40 ms video frame.
const FRAME_TICKS: u32 = 3_600;
/// 44.1 kHz ticks in one 10 ms audio sample.
const AUDIO_TICKS: u32 = 441;
/// Video frame period in milliseconds.
const FRAME_MS: i64 = 40;
/// Audio sample period in milliseconds.
const AUDIO_MS: i64 = 10;
/// Video frames in the synthetic scenario.
const FRAMES: i64 = 8;

/// Every PCR anchor `(pid, ticks_27mhz, discontinuity)` in `stream`, in stream
/// order.
fn pcr_anchors(stream: &[u8]) -> Vec<(u16, u64, bool)> {
    let mut out = Vec::new();
    for raw in stream.chunks_exact(PKT) {
        let Ok(packet) = TsPacket::parse(raw) else {
            continue;
        };
        let Some(Ok(field)) = packet.adaptation_field() else {
            continue;
        };
        if let Some(pcr) = field.pcr
            && let Ok(clock) = pcr.to_clock27()
        {
            out.push((
                packet.header.pid.value(),
                clock.ticks(),
                field.discontinuity_indicator,
            ));
        }
    }
    out
}

/// Whether `packet` is a PCR-only fill packet (no payload).
fn is_fill(packet: &[u8]) -> bool {
    ((packet[3] >> AFC_SHIFT) & AFC_WIDTH) == ADAPTATION_ONLY_BITS
}

/// `(backward PCR steps, fill packets)` on the stream's PCR PID.
fn pcr_order(stream: &[u8]) -> (usize, usize) {
    let anchors = pcr_anchors(stream);
    let pcr_pid = anchors.first().expect("a first PCR").0;
    let pcrs: Vec<u64> = anchors
        .into_iter()
        .filter(|a| a.0 == pcr_pid)
        .map(|a| a.1)
        .collect();
    let backward = pcrs
        .windows(2)
        .filter(|pair| pcr_signed_distance(pair[0], pair[1]) < 0)
        .count();
    let fills = stream.chunks_exact(PKT).filter(|p| is_fill(p)).count();
    (backward, fills)
}

/// The video and audio track specs of the committed `h264-aac.ts` capture.
fn fixture_specs() -> (TrackSpec, TrackSpec) {
    let media = test_harness::collect::media_from_ts(&test_fixtures::read("ts/h264-aac.ts"))
        .expect("demux h264-aac.ts");
    let video = media
        .tracks
        .iter()
        .find(|t| t.spec.config.is_video())
        .expect("a video track")
        .spec
        .clone();
    let audio = media
        .tracks
        .iter()
        .find(|t| !t.spec.config.is_video())
        .expect("an audio track")
        .spec
        .clone();
    (video, audio)
}

/// One 40 ms video frame at `dts` on the video clock.
fn video_frame(dts: i64) -> Sample {
    Sample::new(
        vec![0, 0, 0, 2, 0x65, 0xAA],
        Some(dts),
        Some(dts),
        Some(FRAME_TICKS),
        true,
    )
    .expect("valid timing")
}

/// One 10 ms audio sample at `dts` on the audio clock.
fn audio_frame(dts: i64) -> Sample {
    Sample::new(
        vec![0x21u8, 0x10, 0x04, 0x60, 0x8C, 0x1C],
        Some(dts),
        Some(dts),
        Some(AUDIO_TICKS),
        true,
    )
    .expect("valid timing")
}

/// Audio fed 100 ms and 300 ms ahead of video (no stall) through the
/// interleaved push muxer: the output keeps decode order, so no PCR step goes
/// backwards and no fill is emitted.
#[test]
fn audio_ahead_of_video_through_the_ts_push_mux_stays_in_decode_order() {
    let (video, audio) = fixture_specs();
    for ahead_ms in [100, 300] {
        let mut mux = TsPushMux::new();
        mux.set_tracks(&[video.clone(), audio.clone()])
            .expect("announce tracks");
        let mut out = Vec::new();
        let mut audio_ms = 0i64;
        for frame in 0..FRAMES {
            let frame_ms = frame * FRAME_MS;
            while audio_ms <= frame_ms + ahead_ms {
                let ticks = audio_ms * i64::from(audio.timescale.get()) / 1_000;
                for chunk in mux
                    .encode_sample(audio.track_id, &audio_frame(ticks))
                    .expect("encode audio")
                {
                    out.extend_from_slice(&chunk);
                }
                for chunk in mux.drain_ready().expect("drain") {
                    out.extend_from_slice(&chunk);
                }
                audio_ms += AUDIO_MS;
            }
            let ticks = frame_ms * i64::from(video.timescale.get()) / 1_000;
            for chunk in mux
                .encode_sample(video.track_id, &video_frame(ticks))
                .expect("encode video")
            {
                out.extend_from_slice(&chunk);
            }
            for chunk in mux.drain_ready().expect("drain") {
                out.extend_from_slice(&chunk);
            }
        }
        let (backward, fills) = pcr_order(&out);
        assert_eq!(backward, 0, "audio {ahead_ms} ms ahead: backward PCR");
        assert_eq!(fills, 0, "audio {ahead_ms} ms ahead: needless fills");
    }
}

/// A TS push transport double: the real [`TsPushMux`] as its muxer, every
/// written message appended to one byte stream.
#[derive(Default)]
struct CapturingTsTransport {
    mux: Option<TsPushMux>,
    written: Vec<u8>,
}

#[derive(Debug, thiserror::Error)]
#[error("capturing transport error")]
struct CapturingError;

#[async_trait::async_trait]
impl PushTransport for CapturingTsTransport {
    type Config = ();
    type Error = CapturingError;

    async fn connect(_url: &str, _config: &Self::Config) -> Result<Self, Self::Error> {
        Ok(Self {
            mux: Some(TsPushMux::new()),
            written: Vec::new(),
        })
    }

    async fn send(&mut self, data: &[u8]) -> Result<(), Self::Error> {
        self.written.extend_from_slice(data);
        Ok(())
    }

    fn media_muxer(&mut self) -> Option<&mut dyn MediaMuxer> {
        self.mux.as_mut().map(|mux| mux as &mut dyn MediaMuxer)
    }

    fn close(&mut self) {}
}

/// `StreamingTsDemux`'s emission order of `rel`, as the tracks announced before
/// the first sample and the samples in emission order.
fn emission_order(rel: &str) -> (Vec<TrackSpec>, Vec<(TrackId, Sample)>) {
    let data = test_fixtures::read(rel);
    let mut demux = StreamingTsDemux::new(test_harness::collect::ts_limits());
    let mut specs: Vec<TrackSpec> = Vec::new();
    let mut samples = Vec::new();
    let mut drain = |demux: &mut StreamingTsDemux| {
        while let Some(event) = demux.poll_event() {
            match event {
                DemuxEvent::TrackAdded(spec) | DemuxEvent::TrackUpdated(spec) => {
                    match specs.iter_mut().find(|s| s.track_id == spec.track_id) {
                        Some(existing) => *existing = spec,
                        None => specs.push(spec),
                    }
                }
                DemuxEvent::Sample {
                    track_id, sample, ..
                } => samples.push((track_id, sample)),
                _ => {}
            }
        }
    };
    for chunk in data.chunks(PKT * 7) {
        demux.feed(chunk).expect("feed");
        drain(&mut demux);
    }
    demux.finish().expect("finish");
    drain(&mut demux);
    (specs, samples)
}

/// `(fill packets after the last PCR-carrying sample packet, PAT and PMT
/// packets)` in `stream`.
fn tail_fills_and_psi(stream: &[u8]) -> (usize, usize) {
    let mut tail_fills = 0;
    let mut psi = 0;
    for raw in stream.chunks_exact(PKT) {
        let Ok(packet) = TsPacket::parse(raw) else {
            continue;
        };
        let pid = packet.header.pid.value();
        if pid == 0 || pid == PMT_PID {
            psi += 1;
        }
        if is_fill(raw) {
            tail_fills += 1;
        } else if let Some(Ok(field)) = packet.adaptation_field()
            && field.pcr.is_some()
        {
            tail_fills = 0;
        }
    }
    (tail_fills, psi)
}

/// PCR-only packets ahead of the first PCR a sample carries: the clock the
/// muxer opens at a stream's first sample when that sample is not on the PCR
/// PID, and its fills up to the PCR track's first sample.
fn opening_fills(stream: &[u8]) -> usize {
    stream
        .chunks_exact(PKT)
        .take_while(|raw| {
            is_fill(raw)
                || TsPacket::parse(raw)
                    .ok()
                    .and_then(|packet| packet.adaptation_field().and_then(Result::ok))
                    .is_none_or(|field| field.pcr.is_none())
        })
        .filter(|raw| is_fill(raw))
        .count()
}

/// The replay ended with the interleave finished writes every media packet
/// `main` wrote; the only additions are the opening and audio-tail fills and
/// the PSI repetitions `main` skipped, each an exact count.
///
/// One lap: `main`'s measured baseline has no discontinuity to compare with;
/// the lapped replays below carry the breaks.
#[tokio::test]
async fn the_finished_replay_matches_main_but_for_the_audio_tail_and_psi() {
    for main in MAIN_REPLAYS {
        let replay = replay_laps(main.rel, 1, false).await;
        let rel = main.rel;
        let (_, fills) = pcr_order(&replay.stream);
        let (tail_fills, psi) = tail_fills_and_psi(&replay.stream);
        let opening = opening_fills(&replay.stream);
        assert_eq!(
            opening, main.opening_fills,
            "{rel}: the clock opened ahead of the PCR track's first sample"
        );
        assert_eq!(
            tail_fills, main.tail_fills,
            "{rel}: fills owed to the audio after the last video PCR (§2.7.2)"
        );
        assert_eq!(
            fills - tail_fills - opening,
            main.fills,
            "{rel}: fills before the last sample PCR differ from main"
        );
        assert_eq!(
            psi, main.psi_branch,
            "{rel}: PSI repetitions over the decode-ordered stream and its tail"
        );
        assert_eq!(
            replay.stream.len(),
            main.bytes + PKT * (main.tail_fills + main.opening_fills + main.psi_branch - main.psi),
            "{rel}: bytes beyond main's other than the opening and tail fills and PSI repetitions"
        );
    }
}

/// The most samples the push interleave may hold while a track is silent:
/// what the video and audio tracks the scenarios feed send within the TS
/// push's lead bound, plus one of each.
const LEAD_HELD_BOUND: usize = (1_000 / FRAME_MS + 1 + 1_000 / AUDIO_MS + 1) as usize;
/// Video frames the silent-track scenarios feed.
const SILENT_SCENARIO_FRAMES: i64 = 250;
/// Audio milliseconds fed before the audio track ends.
const AUDIO_ENDS_MS: i64 = 1_000;

/// A third track id, distinct from the fixture's.
fn other_id(specs: &[&TrackSpec]) -> TrackId {
    let max = specs.iter().map(|s| s.track_id.value()).max().unwrap_or(0);
    TrackId::new(max + 1)
}

/// An announced opaque data track (PES-carried, `stream_type` 0x06).
fn data_spec(track_id: TrackId) -> TrackSpec {
    TrackSpec::new(
        track_id,
        test_harness::values::timescale(90_000),
        transmux::CodecConfig::Data {
            identity: transmux::ir::DataIdentity::Ts {
                stream_type: 0x06,
                descriptors: Vec::new(),
                carriage: transmux::ir::DataCarriage::Pes,
            },
        },
    )
}

/// Feed video for `SILENT_SCENARIO_FRAMES` frames and audio up to
/// `audio_until_ms`, in decode order, draining the muxer after every sample as
/// the driving loop does. Returns the most samples the interleave held, and
/// what it holds at the end.
fn feed_decode_order(
    mux: &mut TsPushMux,
    video: &TrackSpec,
    audio: &TrackSpec,
    audio_until_ms: i64,
) -> (usize, usize) {
    let mut max_held = 0;
    let mut audio_ms = 0i64;
    for frame in 0..SILENT_SCENARIO_FRAMES {
        let frame_ms = frame * FRAME_MS;
        while audio_ms <= frame_ms && audio_ms < audio_until_ms {
            let ticks = audio_ms * i64::from(audio.timescale.get()) / 1_000;
            mux.encode_sample(audio.track_id, &audio_frame(ticks))
                .expect("encode audio");
            mux.drain_ready().expect("drain");
            max_held = max_held.max(mux.interleave.held_samples());
            audio_ms += AUDIO_MS;
        }
        let ticks = frame_ms * i64::from(video.timescale.get()) / 1_000;
        mux.encode_sample(video.track_id, &video_frame(ticks))
            .expect("encode video");
        mux.drain_ready().expect("drain");
        max_held = max_held.max(mux.interleave.held_samples());
    }
    (max_held, mux.interleave.held_samples())
}

/// A third media track announced and never sent costs at most the TS push's
/// lead bound of hold, not the interleave's whole sample limit.
#[test]
fn a_third_track_that_never_sends_holds_at_most_the_lead() {
    let (video, audio) = fixture_specs();
    let mut third = audio.clone();
    third.track_id = other_id(&[&video, &audio]);
    let mut mux = TsPushMux::new();
    mux.set_tracks(&[video.clone(), audio.clone(), third])
        .expect("announce tracks");
    let (max_held, held) = feed_decode_order(&mut mux, &video, &audio, i64::MAX);
    assert!(
        max_held <= LEAD_HELD_BOUND,
        "a silent third track held {max_held} samples (bound {LEAD_HELD_BOUND})"
    );
    assert!(
        held <= 1,
        "{held} samples still held once the silent track was given up"
    );
}

/// Audio that ends after a second does not leave video in a steady hold.
#[test]
fn audio_that_ends_leaves_no_steady_hold() {
    let (video, audio) = fixture_specs();
    let mut mux = TsPushMux::new();
    mux.set_tracks(&[video.clone(), audio.clone()])
        .expect("announce tracks");
    let (max_held, held) = feed_decode_order(&mut mux, &video, &audio, AUDIO_ENDS_MS);
    assert!(
        max_held <= LEAD_HELD_BOUND,
        "the ended audio track held {max_held} samples (bound {LEAD_HELD_BOUND})"
    );
    assert!(held <= 1, "{held} samples still held after the audio ended");
}

/// A data track announced but silent never holds the media tracks.
#[test]
fn a_silent_data_track_holds_nothing() {
    let (video, audio) = fixture_specs();
    let data = data_spec(other_id(&[&video, &audio]));
    let mut mux = TsPushMux::new();
    mux.set_tracks(&[video.clone(), audio.clone(), data])
        .expect("announce tracks");
    let (max_held, _) = feed_decode_order(&mut mux, &video, &audio, i64::MAX);
    assert!(
        max_held <= 1,
        "a silent data track held {max_held} samples back"
    );
}

/// The value of the unlabelled counter `name` in the process recorder.
fn counter_value(name: &str) -> f64 {
    crate::prometheus::install()
        .render()
        .lines()
        .find(|line| line.starts_with(name) && !line.starts_with('#'))
        .and_then(|line| line.rsplit(' ').next())
        .and_then(|value| value.parse().ok())
        .unwrap_or(0.0)
}

/// A track the push interleave gives up on is counted in the push metrics,
/// not only logged.
#[test]
fn interleave_damage_is_counted() {
    const METRIC: &str = "multimux_push_interleave_damage_total";
    let before = counter_value(METRIC);
    let (video, audio) = fixture_specs();
    let mut third = audio.clone();
    third.track_id = other_id(&[&video, &audio]);
    let mut mux = TsPushMux::new();
    mux.set_tracks(&[video.clone(), audio.clone(), third])
        .expect("announce tracks");
    feed_decode_order(&mut mux, &video, &audio, i64::MAX);
    assert!(
        counter_value(METRIC) >= before + 1.0,
        "the silent track given up on is not counted"
    );
}

/// A TS push transport whose written bytes outlive it, for `drive_push`.
struct SharedTsTransport {
    mux: TsPushMux,
    written: Arc<std::sync::Mutex<Vec<u8>>>,
}

#[async_trait::async_trait]
impl PushTransport for SharedTsTransport {
    type Config = Arc<std::sync::Mutex<Vec<u8>>>;
    type Error = CapturingError;

    async fn connect(_url: &str, config: &Self::Config) -> Result<Self, Self::Error> {
        Ok(Self {
            mux: TsPushMux::new(),
            written: Arc::clone(config),
        })
    }

    async fn send(&mut self, data: &[u8]) -> Result<(), Self::Error> {
        self.written
            .lock()
            .map_err(|_| CapturingError)?
            .extend_from_slice(data);
        Ok(())
    }

    fn media_muxer(&mut self) -> Option<&mut dyn MediaMuxer> {
        Some(&mut self.mux)
    }

    fn close(&mut self) {}
}

/// PES starts (one per sample) on every PID but the PAT and PMT.
fn pes_starts(stream: &[u8]) -> usize {
    stream
        .chunks_exact(PKT)
        .filter_map(|raw| TsPacket::parse(raw).ok())
        .filter(|packet| {
            let pid = packet.header.pid.value();
            packet.header.pusi && pid != 0 && pid != PMT_PID
        })
        .count()
}

/// Video frames the graceful-close scenario publishes (all held: a third
/// announced track never sends, and they span less than the lead).
const HELD_FRAMES: i64 = 10;
/// Audio samples published per video frame.
const AUDIO_PER_FRAME: i64 = FRAME_MS / AUDIO_MS;
/// How long the scenario waits for `drive_push` to connect, then to take the
/// published samples.
const SETTLE: Duration = Duration::from_millis(600);

/// A push cancelled gracefully finishes its interleave first: every sample
/// it still held reaches the receiver.
#[tokio::test]
async fn a_graceful_close_delivers_every_held_sample() {
    let (video, audio) = fixture_specs();
    let mut silent = audio.clone();
    silent.track_id = other_id(&[&video, &audio]);
    let trunk = media_plane::trunk::Trunk::new(crate::source::base_trunk_config());
    let writer = trunk.writer().expect("the writer is free");
    writer.set_tracks(vec![video.clone(), audio.clone(), silent]);
    let written = Arc::new(std::sync::Mutex::new(Vec::new()));
    let cancel = CancellationToken::new();
    let push = drive_push::<SharedTsTransport>(
        Arc::clone(&trunk),
        "push://receiver/live".to_string(),
        Arc::clone(&written),
        PushFormat::Ts,
        crate::config::default_push_reconnect(),
        cancel.clone(),
    );
    let publish = async {
        tokio::time::sleep(SETTLE).await;
        for frame in 0..HELD_FRAMES {
            let frame_ms = frame * FRAME_MS;
            let ticks = frame_ms * i64::from(video.timescale.get()) / 1_000;
            writer.publish(
                video.track_id,
                media_plane::trunk::RetentionClass::Timed,
                video_frame(ticks),
            );
            for step in 0..AUDIO_PER_FRAME {
                let audio_ms = frame_ms + step * AUDIO_MS;
                let ticks = audio_ms * i64::from(audio.timescale.get()) / 1_000;
                writer.publish(
                    audio.track_id,
                    media_plane::trunk::RetentionClass::Timed,
                    audio_frame(ticks),
                );
            }
        }
        tokio::time::sleep(SETTLE).await;
        cancel.cancel();
    };
    let (metrics, ()) = tokio::join!(push, publish);
    let published = usize::try_from(HELD_FRAMES * (1 + AUDIO_PER_FRAME)).expect("small");
    assert_eq!(
        metrics.samples_sent(),
        published as u64,
        "the push took every sample"
    );
    let stream = written.lock().expect("written").clone();
    assert_eq!(
        pes_starts(&stream),
        published,
        "every held sample reaches the receiver at a graceful close"
    );
}

/// A muxer whose drain always fails.
struct FailingDrainMuxer;

impl MediaMuxer for FailingDrainMuxer {
    fn set_tracks(&mut self, _tracks: &[TrackSpec]) -> Result<(), SendMediaError> {
        Ok(())
    }

    fn encode_sample(
        &mut self,
        _track: TrackId,
        _sample: &Sample,
    ) -> Result<Vec<bytes::Bytes>, SendMediaError> {
        Ok(Vec::new())
    }

    fn drain_ready(&mut self) -> Result<Vec<bytes::Bytes>, SendMediaError> {
        Err(SendMediaError::Mux(MuxError::NoMuxer))
    }

    fn finish(&mut self) -> Result<Vec<bytes::Bytes>, SendMediaError> {
        Ok(Vec::new())
    }

    fn discontinuity(&mut self) -> Result<Vec<bytes::Bytes>, SendMediaError> {
        Ok(Vec::new())
    }
}

/// A transport whose muxer fails to drain.
struct FailingDrainTransport(FailingDrainMuxer);

#[async_trait::async_trait]
impl PushTransport for FailingDrainTransport {
    type Config = ();
    type Error = CapturingError;

    async fn connect(_url: &str, _config: &Self::Config) -> Result<Self, Self::Error> {
        Ok(Self(FailingDrainMuxer))
    }

    async fn send(&mut self, _data: &[u8]) -> Result<(), Self::Error> {
        Ok(())
    }

    fn media_muxer(&mut self) -> Option<&mut dyn MediaMuxer> {
        Some(&mut self.0)
    }

    fn close(&mut self) {}
}

/// A mux error while draining inside the bounded flush is reported as a mux
/// failure, never as a flush that succeeded.
#[tokio::test]
async fn a_drain_error_is_reported_not_flushed() {
    let mut egress = egress::PushTransportEgress::new(FailingDrainTransport(FailingDrainMuxer));
    let outcome = egress
        .flush_transmit_bounded(&CancellationToken::new(), PUSH_FLUSH_TIMEOUT)
        .await;
    assert!(
        matches!(outcome, egress::FlushOutcome::MuxFailed(_)),
        "a drain error came back as {outcome:?}"
    );
    assert!(
        !matches!(flush_result(&outcome), FlushResult::Flushed),
        "the session is not told the flush succeeded"
    );
}

/// Laps the discontinuity replays run, each one a fresh timeline after a
/// `Discontinuity` that restarts the timestamps.
const LAPS: usize = 5;
/// SCTE-35 `stream_type` (ANSI/SCTE 35 §8.1, user private 0x86).
const SCTE35_STREAM_TYPE: u8 = 0x86;
/// Media samples between two SCTE-35 cues in the cue replays.
const CUE_EVERY: usize = 50;

/// An SCTE-35 track: `splice_info_section`s carried on their own PID.
fn scte35_spec(track_id: TrackId) -> TrackSpec {
    TrackSpec::new(
        track_id,
        test_harness::values::timescale(90_000),
        transmux::CodecConfig::Data {
            identity: transmux::ir::DataIdentity::Ts {
                stream_type: SCTE35_STREAM_TYPE,
                descriptors: Vec::new(),
                carriage: transmux::ir::DataCarriage::Sections,
            },
        },
    )
}

/// One untimed SCTE-35 `splice_null` cue.
fn scte35_cue() -> Sample {
    let section = scte35_splice::SpliceInfoSection::new_clear(
        scte35_splice::commands::AnyCommand::SpliceNull(scte35_splice::commands::SpliceNull),
        scte35_splice::descriptor_loop::SpliceDescriptorLoop::new(&[]),
    );
    let bytes = broadcast_core::Serialize::try_to_bytes(&section).expect("a splice_null section");
    Sample::new(bytes, None, None, None, true).expect("an untimed cue")
}

/// What one lapped replay produced, and the units the receiver must see.
struct LappedReplay {
    stream: Vec<u8>,
    delivered_units: usize,
    max_held: usize,
}

/// Replay `rel` `laps` times through the production egress sequence (one
/// sample per driving-loop iteration, calling the egress exactly as
/// `drive_push` does), a
/// `Discontinuity` between laps with each lap's timestamps restarting, with an
/// SCTE-35 cue every `CUE_EVERY` samples when `cues` is set, then close it as
/// a graceful close does.
async fn replay_laps(rel: &str, laps: usize, cues: bool) -> LappedReplay {
    let (mut specs, samples) = emission_order(rel);
    let cue_track = other_id(&specs.iter().collect::<Vec<_>>());
    if cues {
        specs.push(scte35_spec(cue_track));
    }
    let video_tracks: Vec<TrackId> = specs
        .iter()
        .filter(|s| s.config.is_video())
        .map(|s| s.track_id)
        .collect();
    let transport = CapturingTsTransport::connect("", &())
        .await
        .expect("connect");
    let mut egress = egress::PushTransportEgress::new(transport);
    assert!(
        matches!(
            media_plane::egress::PushEgress::negotiate(&mut egress, &specs),
            media_plane::egress::NegotiationOutcome::Accepted(_)
        ),
        "{rel}: negotiate"
    );
    let cancel = CancellationToken::new();
    let mut gate_open = false;
    let mut delivered_units = 0;
    let mut max_held = 0;
    let mut lap_items: Vec<(TrackId, Sample)> = Vec::new();
    for (index, (track_id, sample)) in samples.into_iter().enumerate() {
        if cues && index % CUE_EVERY == 0 {
            lap_items.push((cue_track, scte35_cue()));
        }
        lap_items.push((track_id, sample));
    }
    for lap in 0..laps {
        if lap > 0 {
            media_plane::egress::PushEgress::send(&mut egress, &SampleCursorItem::Discontinuity)
                .expect("discontinuity");
        }
        for (track_id, sample) in &lap_items {
            let video = video_tracks.contains(track_id);
            gate_open = gate_open || (video && sample.flags.is_sync);
            if gate_open {
                delivered_units += 1;
            }
            media_plane::egress::PushEgress::send(
                &mut egress,
                &SampleCursorItem::Timed {
                    track_id: *track_id,
                    sample: sample.clone(),
                },
            )
            .expect("send");
            let outcome = egress
                .flush_transmit_bounded(&cancel, PUSH_FLUSH_TIMEOUT)
                .await;
            assert!(
                matches!(outcome, egress::FlushOutcome::Flushed),
                "{rel}: flush"
            );
            let held = egress
                .transport_mut()
                .mux
                .as_ref()
                .map_or(0, |mux| mux.interleave.held_samples());
            max_held = max_held.max(held);
        }
    }
    finish_and_close(&mut egress, "").await;
    let stream = core::mem::take(&mut egress.transport_mut().written);
    LappedReplay {
        stream,
        delivered_units,
        max_held,
    }
}

/// `(discontinuity flags per PID, backward PCR steps, flagged backward PCR
/// steps)`: a backward step is flagged when the packet carrying the later PCR
/// sets `discontinuity_indicator`.
fn break_marks(stream: &[u8]) -> (std::collections::BTreeMap<u16, usize>, usize, usize) {
    let mut flags = std::collections::BTreeMap::new();
    for packet in stream
        .chunks_exact(PKT)
        .filter_map(|raw| TsPacket::parse(raw).ok())
    {
        if let Some(Ok(field)) = packet.adaptation_field()
            && field.discontinuity_indicator
        {
            *flags.entry(packet.header.pid.value()).or_insert(0) += 1;
        }
    }
    let anchors = pcr_anchors(stream);
    let pcr_pid = anchors.first().expect("a first PCR").0;
    let pcrs: Vec<(u64, bool)> = anchors
        .into_iter()
        .filter(|a| a.0 == pcr_pid)
        .map(|a| (a.1, a.2))
        .collect();
    let backward: Vec<bool> = pcrs
        .windows(2)
        .filter(|pair| pcr_signed_distance(pair[0].0, pair[1].0) < 0)
        .map(|pair| pair[1].1)
        .collect();
    let flagged = backward.iter().filter(|flagged| **flagged).count();
    (flags, backward.len(), flagged)
}

/// Assert one lapped replay: one flagged PCR step and one mark per PID per
/// break, no PCR of the old timeline after a break, every unit delivered.
fn assert_laps(rel: &str, replay: &LappedReplay) {
    let breaks = LAPS - 1;
    let (flags, backward, flagged) = break_marks(&replay.stream);
    assert_eq!(
        (backward, flagged),
        (breaks, breaks),
        "{rel}: (backward PCR steps, flagged ones) over {LAPS} laps"
    );
    assert!(
        flags.values().all(|count| *count == breaks),
        "{rel}: discontinuity marks per PID {flags:?}, expected {breaks} each"
    );
    assert_eq!(
        pes_starts(&replay.stream),
        replay.delivered_units,
        "{rel}: units delivered"
    );
    assert!(
        replay.max_held > 0,
        "{rel}: the interleave never held a sample"
    );
    let psi_ms = u64::try_from(transmux::DEFAULT_PSI_INTERVAL.as_millis()).expect("small");
    match test_harness::ts_timeline::check_reordered(&replay.stream, psi_ms) {
        Ok(report) => assert_eq!(report.flagged_pcrs, breaks, "{rel}: flagged PCRs"),
        Err(violation) => panic!("{rel}: {violation}"),
    }
}

/// Five laps of each capture in `StreamingTsDemux`'s emission order with a
/// `Discontinuity` between them, through the production egress sequence: the
/// interleave holds samples between iterations, each break is one flagged PCR
/// step and one mark per PID, no other PCR steps backwards, and the fills never
/// carry the old timeline's PCR after a break.
#[tokio::test]
async fn laps_with_discontinuities_flag_each_break_once() {
    for rel in REPLAYED {
        assert_laps(rel, &replay_laps(rel, LAPS, false).await);
    }
}

/// The same laps with SCTE-35 cues in the stream.
#[tokio::test]
async fn laps_with_discontinuities_and_scte35_cues_flag_each_break_once() {
    for rel in REPLAYED {
        assert_laps(rel, &replay_laps(rel, LAPS, true).await);
    }
}

/// The message a stalling transport cuts off part-way.
const STALLED_MESSAGE: usize = 3;
/// How long the stalled write blocks.
const STALL: Duration = Duration::from_secs(2);
/// When the push is cancelled, while the write is still stalled.
const CANCEL_AT: Duration = Duration::from_secs(1);

/// A TS push transport that writes the first half of one message's packets,
/// then blocks: a write cut off mid-message.
struct StallingTsTransport {
    mux: TsPushMux,
    written: Arc<std::sync::Mutex<Vec<u8>>>,
    messages: usize,
}

#[async_trait::async_trait]
impl PushTransport for StallingTsTransport {
    type Config = Arc<std::sync::Mutex<Vec<u8>>>;
    type Error = CapturingError;

    async fn connect(_url: &str, config: &Self::Config) -> Result<Self, Self::Error> {
        Ok(Self {
            mux: TsPushMux::new(),
            written: Arc::clone(config),
            messages: 0,
        })
    }

    async fn send(&mut self, data: &[u8]) -> Result<(), Self::Error> {
        self.messages += 1;
        if self.messages == STALLED_MESSAGE {
            let half = data.len() / PKT / 2 * PKT;
            self.written
                .lock()
                .map_err(|_| CapturingError)?
                .extend_from_slice(&data[..half]);
            tokio::time::sleep(STALL).await;
            self.written
                .lock()
                .map_err(|_| CapturingError)?
                .extend_from_slice(&data[half..]);
            return Ok(());
        }
        self.written
            .lock()
            .map_err(|_| CapturingError)?
            .extend_from_slice(data);
        Ok(())
    }

    fn media_muxer(&mut self) -> Option<&mut dyn MediaMuxer> {
        Some(&mut self.mux)
    }

    fn close(&mut self) {}
}

/// Continuity-counter errors a receiver sees in `stream` (ISO/IEC 13818-1
/// §2.4.3.3): a payload-carrying packet whose counter is not the previous
/// one on its PID plus one, unless it is flagged discontinuous.
fn continuity_errors(stream: &[u8]) -> usize {
    let mut last = std::collections::BTreeMap::new();
    let mut errors = 0;
    for packet in stream
        .chunks_exact(PKT)
        .filter_map(|raw| TsPacket::parse(raw).ok())
    {
        let pid = packet.header.pid.value();
        if packet.payload.is_none() {
            continue;
        }
        let cc = packet.header.continuity_counter.value();
        let flagged =
            matches!(packet.adaptation_field(), Some(Ok(field)) if field.discontinuity_indicator);
        if let Some(previous) = last.insert(pid, cc)
            && !flagged
            && cc != previous.wrapping_add(1) & 0x0F
        {
            errors += 1;
        }
    }
    errors
}

/// A push cancelled while a write is cut off mid-message closes without
/// writing the muxer's held tail after the partial message: the receiver
/// sees no continuity-counter error.
#[tokio::test(start_paused = true)]
async fn a_cancelled_partial_write_gets_no_tail() {
    let (video, audio) = fixture_specs();
    let trunk = media_plane::trunk::Trunk::new(crate::source::base_trunk_config());
    let writer = trunk.writer().expect("the writer is free");
    writer.set_tracks(vec![video.clone(), audio.clone()]);
    let written = Arc::new(std::sync::Mutex::new(Vec::new()));
    let cancel = CancellationToken::new();
    let push = drive_push::<StallingTsTransport>(
        Arc::clone(&trunk),
        "push://receiver/live".to_string(),
        Arc::clone(&written),
        PushFormat::Ts,
        crate::config::default_push_reconnect(),
        cancel.clone(),
    );
    let publish = async {
        tokio::time::sleep(SETTLE).await;
        for frame in 0..HELD_FRAMES {
            let frame_ms = frame * FRAME_MS;
            let ticks = frame_ms * i64::from(video.timescale.get()) / 1_000;
            writer.publish(
                video.track_id,
                media_plane::trunk::RetentionClass::Timed,
                video_frame(ticks),
            );
            for step in 0..AUDIO_PER_FRAME {
                let audio_ms = frame_ms + step * AUDIO_MS;
                let ticks = audio_ms * i64::from(audio.timescale.get()) / 1_000;
                writer.publish(
                    audio.track_id,
                    media_plane::trunk::RetentionClass::Timed,
                    audio_frame(ticks),
                );
            }
            tokio::task::yield_now().await;
        }
        tokio::time::sleep(CANCEL_AT).await;
        cancel.cancel();
    };
    tokio::join!(push, publish);
    let stream = written.lock().expect("written").clone();
    assert!(!stream.is_empty(), "the push wrote before it stalled");
    assert_eq!(
        continuity_errors(&stream),
        0,
        "the receiver sees a continuity error after the cut-off message"
    );
}

/// A TS push transport whose peer dies when the test says so: every write
/// after that blocks for ever, and the graceful close (the SRT shutdown)
/// records that it ran.
struct DyingPeerTransport {
    mux: TsPushMux,
    state: Arc<DyingPeer>,
}

/// What the test and a [`DyingPeerTransport`] share.
#[derive(Default)]
struct DyingPeer {
    dead: std::sync::atomic::AtomicBool,
    shutdown_sent: std::sync::atomic::AtomicBool,
}

#[async_trait::async_trait]
impl PushTransport for DyingPeerTransport {
    type Config = Arc<DyingPeer>;
    type Error = CapturingError;

    async fn connect(_url: &str, config: &Self::Config) -> Result<Self, Self::Error> {
        Ok(Self {
            mux: TsPushMux::new(),
            state: Arc::clone(config),
        })
    }

    async fn send(&mut self, _data: &[u8]) -> Result<(), Self::Error> {
        if self.state.dead.load(Ordering::Relaxed) {
            std::future::pending::<()>().await;
        }
        Ok(())
    }

    fn media_muxer(&mut self) -> Option<&mut dyn MediaMuxer> {
        Some(&mut self.mux)
    }

    fn close(&mut self) {}

    async fn close_gracefully(&mut self) -> Result<(), Self::Error> {
        self.state.shutdown_sent.store(true, Ordering::Relaxed);
        Ok(())
    }
}

/// A push cancelled while its peer is dead still closes gracefully (sends
/// the SRT shutdown) within the egress rebind grace: the held tail's write is
/// bounded shorter than that grace, and a message transport's graceful close
/// runs after the cut-off.
#[tokio::test(start_paused = true)]
async fn a_close_to_a_dead_peer_shuts_down_within_the_rebind_grace() {
    let (video, audio) = fixture_specs();
    let mut silent = audio.clone();
    silent.track_id = other_id(&[&video, &audio]);
    let trunk = media_plane::trunk::Trunk::new(crate::source::base_trunk_config());
    let writer = trunk.writer().expect("the writer is free");
    writer.set_tracks(vec![video.clone(), audio.clone(), silent]);
    let peer = Arc::new(DyingPeer::default());
    let cancel = CancellationToken::new();
    let push = drive_push::<DyingPeerTransport>(
        Arc::clone(&trunk),
        "push://receiver/live".to_string(),
        Arc::clone(&peer),
        PushFormat::Ts,
        crate::config::default_push_reconnect(),
        cancel.clone(),
    );
    let mut push = std::pin::pin!(push);
    let publish = async {
        tokio::time::sleep(SETTLE).await;
        for frame in 0..HELD_FRAMES {
            let ticks = frame * FRAME_MS * i64::from(video.timescale.get()) / 1_000;
            writer.publish(
                video.track_id,
                media_plane::trunk::RetentionClass::Timed,
                video_frame(ticks),
            );
        }
        tokio::time::sleep(SETTLE).await;
        peer.dead.store(true, Ordering::Relaxed);
        cancel.cancel();
    };
    tokio::select! {
        _ = &mut push => panic!("the push ended before its cancel"),
        () = publish => {}
    }
    let closed = tokio::time::timeout(crate::defaults::EGRESS_REBIND_GRACE, &mut push).await;
    assert!(closed.is_ok(), "the close outlived the rebind grace");
    assert!(
        peer.shutdown_sent.load(Ordering::Relaxed),
        "the graceful close (SRT shutdown) ran"
    );
}

/// Seeds of the multi-timeline streams replayed through the push egress.
const EGRESS_SEEDS: u64 = 50;

/// Seeded multi-timeline streams (no PCR PID change: the egress fixes the
/// track set at negotiation) through the production egress sequence and the
/// graceful close: the output keeps the TS invariants across every seam and
/// delivers every sample the live-join gate admits.
#[tokio::test]
async fn seeded_multi_timeline_streams_through_the_push_egress_keep_the_ts_invariants() {
    use test_harness::ts_timeline::{Tracks, check, stream};
    use transmux::mux_stage::MuxInput;
    let cue = scte35_cue().data.to_vec();
    let tracks = Tracks::from_fixture(cue);
    let psi_ms = u64::try_from(transmux::DEFAULT_PSI_INTERVAL.as_millis()).expect("small");
    for seed in 0..EGRESS_SEEDS {
        let generated = stream(seed, &tracks, false);
        let specs: Vec<TrackSpec> = generated
            .inputs
            .iter()
            .filter_map(|input| match input {
                MuxInput::Track(spec) => Some((**spec).clone()),
                _ => None,
            })
            .collect();
        let transport = CapturingTsTransport::connect("", &())
            .await
            .expect("connect");
        let mut egress = egress::PushTransportEgress::new(transport);
        assert!(
            matches!(
                media_plane::egress::PushEgress::negotiate(&mut egress, &specs),
                media_plane::egress::NegotiationOutcome::Accepted(_)
            ),
            "seed {seed}: negotiate"
        );
        let cancel = CancellationToken::new();
        let mut gate_open = false;
        let mut admitted = 0;
        let mut break_pending = false;
        let mut breaks = 0;
        for input in generated.inputs {
            let item = match input {
                MuxInput::Sample { track, sample } => {
                    gate_open =
                        gate_open || (track == tracks.video.track_id && sample.flags.is_sync);
                    admitted += usize::from(gate_open);
                    if gate_open && break_pending {
                        breaks += 1;
                        break_pending = false;
                    }
                    SampleCursorItem::Timed {
                        track_id: track,
                        sample,
                    }
                }
                MuxInput::Discontinuity { .. } => {
                    break_pending = true;
                    SampleCursorItem::Discontinuity
                }
                _ => continue,
            };
            media_plane::egress::PushEgress::send(&mut egress, &item).expect("send");
            let outcome = egress
                .flush_transmit_bounded(&cancel, PUSH_FLUSH_TIMEOUT)
                .await;
            assert!(
                matches!(outcome, egress::FlushOutcome::Flushed),
                "seed {seed}: flush"
            );
        }
        finish_and_close(&mut egress, "").await;
        let bytes = core::mem::take(&mut egress.transport_mut().written);
        match check(&bytes, psi_ms) {
            Ok(report) => assert_eq!(
                (report.units, report.flagged_pcrs),
                (admitted, breaks),
                "seed {seed}: (units delivered, flagged PCRs)"
            ),
            Err(violation) => panic!(
                "seed {seed} (bases {:?} ms): {violation}",
                generated.bases_ms
            ),
        }
    }
}

/// How long the UDP receiver waits for another datagram before it takes the
/// push as over: far longer than any pacing gap of the stream.
const RECEIVE_IDLE: Duration = Duration::from_millis(1_200);
/// How long the UDP receiver waits for the first datagram: the interleave
/// holds every sample until the close, so nothing arrives before it.
const FIRST_DATAGRAM_WAIT: Duration = Duration::from_secs(10);

/// A paced UDP push (raw TS over `udp://`) cancelled gracefully finishes its
/// decode-order interleave and paces the held tail out within
/// `PUSH_CLOSE_FLUSH_TIMEOUT`: every held sample reaches the receiver and the
/// whole close ends inside that bound.
#[tokio::test]
async fn a_paced_udp_push_graceful_close_delivers_the_interleave_tail_within_the_close_bound() {
    let (video, audio) = fixture_specs();
    let mut silent = audio.clone();
    silent.track_id = other_id(&[&video, &audio]);
    let receiver = tokio::net::UdpSocket::bind("127.0.0.1:0")
        .await
        .expect("bind the receiver");
    let addr = receiver.local_addr().expect("receiver address");
    let trunk = media_plane::trunk::Trunk::new(crate::source::base_trunk_config());
    let writer = trunk.writer().expect("the writer is free");
    writer.set_tracks(vec![video.clone(), audio.clone(), silent]);
    let cancel = CancellationToken::new();
    let push = drive_push::<UdpTransport>(
        Arc::clone(&trunk),
        format!("udp://{addr}"),
        UdpTransportConfig::default(),
        PushFormat::Ts,
        crate::config::default_push_reconnect(),
        cancel.clone(),
    );
    let mut cancelled_at = None;
    let publish = async {
        tokio::time::sleep(SETTLE).await;
        for frame in 0..HELD_FRAMES {
            let frame_ms = frame * FRAME_MS;
            let ticks = frame_ms * i64::from(video.timescale.get()) / 1_000;
            writer.publish(
                video.track_id,
                media_plane::trunk::RetentionClass::Timed,
                video_frame(ticks),
            );
            for step in 0..AUDIO_PER_FRAME {
                let audio_ms = frame_ms + step * AUDIO_MS;
                let ticks = audio_ms * i64::from(audio.timescale.get()) / 1_000;
                writer.publish(
                    audio.track_id,
                    media_plane::trunk::RetentionClass::Timed,
                    audio_frame(ticks),
                );
            }
        }
        tokio::time::sleep(SETTLE).await;
        cancelled_at = Some(tokio::time::Instant::now());
        cancel.cancel();
    };
    let mut received = Vec::new();
    let receive = async {
        let mut buffer = vec![0u8; u16::MAX.into()];
        loop {
            let wait = if received.is_empty() {
                FIRST_DATAGRAM_WAIT
            } else {
                RECEIVE_IDLE
            };
            let Ok(Ok(len)) = tokio::time::timeout(wait, receiver.recv(&mut buffer)).await else {
                break;
            };
            received.extend_from_slice(&buffer[..len]);
        }
    };
    let push = async {
        let metrics = push.await;
        (metrics, tokio::time::Instant::now())
    };
    let ((metrics, returned_at), (), ()) = tokio::join!(push, publish, receive);
    let closed_after = cancelled_at.map(|at| returned_at.duration_since(at));
    let published = usize::try_from(HELD_FRAMES * (1 + AUDIO_PER_FRAME)).expect("small");
    assert_eq!(
        metrics.samples_sent(),
        published as u64,
        "the push took every sample"
    );
    assert_eq!(
        pes_starts(&received),
        published,
        "every sample the interleave held reaches the UDP receiver at a graceful close"
    );
    assert!(
        closed_after.is_some_and(|after| after <= crate::defaults::PUSH_CLOSE_FLUSH_TIMEOUT),
        "the graceful close took {closed_after:?}, over the close bound"
    );
}

/// A UDP push to a loopback receiver reports what it sent to its status, and
/// the status's counts are the push's own `PushMetrics`.
#[cfg(all(feature = "whip", feature = "whep"))]
#[tokio::test]
async fn a_udp_push_reports_its_counts_to_its_status() {
    crate::prometheus::install();
    let (video, audio) = fixture_specs();
    let receiver = tokio::net::UdpSocket::bind("127.0.0.1:0")
        .await
        .expect("bind the receiver");
    let addr = receiver.local_addr().expect("receiver address");
    let trunk = media_plane::trunk::Trunk::new(crate::source::base_trunk_config());
    let writer = trunk.writer().expect("the writer is free");
    writer.set_tracks(vec![video.clone(), audio.clone()]);
    let status = crate::push::status::PushOutputStatus::new("pushmet-udp", "udp_push", 3);
    let cancel = CancellationToken::new();
    let push = drive_push_reporting::<UdpTransport>(
        Arc::clone(&trunk),
        format!("udp://{addr}"),
        UdpTransportConfig::default(),
        crate::config::default_push_reconnect(),
        cancel.clone(),
        Arc::clone(&status),
    );
    let publish = async {
        tokio::time::sleep(SETTLE).await;
        for frame in 0..HELD_FRAMES {
            let ticks = frame * FRAME_MS * i64::from(video.timescale.get()) / 1_000;
            writer.publish(
                video.track_id,
                media_plane::trunk::RetentionClass::Timed,
                video_frame(ticks),
            );
        }
        tokio::time::sleep(SETTLE).await;
        assert_eq!(status.state(), crate::push::status::PushState::Live);
        cancel.cancel();
    };
    let (metrics, ()) = tokio::join!(push, publish);
    let report = status.report();
    assert_eq!(report.units_sent, metrics.samples_sent());
    assert_eq!(report.bytes_sent, metrics.bytes_sent());
    assert!(report.units_sent > 0 && report.bytes_sent > 0, "{report:?}");
    assert_eq!(report.kind, "udp_push");
    drop(receiver);
}

/// An RTMP or RTSP push to a port nothing listens on shows as backing off,
/// with the error scrubbed of the destination's secrets.
#[cfg(all(feature = "whip", feature = "whep"))]
#[tokio::test]
async fn a_push_to_a_dead_tcp_port_shows_as_backing_off() {
    crate::prometheus::install();
    let closed =
        std::net::SocketAddr::from(([127, 0, 0, 1], test_fixtures::process::refusing_tcp_port()));
    let (video, _) = fixture_specs();
    let rtsp_url = format!("rtsp://admin:hunter2@{closed}/STREAMKEY123?token=abc");
    let rtmp_url = format!("rtmp://admin:hunter2@{closed}/live/STREAMKEY123?token=abc");
    let rtmp_target =
        rtmp_runtime::target::RtmpTarget::parse_or_default(&rtmp_url, "live", "").expect("target");
    let rtsp_trunk = media_plane::trunk::Trunk::new(crate::source::base_trunk_config());
    rtsp_trunk
        .writer()
        .expect("writer")
        .set_tracks(vec![video.clone()]);
    let rtmp_trunk = media_plane::trunk::Trunk::new(crate::source::base_trunk_config());
    rtmp_trunk
        .writer()
        .expect("writer")
        .set_tracks(vec![video.clone()]);
    let rtsp_status =
        crate::push::status::PushOutputStatus::new("pushmet-rtsp-dead", "rtsp_push", 0);
    let rtmp_status =
        crate::push::status::PushOutputStatus::new("pushmet-rtmp-dead", "rtmp_push", 0);
    let cancel = CancellationToken::new();
    let rtsp = drive_push_reporting::<RtspTransport>(
        rtsp_trunk,
        rtsp_url,
        RtspTransportConfig::default(),
        crate::config::default_push_reconnect(),
        cancel.clone(),
        Arc::clone(&rtsp_status),
    );
    let rtmp = drive_push_reporting::<RtmpTransport>(
        rtmp_trunk,
        rtmp_url,
        RtmpTransportConfig::new(rtmp_target, crate::source::default_timeouts()),
        crate::config::default_push_reconnect(),
        cancel.clone(),
        Arc::clone(&rtmp_status),
    );
    let watch = async {
        for (route, status) in [
            ("pushmet-rtsp-dead", &rtsp_status),
            ("pushmet-rtmp-dead", &rtmp_status),
        ] {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
            while status.state() != crate::push::status::PushState::BackingOff {
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "{route}: no backing off"
                );
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            let report = status.report();
            assert!(report.last_error.is_some(), "{route}: {report:?}");
            let render = crate::prometheus::install().render();
            let ours: String = render.lines().filter(|l| l.contains(route)).collect();
            crate::testutil::assert_no_push_secret(&ours);
            crate::testutil::assert_no_push_secret(&serde_json::to_string(&report).expect("json"));
        }
        cancel.cancel();
    };
    let (_, _, ()) = tokio::join!(rtsp, rtmp, watch);
}

/// What a [`SenderReportStall`] sender saw.
#[cfg(all(feature = "whip", feature = "whep"))]
#[derive(Default)]
struct StallRecord {
    /// Whether the first sender report send stalls.
    stall_first_report: bool,
    /// Every RTP payload sent to the data port, in order.
    data: Vec<Vec<u8>>,
    /// The RTP sequence number of each of them.
    seqs: Vec<u16>,
    /// Sender reports delivered to the RTCP port.
    reports: usize,
    /// Whether the first sender report send is blocked right now.
    blocked: bool,
}

/// A datagram sender whose first send to the RTCP port never completes (the
/// RTCP sender report stalls once); everything else is recorded.
#[cfg(all(feature = "whip", feature = "whep"))]
struct SenderReportStall {
    record: Arc<std::sync::Mutex<StallRecord>>,
    stalled_once: bool,
}

#[cfg(all(feature = "whip", feature = "whep"))]
#[async_trait::async_trait]
impl udp::TestSend for SenderReportStall {
    async fn send_to(
        &mut self,
        datagram: &[u8],
        dst: std::net::SocketAddr,
    ) -> std::io::Result<usize> {
        let rtcp = dst.port() % 2 == 1;
        if rtcp && !self.stalled_once {
            self.stalled_once = true;
            if let Ok(mut record) = self.record.lock() {
                record.blocked = true;
            }
            std::future::pending::<()>().await;
        }
        if let Ok(mut record) = self.record.lock() {
            if rtcp {
                record.reports += 1;
            } else if let Ok(packet) =
                <rtp_packet::RtpPacket as broadcast_core::Parse>::parse(datagram)
            {
                record.seqs.push(packet.sequence_number.get());
                record.data.push(packet.payload.to_vec());
            }
        }
        Ok(datagram.len())
    }
}

/// An `rtp://` push whose RTCP sender report stalls once.
#[cfg(all(feature = "whip", feature = "whep"))]
struct StallingReportTransport {
    inner: UdpTransport,
}

#[cfg(all(feature = "whip", feature = "whep"))]
#[async_trait::async_trait]
impl PushTransport for StallingReportTransport {
    type Config = Arc<std::sync::Mutex<StallRecord>>;
    type Error = UdpPushError;

    async fn connect(url: &str, config: &Self::Config) -> Result<Self, Self::Error> {
        let mut inner = UdpTransport::connect(url, &UdpTransportConfig::default()).await?;
        let stall = config.lock().is_ok_and(|record| record.stall_first_report);
        inner.set_test_sender(Box::new(SenderReportStall {
            record: Arc::clone(config),
            stalled_once: !stall,
        }));
        Ok(Self { inner })
    }

    async fn send(&mut self, data: &[u8]) -> Result<(), Self::Error> {
        self.inner.send(data).await
    }

    async fn write_message_within(
        &mut self,
        message: &[u8],
        limit: Duration,
    ) -> WriteOutcome<Self::Error> {
        self.inner.write_message_within(message, limit).await
    }

    fn resumes_interrupted_writes(&self) -> bool {
        self.inner.resumes_interrupted_writes()
    }

    fn media_muxer(&mut self) -> Option<&mut dyn MediaMuxer> {
        self.inner.media_muxer()
    }

    fn close(&mut self) {
        self.inner.close();
    }
}

/// A UDP/RTP push cancelled while a sender report send is stalled, after the
/// message's data has left, closes gracefully: the message is not sent again
/// (no duplicate TS), and the decode-order interleave's held tail follows it
/// (every sample delivered once). A transport that could not resume its cut-off
/// write would drop that tail instead.
#[cfg(all(feature = "whip", feature = "whep"))]
#[tokio::test(start_paused = true)]
async fn a_udp_push_cancelled_in_a_sender_report_closes_with_no_duplicate_and_its_tail() {
    let (video, audio) = fixture_specs();
    let trunk = media_plane::trunk::Trunk::new(crate::source::base_trunk_config());
    let writer = trunk.writer().expect("the writer is free");
    writer.set_tracks(vec![video.clone(), audio.clone()]);
    let record = Arc::new(std::sync::Mutex::new(StallRecord {
        stall_first_report: true,
        ..StallRecord::default()
    }));
    let cancel = CancellationToken::new();
    let push = drive_push::<StallingReportTransport>(
        Arc::clone(&trunk),
        "rtp://127.0.0.1:9600".to_string(),
        Arc::clone(&record),
        PushFormat::Ts,
        crate::config::default_push_reconnect(),
        cancel.clone(),
    );
    let publish = async {
        tokio::time::sleep(SETTLE).await;
        for frame in 0..HELD_FRAMES {
            let frame_ms = frame * FRAME_MS;
            let ticks = frame_ms * i64::from(video.timescale.get()) / 1_000;
            writer.publish(
                video.track_id,
                media_plane::trunk::RetentionClass::Timed,
                video_frame(ticks),
            );
            for step in 0..AUDIO_PER_FRAME {
                let audio_ms = frame_ms + step * AUDIO_MS;
                let ticks = audio_ms * i64::from(audio.timescale.get()) / 1_000;
                writer.publish(
                    audio.track_id,
                    media_plane::trunk::RetentionClass::Timed,
                    audio_frame(ticks),
                );
            }
        }
        tokio::time::sleep(SETTLE).await;
        assert!(
            record.lock().map(|r| r.blocked).unwrap_or(false),
            "the push is stalled in its first sender report"
        );
        cancel.cancel();
    };
    let (metrics, ()) = tokio::join!(push, publish);
    let published = usize::try_from(HELD_FRAMES * (1 + AUDIO_PER_FRAME)).expect("small");
    assert_eq!(
        metrics.samples_sent(),
        published as u64,
        "the push took every sample"
    );
    let record = record.lock().expect("the record");
    let stream: Vec<u8> = record.data.concat();
    assert_eq!(
        pes_starts(&stream),
        published,
        "every sample delivered exactly once: no resent message, the held tail written"
    );
    assert!(
        record.reports >= 1,
        "the stalled sender report is delivered at the close"
    );
}

/// Video frames of the long-tail scenario: six seconds.
#[cfg(all(feature = "whip", feature = "whep"))]
const LONG_TAIL_FRAMES: i64 = 150;
/// How far the video's decode times run ahead of the audio's in the
/// long-tail scenario.
#[cfg(all(feature = "whip", feature = "whep"))]
const VIDEO_AHEAD_MS: i64 = 5_000;
/// How long the long-tail scenario lets the push pace out what its
/// interleave released before it cancels (the samples are published in real
/// time, one video frame per frame period).
#[cfg(all(feature = "whip", feature = "whep"))]
const LONG_TAIL_RELEASED: Duration = Duration::from_secs(1);

/// A held tail longer than `PUSH_CLOSE_FLUSH_TIMEOUT` of PCR time: the audio
/// keeps sending five seconds of media behind the video, so the interleave
/// holds five seconds of video, which the graceful close paces out until the
/// bound cuts it. The cut falls on a whole datagram: every RTP payload is
/// whole TS packets, the RTP sequence is gapless, and the close returns
/// before the egress rebind grace.
#[cfg(all(feature = "whip", feature = "whep"))]
#[tokio::test(start_paused = true)]
async fn a_held_tail_longer_than_the_close_bound_is_cut_cleanly_at_it() {
    let (video, audio) = fixture_specs();
    let trunk = media_plane::trunk::Trunk::new(crate::source::base_trunk_config());
    let writer = trunk.writer().expect("the writer is free");
    writer.set_tracks(vec![video.clone(), audio.clone()]);
    let record = Arc::new(std::sync::Mutex::new(StallRecord::default()));
    let cancel = CancellationToken::new();
    let push = drive_push::<StallingReportTransport>(
        Arc::clone(&trunk),
        "rtp://127.0.0.1:9602".to_string(),
        Arc::clone(&record),
        PushFormat::Ts,
        crate::config::default_push_reconnect(),
        cancel.clone(),
    );
    let mut cancelled_at = None;
    let publish = async {
        tokio::time::sleep(SETTLE).await;
        for frame in 0..LONG_TAIL_FRAMES {
            let audio_ms = frame * FRAME_MS;
            let video_ms = audio_ms + VIDEO_AHEAD_MS;
            writer.publish(
                video.track_id,
                media_plane::trunk::RetentionClass::Timed,
                video_frame(video_ms * i64::from(video.timescale.get()) / 1_000),
            );
            for step in 0..AUDIO_PER_FRAME {
                let ms = audio_ms + step * AUDIO_MS;
                writer.publish(
                    audio.track_id,
                    media_plane::trunk::RetentionClass::Timed,
                    audio_frame(ms * i64::from(audio.timescale.get()) / 1_000),
                );
            }
            tokio::time::sleep(Duration::from_millis(FRAME_MS.unsigned_abs())).await;
        }
        tokio::time::sleep(LONG_TAIL_RELEASED).await;
        cancelled_at = Some(tokio::time::Instant::now());
        cancel.cancel();
    };
    let push = async {
        let metrics = push.await;
        (metrics, tokio::time::Instant::now())
    };
    let ((metrics, returned_at), ()) = tokio::join!(push, publish);
    let published = usize::try_from(LONG_TAIL_FRAMES * (1 + AUDIO_PER_FRAME)).expect("small");
    assert_eq!(
        metrics.samples_sent(),
        published as u64,
        "the push took every sample"
    );
    let closed_after = cancelled_at.map(|at| returned_at.duration_since(at));
    assert!(
        closed_after.is_some_and(|after| after >= crate::defaults::PUSH_CLOSE_FLUSH_TIMEOUT
            && after < crate::defaults::EGRESS_REBIND_GRACE),
        "the close ran to the bound and returned before the rebind grace: {closed_after:?}"
    );
    let record = record.lock().expect("the record");
    assert!(
        record
            .data
            .iter()
            .all(|payload| !payload.is_empty() && payload.len() % mpeg_ts::ts::TS_PACKET_SIZE == 0),
        "every datagram carries whole TS packets"
    );
    assert!(
        record
            .seqs
            .windows(2)
            .all(|pair| pair[1] == pair[0].wrapping_add(1)),
        "the RTP sequence is gapless up to the cut"
    );
    let delivered = pes_starts(&record.data.concat());
    assert!(
        delivered < published,
        "the tail is cut at the bound: {delivered} of {published} samples delivered"
    );
}

#[test]
fn a_push_data_sample_leaves_before_the_next_data_sample_arrives() {
    let (video, _) = fixture_specs();
    let data = data_spec(other_id(&[&video]));
    let mut mux = TsPushMux::new();
    mux.set_tracks(&[video.clone(), data.clone()])
        .expect("announce tracks");
    let mut out = Vec::new();
    for frame in 0..4 {
        for chunk in mux
            .encode_sample(video.track_id, &video_frame(frame * i64::from(FRAME_TICKS)))
            .expect("encode video")
        {
            out.extend_from_slice(&chunk);
        }
        for chunk in mux.drain_ready().expect("drain") {
            out.extend_from_slice(&chunk);
        }
    }
    let marker = vec![0xABu8; 16];
    let sample = Sample::timed(marker.clone(), 9_000, 9_000, None);
    for chunk in mux
        .encode_sample(data.track_id, &sample)
        .expect("encode data")
    {
        out.extend_from_slice(&chunk);
    }
    for chunk in mux
        .encode_sample(video.track_id, &video_frame(6 * i64::from(FRAME_TICKS)))
        .expect("encode video")
    {
        out.extend_from_slice(&chunk);
    }
    for chunk in mux.drain_ready().expect("drain") {
        out.extend_from_slice(&chunk);
    }
    assert!(
        out.windows(marker.len())
            .any(|window| window == marker.as_slice()),
        "the data sample did not leave before the next data sample arrived"
    );
}
