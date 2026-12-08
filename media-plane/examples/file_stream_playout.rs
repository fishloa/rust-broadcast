//! Drive a bounded, unsynchronised file input through `StreamingFileSession`
//! against the committed H.264/AAC capture.

use std::io::{Read, Seek, SeekFrom};
use std::num::NonZeroUsize;

use broadcast_core::stage::{Instant, Stage};
use bytes::Bytes;
use media_plane::file_stream::{
    FileDemand, FileInput, FileStreamLimits, Looping, StreamContainer, StreamingFileSession,
};
use media_plane::ingress::{ProgramId, SessionEvent};

const MIB: usize = 1 << 20;
const CHUNK: usize = 64 << 10;
const MAX_ITERATIONS: usize = 4096;
const READ_AHEAD_SECS: u64 = 2;
const SKEW_SECS: u64 = 1;
const START_WINDOW_SECS: u64 = 10;
const PTS_WINDOW: usize = 64;
const MAX_DRAIN_SAMPLES: usize = 255;
const PS_FALLBACK_TICKS: u32 = 3600;
const MAX_RESYNC_BYTES: usize = 256;
const MAX_AMF_DEPTH: usize = 32;
const MAX_AMF_VALUES: usize = 1024;
const PROGRAM: ProgramId = ProgramId::new(0);

const ISOBMFF_LIMITS: isobmff::Limits =
    isobmff::Limits::for_profile(broadcast_core::Profile::Headend)
        .with_max_depth(32)
        .with_max_moov_bytes(64 * MIB as u64)
        .with_max_samples_per_track(1 << 20)
        .with_max_sample_bytes(64 * MIB as u32)
        .with_max_fragment_bytes(256 * MIB as u64)
        .with_max_metadata_item_bytes(64 * MIB as u64)
        .with_max_items(4096)
        .with_max_properties(4096)
        .with_max_references(4096)
        .with_max_fragment_samples(1 << 20)
        .with_max_item_ranges(1 << 20)
        .with_max_zero_width_trun_samples(4096)
        .with_max_remembered_indexes(4096)
        .with_max_carried_box_bytes(64 * MIB as u64)
        .with_max_resync_scan_bytes(MIB as u64)
        .with_max_mdat_ranges_per_fragment(4096)
        .with_max_top_level_boxes(4096);

const MATROSKA_LIMITS: broadcast_matroska::Limits =
    broadcast_matroska::Limits::for_profile(broadcast_core::Profile::Headend)
        .with_max_depth(32)
        .with_max_element_bytes(64 * MIB as u64)
        .with_max_children(4096)
        .with_max_master_bytes(64 * MIB as u64)
        .with_max_tracks(64)
        .with_max_lace_frames(256)
        .with_max_cues(4096)
        .with_max_clusters(4096)
        .with_max_block_header_bytes(MIB as u64)
        .with_max_read_bytes(64 * MIB as u64)
        .with_max_resync_bytes(MIB as u64);

fn limits() -> FileStreamLimits {
    FileStreamLimits::for_profile(broadcast_core::Profile::Headend)
        .with_matroska(
            transmux::matroska_demux::MatroskaDemuxConfig::for_profile(
                broadcast_core::Profile::Headend,
            )
            .with_limits(MATROSKA_LIMITS)
            .with_max_held_bytes(64 * MIB)
            .with_max_unspaced_hold_bytes(64 * MIB),
        )
        .with_max_queued_bytes(8 * MIB)
        .with_read_ahead(std::time::Duration::from_secs(READ_AHEAD_SECS))
        .with_interleave_skew(std::time::Duration::from_secs(SKEW_SECS))
        .with_start_window(std::time::Duration::from_secs(START_WINDOW_SECS))
        .with_start_window_bytes(16 * MIB)
        .with_pts_window(PTS_WINDOW)
        .with_max_samples_per_drain(NonZeroUsize::new(MAX_DRAIN_SAMPLES).expect("non-zero bound"))
        .with_mp4(transmux::mp4_demux::Mp4DemuxConfig::new(ISOBMFF_LIMITS))
        .with_ts(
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
        )
        .with_ps(
            transmux::PsDemuxLimits::for_profile(broadcast_core::Profile::Headend)
                .with_max_probe_bytes(MIB)
                .with_max_held_samples(4096)
                .with_max_held_bytes(256 * MIB)
                .with_max_total_held_bytes(512 << 20)
                .with_max_streams(256)
                .with_max_unit_bytes(64 * MIB)
                .with_fallback_frame_duration(PS_FALLBACK_TICKS)
                .with_scanner(
                    mpeg_ps::PsLimits::for_profile(broadcast_core::Profile::Headend)
                        .with_max_pes_bytes(mpeg_ps::MAX_PES_BYTES),
                ),
        )
        .with_flv(
            transmux::FlvDemuxLimits::for_profile(broadcast_core::Profile::Headend)
                .with_amf0(
                    rtmp_runtime::amf0::Amf0Limits::for_profile(broadcast_core::Profile::Headend)
                        .with_max_depth(MAX_AMF_DEPTH)
                        .with_max_values(MAX_AMF_VALUES),
                )
                .with_max_resync_bytes(
                    NonZeroUsize::new(MAX_RESYNC_BYTES).expect("non-zero bound"),
                ),
        )
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = test_fixtures::path("ts/h264-aac.ts");
    let mut file = std::fs::File::open(&path).map_err(|e| format!("committed capture: {e}"))?;
    let file_len = file.metadata()?.len();
    let mut session = StreamingFileSession::new(
        StreamContainer::MpegTs,
        PROGRAM,
        Looping::Once,
        false,
        limits(),
    );
    let mut offset = 0u64;
    let mut eof_sent = false;
    let mut samples = 0usize;
    let mut chunk = vec![0u8; CHUNK];
    for _ in 0..MAX_ITERATIONS {
        match session.file_demand() {
            FileDemand::Done => break,
            FileDemand::Bytes => {
                if offset == file_len {
                    session.feed(FileInput::Eof, Instant::ZERO)?;
                    eof_sent = true;
                } else {
                    let read = file.read(&mut chunk)?;
                    if read == 0 {
                        session.feed(FileInput::Eof, Instant::ZERO)?;
                        eof_sent = true;
                    } else {
                        session.feed(FileInput::Bytes(&chunk[..read]), Instant::ZERO)?;
                        offset += read as u64;
                    }
                }
            }
            FileDemand::BytesAt { offset: at, len } => {
                let available = file_len.saturating_sub(at).min(len as u64) as usize;
                let mut range = vec![0u8; available];
                file.seek(SeekFrom::Start(at))?;
                file.read_exact(&mut range)?;
                session.feed(
                    FileInput::At {
                        offset: at,
                        bytes: Bytes::from(range),
                    },
                    Instant::ZERO,
                )?;
            }
            FileDemand::Eof => {
                session.feed(FileInput::Eof, Instant::ZERO)?;
                eof_sent = true;
            }
            FileDemand::Wait => {
                if offset >= file_len && !eof_sent {
                    session.feed(FileInput::Eof, Instant::ZERO)?;
                    eof_sent = true;
                }
            }
            _ => break,
        }
        while let Some(event) = session.poll() {
            if matches!(event, SessionEvent::Sample { .. }) {
                samples += 1;
            }
        }
    }
    println!("bounded file playout emitted {samples} samples");
    assert!(samples > 0);
    assert_eq!(session.file_demand(), FileDemand::Done);
    Ok(())
}
