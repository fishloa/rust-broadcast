//! Record the real DVB-T capture with programme tracking and list the
//! programme boundaries the archive holds.
//!
//! ```text
//! cargo run -p dvr-runtime --example list_programmes --all-features -- <input.ts> [archive-dir]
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
use dvr_runtime::read::parse_period_playlist;
use dvr_runtime::{
    ArchiveConfig, ArchiveContainer, ArchiveName, PeriodNum, RetentionLimits, layout,
};
use media_plane::ids::SegmentSeq;
use media_plane::trunk::{SegmentEntry, Trunk, TrunkConfig, TrunkLimits};

const PLAYLIST_BYTES: usize = 4 << 20;

/// A whole archive period playlist.
const PLAYLIST_LIMIT: Limit = Limit::new("archive period playlist", PLAYLIST_BYTES as u64);

/// Programme changes held before the oldest is dropped: this example's bound.
const CHANGE_QUEUE_CAP: std::num::NonZeroUsize = match std::num::NonZeroUsize::new(16) {
    Some(n) => n,
    None => std::num::NonZeroUsize::MIN,
};

/// Section-gate keys the EIT demux keeps: this example's bound.
const GATE_CAPACITY: std::num::NonZeroUsize = match std::num::NonZeroUsize::new(1024) {
    Some(n) => n,
    None => std::num::NonZeroUsize::MIN,
};

/// Five sync bytes at a 188-, 192- or 204-byte stride.
const RESYNC: mpeg_ts::resync::ResyncConfig = mpeg_ts::resync::ResyncConfig::standard()
    .with_confirmations(
        match std::num::NonZeroUsize::new(mpeg_ts::resync::LOCK_CONFIRMATIONS) {
            Some(n) => n,
            None => std::num::NonZeroUsize::MIN,
        },
    )
    .with_strides(&mpeg_ts::resync::PacketStride::ALL)
    .with_unlocked(mpeg_ts::resync::Unlocked::KeepWindow);

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let scratch;
    let root = match std::env::args_os().nth(2) {
        Some(dir) => std::path::PathBuf::from(dir),
        None => {
            scratch = test_fixtures::process::scratch_dir("dvr-runtime-example-programmes");
            scratch.path().to_path_buf()
        }
    };
    let input = std::env::args()
        .nth(1)
        .ok_or("usage: list_programmes <input.ts>")?;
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
    .with_period_duration(Some(Duration::from_secs(3600)))
    .with_programme_service(dvr_runtime::ProgrammeService::new(
        0x0601,
        CHANGE_QUEUE_CAP,
        GATE_CAPACITY,
        RESYNC,
    ));
    let name = ArchiveName::new("tf1")?;
    let mut recorder = FsRecorder::new(&root, name, config, &trunk)?;
    let writer = trunk
        .segment_writer()
        .ok_or("the segment writer is already taken")?;
    let slice = usize::try_from(len)
        .unwrap_or(usize::MAX)
        .div_ceil(2)
        .div_ceil(TS_PACKET_SIZE)
        * TS_PACKET_SIZE;
    let mut reader = BufReader::with_capacity(slice.max(1), File::open(&input)?);
    let mut chunk = vec![0u8; slice.max(1)];
    let mut index = 0usize;
    while let Some(chunk) = read_chunk(&mut reader, &mut chunk)? {
        // The EIT the programme boundaries come from is tracked from the same
        // bytes the segment carries, one bounded slice at a time.
        recorder.feed().feed_ts(chunk);
        let seq = u32::try_from(index)? + 1;
        writer.publish_segment(SegmentEntry::new(
            Bytes::copy_from_slice(chunk),
            SegmentSeq::new(seq),
            Duration::from_secs(2),
            Instant::from_nanos(u64::from(seq) * 2_000_000_000),
            index == 0,
        ))?;
        let wall = jiff::Timestamp::from_second(1_716_055_200 + i64::try_from(index * 2)?)?;
        recorder.poll(
            Instant::from_nanos(u64::from(seq) * 2_000_000_000),
            Some(wall),
        )?;
        index += 1;
    }
    recorder.poll(
        Instant::from_nanos(10_000_000_000),
        jiff::Timestamp::from_second(1_716_055_210).ok(),
    )?;

    let dir = layout::route_dir(&root, &ArchiveName::new("tf1")?);
    println!("archive: {}", dir.display());
    for period in 0..4u32 {
        let path = dir.join(layout::playlist_file_name(PeriodNum::new(period)));
        let Ok(text) = read_file_bounded_string(&path, PLAYLIST_LIMIT) else {
            continue;
        };
        let playlist = parse_period_playlist(
            PeriodNum::new(period),
            ArchiveContainer::Ts,
            text.as_bytes(),
            &broadcast_hls::limits::Limits::for_profile(broadcast_core::Profile::Headend)
                .with_max_playlist_bytes(PLAYLIST_BYTES)
                .with_max_segments(1_000_000)
                .with_max_segment_bytes(64 << 20),
        )?;
        for programme in playlist.programmes {
            println!(
                "p{} seq {}: service {} event {} {:?}",
                programme.period,
                programme.first_seq,
                programme.service_id,
                programme.event_id,
                programme.title
            );
        }
    }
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
