//! Drive the sans-IO [`ArchiveWriter`] with storage of your own, read the
//! periods back, and plan a catch-up list over the archive and the live tail.
//!
//! Five TS segments arrive with a sequence gap after the third, so the writer
//! rolls to a second period ([`RollReason::SequenceGap`]). Each input returns a
//! [`Plan`](dvr_runtime::Plan) of [`StoreOp`]s that this example executes
//! against two in-memory maps, then reports with [`ArchiveWriter::complete`];
//! only a `Done` commits the writer's state. [`parse_period_playlist`] reads
//! each period back. [`merge`] joins the archive with two segments the live
//! origin still holds, marking every sequence jump discontinuous, and
//! [`window`] keeps the trailing ten seconds.
//!
//! ```text
//! cargo run -p dvr-runtime --example plan_in_memory
//! ```

use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::time::Duration;

use broadcast_core::stage::Instant;
use bytes::Bytes;
use dvr_runtime::read::{LiveSegment, merge, parse_period_playlist, window};
use dvr_runtime::writer::{PlanOutcome, RollReason, Step, StoreOp, WriterEvent};
use dvr_runtime::{ArchiveConfig, ArchiveContainer, ArchiveWriter, PeriodNum, RetentionLimits};
use media_plane::ids::SegmentSeq;
use media_plane::trunk::{SegmentCursorItem, SegmentEntry};

const TS_PACKET: usize = 188;
const SEGMENT: Duration = Duration::from_secs(2);
const PLAYLIST_BYTES: usize = 4 << 20;
const LIVE_INIT_GENERATION: u32 = 1;

#[derive(Default)]
struct Store {
    media: BTreeMap<u32, Vec<u8>>,
    playlists: BTreeMap<u32, String>,
}

impl Store {
    fn run(
        &mut self,
        writer: &mut ArchiveWriter,
        step: Step,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Step::Execute(plan) = step else {
            return Ok(());
        };
        for op in &plan.ops {
            match op {
                StoreOp::CreateData { period } => {
                    self.media.insert(period.value(), Vec::new());
                }
                StoreOp::AppendData { period, bytes, .. } => {
                    self.media
                        .entry(period.value())
                        .or_default()
                        .extend_from_slice(bytes);
                }
                StoreOp::CreatePlaylist { period, text } => {
                    self.playlists.insert(period.value(), text.clone());
                }
                StoreOp::AppendPlaylist { period, text, .. } => {
                    self.playlists
                        .entry(period.value())
                        .or_default()
                        .push_str(text);
                }
                _ => {}
            }
        }
        writer.complete(plan.id, PlanOutcome::Done)?;
        Ok(())
    }
}

fn segment(seq: u32) -> SegmentCursorItem {
    let mut bytes = vec![0xFF; TS_PACKET * 4];
    for packet in bytes.chunks_mut(TS_PACKET) {
        packet[0] = 0x47;
    }
    SegmentCursorItem::Segment(SegmentEntry::new(
        Bytes::from(bytes),
        SegmentSeq::new(seq),
        SEGMENT,
        Instant::from_nanos(u64::from(seq) * 2_000_000_000),
        false,
    ))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let retention =
        RetentionLimits::unlimited().with_periods(NonZeroUsize::new(8).ok_or("non-zero")?);
    let config = ArchiveConfig::for_profile(
        broadcast_core::Profile::Headend,
        ArchiveContainer::Ts,
        SEGMENT,
    )
    .with_retention(retention)
    .with_store_retries(3)
    .with_max_queued_inits(NonZeroUsize::new(4).ok_or("non-zero")?)
    .with_max_playlist_bytes(PLAYLIST_BYTES)
    .with_period_duration(Some(Duration::from_secs(3600)));
    let mut writer = ArchiveWriter::new(config)?;
    let mut store = Store::default();

    for seq in [1, 2, 3, 7, 8] {
        let now = Instant::from_nanos(u64::from(seq) * 2_000_000_000);
        let step = writer.on_item(now, None, &segment(seq))?;
        store.run(&mut writer, step)?;
    }
    let step = writer.on_close()?;
    store.run(&mut writer, step)?;
    while let Some(event) = writer.poll_event() {
        if let WriterEvent::PeriodOpened { period, reason } = event {
            println!("period {period} opened: {reason}");
            if period.value() == 1 && reason != RollReason::SequenceGap {
                return Err("expected the gap to roll the period".into());
            }
        }
    }

    let limits = broadcast_hls::limits::Limits::for_profile(broadcast_core::Profile::Headend)
        .with_max_playlist_bytes(PLAYLIST_BYTES)
        .with_max_segments(1_000_000)
        .with_max_segment_bytes(64 << 20);
    let mut archived = Vec::new();
    for (&period, text) in &store.playlists {
        let playlist = parse_period_playlist(
            PeriodNum::new(period),
            ArchiveContainer::Ts,
            text.as_bytes(),
            &limits,
        )?;
        println!(
            "p{period}.m3u8: {} segment(s), closed: {}, media file {} bytes",
            playlist.segments.len(),
            playlist.closed,
            store.media.get(&period).map_or(0, Vec::len)
        );
        archived.extend(playlist.segments);
    }

    let live = [
        LiveSegment::new(SegmentSeq::new(9), SEGMENT, LIVE_INIT_GENERATION),
        LiveSegment::new(SegmentSeq::new(10), SEGMENT, LIVE_INIT_GENERATION),
    ];
    let catchup = merge(&archived, &live);
    let recent = window(&catchup, Some(Duration::from_secs(10)));
    for segment in &recent.segments {
        println!(
            "catch-up seq {}{}",
            segment.seq.value(),
            if segment.discontinuous {
                " (discontinuity)"
            } else {
                ""
            }
        );
    }
    if archived.len() != 5 || catchup.len() != 7 {
        return Err("expected five archived and two live segments".into());
    }
    Ok(())
}
