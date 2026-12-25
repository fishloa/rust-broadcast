//! `Limits::max_structure_boxes` is counted over every nesting level of one
//! `moov` or `moof`, before anything of a child is typed: the heap an over-budget
//! structure costs does not grow with the boxes past the budget.

use std::sync::Mutex;

use broadcast_core::damage::DamageKind;
use broadcast_core::{ParseWith, Profile, Serialize};
use isobmff::init_segment::MovieBox;
use isobmff::movie_fragment::MovieFragmentBox;
use isobmff::{BoxIter, Error, Limits, Mode, Reader, ReaderConfig, Step};

#[global_allocator]
static ALLOC: test_alloc::ProcessPeak = test_alloc::ProcessPeak::new();

static SERIAL: Mutex<()> = Mutex::new(());

const OVER_LIMIT: &str = "boxes-over-limit";
const TABLE_BUDGET: u32 = 2_000;
const MULTIPLES: [usize; 3] = [1, 4, 16];
const HEAP_SLACK: usize = 64 * 1024;
const FAR_EXCESS: usize = 100_000;
const STRICT_HEAP: usize = 64 * 1024;
const REAL_FILE_MARGIN: u32 = 10;
const TREX_BODY: [u8; 24] = [
    0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];

type Path = [&'static [u8; 4]];
type Row = (&'static str, Vec<&'static [u8; 4]>, Vec<u8>);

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

fn kids(bytes: &[u8]) -> Vec<([u8; 4], Vec<u8>)> {
    BoxIter::new(bytes)
        .filter_map(Result::ok)
        .map(|item| (item.four_cc(), item.bytes.to_vec()))
        .collect()
}

fn body_of(whole: &[u8]) -> Vec<u8> {
    whole[8..].to_vec()
}

fn box_of(file: &[u8], kind: &[u8; 4]) -> Vec<u8> {
    kids(file)
        .into_iter()
        .find(|(k, _)| k == kind)
        .expect("box present")
        .1
}

/// `file` with `n` copies of `add` appended inside the first container at `path`.
fn inject(file: &[u8], path: &Path, add: &[u8], n: usize) -> Vec<u8> {
    fn go(level: &[u8], path: &Path, add: &[u8], n: usize, done: &mut bool) -> Vec<u8> {
        let mut out = Vec::new();
        for (kind, bytes) in kids(level) {
            if !*done && &kind == path[0] {
                let mut inner = if path.len() == 1 {
                    *done = true;
                    body_of(&bytes)
                } else {
                    go(&body_of(&bytes), &path[1..], add, n, done)
                };
                if path.len() == 1 {
                    for _ in 0..n {
                        inner.extend_from_slice(add);
                    }
                }
                out.extend_from_slice(&boxed(&kind, &inner));
            } else {
                out.extend_from_slice(&bytes);
            }
        }
        out
    }
    let mut done = false;
    let out = go(file, path, add, n, &mut done);
    assert!(done, "no container at {path:?}");
    out
}

struct Run {
    samples: usize,
    over: Vec<u64>,
    peak: usize,
    error: Option<String>,
}

fn drive(bytes: &[u8], limits: Limits, mode: Mode) -> Run {
    let config = ReaderConfig::new(limits)
        .with_total_len(Some(bytes.len() as u64))
        .with_mode(mode);
    let mut run = Run {
        samples: 0,
        over: Vec::new(),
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
                Ok(Step::Sample(_)) => run.samples += 1,
                Ok(Step::Damage(damage)) => {
                    if damage.kind() == DamageKind::LimitReached && damage.what() == OVER_LIMIT {
                        run.over
                            .push(damage.location().count().expect("count of the run"));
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
    drive(&fixture(), limits(), Mode::default()).samples
}

fn budgeted(boxes: u32) -> Limits {
    limits().with_max_structure_boxes(boxes)
}

#[test]
fn heap_does_not_grow_with_the_boxes_past_the_budget() {
    let _serial = SERIAL.lock().unwrap();
    let file = fixture();
    let rows: Vec<Row> = vec![
        ("moov + pssh", vec![b"moov"], boxed(b"pssh", &[])),
        ("moov + udta", vec![b"moov"], boxed(b"udta", &[])),
        ("moov + meta", vec![b"moov"], boxed(b"meta", &[])),
        ("moov + unknown", vec![b"moov"], boxed(b"xxxx", &[])),
        (
            "moov/mvex + trex",
            vec![b"moov", b"mvex"],
            boxed(b"trex", &TREX_BODY),
        ),
        (
            "moov/mvex + unknown",
            vec![b"moov", b"mvex"],
            boxed(b"xxxx", &[]),
        ),
        (
            "moov/udta + unknown",
            vec![b"moov", b"udta"],
            boxed(b"xxxx", &[]),
        ),
        (
            "moov/trak + unknown",
            vec![b"moov", b"trak"],
            boxed(b"xxxx", &[]),
        ),
        (
            "moov/trak/mdia/minf/stbl + unknown",
            vec![b"moov", b"trak", b"mdia", b"minf", b"stbl"],
            boxed(b"xxxx", &[]),
        ),
        ("moof + pssh", vec![b"moof"], boxed(b"pssh", &[])),
        ("moof + unknown", vec![b"moof"], boxed(b"xxxx", &[])),
        (
            "moof/traf + trun",
            vec![b"moof", b"traf"],
            boxed(b"trun", &[0; 8]),
        ),
        (
            "moof/traf + sbgp",
            vec![b"moof", b"traf"],
            boxed(b"sbgp", &[]),
        ),
        (
            "moof/traf + unknown",
            vec![b"moof", b"traf"],
            boxed(b"xxxx", &[]),
        ),
    ];
    for (name, path, add) in rows {
        let mut peaks = Vec::new();
        for multiple in MULTIPLES {
            let count = multiple * TABLE_BUDGET as usize;
            let bytes = inject(&file, &path, &add, count);
            let run = drive(&bytes, budgeted(TABLE_BUDGET), Mode::default());
            assert_eq!(run.over.len(), 1, "{name} x{multiple}: {:?}", run.over);
            assert!(run.error.is_none(), "{name} x{multiple}: {:?}", run.error);
            peaks.push(run.peak);
        }
        assert!(
            peaks[2] <= peaks[0] + HEAP_SLACK,
            "{name}: heap grew with the excess, {peaks:?}"
        );
    }
}

fn moov_of_copies(copies: usize) -> Vec<u8> {
    let moov = box_of(&fixture(), b"moov");
    let mut body = Vec::new();
    for (kind, bytes) in kids(&body_of(&moov)) {
        let times = if &kind == b"trak" { copies } else { 1 };
        for _ in 0..times {
            body.extend_from_slice(&bytes);
        }
    }
    boxed(b"moov", &body)
}

fn smallest_budget(fits: impl Fn(u32) -> bool) -> u32 {
    (1..=1 << 14).find(|&b| fits(b)).expect("a budget fits")
}

#[test]
fn a_real_structure_needs_a_tenth_of_the_smallest_preset() {
    let _serial = SERIAL.lock().unwrap();
    let file = fixture();
    let moov = box_of(&file, b"moov");
    let moov_boxes = smallest_budget(|b| MovieBox::parse_with(&moov, &budgeted(b)).is_ok());
    let moof = box_of(&file, b"moof");
    let moof_body = body_of(&moof);
    let moof_boxes = smallest_budget(|b| {
        let mut zero = limits().max_zero_width_trun_samples;
        MovieFragmentBox::parse_body_limited(&moof_body, &mut zero, &budgeted(b)).is_ok()
    });
    let smallest = Limits::for_profile(Profile::Embedded).max_structure_boxes;
    assert!(
        moov_boxes.max(moof_boxes) * REAL_FILE_MARGIN <= smallest,
        "moov {moov_boxes}, moof {moof_boxes}"
    );
}

#[test]
fn parse_with_at_the_budget_round_trips_and_one_under_is_a_limit_error() {
    let _serial = SERIAL.lock().unwrap();
    let moov = moov_of_copies(3);
    let needed = smallest_budget(|b| MovieBox::parse_with(&moov, &budgeted(b)).is_ok());
    let movie = MovieBox::parse_with(&moov, &budgeted(needed)).expect("at the budget");
    assert_eq!(movie.tracks.len(), 3);
    let mut again = vec![0u8; Serialize::serialized_len(&movie)];
    Serialize::serialize_into(&movie, &mut again).expect("serialize");
    assert_eq!(
        again, moov,
        "serialize(parse(bytes)) == bytes under the budget"
    );
    match MovieBox::parse_with(&moov, &budgeted(needed - 1)) {
        Err(Error::LimitExceeded(e)) => assert_eq!(e.limit, u64::from(needed - 1)),
        other => panic!("one under: {other:?}"),
    }
    let far = inject(&moov, &[b"moov", b"udta"], &boxed(b"xxxx", &[]), 1).len();
    let hostile = inject(
        &box_of(
            &inject(&fixture(), &[b"moov"], &boxed(b"udta", &[]), 1),
            b"moov",
        ),
        &[b"moov", b"udta"],
        &boxed(b"xxxx", &[]),
        FAR_EXCESS,
    );
    assert!(hostile.len() > far);
    let (peak, result) = ALLOC.peak_during(|| MovieBox::parse_with(&hostile, &budgeted(needed)));
    assert!(matches!(result, Err(Error::LimitExceeded(_))));
    assert!(peak < STRICT_HEAP, "peak {peak}");
}

#[test]
fn parse_body_limited_at_the_budget_and_one_under() {
    let _serial = SERIAL.lock().unwrap();
    let moof_body = body_of(&box_of(&fixture(), b"moof"));
    let fits = |b: u32| {
        let mut zero = limits().max_zero_width_trun_samples;
        MovieFragmentBox::parse_body_limited(&moof_body, &mut zero, &budgeted(b))
    };
    let needed = smallest_budget(|b| fits(b).is_ok());
    assert!(matches!(fits(needed - 1), Err(Error::LimitExceeded(_))));
}

#[test]
fn the_first_children_play_when_the_excess_is_skipped() {
    let _serial = SERIAL.lock().unwrap();
    let want = baseline_samples();
    assert!(want > 0);
    let file = fixture();
    let needed = smallest_budget(|b| {
        let run = drive(&file, budgeted(b), Mode::default());
        run.over.is_empty() && run.error.is_none()
    });
    let spare = 10u32;
    let bytes = inject(&file, &[b"moov"], &boxed(b"xxxx", &[]), FAR_EXCESS);
    let run = drive(&bytes, budgeted(needed + spare), Mode::default());
    assert_eq!(run.over, vec![FAR_EXCESS as u64 - u64::from(spare)]);
    assert_eq!(run.samples, want);
    assert!(run.error.is_none(), "{:?}", run.error);

    let strict = drive(&bytes, budgeted(needed + spare), Mode::Strict);
    assert!(strict.error.is_some());

    let mut tfhd = 0x02_0000u32.to_be_bytes().to_vec();
    tfhd.extend_from_slice(&0xDEADu32.to_be_bytes());
    let extra = boxed(b"traf", &boxed(b"tfhd", &tfhd));
    let moof = inject_with_offset_fix(&file, &extra, FAR_EXCESS);
    let run = drive(&moof, budgeted(needed + spare), Mode::default());
    assert_eq!(run.over.len(), 1, "{:?}", run.over);
    assert_eq!(run.samples, want, "the first traf still plays");
}

/// The first `moof` with `n` more `add` children, its `trun` data offset moved to follow.
fn inject_with_offset_fix(file: &[u8], add: &[u8], n: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut done = false;
    for (kind, bytes) in kids(file) {
        if &kind == b"moof" && !done {
            done = true;
            let mut body = body_of(&bytes);
            for _ in 0..n {
                body.extend_from_slice(add);
            }
            let at = body.windows(4).position(|w| w == b"trun").expect("trun");
            let offset_at = at + 12;
            let offset = i32::from_be_bytes(body[offset_at..offset_at + 4].try_into().unwrap());
            let moved = offset + i32::try_from(add.len() * n).expect("fits");
            body[offset_at..offset_at + 4].copy_from_slice(&moved.to_be_bytes());
            out.extend_from_slice(&boxed(b"moof", &body));
        } else {
            out.extend_from_slice(&bytes);
        }
    }
    out
}

fn item_load(bytes: &[u8], limits: Limits) -> (usize, Option<Error>, Vec<u64>) {
    use isobmff::item_reader::{ItemReader, ItemReaderConfig, ItemStep};
    let config = ItemReaderConfig::new(limits).with_total_len(Some(bytes.len() as u64));
    let mut skipped = Vec::new();
    let (peak, error) = ALLOC.peak_during(|| {
        let mut reader = ItemReader::new(config);
        loop {
            match reader.step() {
                Ok(ItemStep::Need(range)) => {
                    let start = usize::try_from(range.offset()).expect("offset");
                    let end = (start + usize::try_from(range.len()).expect("len")).min(bytes.len());
                    if let Err(err) = reader.supply(range.offset(), &bytes[start..end]) {
                        return Some(err);
                    }
                }
                Ok(ItemStep::Loaded(image)) => {
                    for finding in image.structure_findings() {
                        if let isobmff::image_brands::ImageFinding::BoxesOverBudget {
                            skipped: n,
                            ..
                        } = finding
                        {
                            skipped.push(n);
                        }
                    }
                    return None;
                }
                Ok(ItemStep::Done) => return None,
                Ok(_) => {}
                Err(err) => return Some(err),
            }
        }
    });
    (peak, error, skipped)
}

#[test]
fn a_file_level_meta_is_bounded_by_the_same_budget() {
    let _serial = SERIAL.lock().unwrap();
    let still = test_fixtures::read("heif/plain.heic");
    let (_, ok, none) = item_load(&still, budgeted(TABLE_BUDGET));
    assert!(
        ok.is_none() && none.is_empty(),
        "the real file loads: {ok:?}"
    );
    let mut peaks = Vec::new();
    for multiple in MULTIPLES {
        let count = multiple * TABLE_BUDGET as usize;
        let bytes = inject_meta_children(&still, &boxed(b"xxxx", &[]), count);
        let (peak, _, skipped) = item_load(&bytes, budgeted(TABLE_BUDGET));
        assert_eq!(skipped.len(), 1, "x{multiple}: one finding for the run");
        let meta = box_of(&bytes, b"meta");
        let direct = isobmff::metadata::Meta::parse_body(&meta[8..], &budgeted(TABLE_BUDGET));
        assert!(
            matches!(direct, Err(Error::LimitExceeded(_))),
            "x{multiple}: {direct:?}"
        );
        peaks.push(peak);
    }
    assert!(
        peaks[2] <= peaks[0] + HEAP_SLACK,
        "heap grew with the excess: {peaks:?}"
    );
}

fn inject_meta_children(file: &[u8], add: &[u8], n: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for (kind, bytes) in kids(file) {
        if &kind == b"meta" {
            let mut body = body_of(&bytes);
            for _ in 0..n {
                body.extend_from_slice(add);
            }
            out.extend_from_slice(&boxed(b"meta", &body));
        } else {
            out.extend_from_slice(&bytes);
        }
    }
    out
}

fn inject_skip(level: &[u8], path: &[(&[u8; 4], usize)], add: &[u8], n: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut done = false;
    for (kind, bytes) in kids(level) {
        if !done && &kind == path[0].0 {
            done = true;
            let body = body_of(&bytes);
            let skip = path[0].1;
            let mut inner = body[..skip].to_vec();
            if path.len() == 1 {
                inner.extend_from_slice(&body[skip..]);
                for _ in 0..n {
                    inner.extend_from_slice(add);
                }
            } else {
                inner.extend_from_slice(&inject_skip(&body[skip..], &path[1..], add, n));
            }
            out.extend_from_slice(&boxed(&kind, &inner));
        } else {
            out.extend_from_slice(&bytes);
        }
    }
    assert!(done);
    out
}

const SINF_UNKNOWN_CHILDREN: usize = 64;

type EntryRow<'a> = (&'a str, &'a str, Vec<(&'a [u8; 4], usize)>, Vec<u8>, usize);

fn moov_with(file: &[u8], path: &[(&[u8; 4], usize)], add: &[u8], n: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for (kind, bytes) in kids(file) {
        if &kind == b"moov" {
            out.extend_from_slice(&boxed(
                b"moov",
                &inject_skip(&body_of(&bytes), path, add, n),
            ));
        } else {
            out.extend_from_slice(&bytes);
        }
    }
    out
}

fn entry_path(entry: &'static [u8; 4], fixed: usize) -> Vec<(&'static [u8; 4], usize)> {
    vec![
        (b"trak", 0),
        (b"mdia", 0),
        (b"minf", 0),
        (b"stbl", 0),
        (b"stsd", 8),
        (entry, fixed),
    ]
}

#[test]
fn children_of_a_sample_entry_are_counted_in_the_budget() {
    let _serial = SERIAL.lock().unwrap();
    let small = boxed(b"xxxx", &[]);
    let nested = |outer: &[u8; 4]| boxed(outer, &small.repeat(SINF_UNKNOWN_CHILDREN));
    let schi = boxed(
        b"sinf",
        &boxed(b"schi", &small.repeat(SINF_UNKNOWN_CHILDREN)),
    );
    let video = "mp4/frag/h264-high.frag.mp4";
    let opus = "mp4/frag/opus.frag.mp4";
    let mut stsd = entry_path(b"avc1", 78);
    stsd.pop();
    let rows: Vec<EntryRow> = vec![
        (
            "avc1 + unknown",
            video,
            entry_path(b"avc1", 78),
            small.clone(),
            1,
        ),
        (
            "avc1 + sinf/schi + unknown",
            video,
            entry_path(b"avc1", 78),
            schi,
            SINF_UNKNOWN_CHILDREN,
        ),
        (
            "Opus + unknown",
            opus,
            entry_path(b"Opus", 28),
            small.clone(),
            1,
        ),
        (
            "Opus + wave + unknown",
            opus,
            entry_path(b"Opus", 28),
            nested(b"wave"),
            SINF_UNKNOWN_CHILDREN,
        ),
        ("stsd + unknown entry", video, stsd, small.clone(), 1),
    ];
    for (name, fixture_name, path, add, per) in rows {
        let file = test_fixtures::read(fixture_name);
        let mut peaks = Vec::new();
        for multiple in MULTIPLES {
            let count = multiple * TABLE_BUDGET as usize / per;
            let bytes = moov_with(&file, &path, &add, count);
            let run = drive(&bytes, budgeted(TABLE_BUDGET), Mode::default());
            assert_eq!(run.over.len(), 1, "{name} x{multiple}: {:?}", run.over);
            assert!(run.error.is_none(), "{name} x{multiple}: {:?}", run.error);
            let direct = MovieBox::parse_with(&box_of(&bytes, b"moov"), &budgeted(TABLE_BUDGET));
            assert!(
                matches!(direct, Err(Error::LimitExceeded(_))),
                "{name} x{multiple}: {direct:?}"
            );
            peaks.push(run.peak);
        }
        assert!(
            peaks[2] <= peaks[0] + HEAP_SLACK,
            "{name}: heap grew with the excess, {peaks:?}"
        );
    }
}

#[test]
fn properties_of_a_file_level_meta_are_counted_in_the_budget() {
    let _serial = SERIAL.lock().unwrap();
    let still = test_fixtures::read("heif/plain.heic");
    let small = boxed(b"xxxx", &[]);
    let path: Vec<(&[u8; 4], usize)> = vec![(b"meta", 4), (b"iprp", 0), (b"ipco", 0)];
    let mut peaks = Vec::new();
    for multiple in MULTIPLES {
        let count = multiple * TABLE_BUDGET as usize;
        let bytes = inject_skip(&still, &path, &small, count);
        let (peak, error, skipped) = item_load(&bytes, budgeted(TABLE_BUDGET));
        assert!(error.is_none(), "x{multiple}: {error:?}");
        assert_eq!(skipped.len(), 1, "x{multiple}");
        peaks.push(peak);
    }
    assert!(
        peaks[2] <= peaks[0] + HEAP_SLACK,
        "heap grew with the excess: {peaks:?}"
    );
}
