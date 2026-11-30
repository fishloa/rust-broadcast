//! What the reader holds for hostile input stays under the caller's bounds:
//! queued `moof`s are charged by the samples they decode to, not by their
//! size in the file.

use isobmff::{Limits, Reader, ReaderConfig, Step, TrackInfo};

/// Live-byte ceiling for this binary's threads: a run past it aborts rather
/// than exhausting the host while a bound is missing.
const CAP: usize = 1 << 30;

#[global_allocator]
static ALLOC: test_alloc::ThreadCapped<CAP> = test_alloc::ThreadCapped::new();

fn boxed(fourcc: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = u32::try_from(body.len() + 8)
        .expect("box fits")
        .to_be_bytes()
        .to_vec();
    out.extend_from_slice(fourcc);
    out.extend_from_slice(body);
    out
}

/// A `moof` for `track_id` whose one `trun` declares `samples` with no
/// per-sample field: a few dozen bytes on the wire.
fn zero_width_moof(sequence: u32, track_id: u32, samples: u32) -> Vec<u8> {
    let mut mfhd = vec![0, 0, 0, 0];
    mfhd.extend_from_slice(&sequence.to_be_bytes());
    let mut tfhd = vec![0, 0x02, 0, 0];
    tfhd.extend_from_slice(&track_id.to_be_bytes());
    let mut trun = vec![0, 0, 0, 0];
    trun.extend_from_slice(&samples.to_be_bytes());
    let traf = [boxed(b"tfhd", &tfhd), boxed(b"trun", &trun)].concat();
    boxed(
        b"moof",
        &[boxed(b"mfhd", &mfhd), boxed(b"traf", &traf)].concat(),
    )
}

/// The `ftyp`+`moov` head of a real fragmented file and its first track id.
fn fragmented_head() -> (Vec<u8>, u32) {
    let file = test_fixtures::read("mp4/h264-aac-frag.mp4");
    let mut end = 0usize;
    for item in isobmff::BoxIter::clamped(&file).filter_map(Result::ok) {
        if item.header.box_type.is(b"moof") {
            break;
        }
        end = item.start + item.bytes.len();
    }
    let head = file[..end].to_vec();
    let mut reader = Reader::new(ReaderConfig::default().with_total_len(Some(end as u64)));
    let tracks: Vec<TrackInfo> = loop {
        match reader.step().expect("head step") {
            Step::Need(range) => {
                let start = usize::try_from(range.offset).expect("offset");
                let stop = usize::try_from(range.end()).expect("end").min(end);
                reader
                    .supply(range.offset, head.get(start..stop).unwrap_or(&[]))
                    .expect("head supply");
            }
            Step::Tracks(tracks) => break tracks.to_vec(),
            Step::Done => panic!("no track table"),
            _ => {}
        }
    };
    (head, tracks[0].track_id.value())
}

/// Drive `bytes` to the end or the first error, returning that error.
fn drive(bytes: &[u8], config: ReaderConfig) -> Option<isobmff::Error> {
    let mut reader = Reader::new(config);
    loop {
        match reader.step() {
            Ok(Step::Need(range)) => {
                let start = usize::try_from(range.offset).unwrap_or(usize::MAX);
                let end = usize::try_from(range.end()).unwrap_or(usize::MAX);
                if let Err(err) = reader.supply(range.offset, bytes.get(start..end).unwrap_or(&[]))
                {
                    return Some(err);
                }
            }
            Ok(Step::Done) => return None,
            Ok(_) => {}
            Err(err) => return Some(err),
        }
    }
}

/// Samples each hostile `moof` declares.
const SAMPLES_PER_MOOF: u32 = 1 << 16;
/// Hostile `moof`s, none followed by an `mdat`.
const MOOFS: u32 = 48;
/// The caller's bound: two `moof`s' worth of samples.
const SAMPLE_LIMIT: u64 = 2 * SAMPLES_PER_MOOF as u64;
/// Peak live bytes the read may reach beyond the input: two `moof`s decoded.
const PEAK_BOUND: usize = 16 << 20;

#[test]
fn queued_moofs_are_charged_by_their_decoded_samples() {
    let (head, track_id) = fragmented_head();
    let mut bytes = head;
    for sequence in 1..=MOOFS {
        bytes.extend_from_slice(&zero_width_moof(sequence, track_id, SAMPLES_PER_MOOF));
    }
    let config = ReaderConfig::default()
        .with_total_len(Some(bytes.len() as u64))
        .with_limits(Limits::default().with_max_fragment_samples(SAMPLE_LIMIT));
    test_alloc::ThreadCapped::<CAP>::reset_peak();
    let before = test_alloc::ThreadCapped::<CAP>::live();
    let error = drive(&bytes, config);
    let peak = test_alloc::ThreadCapped::<CAP>::peak().saturating_sub(before);
    assert!(
        matches!(
            error,
            Some(isobmff::Error::LimitExceeded {
                what: "fragment samples",
                limit: SAMPLE_LIMIT,
            })
        ),
        "queued moofs past the caller's sample bound are a typed limit error, got {error:?} (peak {peak} bytes)"
    );
    assert!(
        peak < PEAK_BOUND,
        "peak {peak} bytes held for {MOOFS} queued moofs of {SAMPLES_PER_MOOF} samples"
    );
}

/// `free` boxes appended after the media.
const FREE_BOXES: usize = 64;
/// Payload bytes of each appended `free` box.
const FREE_PAYLOAD: usize = 1 << 20;
/// The caller's carry budget in the opted-in run: four boxes' worth.
const CARRY_BUDGET: u64 = 4 << 20;
/// Peak live bytes either run may reach beyond the input.
const CARRY_PEAK_BOUND: usize = 8 << 20;

/// A real progressive file followed by [`FREE_BOXES`] `free` boxes.
fn progressive_with_free_tail() -> Vec<u8> {
    let mut bytes = test_fixtures::read("mp4/progressive/av-prog.mp4");
    let payload = vec![0u8; FREE_PAYLOAD];
    for _ in 0..FREE_BOXES {
        bytes.extend_from_slice(&boxed(b"free", &payload));
    }
    bytes
}

/// Drive `bytes` to the end, returning the damage labels it reported and the
/// peak live bytes beyond those held before it started.
fn drive_counting(bytes: &[u8], config: ReaderConfig) -> (Vec<String>, usize) {
    test_alloc::ThreadCapped::<CAP>::reset_peak();
    let before = test_alloc::ThreadCapped::<CAP>::live();
    let mut reader = Reader::new(config);
    let mut damages = Vec::new();
    loop {
        match reader.step().expect("reader step") {
            Step::Need(range) => {
                let start = usize::try_from(range.offset).unwrap_or(usize::MAX);
                let end = usize::try_from(range.end()).unwrap_or(usize::MAX);
                reader
                    .supply(range.offset, bytes.get(start..end).unwrap_or(&[]))
                    .expect("supply");
            }
            Step::Damage(damage) => damages.push(damage.what().to_string()),
            Step::Done => break,
            _ => {}
        }
    }
    let peak = test_alloc::ThreadCapped::<CAP>::peak().saturating_sub(before);
    (damages, peak)
}

#[test]
fn a_plain_read_keeps_no_top_level_box() {
    let bytes = progressive_with_free_tail();
    let config = ReaderConfig::default().with_total_len(Some(bytes.len() as u64));
    let (damages, peak) = drive_counting(&bytes, config);
    assert!(damages.is_empty(), "nothing is skipped: {damages:?}");
    assert!(
        peak < CARRY_PEAK_BOUND,
        "peak {peak} bytes for {FREE_BOXES} free boxes of {FREE_PAYLOAD} bytes"
    );
}

#[test]
fn carried_boxes_stop_at_the_callers_budget() {
    let bytes = progressive_with_free_tail();
    let config = ReaderConfig::default()
        .with_total_len(Some(bytes.len() as u64))
        .with_carried_boxes(Some(CARRY_BUDGET));
    let (damages, peak) = drive_counting(&bytes, config);
    let over = damages
        .iter()
        .filter(|what| *what == "carry-budget-exceeded")
        .count();
    assert!(
        over >= FREE_BOXES - 4,
        "each box past the budget is reported, got {damages:?}"
    );
    assert!(
        peak < CARRY_PEAK_BOUND,
        "peak {peak} bytes under a {CARRY_BUDGET}-byte carry budget"
    );
}

#[test]
fn carried_boxes_past_the_budget_are_an_error_when_strict() {
    let bytes = progressive_with_free_tail();
    let config = ReaderConfig::default()
        .with_total_len(Some(bytes.len() as u64))
        .with_mode(isobmff::Mode::Strict)
        .with_carried_boxes(Some(CARRY_BUDGET));
    let error = drive(&bytes, config);
    assert!(
        matches!(
            error,
            Some(isobmff::Error::LimitExceeded {
                what: "carried top-level bytes",
                limit: CARRY_BUDGET,
            })
        ),
        "got {error:?}"
    );
}
