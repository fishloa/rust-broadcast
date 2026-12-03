//! A scalar's body is bounded by its EBML type, and an arithmetic overflow on
//! a timestamp is a finding in permissive mode and an error only in strict.

use broadcast_matroska::Error;
use broadcast_matroska::reader::{Mode, Reader, Source, Step};

use super::streamed_masters::{CLUSTER_ID, assemble, caps, element, leaf, simple_block, walk};

const TIMESTAMP: [u8; 1] = [0xE7];
const BLOCK_GROUP: [u8; 1] = [0xA0];
const BLOCK_DURATION: [u8; 1] = [0x9B];
const DISCARD_PADDING: [u8; 2] = [0x75, 0xA2];
const FRAME: usize = 16;
const WIDE: usize = 1 << 20;

fn cluster(children: &[Vec<u8>]) -> Vec<u8> {
    let body: Vec<u8> = children.concat();
    element(&CLUSTER_ID, &body, true)
}

fn largest_request(bytes: &[u8], mode: Mode) -> Result<(u64, usize, usize), Error> {
    let mut reader = Reader::new(
        Source::Seekable {
            len: bytes.len() as u64,
        },
        mode,
        caps(),
    );
    let (mut largest, mut blocks, mut warnings) = (0, 0, 0);
    loop {
        match reader.step()? {
            Step::Need(range) => {
                largest = largest.max(range.len());
                let start = usize::try_from(range.offset()).expect("offset");
                let end = (start + usize::try_from(range.len()).expect("len")).min(bytes.len());
                reader.supply(range.offset(), &bytes[start..end])?;
            }
            Step::Block(_) => blocks += 1,
            Step::Warning(_) => warnings += 1,
            Step::Done => return Ok((largest, blocks, warnings)),
            _ => {}
        }
    }
}

fn seekable(bytes: &[u8]) -> Source {
    Source::Seekable {
        len: bytes.len() as u64,
    }
}

#[test]
fn an_over_long_scalar_is_skipped_without_being_requested() {
    let wide = element(&TIMESTAMP, &vec![0u8; WIDE], true);
    let bytes = assemble(
        false,
        &[cluster(&[
            wide,
            simple_block(1, 0, FRAME),
            simple_block(2, 1, FRAME),
        ])],
    );
    let (largest, blocks, warnings) = largest_request(&bytes, Mode::Permissive).expect("walk");
    assert_eq!((blocks, warnings), (2, 1));
    assert!(
        largest < 1024,
        "a {WIDE}-byte scalar was requested: {largest}"
    );
    assert!(largest_request(&bytes, Mode::Strict).is_err());
}

#[test]
fn over_long_block_duration_and_discard_padding_are_skipped_too() {
    let group = |child: Vec<u8>| {
        let mut body = child;
        body.extend(element(&[0xA1], &[0x81, 0x00, 0x00, 0x80, 0xEE], true));
        element(&BLOCK_GROUP, &body, true)
    };
    let bytes = assemble(
        true,
        &[cluster(&[
            group(element(&BLOCK_DURATION, &vec![0u8; WIDE], true)),
            group(element(&DISCARD_PADDING, &vec![0u8; WIDE], true)),
            group(leaf(&DISCARD_PADDING, &[1, 2, 3, 4, 5, 6, 7, 8, 9][..8])),
        ])],
    );
    let (largest, blocks, warnings) = largest_request(&bytes, Mode::Permissive).expect("walk");
    assert_eq!((blocks, warnings), (3, 2));
    assert!(largest < 1024);
}

#[test]
fn an_unknown_size_discard_padding_is_a_finding_not_an_error() {
    let unknown = element(&DISCARD_PADDING, &[], false);
    let bytes = assemble(
        true,
        &[cluster(&[
            element(
                &BLOCK_GROUP,
                &[
                    unknown,
                    element(&[0xA1], &[0x81, 0x00, 0x00, 0x80, 0xEE], true),
                ]
                .concat(),
                true,
            ),
            simple_block(2, 1, FRAME),
        ])],
    );
    let (_, blocks, warnings) = largest_request(&bytes, Mode::Permissive).expect("walk");
    assert!(blocks >= 1 && warnings >= 1, "{blocks} {warnings}");
}

#[test]
fn a_cluster_timestamp_above_i64_max_is_skipped_in_permissive_mode() {
    let huge = leaf(&TIMESTAMP, &[0x80, 0, 0, 0, 0, 0, 0, 0]);
    let bytes = assemble(true, &[cluster(&[huge, simple_block(1, 0, FRAME)])]);
    assert_eq!(walk(&bytes, seekable(&bytes), Mode::Permissive), (1, 1, 1));
    assert!(largest_request(&bytes, Mode::Strict).is_err());
}

#[test]
fn a_block_whose_timestamp_overflows_is_dropped_with_a_finding() {
    let top = leaf(&TIMESTAMP, &i64::MAX.to_be_bytes());
    let bytes = assemble(
        true,
        &[cluster(&[
            top,
            simple_block(1, 1, FRAME),
            simple_block(2, 0, FRAME),
        ])],
    );
    assert_eq!(walk(&bytes, seekable(&bytes), Mode::Permissive), (1, 1, 1));
    assert!(largest_request(&bytes, Mode::Strict).is_err());
}
