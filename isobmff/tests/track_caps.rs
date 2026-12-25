//! `Limits::max_tracks` and `Limits::max_track_fragments` act before the boxes
//! are typed: the heap an over-cap `moov` or `moof` costs does not grow with
//! the boxes past the cap, and the run is one report, not one per box.

use std::sync::Mutex;

use broadcast_core::Profile;
use broadcast_core::damage::DamageKind;
use broadcast_core::{ParseWith, Serialize};
use isobmff::init_segment::MovieBox;
use isobmff::movie_fragment::MovieFragmentBox;
use isobmff::{BoxIter, Error, Limits, Mode, Reader, ReaderConfig, Step};

#[global_allocator]
static ALLOC: test_alloc::ProcessPeak = test_alloc::ProcessPeak::new();

static SERIAL: Mutex<()> = Mutex::new(());

const OVER_LIMIT: &str = "boxes-over-limit";
const HEAP_PER_INPUT_BYTE: usize = 4;
const STRICT_HEAP: usize = 64 * 1024;
const FAR_EXCESS: usize = 200_000;
const NEAR_EXCESS: usize = 10_000;

fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = u32::try_from(body.len() + 8)
        .expect("box fits")
        .to_be_bytes()
        .to_vec();
    out.extend_from_slice(kind);
    out.extend_from_slice(body);
    out
}

fn fixture() -> Vec<u8> {
    test_fixtures::read("mp4/frag/h264-high.frag.mp4")
}

fn limits() -> Limits {
    Limits::for_profile(Profile::Server)
}

fn children(bytes: &[u8]) -> Vec<(Vec<u8>, Vec<u8>)> {
    BoxIter::new(bytes)
        .filter_map(Result::ok)
        .map(|item| (item.four_cc().to_vec(), item.bytes.to_vec()))
        .collect()
}

fn box_of(file: &[u8], kind: &[u8; 4]) -> Vec<u8> {
    children(file)
        .into_iter()
        .find(|(k, _)| k == kind)
        .expect("box present")
        .1
}

fn body_children(whole: &[u8]) -> Vec<(Vec<u8>, Vec<u8>)> {
    let (item, _) = isobmff::box_types::parse_box(whole).expect("box");
    children(item.body)
}

/// The fixture with `extra` empty `trak` boxes after its own, as one stream.
fn with_empty_traks(extra: usize) -> Vec<u8> {
    let file = fixture();
    let mut out = Vec::new();
    for (kind, bytes) in children(&file) {
        if kind == b"moov" {
            let mut body: Vec<u8> = body_children(&bytes)
                .into_iter()
                .flat_map(|(_, b)| b)
                .collect();
            for _ in 0..extra {
                body.extend_from_slice(&boxed(b"trak", &[]));
            }
            out.extend_from_slice(&boxed(b"moov", &body));
        } else {
            out.extend_from_slice(&bytes);
        }
    }
    out
}

/// The `moov` of the fixture with its `trak` repeated `copies` times.
fn moov_with_copies(copies: usize) -> Vec<u8> {
    let moov = box_of(&fixture(), b"moov");
    let mut body = Vec::new();
    for (kind, bytes) in body_children(&moov) {
        if kind == b"trak" {
            for _ in 0..copies {
                body.extend_from_slice(&bytes);
            }
        } else {
            body.extend_from_slice(&bytes);
        }
    }
    boxed(b"moov", &body)
}

/// The fixture's first fragment with `extra` further `traf` boxes of
/// undeclared tracks, its `trun` data offset moved to follow.
fn with_extra_trafs(extra: usize) -> Vec<u8> {
    let file = fixture();
    let mut out = Vec::new();
    let mut done = false;
    for (kind, bytes) in children(&file) {
        if kind == b"moof" && !done {
            done = true;
            let mut body: Vec<u8> = body_children(&bytes)
                .into_iter()
                .flat_map(|(_, b)| b)
                .collect();
            let mut added = 0usize;
            for i in 0..extra {
                let mut tfhd = 0x02_0000u32.to_be_bytes().to_vec();
                tfhd.extend_from_slice(&(0xDEAD_0000u32.wrapping_add(i as u32)).to_be_bytes());
                let traf = boxed(b"traf", &boxed(b"tfhd", &tfhd));
                added += traf.len();
                body.extend_from_slice(&traf);
            }
            let at = body
                .windows(4)
                .position(|w| w == b"trun")
                .expect("trun present");
            let offset_at = at + 12;
            let offset = i32::from_be_bytes(body[offset_at..offset_at + 4].try_into().unwrap());
            let moved = offset + i32::try_from(added).expect("fits");
            body[offset_at..offset_at + 4].copy_from_slice(&moved.to_be_bytes());
            out.extend_from_slice(&boxed(b"moof", &body));
        } else {
            out.extend_from_slice(&bytes);
        }
    }
    out
}

struct Run {
    samples: usize,
    tracks: usize,
    over: Vec<u64>,
    track_dropped: usize,
    damage: usize,
    peak: usize,
    error: Option<String>,
}

fn drive(bytes: &[u8], limits: Limits, mode: Mode) -> Run {
    let config = ReaderConfig::new(limits)
        .with_total_len(Some(bytes.len() as u64))
        .with_mode(mode);
    let mut run = Run {
        samples: 0,
        tracks: 0,
        over: Vec::new(),
        track_dropped: 0,
        damage: 0,
        peak: 0,
        error: None,
    };
    let (peak, ()) = ALLOC.peak_during(|| {
        let mut reader = Reader::new(config);
        loop {
            match reader.step() {
                Ok(Step::Need(range)) => {
                    let start = usize::try_from(range.offset()).expect("offset");
                    let end = usize::try_from(range.end().expect("end")).expect("end");
                    let slice = bytes.get(start..end.min(bytes.len())).unwrap_or(&[]);
                    if let Err(err) = reader.supply(range.offset(), slice) {
                        run.error = Some(err.to_string());
                        break;
                    }
                }
                Ok(Step::Tracks(tracks)) => run.tracks = tracks.len(),
                Ok(Step::Sample(_)) => run.samples += 1,
                Ok(Step::Damage(damage)) => {
                    run.damage += 1;
                    if damage.kind() == DamageKind::LimitReached && damage.what() == OVER_LIMIT {
                        run.over
                            .push(damage.location().ordinal().expect("count of the run"));
                    }
                    if damage.kind() == DamageKind::TrackDropped {
                        run.track_dropped += 1;
                    }
                }
                Ok(Step::Done) => break,
                Ok(_) => {}
                Err(err) => {
                    run.error = Some(err.to_string());
                    break;
                }
            }
        }
    });
    run.peak = peak;
    run
}

fn baseline_samples() -> usize {
    let file = fixture();
    drive(&file, limits(), Mode::default()).samples
}

#[test]
fn tracks_at_the_cap_are_not_reported_one_over_is_one_report() {
    let _serial = SERIAL.lock().unwrap();
    let bytes = with_empty_traks(2);
    let at = drive(&bytes, limits().with_max_tracks(3), Mode::default());
    assert!(at.over.is_empty(), "at the cap: {:?}", at.over);
    assert_eq!(at.track_dropped, 2, "the empty traks are dropped as before");
    let over = drive(&bytes, limits().with_max_tracks(2), Mode::default());
    assert_eq!(over.over, vec![1], "one over: one report counting one");
    assert_eq!(over.track_dropped, 1);
}

#[test]
fn far_over_the_track_cap_is_one_report_and_the_first_tracks_play() {
    let _serial = SERIAL.lock().unwrap();
    let want = baseline_samples();
    assert!(want > 0);
    let near_bytes = with_empty_traks(NEAR_EXCESS);
    let far_bytes = with_empty_traks(FAR_EXCESS);
    let capped = limits().with_max_tracks(1);
    let near = drive(&near_bytes, capped, Mode::default());
    let far = drive(&far_bytes, capped, Mode::default());
    assert_eq!(near.over, vec![NEAR_EXCESS as u64]);
    assert_eq!(far.over, vec![FAR_EXCESS as u64]);
    assert_eq!(
        far.damage, 1,
        "one report for the whole run, no per-box ones"
    );
    assert_eq!(far.tracks, 1, "the first track is still announced");
    assert_eq!(far.samples, want, "and still plays");
    assert!(far.error.is_none(), "{:?}", far.error);
    assert!(
        far.peak < far_bytes.len() * HEAP_PER_INPUT_BYTE,
        "peak {} for {} input bytes",
        far.peak,
        far_bytes.len()
    );
}

#[test]
fn the_track_cap_in_strict_mode_is_a_limit_error() {
    let _serial = SERIAL.lock().unwrap();
    let bytes = with_empty_traks(FAR_EXCESS);
    let run = drive(&bytes, limits().with_max_tracks(1), Mode::Strict);
    assert!(run.error.is_some());
    assert!(run.peak < bytes.len() * HEAP_PER_INPUT_BYTE);
}

#[test]
fn parse_with_refuses_tracks_over_the_cap_and_round_trips_at_it() {
    let _serial = SERIAL.lock().unwrap();
    let at = moov_with_copies(3);
    let movie = MovieBox::parse_with(&at, &limits().with_max_tracks(3)).expect("at the cap");
    assert_eq!(movie.tracks.len(), 3);
    let mut again = vec![0u8; Serialize::serialized_len(&movie)];
    Serialize::serialize_into(&movie, &mut again).expect("serialize");
    assert_eq!(again, at, "serialize(parse(bytes)) == bytes under the cap");

    let one_over = moov_with_copies(4);
    match MovieBox::parse_with(&one_over, &limits().with_max_tracks(3)) {
        Err(Error::LimitExceeded(e)) => {
            assert_eq!(e.limit, 3);
        }
        other => panic!("one over the cap: {other:?}"),
    }

    let far = moov_with_copies(5_000);
    let (peak, result) =
        ALLOC.peak_during(|| MovieBox::parse_with(&far, &limits().with_max_tracks(3)));
    assert!(matches!(result, Err(Error::LimitExceeded(_))));
    assert!(peak < STRICT_HEAP, "peak {peak}");
}

fn moof_body(file: &[u8]) -> Vec<u8> {
    let moof = box_of(file, b"moof");
    isobmff::box_types::parse_box(&moof)
        .expect("moof")
        .0
        .body
        .to_vec()
}

#[test]
fn parse_body_limited_refuses_track_fragments_over_the_cap() {
    let _serial = SERIAL.lock().unwrap();
    let bytes = with_extra_trafs(2);
    let body = moof_body(&bytes);
    let mut budget = limits().max_zero_width_trun_samples;
    let parsed = MovieFragmentBox::parse_body_limited(
        &body,
        &mut budget,
        &limits().with_max_track_fragments(3),
    )
    .expect("at the cap");
    assert_eq!(parsed.traf.len(), 3);
    let mut budget = limits().max_zero_width_trun_samples;
    match MovieFragmentBox::parse_body_limited(
        &body,
        &mut budget,
        &limits().with_max_track_fragments(2),
    ) {
        Err(Error::LimitExceeded(e)) => assert_eq!(e.limit, 2),
        other => panic!("one over the cap: {other:?}"),
    }
}

#[test]
fn track_fragments_at_the_cap_and_one_over() {
    let _serial = SERIAL.lock().unwrap();
    let bytes = with_extra_trafs(2);
    let at = drive(
        &bytes,
        limits().with_max_track_fragments(3),
        Mode::default(),
    );
    assert!(at.over.is_empty(), "{:?}", at.over);
    let over = drive(
        &bytes,
        limits().with_max_track_fragments(2),
        Mode::default(),
    );
    assert_eq!(over.over, vec![1]);
}

#[test]
fn far_over_the_traf_cap_is_one_report_and_the_first_track_plays() {
    let _serial = SERIAL.lock().unwrap();
    let want = baseline_samples();
    let far_bytes = with_extra_trafs(FAR_EXCESS);
    let near_bytes = with_extra_trafs(NEAR_EXCESS);
    let capped = limits().with_max_track_fragments(1);
    let near = drive(&near_bytes, capped, Mode::default());
    let far = drive(&far_bytes, capped, Mode::default());
    assert_eq!(near.over, vec![NEAR_EXCESS as u64]);
    assert_eq!(far.over, vec![FAR_EXCESS as u64]);
    assert_eq!(far.damage, 1, "one report, no per-traf ones");
    assert!(far.error.is_none(), "{:?}", far.error);
    assert_eq!(far.samples, want, "the first traf still plays");
    assert!(
        far.peak < far_bytes.len() * HEAP_PER_INPUT_BYTE,
        "peak {} for {} input bytes",
        far.peak,
        far_bytes.len()
    );
}
