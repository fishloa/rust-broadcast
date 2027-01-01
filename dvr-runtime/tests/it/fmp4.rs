//! A forced fMP4 track change rolls to a second period; each period holds one
//! `EXT-X-MAP` and plays on its own (8.3).

const IDR_HOLD_MAX_BYTES: usize = 32 * 1024 * 1024;
const START_GATE_MAX_VIDEO_DROPPED: u64 = 1800;
const CAPTION_SCAN_WINDOW: Duration = Duration::from_secs(10);
const PUMP_BATCH_ITEMS: usize = 512;
const PUBLISH_QUEUE_MAX_SEGMENTS: usize = 8;
const PUBLISH_QUEUE_MAX_WAIT_SECS: u64 = 30;

use std::sync::Arc;
use std::time::Duration;

use broadcast_core::stage::Instant;
use broadcast_hls::MediaPlaylist;
use bytes::Bytes;
use dvr_runtime::fs::{FsArchive, FsRecorder};
use dvr_runtime::read::parse_period_playlist;
use dvr_runtime::writer::InitGeneration;
use dvr_runtime::{ArchiveConfig, ArchiveContainer, ArchiveName, PeriodNum, RetentionLimits};
use media_plane::ids::SegmentSeq;
use media_plane::segmenter::program::{
    ProgramSegmenter, SegmenterConfig, SegmenterEvent, SegmenterLimits, SegmenterTargets,
};
use media_plane::trunk::{RetentionClass, Trunk, TrunkConfig};
use transmux::Container;
use transmux::pipeline::{Sample, TrackSpec};

use crate::support::scratch;

use test_harness::values::nz;
fn trunk_config() -> TrunkConfig {
    test_harness::plane::trunk_config()
        .with_timed_capacity(nz(65_536))
        .with_sparse_capacity(nz(8))
        .with_segment_capacity(nz(64))
        .with_event_capacity(nz(8))
        .with_part_capacity(nz(8))
}

struct Source {
    spec: TrackSpec,
    samples: Vec<Sample>,
}

fn load() -> Vec<Source> {
    let bytes = test_fixtures::read("ts/h264-aac.ts");
    let media = test_harness::collect::media_from_ts(&bytes).expect("demux the fixture");
    media
        .tracks
        .into_iter()
        .map(|track| Source {
            spec: track.spec,
            samples: track.samples,
        })
        .collect()
}

pub struct Fmp4Recording {
    pub root: test_fixtures::process::Scratch,
    pub archive: FsArchive,
    pub periods: Vec<PeriodNum>,
}

fn poll(
    recorder: &mut FsRecorder,
    segmenter: &mut ProgramSegmenter,
    trunk: &Arc<Trunk>,
    now: Instant,
    last_init: &mut Option<Bytes>,
) {
    let mut events = Vec::new();
    segmenter.pump(
        media_plane::ingress::ProgramId::new(1),
        trunk,
        &mut events,
        &(),
        now,
    );
    // The segmenter says from which segment on a new init holds; the first one is asked for.
    let renewed = events.into_iter().find_map(|event| match event {
        SegmenterEvent::InitFrom {
            init,
            first_segment,
        } => Some((first_segment, Bytes::from(init))),
        _ => None,
    });
    let first = || Some((SegmentSeq::new(0), Bytes::from(segmenter.init_segment()?)));
    let renewed = renewed.or_else(|| last_init.is_none().then(first).flatten());
    if let Some((from, init)) = renewed {
        let generation = InitGeneration::new(from, init.clone());
        crate::support::poll_fed(recorder, now, None, &[generation])
            .expect("poll with the new init");
        *last_init = Some(init);
        return;
    }
    recorder.poll(now, None).expect("poll");
}

pub fn record_into(root: test_fixtures::process::Scratch) -> Fmp4Recording {
    let mut sources = load();
    assert!(sources.len() >= 2, "the fixture carries video and audio");
    let video = sources.remove(0);
    let audio = sources.remove(0);
    let mut extra = audio.spec.clone();
    extra.track_id = broadcast_core::ids::TrackId::new(99);

    let trunk: Arc<Trunk> = Trunk::new(trunk_config());
    let writer = trunk.writer().expect("writer");
    writer.set_tracks(vec![video.spec.clone(), audio.spec.clone()]);
    let config = SegmenterConfig::new(
        SegmenterLimits::for_profile(broadcast_core::Profile::Headend)
            .with_idr_hold_max_bytes(IDR_HOLD_MAX_BYTES)
            .with_start_gate_max_video_dropped(START_GATE_MAX_VIDEO_DROPPED)
            .with_caption_scan_window(CAPTION_SCAN_WINDOW)
            .with_pump_batch_items(std::num::NonZeroUsize::MIN.saturating_add(PUMP_BATCH_ITEMS - 1))
            .with_publish(
                media_plane::publish_queue::PublishQueueLimits::for_profile(
                    broadcast_core::Profile::Headend,
                )
                .with_max_queued_segments(PUBLISH_QUEUE_MAX_SEGMENTS)
                .with_max_wait(Duration::from_secs(PUBLISH_QUEUE_MAX_WAIT_SECS)),
            )
            .with_pending(test_harness::pending_limits())
            .with_ts_max_pcr_fill(test_harness::limits::ts_max_pcr_fill())
            .with_ts_catch_up_hold(test_harness::limits::ts_hls_timings().catch_up_hold)
            .with_trunk(test_harness::plane::trunk_limits())
            .with_leader_duration_history(512),
        SegmenterTargets {
            target_duration: Duration::from_secs(2),
            part_target: Duration::from_millis(500),
            window_segments_cap: std::num::NonZeroUsize::MIN.saturating_add(7),
            ts_idr_fallback: media_plane::segmenter::program::TsHlsIdrFallback::After(
                media_plane::segmenter::program::IdrWaitBound {
                    targets: 3,
                    floor: Duration::from_secs(6),
                },
            ),
            timeline_jump: Some(
                transmux::TimelineJumpConfig::for_profile(broadcast_core::Profile::Headend)
                    .with_backward(Duration::from_secs(1))
                    .with_forward_slack(Duration::from_secs(5)),
            ),
        },
    )
    .with_container(Container::Fmp4)
    .with_route_name("cam")
    .with_trunk_config(trunk_config());
    let (segmenter, _) = ProgramSegmenter::try_new(&trunk, config, Instant::ZERO);
    let mut segmenter = segmenter.expect("a segmenter");
    let archive_config = ArchiveConfig::for_profile(
        broadcast_core::Profile::Headend,
        ArchiveContainer::Fmp4,
        Duration::from_secs(2),
    )
    .with_retention(RetentionLimits::unlimited().with_periods(nz(10)))
    .with_store_retries(3)
    .with_max_queued_inits(std::num::NonZeroUsize::MAX)
    .with_max_playlist_bytes(test_harness::limits::hls().max_playlist_bytes)
    .with_period_duration(Some(Duration::from_secs(3600)));
    let mut recorder = FsRecorder::new(
        &root,
        ArchiveName::new("cam").expect("name"),
        archive_config,
        &trunk,
    )
    .expect("recorder");

    let mut last_init: Option<Bytes> = None;
    let mut now = Instant::ZERO;
    poll(&mut recorder, &mut segmenter, &trunk, now, &mut last_init);

    let half = video.samples.len() / 2;
    for sample in &video.samples[..half] {
        writer.publish(video.spec.track_id, RetentionClass::Timed, sample.clone());
    }
    let audio_half = audio.samples.len() / 2;
    for sample in &audio.samples[..audio_half] {
        writer.publish(audio.spec.track_id, RetentionClass::Timed, sample.clone());
    }
    now = now.saturating_add(Duration::from_secs(4));
    poll(&mut recorder, &mut segmenter, &trunk, now, &mut last_init);

    writer.set_tracks(vec![video.spec.clone(), audio.spec.clone(), extra.clone()]);
    for sample in &video.samples[half..] {
        writer.publish(video.spec.track_id, RetentionClass::Timed, sample.clone());
    }
    for sample in &audio.samples[audio_half..] {
        writer.publish(audio.spec.track_id, RetentionClass::Timed, sample.clone());
    }
    for sample in &audio.samples[audio_half..] {
        writer.publish(extra.track_id, RetentionClass::Timed, sample.clone());
    }
    now = now.saturating_add(Duration::from_secs(4));
    poll(&mut recorder, &mut segmenter, &trunk, now, &mut last_init);
    segmenter.flush(now);
    now = now.saturating_add(Duration::from_secs(4));
    poll(&mut recorder, &mut segmenter, &trunk, now, &mut last_init);

    let archive = FsArchive::open(
        &root,
        &ArchiveName::new("cam").expect("name"),
        ArchiveContainer::Fmp4,
        crate::support::CACHE,
    );
    let scan = archive.scan().expect("scan");
    assert!(scan.unreadable.is_empty(), "{:?}", scan.unreadable);
    let mut periods = Vec::new();
    for segment in &scan.segments {
        if periods.last() != Some(&segment.period) {
            periods.push(segment.period);
        }
    }
    Fmp4Recording {
        root,
        archive,
        periods,
    }
}

#[test]
fn a_forced_track_change_rolls_to_a_second_period() {
    let recording = record_into(scratch("fmp4"));
    assert!(
        recording.periods.len() >= 2,
        "the init change must roll to another period, got {:?}",
        recording.periods
    );
    let scan = recording.archive.scan().expect("scan");
    for period in &recording.periods {
        let path = recording.root.join("cam").join(format!("p{period}.m3u8"));
        let text = std::fs::read_to_string(&path).expect("playlist");
        MediaPlaylist::parse(&text, &test_harness::limits::hls())
            .expect("a standard HLS playlist parses");
        assert_eq!(
            text.matches("#EXT-X-MAP:").count(),
            1,
            "period {period} has one init"
        );
        let parsed = parse_period_playlist(
            *period,
            ArchiveContainer::Fmp4,
            text.as_bytes(),
            &test_harness::limits::hls(),
        )
        .expect("the archive playlist parses");
        assert!(!parsed.segments.is_empty());

        let first = parsed.segments[0];
        let init_span = first.init.expect("an fMP4 init");
        let mut bytes = recording
            .archive
            .read_init(*period, init_span)
            .expect("read the init")
            .to_vec();
        for segment in &parsed.segments {
            bytes.extend_from_slice(&recording.archive.read(segment).expect("read a segment"));
        }
        let media = test_harness::collect::media_from_mp4(
            &bytes,
            test_harness::collect::CollectMode::Seekable,
        )
        .unwrap_or_else(|e| panic!("period {period} must play on its own: {e}"));
        assert!(!media.tracks.is_empty(), "period {period} recovers a track");
        assert!(
            media.tracks.iter().all(|track| !track.samples.is_empty()),
            "period {period} recovers samples"
        );
        let total = scan.segments.iter().filter(|s| s.period == *period).count();
        assert_eq!(parsed.segments.len(), total);
    }
}
