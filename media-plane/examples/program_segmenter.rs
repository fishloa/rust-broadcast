//! Cut a real MPEG-2 capture into parts and segments with `ProgramSegmenter`.

use std::convert::Infallible;
use std::io::Read;
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Duration;

use broadcast_core::stage::{Demand, Instant, Stage};
use media_plane::ingress::SessionEvent;
use media_plane::segmenter::program::{
    IdrWaitBound, ProgramSegmenter, SegmenterConfig, SegmenterEvent, SegmenterLimits,
    SegmenterTargets, TsHlsIdrFallback,
};
use media_plane::{RetentionClass, Trunk, TrunkConfig, TrunkLimits};
use mpeg_ts::ts::TS_PACKET_SIZE;
use transmux::{DemuxEvent, StreamingTsDemux};

const PROGRAM: u32 = 1;
const CAPACITY: usize = 32;
const STALL_WAIT_SECS: u64 = 30;
const MIB: usize = 1 << 20;
const TARGET_DURATION_SECS: u64 = 1;
const PART_TARGET_MILLIS: u64 = 250;
const WINDOW_SEGMENTS: usize = 8;
const IDR_TARGETS: u32 = 6;
const IDR_FLOOR_SECS: u64 = 6;
const CAPTION_SCAN_SECS: u64 = 10;
const PUMP_BATCH_ITEMS: usize = 64;
const PUBLISH_QUEUE_SEGMENTS: usize = 8;
const PUBLISH_WAIT_SECS: u64 = 5;
const PENDING_SAMPLES: usize = 4096;
const PENDING_BYTES: usize = 64 * 1024 * 1024;
const PCR_FILL_SECS: u64 = 1;
const CATCH_UP_SECS: u64 = 2;
const HISTORY: usize = 8;
const FEED_CHUNK_PACKETS: usize = 64;
const JUMP_BACK_SECS: u64 = 1;
const JUMP_FORWARD_SECS: u64 = 5;
const FEED_TICK: u64 = 1;
const SAMPLE_BATCH: usize = 16;

struct CaptureSession {
    demux: StreamingTsDemux,
    tracks: Vec<transmux::pipeline::TrackSpec>,
    samples: Vec<(broadcast_core::ids::TrackId, transmux::Sample)>,
}

impl Stage for CaptureSession {
    type In<'a> = &'a [u8];
    type Out = SessionEvent;
    type Error = Infallible;

    fn feed(&mut self, input: &[u8], _now: Instant) -> Result<(), Infallible> {
        self.demux.feed(input).expect("valid capture bytes");
        self.drain();
        Ok(())
    }

    fn poll(&mut self) -> Option<SessionEvent> {
        None
    }

    fn finish(&mut self) -> Result<(), Infallible> {
        self.demux.finish().expect("valid capture end");
        self.drain();
        Ok(())
    }

    fn demand(&self) -> Demand {
        Demand::Next {
            hint: TS_PACKET_SIZE * FEED_CHUNK_PACKETS,
        }
    }
}

impl CaptureSession {
    fn drain(&mut self) {
        while let Some(event) = self.demux.poll_event() {
            match event {
                DemuxEvent::TrackAdded(spec) => self.tracks.push(spec),
                DemuxEvent::Sample {
                    track_id, sample, ..
                } => self.samples.push((track_id, sample)),
                _ => {}
            }
        }
    }
}

fn trunk_limits() -> TrunkLimits {
    TrunkLimits::for_profile(broadcast_core::Profile::Headend)
        .with_timed_capacity(test_harness::values::nz(CAPACITY))
        .with_sparse_capacity(test_harness::values::nz(CAPACITY))
        .with_segment_capacity(test_harness::values::nz(CAPACITY))
        .with_event_capacity(test_harness::values::nz(CAPACITY))
        .with_part_capacity(test_harness::values::nz(CAPACITY))
        .with_waiter_capacity(test_harness::values::nz(CAPACITY))
        .with_handover_log_capacity(test_harness::values::nz(CAPACITY))
        .with_track_change_log_capacity(test_harness::values::nz(CAPACITY))
        .with_stall_ingest_max_wait(Duration::from_secs(STALL_WAIT_SECS))
}

fn config() -> SegmenterConfig {
    let limits = SegmenterLimits::for_profile(broadcast_core::Profile::Headend)
        .with_idr_hold_max_bytes(MIB)
        .with_start_gate_max_video_dropped(CAPACITY as u64)
        .with_caption_scan_window(Duration::from_secs(CAPTION_SCAN_SECS))
        .with_pump_batch_items(test_harness::values::nz(PUMP_BATCH_ITEMS))
        .with_publish(
            media_plane::publish_queue::PublishQueueLimits::for_profile(
                broadcast_core::Profile::Headend,
            )
            .with_max_queued_segments(PUBLISH_QUEUE_SEGMENTS)
            .with_max_wait(Duration::from_secs(PUBLISH_WAIT_SECS)),
        )
        .with_pending(
            transmux::segmenter::PendingLimits::for_profile(broadcast_core::Profile::Headend)
                .with_max_samples(test_harness::values::nz(PENDING_SAMPLES))
                .with_max_bytes(test_harness::values::nz(PENDING_BYTES)),
        )
        .with_ts_max_pcr_fill(Duration::from_secs(PCR_FILL_SECS))
        .with_ts_catch_up_hold(Duration::from_secs(CATCH_UP_SECS))
        .with_trunk(trunk_limits())
        .with_leader_duration_history(HISTORY);
    let targets = SegmenterTargets {
        target_duration: Duration::from_secs(TARGET_DURATION_SECS),
        part_target: Duration::from_millis(PART_TARGET_MILLIS),
        window_segments_cap: test_harness::values::nz(WINDOW_SEGMENTS),
        ts_idr_fallback: TsHlsIdrFallback::Never(IdrWaitBound {
            targets: IDR_TARGETS,
            floor: Duration::from_secs(IDR_FLOOR_SECS),
        }),
        timeline_jump: Some(
            transmux::TimelineJumpConfig::for_profile(broadcast_core::Profile::Headend)
                .with_backward(Duration::from_secs(JUMP_BACK_SECS))
                .with_forward_slack(Duration::from_secs(JUMP_FORWARD_SECS)),
        ),
    };
    SegmenterConfig::new(limits, targets).with_container(transmux::Container::MpegTs)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = test_fixtures::path("ts/h264-aac.ts");
    let mut capture =
        std::io::BufReader::new(std::fs::File::open(&path).map_err(|e| format!("capture: {e}"))?);
    let mut session = CaptureSession {
        demux: StreamingTsDemux::new(
            transmux::TsDemuxLimits::for_profile(broadcast_core::Profile::Headend)
                .with_max_pes_unit_bytes(NonZeroUsize::MAX)
                .with_max_probe_backlog_bytes(4 * MIB)
                .with_max_probe_backlog_total_bytes(64 * MIB)
                .with_max_unattributed_bytes(4 * MIB)
                .with_max_degraded_events(MIB)
                .with_max_programs(512)
                .with_max_es_pids(2048)
                .with_max_pes_total_bytes(64 * MIB)
                .with_damaged_units(transmux::UnitLossPolicy::Drop),
        ),
        tracks: Vec::new(),
        samples: Vec::new(),
    };
    let chunk = TS_PACKET_SIZE * FEED_CHUNK_PACKETS;
    let mut buffer = vec![0u8; chunk];
    let mut index = 0u64;
    loop {
        let mut filled = 0usize;
        while filled < chunk {
            let read = capture.read(&mut buffer[filled..])?;
            if read == 0 {
                break;
            }
            filled += read;
        }
        if filled == 0 {
            break;
        }
        session.feed(&buffer[..filled], Instant::from_nanos(index * FEED_TICK))?;
        index += 1;
    }
    session.finish()?;

    let trunk = Arc::new(Trunk::new(TrunkConfig::new(trunk_limits())));
    let writer = trunk.writer().expect("the single sample writer");
    writer.set_tracks(session.tracks.clone());
    let program = media_plane::ingress::ProgramId::new(PROGRAM);
    let (mut segmenter, _events) =
        ProgramSegmenter::try_new(&trunk, config(), broadcast_core::stage::Instant::ZERO);
    let Some(segmenter) = segmenter.as_mut() else {
        return Err("the capture announced no muxable track".into());
    };
    let mut events = Vec::<SegmenterEvent>::new();
    for batch in session.samples.chunks(SAMPLE_BATCH) {
        for (track_id, sample) in batch {
            writer.publish(*track_id, RetentionClass::Timed, sample.clone());
        }
        segmenter.pump(
            program,
            &trunk,
            &mut events,
            &(),
            broadcast_core::stage::Instant::ZERO,
        );
    }
    let counts = segmenter.flush(broadcast_core::stage::Instant::ZERO);
    let closed = trunk.last_closed_segment();
    println!(
        "cut {} parts and {} segments; last closed {closed:?}",
        counts.0, counts.1
    );
    assert!(segmenter.segments_produced() > 0);
    Ok(())
}
