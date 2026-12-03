//! Seeking a fragmented file through its `sidx` (ISO/IEC 14496-12:2026
//! §8.14.3): one index in front of every fragment, an index in a timescale of
//! its own, a hierarchy of nested indexes, and times before the first and past
//! the last fragment.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use broadcast_core::ids::TrackId;
use broadcast_core::timescale::{Rounding, Timescale, rescale_u64};
use broadcast_core::{Parse, Serialize};
use isobmff::timing::{SegmentIndexBox, SidxReference};
use isobmff::{BoxIter, FragmentInfo, Reader, ReaderConfig, SampleOrder, Source, Step};

const SOURCE: &str = "dash/ondemand-sidx/v_dashinit.mp4";
const NESTED_TYPE: u8 = 1;
const MEDIA_TYPE: u8 = 0;
const FFPROBE_DEADLINE: Duration = Duration::from_secs(30);
const LOOP_BOUND: usize = 1_000_000;
const SHIFTED_START: u64 = 90_000;
const BEYOND_END: u64 = 10_000_000;
const SCALE_UP: u32 = 10;

struct Source4 {
    head: Vec<u8>,
    fragments: Vec<Vec<u8>>,
    reference_id: u32,
    timescale: u32,
    durations: Vec<u32>,
    track_timescale: u32,
}

fn media_of(bytes: &[u8]) -> Source4 {
    let mut head = Vec::new();
    let mut fragments: Vec<Vec<u8>> = Vec::new();
    let mut index = None;
    let mut pending: Option<Vec<u8>> = None;
    for item in BoxIter::clamped(bytes).filter_map(Result::ok) {
        match item.four_cc() {
            kind if kind == *b"sidx" && index.is_none() => {
                index = Some(SegmentIndexBox::parse(item.bytes).expect("sidx"));
            }
            kind if kind == *b"moof" => pending = Some(item.bytes.to_vec()),
            kind if kind == *b"mdat" => {
                let mut fragment = pending.take().expect("a moof before its mdat");
                fragment.extend_from_slice(item.bytes);
                fragments.push(fragment);
            }
            _ if fragments.is_empty() && pending.is_none() && index.is_none() => {
                head.extend_from_slice(item.bytes);
            }
            _ => {}
        }
    }
    let index = index.expect("the fixture carries a sidx");
    let track_timescale = tracks_timescale(bytes, index.reference_id);
    Source4 {
        head,
        fragments,
        reference_id: index.reference_id,
        timescale: index.raw_timescale(),
        durations: index
            .references
            .iter()
            .map(|reference| reference.subsegment_duration)
            .collect(),
        track_timescale,
    }
}

fn tracks_timescale(bytes: &[u8], track: u32) -> u32 {
    let config = ReaderConfig::new(test_harness::isobmff_limits())
        .with_total_len(Some(bytes.len() as u64))
        .with_order(SampleOrder::DecodeTime);
    let mut reader = Reader::new(config);
    loop {
        match reader.step().expect("step") {
            Step::Need(range) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let end = usize::try_from(range.end().expect("end")).expect("end");
                reader
                    .supply(range.offset(), bytes.get(start..end).unwrap_or(&[]))
                    .expect("supply");
            }
            Step::Tracks(tracks) => {
                return tracks
                    .iter()
                    .find(|info| info.track_id.value() == track)
                    .expect("the indexed track")
                    .timescale
                    .get();
            }
            Step::Done => panic!("no tracks"),
            _ => {}
        }
    }
}

fn sidx(
    reference_id: u32,
    timescale: u32,
    earliest: u64,
    references: Vec<SidxReference>,
) -> Vec<u8> {
    let index = SegmentIndexBox::new(
        1,
        0,
        reference_id,
        Timescale::try_new(timescale).expect("timescale"),
        earliest,
        0,
        references,
    );
    let mut bytes = vec![0u8; index.serialized_len()];
    index.serialize_into(&mut bytes).expect("serialise sidx");
    bytes
}

fn reference(kind: u8, size: usize, duration: u32) -> SidxReference {
    SidxReference {
        reference_type: kind,
        referenced_size: u32::try_from(size).expect("size"),
        subsegment_duration: duration,
        starts_with_sap: 1,
        sap_type: 1,
        sap_delta_time: 0,
    }
}

fn scaled(source: &Source4, factor: u32) -> (u32, Vec<u32>) {
    (
        source.timescale * factor,
        source.durations.iter().map(|d| d * factor).collect(),
    )
}

/// One `sidx` in front of every fragment, each documenting that fragment only.
fn per_fragment(source: &Source4, factor: u32, earliest: u64) -> Vec<u8> {
    let (timescale, durations) = scaled(source, factor);
    let mut out = source.head.clone();
    let mut at = earliest;
    for (fragment, duration) in source.fragments.iter().zip(&durations) {
        out.extend_from_slice(&sidx(
            source.reference_id,
            timescale,
            at,
            vec![reference(MEDIA_TYPE, fragment.len(), *duration)],
        ));
        out.extend_from_slice(fragment);
        at += u64::from(*duration);
    }
    out
}

/// One top `sidx` naming every fragment.
fn single(source: &Source4, factor: u32, earliest: u64) -> Vec<u8> {
    let (timescale, durations) = scaled(source, factor);
    let references = source
        .fragments
        .iter()
        .zip(&durations)
        .map(|(fragment, duration)| reference(MEDIA_TYPE, fragment.len(), *duration))
        .collect();
    let mut out = source.head.clone();
    out.extend_from_slice(&sidx(source.reference_id, timescale, earliest, references));
    for fragment in &source.fragments {
        out.extend_from_slice(fragment);
    }
    out
}

/// A top `sidx` of nested indexes, one per group of `group` fragments.
fn hierarchical(source: &Source4, factor: u32, earliest: u64, group: usize) -> Vec<u8> {
    let (timescale, durations) = scaled(source, factor);
    let mut top = Vec::new();
    let mut body = Vec::new();
    let mut at = earliest;
    for (fragments, spans) in source.fragments.chunks(group).zip(durations.chunks(group)) {
        let references = fragments
            .iter()
            .zip(spans)
            .map(|(fragment, duration)| reference(MEDIA_TYPE, fragment.len(), *duration))
            .collect();
        let nested = sidx(source.reference_id, timescale, at, references);
        let size = nested.len() + fragments.iter().map(Vec::len).sum::<usize>();
        let span: u32 = spans.iter().sum();
        top.push(reference(NESTED_TYPE, size, span));
        body.extend_from_slice(&nested);
        for fragment in fragments {
            body.extend_from_slice(fragment);
        }
        at += u64::from(span);
    }
    let mut out = source.head.clone();
    out.extend_from_slice(&sidx(source.reference_id, timescale, earliest, top));
    out.extend_from_slice(&body);
    out
}

fn drive_seek(bytes: &[u8], track: u32, decode_time: u64) -> isobmff::Result<FragmentInfo> {
    let config = ReaderConfig::new(test_harness::isobmff_limits())
        .with_total_len(Some(bytes.len() as u64))
        .with_order(SampleOrder::DecodeTime)
        .with_source(Source::Seekable);
    let mut reader = Reader::new(config);
    let mut sought = false;
    for _ in 0..LOOP_BOUND {
        let mut seek_now = false;
        match reader.step()? {
            Step::Need(range) => {
                let start = usize::try_from(range.offset()).unwrap_or(usize::MAX);
                let end = usize::try_from(range.end().expect("range end")).unwrap_or(usize::MAX);
                reader.supply(range.offset(), bytes.get(start..end).unwrap_or(&[]))?;
            }
            Step::Tracks(_) => seek_now = !sought,
            Step::Fragment(info) if sought => return Ok(info),
            Step::Done => break,
            _ => {}
        }
        if seek_now {
            reader.seek_to(TrackId::new(track), decode_time)?;
            sought = true;
        }
    }
    Err(isobmff::Error::InvalidInput("no fragment after the seek"))
}

fn moofs(bytes: &[u8]) -> Vec<u64> {
    BoxIter::clamped(bytes)
        .filter_map(Result::ok)
        .filter(|item| item.four_cc() == *b"moof")
        .map(|item| item.start as u64)
        .collect()
}

fn track_time(source: &Source4, index_time: u64, factor: u32) -> u64 {
    rescale_u64(
        index_time,
        Timescale::try_new(source.timescale * factor).expect("timescale"),
        Timescale::try_new(source.track_timescale).expect("timescale"),
        Rounding::Floor,
    )
}

/// Every fragment is found from the middle of its span, the first from before
/// the index starts, the last from past its end.
fn check_layout(name: &str, source: &Source4, bytes: &[u8], factor: u32, earliest: u64) {
    let offsets = moofs(bytes);
    assert_eq!(offsets.len(), source.fragments.len(), "{name}: fragments");
    assert!(
        offsets.len() > 2,
        "{name}: needs several fragments to mean anything"
    );
    let durations: Vec<u64> = source
        .durations
        .iter()
        .map(|duration| u64::from(*duration) * u64::from(factor))
        .collect();
    let mut start = earliest;
    for (slot, duration) in durations.iter().enumerate() {
        let probe = track_time(source, start + duration / 2, factor);
        let info = drive_seek(bytes, source.reference_id, probe)
            .unwrap_or_else(|err| panic!("{name}: seek to {probe}: {err}"));
        assert_eq!(info.moof.offset(), offsets[slot], "{name}: fragment {slot}");
        let at_start = track_time(source, start, factor);
        let info = drive_seek(bytes, source.reference_id, at_start)
            .unwrap_or_else(|err| panic!("{name}: seek to {at_start}: {err}"));
        assert_eq!(info.moof.offset(), offsets[slot], "{name}: start of {slot}");
        start += duration;
    }
    let before = drive_seek(bytes, source.reference_id, 0).expect("seek before the first");
    assert_eq!(before.moof.offset(), offsets[0], "{name}: before the first");
    let after = drive_seek(
        bytes,
        source.reference_id,
        BEYOND_END * u64::from(source.track_timescale),
    )
    .expect("seek past the end");
    assert_eq!(
        after.moof.offset(),
        *offsets.last().expect("a fragment"),
        "{name}: past the end"
    );
}

#[test]
fn one_index_in_front_of_every_fragment_seeks_to_every_fragment() {
    let source = media_of(&test_fixtures::read(SOURCE));
    for earliest in [0, SHIFTED_START] {
        let bytes = per_fragment(&source, 1, earliest);
        check_layout("per-fragment", &source, &bytes, 1, earliest);
    }
}

#[test]
fn an_index_timescale_other_than_the_tracks_is_converted() {
    let source = media_of(&test_fixtures::read(SOURCE));
    for earliest in [0, SHIFTED_START] {
        let bytes = single(&source, SCALE_UP, earliest);
        check_layout("single, scaled", &source, &bytes, SCALE_UP, earliest);
        let bytes = per_fragment(&source, SCALE_UP, earliest);
        check_layout("per-fragment, scaled", &source, &bytes, SCALE_UP, earliest);
    }
}

#[test]
fn a_single_top_index_seeks_to_every_fragment() {
    let source = media_of(&test_fixtures::read(SOURCE));
    for earliest in [0, SHIFTED_START] {
        let bytes = single(&source, 1, earliest);
        check_layout("single", &source, &bytes, 1, earliest);
    }
}

#[test]
fn nested_indexes_are_followed_to_the_fragment() {
    let source = media_of(&test_fixtures::read(SOURCE));
    for group in [1, 2, 3] {
        for factor in [1, SCALE_UP] {
            let bytes = hierarchical(&source, factor, SHIFTED_START, group);
            check_layout(
                &format!("hierarchical group {group} x{factor}"),
                &source,
                &bytes,
                factor,
                SHIFTED_START,
            );
        }
    }
}

fn ffprobe_packets(path: &Path) -> usize {
    let mut command = Command::new(test_fixtures::process::tool("ffprobe"));
    command.args([
        "-v",
        "error",
        "-show_entries",
        "packet=stream_index",
        "-of",
        "csv=p=0",
    ]);
    command.arg(path);
    let output = test_fixtures::process::output_bounded(&mut command, FFPROBE_DEADLINE)
        .expect("ffprobe runs");
    assert!(
        output.status.success(),
        "ffprobe: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| !line.trim().is_empty())
        .count()
}

#[test]
fn ffprobe_reads_the_built_layouts_as_the_original() {
    if !test_fixtures::process::require_tool("ffprobe", "-version", "REQUIRE_FFPROBE") {
        return;
    }
    let original = test_fixtures::read(SOURCE);
    let source = media_of(&original);
    let dir = test_fixtures::process::scratch_dir("isobmff-seek-sidx");
    let reference = dir.join("original.mp4");
    std::fs::write(&reference, &original).expect("write");
    let expected = ffprobe_packets(&reference);
    for (name, bytes) in [
        ("per-fragment", per_fragment(&source, 1, 0)),
        ("single, scaled", single(&source, SCALE_UP, 0)),
    ] {
        let path = dir.join(format!("{}.mp4", name.replace([' ', ','], "-")));
        std::fs::write(&path, &bytes).expect("write");
        assert_eq!(ffprobe_packets(&path), expected, "{name}: packets");
    }
}
