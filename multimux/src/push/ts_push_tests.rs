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
    /// PAT and PMT packets the branch writes: the decode-ordered input keeps
    /// the 100 ms PSI repetition over the whole stream, audio tail included
    /// (`main`'s audio fed ahead of video skipped repetitions, leaving a
    /// 480 ms PAT gap in france2.ts, and its tail had none).
    psi_branch: usize,
}

const MAIN_REPLAYS: [MainReplay; 3] = [
    MainReplay {
        rel: "ts/h264-aac.ts",
        bytes: 90_992,
        fills: 0,
        psi: 52,
        tail_fills: 2,
        psi_branch: 56,
    },
    MainReplay {
        rel: "ts/france2.ts",
        bytes: 2_994_464,
        fills: 0,
        psi: 40,
        tail_fills: 23,
        psi_branch: 72,
    },
    MainReplay {
        rel: "ts/h264-aac-40s.ts",
        bytes: 1_401_352,
        fills: 45,
        psi: 812,
        tail_fills: 2,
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

/// Every `discontinuity_indicator` set in `stream`'s adaptation fields.
fn discontinuity_flags(stream: &[u8]) -> usize {
    stream
        .chunks_exact(PKT)
        .filter_map(|raw| TsPacket::parse(raw).ok())
        .filter_map(|packet| packet.adaptation_field().and_then(Result::ok))
        .filter(|field| field.discontinuity_indicator)
        .count()
}

/// What one replay through the production egress sequence produced.
struct EgressReplay {
    stream: Vec<u8>,
    max_held: usize,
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

/// Replay `rel` through a `PushTransportEgress` over the real `TsPushMux`,
/// one sample per driving-loop iteration, calling the egress exactly as
/// `drive_push` does on each iteration and closing it as a graceful close
/// does.
async fn replay_through_the_egress(rel: &str) -> EgressReplay {
    let (specs, samples) = emission_order(rel);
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
    let mut max_held = 0;
    for (track_id, sample) in samples {
        media_plane::egress::PushEgress::send(
            &mut egress,
            &SampleCursorItem::Timed { track_id, sample },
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
    finish_and_close(&mut egress).await;
    let stream = core::mem::take(&mut egress.transport_mut().written);
    EgressReplay { stream, max_held }
}

/// The production per-iteration egress sequence over `StreamingTsDemux`'s
/// emission order: the interleave holds samples between iterations, so no PCR
/// steps backwards and no PCR is flagged discontinuous.
#[tokio::test]
async fn the_drive_push_sequence_keeps_the_interleave_and_the_pcr_order() {
    for rel in REPLAYED {
        let replay = replay_through_the_egress(rel).await;
        let (backward, _) = pcr_order(&replay.stream);
        assert_eq!(backward, 0, "{rel}: PCR steps backwards");
        assert_eq!(
            discontinuity_flags(&replay.stream),
            0,
            "{rel}: discontinuity flags"
        );
        assert!(
            replay.max_held > 0,
            "{rel}: the interleave never held a sample"
        );
    }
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

/// The replay ended with the interleave finished writes every media packet
/// `main` wrote; the only additions are the audio-tail fills and the PSI
/// repetitions `main` skipped, each an exact count.
#[tokio::test]
async fn the_finished_replay_matches_main_but_for_the_audio_tail_and_psi() {
    for main in MAIN_REPLAYS {
        let replay = replay_through_the_egress(main.rel).await;
        let rel = main.rel;
        let (_, fills) = pcr_order(&replay.stream);
        let (tail_fills, psi) = tail_fills_and_psi(&replay.stream);
        assert_eq!(
            tail_fills, main.tail_fills,
            "{rel}: fills owed to the audio after the last video PCR (§2.7.2)"
        );
        assert_eq!(
            fills - tail_fills,
            main.fills,
            "{rel}: fills before the last sample PCR differ from main"
        );
        assert_eq!(
            psi, main.psi_branch,
            "{rel}: PSI repetitions over the decode-ordered stream and its tail"
        );
        assert_eq!(
            replay.stream.len(),
            main.bytes + PKT * (main.tail_fills + main.psi_branch - main.psi),
            "{rel}: bytes beyond main's other than the tail fills and PSI repetitions"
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
