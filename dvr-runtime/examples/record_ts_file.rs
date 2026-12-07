//! Record a real TS capture into a dvr-runtime archive and print what landed.
//!
//! ```text
//! cargo run -p dvr-runtime --example record_ts_file --all-features -- <input.ts> [archive-dir]
//! ```
//!
//! Without an archive directory the archive goes to a scratch directory that
//! is removed when the example ends.

use mpeg_ts::ts::TS_PACKET_SIZE;
use std::fs::File;
use std::io::{self, BufReader, Read};
use std::time::Duration;

use broadcast_common::bounded::{Limit, read_file_bounded_string};
use broadcast_core::stage::Instant;
use bytes::Bytes;
use dvr_runtime::fs::FsRecorder;
use dvr_runtime::{ArchiveConfig, ArchiveContainer, ArchiveName, RetentionLimits, layout};
use media_plane::ids::SegmentSeq;
use media_plane::trunk::{SegmentEntry, Trunk, TrunkConfig, TrunkLimits};

const PLAYLIST_BYTES: usize = 4 << 20;

/// A whole archive period playlist.
const PLAYLIST_LIMIT: Limit = Limit::new("archive period playlist", PLAYLIST_BYTES as u64);

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let scratch;
    let root = match std::env::args_os().nth(2) {
        Some(dir) => std::path::PathBuf::from(dir),
        None => {
            scratch = test_fixtures::process::scratch_dir("dvr-runtime-example-record");
            scratch.path().to_path_buf()
        }
    };
    let input = std::env::args()
        .nth(1)
        .ok_or("usage: record_ts_file <input.ts>")?;
    let len = std::fs::metadata(&input)?.len();
    let trunk = Trunk::new(TrunkConfig::new(
        TrunkLimits::for_profile(broadcast_core::Profile::Headend)
            .with_timed_capacity(std::num::NonZeroUsize::MIN.saturating_add(63))
            .with_sparse_capacity(std::num::NonZeroUsize::MIN.saturating_add(15))
            .with_segment_capacity(std::num::NonZeroUsize::MIN.saturating_add(15))
            .with_event_capacity(std::num::NonZeroUsize::MIN.saturating_add(63))
            .with_part_capacity(std::num::NonZeroUsize::MIN.saturating_add(63))
            .with_waiter_capacity(std::num::NonZeroUsize::MIN.saturating_add(1023))
            .with_handover_log_capacity(std::num::NonZeroUsize::MIN.saturating_add(31))
            .with_track_change_log_capacity(std::num::NonZeroUsize::MIN.saturating_add(1023))
            .with_stall_ingest_max_wait(std::time::Duration::from_secs(30)),
    ));
    let config = ArchiveConfig::for_profile(
        broadcast_core::Profile::Headend,
        ArchiveContainer::Ts,
        Duration::from_secs(2),
    )
    .with_retention(
        RetentionLimits::unlimited().with_periods(std::num::NonZeroUsize::new(4).unwrap()),
    )
    .with_store_retries(3)
    .with_max_queued_inits(std::num::NonZeroUsize::MAX)
    .with_max_playlist_bytes(PLAYLIST_BYTES)
    .with_period_duration(Some(Duration::from_secs(4)));
    let name = ArchiveName::new("capture")?;
    let mut recorder = FsRecorder::new(&root, name, config, &trunk)?;
    let writer = trunk
        .segment_writer()
        .ok_or("the segment writer is already taken")?;

    let slice = usize::try_from(len)
        .unwrap_or(usize::MAX)
        .div_ceil(5)
        .div_ceil(TS_PACKET_SIZE)
        * TS_PACKET_SIZE;
    let mut reader = BufReader::with_capacity(slice.max(1), File::open(&input)?);
    let mut chunk = vec![0u8; slice.max(1)];
    let mut now = Instant::ZERO;
    let mut index = 0usize;
    while let Some(chunk) = read_chunk(&mut reader, &mut chunk)? {
        let seq = u32::try_from(index)? + 1;
        writer.publish_segment(SegmentEntry::new(
            Bytes::copy_from_slice(chunk),
            SegmentSeq::new(seq),
            Duration::from_secs(2),
            Instant::from_nanos(u64::from(seq) * 2_000_000_000),
            index == 0,
        ))?;
        now = now.saturating_add(Duration::from_secs(2));
        recorder.poll(now, None)?;
        index += 1;
    }
    recorder.poll(now, None)?;

    let dir = layout::route_dir(&root, &ArchiveName::new("capture")?);
    println!("archive: {}", dir.display());
    for entry in std::fs::read_dir(&dir)? {
        println!("  {}", entry?.file_name().to_string_lossy());
    }
    let playlist = read_file_bounded_string(&dir.join("p0.m3u8"), PLAYLIST_LIMIT)?;
    println!(
        "\n{}",
        playlist.lines().take(9).collect::<Vec<_>>().join("\n")
    );
    Ok(())
}

/// Read one slice of the capture; `None` at a clean end of stream.
fn read_chunk<'a>(reader: &mut impl Read, buf: &'a mut [u8]) -> io::Result<Option<&'a [u8]>> {
    let mut filled = 0usize;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(read) => filled += read,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok((filled > 0).then_some(&buf[..filled]))
}
