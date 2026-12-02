//! Every bound the reader applies is a number the caller supplied: no
//! `Default` supplies one, and each number is enforced when the caller makes
//! it small.

use isobmff::{Error, Limits, Reader, ReaderConfig, SampleOrder, Source, Step};

use broadcast_core::ids::TrackId;

fn source_of(file: &str) -> String {
    std::fs::read_to_string(format!("{}/src/{file}", env!("CARGO_MANIFEST_DIR")))
        .unwrap_or_else(|err| panic!("{file}: {err}"))
}

fn has_default(source: &str, type_name: &str) -> bool {
    if source.contains(&format!("impl Default for {type_name}")) {
        return true;
    }
    source
        .match_indices(&format!("pub struct {type_name} "))
        .any(|(at, _)| {
            let head = &source[..at];
            let attrs = head.rsplit("\n\n").next().unwrap_or(head);
            attrs
                .lines()
                .any(|line| line.trim_start().starts_with("#[derive(") && line.contains("Default"))
        })
}

#[test]
fn no_default_supplies_a_limit_or_a_configuration_holding_one() {
    for (file, type_name) in [
        ("limits.rs", "Limits"),
        ("reader.rs", "ReaderConfig"),
        ("item_reader.rs", "ItemReaderConfig"),
    ] {
        assert!(
            !has_default(&source_of(file), type_name),
            "{type_name} must not implement or derive Default"
        );
    }
}

fn run(bytes: &[u8], limits: Limits) -> Result<(), Error> {
    let config = ReaderConfig::new(limits)
        .with_total_len(Some(bytes.len() as u64))
        .with_order(SampleOrder::DecodeTime)
        .with_mode(isobmff::Mode::Strict);
    let mut reader = Reader::new(config);
    for _ in 0..1_000_000 {
        match reader.step()? {
            Step::Need(range) => {
                let start = usize::try_from(range.offset()).unwrap_or(usize::MAX);
                let end = usize::try_from(range.end().expect("range end")).unwrap_or(usize::MAX);
                reader.supply(range.offset(), bytes.get(start..end).unwrap_or(&[]))?;
            }
            Step::Done => return Ok(()),
            _ => {}
        }
    }
    Err(Error::InvalidInput("the reader never finished"))
}

fn first_trun_flags_zeroed(bytes: &[u8]) -> (Vec<u8>, u32) {
    let mut patched = bytes.to_vec();
    let at = patched
        .windows(4)
        .position(|window| window == b"trun")
        .expect("the fixture carries a trun")
        + 4;
    patched[at..at + 4].fill(0);
    let count = u32::from_be_bytes(patched[at + 4..at + 8].try_into().expect("count"));
    (patched, count)
}

#[test]
fn the_zero_width_trun_allowance_is_the_callers() {
    let bytes = test_fixtures::read("mp4/h264-aac-frag.mp4");
    let (patched, count) = first_trun_flags_zeroed(&bytes);
    assert!(count > 1, "the run carries several samples");
    let enough = Limits {
        max_zero_width_trun_samples: usize::try_from(count).expect("count"),
        ..test_harness::isobmff_limits()
    };
    assert!(
        !matches!(
            run(&patched, enough),
            Err(Error::ZeroWidthTrunBudgetExceeded { .. })
        ),
        "an allowance covering the run is not what refuses it"
    );
    let small = Limits {
        max_zero_width_trun_samples: 1,
        ..test_harness::isobmff_limits()
    };
    let err = run(&patched, small).expect_err("a one-sample allowance refuses the run");
    assert_eq!(err, Error::zero_width_trun_budget_exceeded(1));
}

fn seek_after_tracks(bytes: &[u8], limits: Limits) -> Result<(), Error> {
    let config = ReaderConfig::new(limits)
        .with_total_len(Some(bytes.len() as u64))
        .with_order(SampleOrder::DecodeTime)
        .with_source(Source::Seekable);
    let mut reader = Reader::new(config);
    let mut sought = false;
    for _ in 0..1_000_000 {
        match reader.step()? {
            Step::Need(range) => {
                let start = usize::try_from(range.offset()).unwrap_or(usize::MAX);
                let end = usize::try_from(range.end().expect("range end")).unwrap_or(usize::MAX);
                reader.supply(range.offset(), bytes.get(start..end).unwrap_or(&[]))?;
            }
            Step::Tracks(_) if !sought => {
                reader.seek_to(TrackId::new(1), 1_000)?;
                sought = true;
            }
            Step::Fragment(_) if sought => return Ok(()),
            _ => {}
        }
    }
    Err(Error::InvalidInput("no fragment after the seek"))
}

#[test]
fn the_number_of_remembered_indexes_is_the_callers() {
    let bytes = test_fixtures::read("dash/ondemand-sidx/v_dashinit.mp4");
    seek_after_tracks(&bytes, test_harness::isobmff_limits()).expect("a remembered sidx seeks");
    let none = Limits {
        max_remembered_indexes: 0,
        ..test_harness::isobmff_limits()
    };
    assert_eq!(
        seek_after_tracks(&bytes, none),
        Err(Error::no_index(TrackId::new(1))),
        "a reader told to remember no index cannot seek through one"
    );
}
