//! The audio-frame sync walk (`frame`) against real committed streams: the
//! ADTS and AC-3 chains are cut into the same frames the crate's own splitters
//! find, a frame delivered in two pieces is completed from the carried tail,
//! and a count every framing sees is the work a config probe actually did.

use broadcast_bitstream::aac_asc::parse_adts_header;
use broadcast_bitstream::ac3_syncframe::split_ac3_syncframes;
use broadcast_bitstream::frame::{
    Ac3Sync, AdtsSync, FrameScan, SyncParse, find_sync, split_frames_with_tail,
};
use broadcast_bitstream::{Findings, FrameSync};
use core::ops::ControlFlow;

/// `walk` run over a scan that counts its probes, with the count.
fn counted<T>(walk: impl FnOnce(&mut FrameScan<'_>) -> T) -> (T, usize) {
    let mut probes = 0usize;
    let mut count = || {
        probes += 1;
        ControlFlow::Continue(())
    };
    let result = walk(&mut FrameScan::from_probe(&mut count));
    (result, probes)
}

/// The ADTS fixture walks to its last byte, and its frames are exactly the
/// whole frames whose headers the probe finds.
#[test]
fn adts_chain_splits_into_whole_frames() {
    let data = test_fixtures::read("audio/aac.adts");
    let mut findings = Findings::new();
    let split = split_frames_with_tail::<AdtsSync>(&data, &mut findings);
    assert_eq!(split.frames().len(), 48);
    assert_eq!(
        split.tail_start(),
        data.len(),
        "the chain ends on a boundary"
    );
    assert!(findings.is_empty());

    let mut at = 0usize;
    for (start, frame, hdr) in split.frames() {
        assert_eq!(*start, at, "frames are contiguous from the first byte");
        let (found_at, found) = find_sync::<AdtsSync>(&data[at..], &mut FrameScan::new())
            .expect("the frame's own header");
        assert_eq!(found_at, 0);
        assert_eq!(found, *hdr);
        at += frame.len();
    }
    assert_eq!(at, data.len());
}

/// A frame delivered in two pieces: the tail the first piece reports is the
/// carried head the second completes, and the frame bytes are unchanged.
#[test]
fn a_frame_split_across_two_pieces_is_completed() {
    let data = test_fixtures::read("audio/aac.adts");
    let first_len = parse_adts_header(&data)
        .expect("an ADTS header")
        .frame_length() as usize;
    let (head, rest) = data.split_at(first_len / 2);
    let mut findings = Findings::new();
    let split = split_frames_with_tail::<AdtsSync>(head, &mut findings);
    assert!(split.frames().is_empty());
    assert_eq!(split.tail_start(), 0, "the partial header is carried");

    let joined = [head, &rest[..first_len - head.len()]].concat();
    let split = split_frames_with_tail::<AdtsSync>(&joined, &mut findings);
    assert_eq!(split.frames().len(), 1);
    assert_eq!(split.frames()[0].1, &data[..first_len]);
}

/// Garbage before a frame costs one finding and the frame after it is found.
#[test]
fn garbage_before_a_frame_is_skipped() {
    let data = test_fixtures::read("audio/aac.adts");
    let mut buf = alloc_vec(64, 0x13);
    buf.extend_from_slice(
        &data[..parse_adts_header(&data).expect("header").frame_length() as usize],
    );
    let mut findings = Findings::new();
    let split = split_frames_with_tail::<AdtsSync>(&buf, &mut findings);
    assert_eq!(split.frames().len(), 1);
    assert_eq!(split.frames()[0].0, 64);
    assert_eq!(findings.len(), 1, "one skipped run, one finding");
}

/// The AC-3 walker cuts the real fixture into the syncframes the crate's own
/// splitter does.
#[test]
fn ac3_chain_matches_the_syncframe_splitter() {
    let es = test_fixtures::read("ps/ffmpeg-mpeg2video-2xac3.a0.ac3");
    let want = split_ac3_syncframes(&es, &mut Findings::new());
    let split = split_frames_with_tail::<Ac3Sync>(&es, &mut Findings::new());
    let got: Vec<&[u8]> = split.frames().iter().map(|(_, frame, _)| *frame).collect();
    assert_eq!(got, want);
    assert_eq!(split.tail_start(), es.len());
}

/// A scan's count is the work of looking: one probe per offset searched, and
/// no more.
#[test]
fn a_scan_counts_one_probe_per_offset_examined() {
    let data = test_fixtures::read("audio/aac.adts");
    let (found, probes) = counted(|scan| find_sync::<AdtsSync>(&data, scan));
    assert!(found.is_some(), "the chain starts on a header");
    assert_eq!(probes, 1, "the header is at offset 0");

    let mut buf = alloc_vec(9, 0x13);
    buf.extend_from_slice(&data);
    let (found, probes) = counted(|scan| find_sync::<AdtsSync>(&buf, scan));
    assert_eq!(found.map(|(at, _)| at), Some(9));
    assert_eq!(probes, 10, "the nine skipped bytes and the header");
}

/// A caller can stop a walk: the scan stops at the next offset it reaches.
#[test]
fn a_scan_stops_when_the_caller_asks() {
    let garbage = alloc_vec(32, 0x13);
    let mut scanned = 0usize;
    let mut probes = 0usize;
    let mut count = || {
        probes += 1;
        ControlFlow::Continue(())
    };
    let mut scan = FrameScan::from_probe(&mut count);
    let mut at = 0usize;
    while at < garbage.len() {
        let parsed = AdtsSync::parse(&garbage[at..]);
        assert_eq!(parsed, SyncParse::NotSync);
        scanned += 1;
        scan.probe();
        if scanned == 5 {
            scan.stop();
        }
        if scan.stopped() {
            break;
        }
        at += 1;
    }
    assert_eq!(scanned, 5);
    assert_eq!(probes, 5);
}

fn alloc_vec(len: usize, byte: u8) -> Vec<u8> {
    let mut out = Vec::with_capacity(len);
    out.resize(len, byte);
    out
}
