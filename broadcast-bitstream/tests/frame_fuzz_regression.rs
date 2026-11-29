//! Inputs the frame-walk fuzz smoke run found, pinned verbatim: a byte pattern
//! whose frames are reported and never re-emitted as slices past the buffer.

use broadcast_bitstream::Findings;
use broadcast_bitstream::frame::{
    Ac3Sync, AdtsSync, DtsSync, Eac3Sync, FrameSync, MpegAudioSync, SyncParse,
    split_frames_with_tail,
};

fn walk_all(data: &[u8]) {
    fn walk<F: FrameSync>(data: &[u8]) {
        let split = split_frames_with_tail::<F>(data, &mut Findings::new());
        assert!(split.tail_start <= data.len());
        for (start, frame, _) in &split.frames {
            assert!(
                *start + frame.len() <= data.len(),
                "a frame lies inside the buffer"
            );
            match F::parse(frame) {
                SyncParse::Frame(_, len) if core::any::type_name::<F>().contains("Eac3Sync") => {
                    assert!(len <= frame.len())
                }
                SyncParse::Frame(_, len) => assert_eq!(len, frame.len()),
                SyncParse::NeedMore | SyncParse::NotSync => {}
            }
        }
    }
    walk::<MpegAudioSync>(data);
    walk::<AdtsSync>(data);
    walk::<Ac3Sync>(data);
    walk::<Eac3Sync>(data);
    walk::<DtsSync>(data);
}

#[test]
fn an_ac3_shaped_frame_with_a_misleading_length_is_cut_at_its_bytes() {
    walk_all(&[
        0xBF, 0xE1, 0xA7, 0x0B, 0x77, 0x00, 0x04, 0x08, 0x77, 0xF5, 0xB7, 0xE1, 0xA7, 0x77,
    ]);
}

#[test]
fn a_dependent_substream_running_past_the_buffer_is_carried_whole() {
    walk_all(&[
        0xBF, 0xE1, 0xA7, 0x0B, 0x77, 0x00, 0x04, 0x00, 0x77, 0x0B, 0x4F, 0x77, 0x0B, 0x77, 0xA7,
        0xA7, 0xAA, 0x77,
    ]);
}

#[test]
fn a_syncword_one_byte_short_is_a_short_buffer_not_a_panic() {
    let data = [
        0x2F, 0xA7, 0xA7, 0x0B, 0x77, 0x00, 0x04, 0xE0, 0xFF, 0xFF, 0x77, 0x77, 0x0B, 0x77, 0x77,
        0x0B, 0x77,
    ];
    walk_all(&data);
    // One trailing byte of a syncword anywhere is a short buffer, never a
    // panic, and never the syncword it needs two bytes to find.
    for at in 0..data.len() {
        if data[at..] == [0x0B] {
            assert_eq!(Eac3Sync::parse(&data[at..]), SyncParse::NeedMore);
        }
    }
    assert_eq!(
        Eac3Sync::parse(&[0x0B]),
        SyncParse::NeedMore,
        "half a syncword is a need-more"
    );
}
