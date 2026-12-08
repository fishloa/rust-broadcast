#![cfg(feature = "std")]
//! The forward driver copies only the bytes it may rewind into, never a whole
//! frame, and holds the cue table once (the reader's).

use bytes::Bytes;
use std::fs::File;
use std::io::{Seek, SeekFrom, Write as _};
use std::time::Duration;

use broadcast_matroska::Limits;
use broadcast_matroska::driver::{DriverStep, ForwardReader};
use broadcast_matroska::reader::Mode;
use broadcast_matroska::writer::{
    BlockFlags, InfoSpec, Layout, TrackSpec, Write, Writer, info_element, tracks_element,
};
use test_alloc::ThreadCapped;

const BUDGET: usize = 64 * 1024 * 1024;

#[global_allocator]
static ALLOC: ThreadCapped<BUDGET> = ThreadCapped::new();

const FRAME_BYTES: usize = 4 * 1024 * 1024;
const FRAMES: u64 = 6;
const SLACK_BYTES: usize = 1024 * 1024;

#[test]
fn reading_whole_frames_forward_holds_one_frame_not_two() {
    let scratch = test_fixtures::process::scratch_dir("forward-driver-memory");
    let path = scratch.join("forward-driver-memory.mkv");
    generate(&path, FRAMES * FRAME_BYTES as u64);
    let file = File::open(&path).expect("generated file opens");
    let mut reader = ForwardReader::new(
        file,
        Mode::Strict,
        Limits::for_profile(broadcast_core::Profile::Headend)
            .with_max_depth(32)
            .with_max_element_bytes(256 << 20)
            .with_max_children(1_000_000)
            .with_max_master_bytes(16 << 20)
            .with_max_tracks(256)
            .with_max_lace_frames(256)
            .with_max_cues(1_000_000)
            .with_max_clusters(1_000_000)
            .with_max_block_header_bytes(64 << 10)
            .with_max_read_bytes(1 << 20)
            .with_max_resync_bytes(1 << 20),
    );
    let mut frame = Vec::with_capacity(FRAME_BYTES);
    ThreadCapped::<BUDGET>::reset_peak();
    let mut blocks = 0u64;
    loop {
        match reader.step().expect("step") {
            DriverStep::Block(block) => {
                reader.read_frame(&block, &mut frame).expect("frame");
                assert_eq!(frame.len(), FRAME_BYTES);
                blocks += 1;
            }
            DriverStep::Done => break,
            _ => {}
        }
    }
    let peak = ThreadCapped::<BUDGET>::peak();
    assert_eq!(blocks, FRAMES);
    assert!(
        peak <= FRAME_BYTES + SLACK_BYTES,
        "peak {peak} holds more than one frame of {FRAME_BYTES}"
    );
    let _ = std::fs::remove_file(&path);
}

fn generate(path: &std::path::Path, target: u64) {
    let info = info_element(&InfoSpec::new(1_000_000, 0.0)).expect("info");
    let specs = [TrackSpec {
        track_number: 1,
        track_uid: 1,
        track_type: 1,
        codec_id: "V_VP9",
        codec_private: None,
        default_duration_ns: None,
        codec_delay_ns: None,
        seek_pre_roll_ns: None,
        video: Some((16, 16)),
        audio: None,
    }];
    let tracks = tracks_element(&specs).expect("tracks");
    let mut writer =
        Writer::new(Layout::new(Duration::from_millis(1)), &info, &tracks).expect("writer");
    let frame = Bytes::from(vec![0u8; FRAME_BYTES]);
    let mut file = File::create(path).expect("create");
    let mut end = 0u64;
    let blocks = target / (FRAME_BYTES as u64);
    for index in 0..blocks {
        let writes = writer
            .push_block(
                1,
                index as i64 * 10_000,
                None,
                BlockFlags::keyframe(index == 0),
                frame.clone(),
            )
            .expect("push");
        end = apply(writes, &mut file, end);
    }
    end = apply(writer.finish().expect("finish"), &mut file, end);
    file.set_len(end).expect("truncate");
    file.flush().expect("flush");
}

fn apply(writes: Vec<Write>, file: &mut File, mut end: u64) -> u64 {
    for write in writes {
        match write {
            Write::Append(bytes) => {
                file.seek(SeekFrom::Start(end)).expect("seek");
                file.write_all(&bytes).expect("write");
                end += bytes.len() as u64;
            }
            Write::At { offset, bytes } => {
                file.seek(SeekFrom::Start(offset)).expect("seek");
                file.write_all(&bytes).expect("write");
                file.seek(SeekFrom::End(0)).expect("seek end");
            }
            _ => {}
        }
    }
    end
}
