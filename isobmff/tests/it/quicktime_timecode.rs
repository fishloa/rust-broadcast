//! The `tmcd` start timecode of real QuickTime files (#5356): ffmpeg and
//! AVAssetWriter both write the start as a frame number with the `Counter`
//! flag clear. Fixtures: `fixtures/mp4/quicktime/tmcd-*.mov`.

use isobmff::init_segment::SampleEntryVariant;
use isobmff::quicktime::{TimecodeEntry, sample_from_timecode, timecode_from_sample};
use isobmff::reader::ReaderConfig;

use crate::quicktime::drive;

struct Start {
    entry: TimecodeEntry,
    sample: Vec<u8>,
}

fn start_of(name: &str) -> Start {
    let data = test_fixtures::read(&format!("mp4/quicktime/{name}"));
    let drive = drive(&data, ReaderConfig::new(test_harness::isobmff_limits())).expect("read");
    let track = drive
        .tracks
        .iter()
        .find(|track| track.handler == *b"tmcd")
        .expect("timecode track");
    let Some(SampleEntryVariant::Tmcd(entry)) = track.entries[0].typed.as_ref() else {
        panic!("tmcd entry");
    };
    let sample = drive
        .samples
        .iter()
        .find(|sample| sample.track == track.track_id)
        .expect("timecode sample");
    let start = usize::try_from(sample.offset).expect("offset");
    let end = start + usize::try_from(sample.size).expect("size");
    Start {
        entry: (**entry).clone(),
        sample: data[start..end].to_vec(),
    }
}

fn label(name: &str) -> (u8, u8, u8, u8) {
    let start = start_of(name);
    let timecode = timecode_from_sample(&start.entry, &start.sample).expect("decode");
    assert_eq!(timecode.drop_frame, start.entry.drop_frame());
    (
        timecode.hours,
        timecode.minutes,
        timecode.seconds,
        timecode.frames,
    )
}

#[test]
fn real_files_give_the_start_timecode_they_were_written_with() {
    let cases = [
        ("tmcd-ff-24-10h.mov", (10, 0, 0, 0)),
        ("tmcd-ff-2398-1h.mov", (1, 0, 0, 0)),
        ("tmcd-ff-2997-1h.mov", (1, 0, 0, 0)),
        ("tmcd-ff-25-1h.mov", (1, 0, 0, 0)),
        ("tmcd-ff-50-1h.mov", (1, 0, 0, 0)),
        ("tmcd-ff-60-1h.mov", (1, 0, 0, 0)),
        ("tmcd-ff-25-zero.mov", (0, 0, 0, 0)),
        ("tmcd-ff-25-last.mov", (23, 59, 59, 24)),
        ("tmcd-av-24-10h.mov", (10, 0, 0, 0)),
        ("tmcd-av-25-1h.mov", (1, 0, 0, 0)),
    ];
    for (name, expected) in cases {
        assert_eq!(label(name), expected, "{name}");
    }
}

#[test]
fn drop_frame_files_give_the_label_around_each_dropped_frame_number() {
    let cases = [
        ("tmcd-ff-2997df-0059.mov", (0, 0, 59, 29)),
        ("tmcd-ff-2997df-0100.mov", (0, 1, 0, 2)),
        ("tmcd-ff-2997df-0959.mov", (0, 9, 59, 29)),
        ("tmcd-ff-2997df-1000.mov", (0, 10, 0, 0)),
        ("tmcd-ff-2997df-1h.mov", (1, 0, 0, 0)),
        ("tmcd-ff-2997df-last.mov", (23, 59, 59, 29)),
        ("tmcd-ff-5994df-0100.mov", (0, 1, 0, 4)),
        ("tmcd-ff-5994df-1000.mov", (0, 10, 0, 0)),
        ("tmcd-av-2997df-1h.mov", (1, 0, 0, 0)),
    ];
    for (name, expected) in cases {
        assert_eq!(label(name), expected, "{name}");
    }
}

#[test]
fn the_frame_rate_is_the_entrys_frame_count_not_the_rounded_down_ratio() {
    for (name, rate) in [
        ("tmcd-ff-2997-1h.mov", 30),
        ("tmcd-ff-2398-1h.mov", 24),
        ("tmcd-ff-25-1h.mov", 25),
    ] {
        assert_eq!(
            start_of(name).entry.frames_per_second(),
            Some(rate),
            "{name}"
        );
    }
}

#[test]
fn a_counter_flagged_entry_is_read_as_the_same_frame_number() {
    let mut start = start_of("tmcd-ff-25-1h.mov");
    start.entry.flags |= isobmff::quicktime::timecode::COUNTER_FLAG;
    let timecode = timecode_from_sample(&start.entry, &start.sample).expect("decode");
    assert_eq!(
        (
            timecode.hours,
            timecode.minutes,
            timecode.seconds,
            timecode.frames
        ),
        (1, 0, 0, 0)
    );
    assert!(!timecode.negative);
}

#[test]
fn a_negative_frame_number_is_a_negative_timecode_without_the_counter_flag() {
    let start = start_of("tmcd-ff-25-1h.mov");
    let sample = (-90_025i32).to_be_bytes();
    let timecode = timecode_from_sample(&start.entry, &sample).expect("decode");
    assert!(timecode.negative);
    assert_eq!(
        (
            timecode.hours,
            timecode.minutes,
            timecode.seconds,
            timecode.frames
        ),
        (1, 0, 1, 0)
    );
}

#[test]
fn a_damaged_frame_count_is_best_effort_and_never_panics() {
    let start = start_of("tmcd-ff-25-1h.mov");

    let mut zero = start.entry.clone();
    zero.number_of_frames = 0;
    let timecode = timecode_from_sample(&zero, &start.sample).expect("rate from timescale");
    assert_eq!(timecode.hours, 1);

    let mut nothing = zero.clone();
    nothing.frame_duration = 0;
    assert!(timecode_from_sample(&nothing, &start.sample).is_err());

    let mut silly = start.entry.clone();
    silly.number_of_frames = u8::MAX;
    for sample in [[0xFF; 4], [0; 4], [0x7F, 0xFF, 0xFF, 0xFF], [0x80, 0, 0, 0]] {
        let _ = timecode_from_sample(&silly, &sample);
        let _ = timecode_from_sample(&zero, &sample);
    }
    assert!(timecode_from_sample(&start.entry, &[0; 3]).is_err());
}

#[test]
fn what_is_written_reads_back_and_matches_the_file() {
    let names = [
        "tmcd-ff-24-10h.mov",
        "tmcd-ff-2997-1h.mov",
        "tmcd-ff-25-last.mov",
        "tmcd-ff-2997df-0100.mov",
        "tmcd-ff-2997df-last.mov",
        "tmcd-ff-5994df-1000.mov",
        "tmcd-av-2997df-1h.mov",
    ];
    for name in names {
        let start = start_of(name);
        let timecode = timecode_from_sample(&start.entry, &start.sample).expect("decode");
        let written = sample_from_timecode(&start.entry, &timecode).expect("encode");
        assert_eq!(written.as_slice(), start.sample.as_slice(), "{name}");
    }
}

#[test]
fn every_drop_frame_number_of_a_day_round_trips_and_labels_never_repeat() {
    let start = start_of("tmcd-ff-2997df-1h.mov");
    let mut previous = None;
    for number in 0..1_000_000u32 {
        let sample = number.to_be_bytes();
        let timecode = timecode_from_sample(&start.entry, &sample).expect("decode");
        assert_eq!(
            sample_from_timecode(&start.entry, &timecode).expect("encode"),
            sample
        );
        let label = (
            timecode.hours,
            timecode.minutes,
            timecode.seconds,
            timecode.frames,
        );
        assert!(previous < Some(label), "{number}");
        previous = Some(label);
    }
}

#[test]
fn a_label_the_drop_frame_count_skips_cannot_be_written() {
    let start = start_of("tmcd-ff-2997df-1h.mov");
    let skipped = isobmff::quicktime::Timecode::new(0, 1, 0, 1, false, true);
    assert!(sample_from_timecode(&start.entry, &skipped).is_err());
    let kept = isobmff::quicktime::Timecode::new(0, 10, 0, 1, false, true);
    assert!(sample_from_timecode(&start.entry, &kept).is_ok());
}
