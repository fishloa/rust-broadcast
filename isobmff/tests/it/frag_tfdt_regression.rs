//! A fragment whose `tfdt` states a time before the end of the track's
//! previous fragment keeps the time it states (a period restart does the same
//! legitimately) and the report says where the track's time goes back.

use broadcast_core::ids::TrackId;
use isobmff::{BoxIter, Reader, ReaderConfig, SampleOrder, Step};

const FIXTURE: &str = "mp4/h264-aac-frag.mp4";
const TFDT: &[u8; 4] = b"tfdt";
const VERSION_ONE: u8 = 1;
const BODY_AT: usize = 8;
const TIME_AT: usize = 12;
const WIDE: usize = 8;
const NARROW: usize = 4;
const SECOND_FRAGMENT: usize = 1;
const VIDEO: u32 = 1;

fn with_backward_tfdt(original: &[u8]) -> Vec<u8> {
    let mut bytes = original.to_vec();
    let moof = BoxIter::new(original)
        .filter_map(Result::ok)
        .filter(|item| item.four_cc() == *b"moof")
        .nth(SECOND_FRAGMENT)
        .expect("a second fragment");
    let at = moof
        .bytes
        .windows(4)
        .position(|window| window == TFDT)
        .expect("a tfdt")
        - 4;
    let start = moof.start + at;
    let width = if bytes[start + BODY_AT] == VERSION_ONE {
        WIDE
    } else {
        NARROW
    };
    bytes[start + TIME_AT..start + TIME_AT + width].fill(0);
    bytes
}

#[derive(Default)]
struct Played {
    times: Vec<u64>,
    damage: Vec<broadcast_core::damage::Damage>,
}

fn play(bytes: &[u8], rewind_after_fragments: Option<usize>) -> Played {
    let config = ReaderConfig::new(test_harness::isobmff_limits())
        .with_total_len(Some(bytes.len() as u64))
        .with_order(SampleOrder::DecodeTime);
    let mut reader = Reader::new(config);
    let mut played = Played::default();
    let mut fragments = 0usize;
    loop {
        match reader.step().expect("step") {
            Step::Need(range) => {
                let start = usize::try_from(range.offset()).expect("offset");
                let end = usize::try_from(range.end().expect("end")).expect("end");
                reader
                    .supply(range.offset(), bytes.get(start..end).unwrap_or(&[]))
                    .expect("supply");
            }
            Step::Fragment(_) => {
                fragments += 1;
                if Some(fragments) == rewind_after_fragments {
                    reader.seek_to(TrackId::new(VIDEO), 0).expect("rewind");
                    played.times.clear();
                }
            }
            Step::Sample(sample) if sample.track.value() == VIDEO => {
                played.times.push(sample.decode_time);
            }
            Step::Damage(damage) => played.damage.push(damage),
            Step::Done => return played,
            _ => {}
        }
    }
}

fn regressions(played: &Played) -> usize {
    played
        .damage
        .iter()
        .filter(|damage| damage.fourcc() == Some(*b"tfdt"))
        .count()
}

#[test]
fn a_tfdt_before_the_previous_fragments_end_is_reported_and_kept() {
    let original = test_fixtures::read(FIXTURE);
    let clean = play(&original, None);
    assert_eq!(regressions(&clean), 0, "{:?}", clean.damage);
    let patched = play(&with_backward_tfdt(&original), None);
    assert_eq!(regressions(&patched), 1, "{:?}", patched.damage);
    assert!(
        patched.times.windows(2).any(|pair| pair[0] > pair[1]),
        "the file's time is kept, so the track goes back once: {:?}",
        patched.times
    );
    assert_eq!(patched.times.len(), clean.times.len(), "every sample plays");
}

#[test]
fn a_seek_back_is_not_a_regression() {
    let original = test_fixtures::read(FIXTURE);
    let rewound = play(&original, Some(3));
    assert_eq!(regressions(&rewound), 0, "{:?}", rewound.damage);
    assert!(!rewound.times.is_empty());
}
