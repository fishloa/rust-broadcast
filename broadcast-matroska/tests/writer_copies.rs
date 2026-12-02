#![cfg(feature = "std")]
//! The writer holds a handed-over frame as it is: the only copy of a frame's
//! bytes is the one into its Cluster's output.

use std::time::Duration;

use broadcast_matroska::writer::{
    BlockFlags, InfoSpec, Layout, TrackSpec, Writer, info_element, tracks_element,
};
use bytes::Bytes;
use test_alloc::ThreadCounting;

#[global_allocator]
static ALLOC: ThreadCounting = ThreadCounting::new();

const FRAME_BYTES: usize = 1024 * 1024;
const FRAMES: u64 = 8;
const OVERHEAD_BYTES: usize = 256 * 1024;

#[test]
fn a_frame_is_copied_once_on_its_way_to_the_cluster() {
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
    let mut emitted = 0usize;
    let (_, count) = ThreadCounting::measure(|| {
        for index in 0..FRAMES {
            let writes = writer
                .push_block(
                    1,
                    index as i64 * 10_000,
                    None,
                    BlockFlags::keyframe(true),
                    frame.clone(),
                )
                .expect("push");
            emitted += writes.len();
        }
        emitted += writer.finish().expect("finish").len();
    });
    assert!(emitted > 0);
    let one_copy = FRAMES as usize * FRAME_BYTES;
    assert!(
        count.bytes <= one_copy + OVERHEAD_BYTES,
        "allocated {} bytes for {one_copy} bytes of frames: a frame is copied more than once",
        count.bytes
    );
}
