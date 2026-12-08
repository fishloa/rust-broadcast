//! A Matroska file whose first declared track never sends a Block made
//! `MatroskaDemux` hold every Block of the later tracks for the whole input
//! (#4339). The file is muxed as it is fed, so the only memory that can grow
//! is the demuxer's; `test_alloc::ThreadCapped` aborts the run if this
//! thread's live bytes pass [`BUDGET`].
#![cfg(all(feature = "std", feature = "matroska"))]

use broadcast_core::damage::DamageKind;
use broadcast_core::stage::Instant;
use broadcast_core::stage::Stage;
use test_alloc::ThreadCapped;
use test_harness::collect::{CollectMode, media_from_matroska};
use transmux::matroska_demux::{MatroskaDemux, MatroskaDemuxConfig, MatroskaInput};
use transmux::mux_stage::{MuxInput, MuxOutput};
use transmux::{DemuxEvent, MkvMuxStage, Sample};

/// The live-byte budget for one thread.
const BUDGET: usize = 32 << 20;

#[global_allocator]
static ALLOC: ThreadCapped<BUDGET> = ThreadCapped::new();

/// The caller's hold bound under test.
const HELD: usize = 2 << 20;

/// Bytes of video muxed behind the silent track: twice the budget.
const VIDEO_BYTES: usize = 64 << 20;

#[test]
fn a_silent_first_track_does_not_hold_the_video() {
    let fixture = test_fixtures::read("mkv/h264-aac.mkv");
    let media = media_from_matroska(&fixture, CollectMode::Seekable).expect("fixture demuxes");
    drop(fixture);
    let video = media
        .tracks
        .iter()
        .find(|track| track.spec.config.is_video())
        .expect("a video track");
    let audio = media
        .tracks
        .iter()
        .find(|track| !track.spec.config.is_video())
        .expect("an audio track");
    let mut silent = audio.spec.clone();
    silent.track_id = broadcast_core::ids::TrackId::new(1);
    let mut picture = video.spec.clone();
    picture.track_id = broadcast_core::ids::TrackId::new(2);
    let frames: Vec<Sample> = video.samples.clone();
    let period = frames
        .get(1)
        .and_then(|sample| sample.timing)
        .and_then(|timing| timing.duration())
        .map_or(3_000, i64::from);

    let mut mux = MkvMuxStage::new(core::time::Duration::from_secs(1));
    mux.feed(MuxInput::Track(Box::new(silent)), Instant::ZERO)
        .expect("announce the silent track");
    mux.feed(MuxInput::Track(Box::new(picture.clone())), Instant::ZERO)
        .expect("announce the video");
    drop(media);

    let mut demux = MatroskaDemux::sequential(
        MatroskaDemuxConfig::for_profile(broadcast_core::Profile::Headend)
            .with_limits(test_harness::collect::matroska_limits())
            .with_max_held_bytes(HELD)
            .with_max_unspaced_hold_bytes(HELD),
    );
    let mut tracks = 0usize;
    let mut samples = 0usize;
    let mut dropped = 0usize;
    let mut drain = |demux: &mut MatroskaDemux| {
        while let Some(event) = demux.poll() {
            match event {
                DemuxEvent::TrackAdded(_) => tracks += 1,
                DemuxEvent::Sample { .. } => samples += 1,
                DemuxEvent::Damage(damage) if damage.kind() == DamageKind::TrackDropped => {
                    dropped += 1;
                }
                _ => {}
            }
        }
    };
    ThreadCapped::<BUDGET>::reset_peak();
    let base = ThreadCapped::<BUDGET>::live();
    let mut fed = 0usize;
    let mut n = 0i64;
    while fed < VIDEO_BYTES {
        let source = &frames[usize::try_from(n).unwrap() % frames.len()];
        let ts = n * period;
        let mut sample = Sample::timed(
            source.data.clone(),
            ts,
            ts,
            core::num::NonZeroU32::new(u32::try_from(period).unwrap()),
        );
        sample.flags = source.flags;
        n += 1;
        mux.feed(
            MuxInput::Sample {
                track: picture.track_id,
                sample,
            },
            Instant::ZERO,
        )
        .expect("mux a video sample");
        while let Some(output) = Stage::poll(&mut mux) {
            if let MuxOutput::Bytes(bytes) = output {
                fed += bytes.len();
                demux
                    .feed(MatroskaInput::Next(&bytes), Instant::ZERO)
                    .expect("feed the demuxer");
                drain(&mut demux);
            }
        }
    }
    let peak = ThreadCapped::<BUDGET>::peak().saturating_sub(base);
    assert_eq!(tracks, 2, "both tracks are announced");
    assert_eq!(dropped, 0, "the silent track has a declared config");
    assert!(
        samples > usize::try_from(n).unwrap() / 2,
        "video samples flow: {samples} of {n}"
    );
    assert!(peak < VIDEO_BYTES / 4, "peak {peak} bytes");
}
