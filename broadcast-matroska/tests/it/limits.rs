//! Every cap is the caller's: each number is enforced at a small value the
//! test states, and the cluster index follows the source it serves.

use broadcast_core::error::LimitExceeded;
use broadcast_matroska::Error;
use broadcast_matroska::matroska::{Document, Element, LaceHeader, LacingKind};
use broadcast_matroska::reader::{Mode, Reader, Source, Step};

use crate::caps::limits;

const FIXTURE: &str = "mkv/vp9-opus.webm";
const FIRST_CLUSTER_AT: usize = 668;
const CLUSTER_HEADER: [u8; 4] = [0x1F, 0x43, 0xB6, 0x75];
const EMPTY_CLUSTER: [u8; 8] = [0x1F, 0x43, 0xB6, 0x75, 0x83, 0xE7, 0x81, 0x00];
const MANY_CLUSTERS: usize = 20_000;

fn exceeded(error: Error) -> LimitExceeded {
    let Error::LimitExceeded(exceeded) = error else {
        panic!("not a limit error: {error:?}");
    };
    exceeded
}

#[test]
fn the_element_cap_is_enforced_at_the_callers_value() {
    let bytes = test_fixtures::read(FIXTURE);
    let tight = limits().with_max_element_bytes(16);
    let error = Document::parse_with(&bytes, &tight).expect_err("over the cap");
    let hit = exceeded(error);
    assert_eq!((hit.what, hit.limit), ("max_element_bytes", 16));
}

#[test]
fn the_depth_cap_is_enforced_at_the_callers_value() {
    let bytes = test_fixtures::read(FIXTURE);
    let tight = limits().with_max_depth(1);
    let hit = exceeded(Document::parse_with(&bytes, &tight).expect_err("too deep"));
    assert_eq!((hit.what, hit.limit), ("max_depth", 1));
}

#[test]
fn the_child_cap_is_enforced_at_the_callers_value() {
    let bytes = test_fixtures::read(FIXTURE);
    let tight = limits().with_max_children(1);
    let hit = exceeded(Document::parse_with(&bytes, &tight).expect_err("too many"));
    assert_eq!((hit.what, hit.limit), ("max_children", 1));
}

#[test]
fn the_lace_cap_is_enforced_at_the_callers_value() {
    let mut payload = vec![0x03u8];
    payload.extend_from_slice(&[0xAA; 8]);
    let hit = exceeded(LaceHeader::parse(&payload, LacingKind::Fixed, 3).expect_err("4 frames"));
    assert_eq!((hit.what, hit.limit, hit.value), ("max_lace_frames", 3, 4));
}

fn drive(
    bytes: &[u8],
    source: Source,
    limits: broadcast_matroska::Limits,
) -> Result<Reader, Error> {
    drive_in(Mode::Permissive, bytes, source, limits)
}

fn drive_in(
    mode: Mode,
    bytes: &[u8],
    source: Source,
    limits: broadcast_matroska::Limits,
) -> Result<Reader, Error> {
    let mut reader = Reader::new(source, mode, limits);
    loop {
        match reader.step()? {
            Step::Need(range) => {
                let start = usize::try_from(range.offset).expect("offset");
                let len = usize::try_from(range.len).expect("length");
                let end = start.saturating_add(len).min(bytes.len());
                reader.supply(range.offset, bytes.get(start..end).unwrap_or(&[]))?;
            }
            Step::Done => return Ok(reader),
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
fn the_track_cap_is_enforced_at_the_callers_value() {
    let bytes = test_fixtures::read(FIXTURE);
    let tight = limits().with_max_tracks(1);
    let Err(error) = drive(&bytes, seekable(&bytes), tight) else {
        panic!("two tracks fit a cap of one");
    };
    let hit = exceeded(error);
    assert_eq!((hit.what, hit.limit), ("max_tracks", 1));
}

#[test]
fn the_cue_cap_is_enforced_at_the_callers_value() {
    let bytes = test_fixtures::read(FIXTURE);
    let tight = limits().with_max_cues(0);
    let Err(error) = drive(&bytes, seekable(&bytes), tight) else {
        panic!("a cue fits a cap of zero");
    };
    let hit = exceeded(error);
    assert_eq!((hit.what, hit.limit), ("max_cues", 0));
}

#[test]
fn the_master_cap_is_enforced_at_the_callers_value() {
    let bytes = test_fixtures::read(FIXTURE);
    let tight = limits().with_max_master_bytes(8);
    let Err(error) = drive_in(Mode::Strict, &bytes, seekable(&bytes), tight) else {
        panic!("a master fits a cap of eight bytes");
    };
    let hit = exceeded(error);
    assert_eq!((hit.what, hit.limit), ("max_master_bytes", 8));
}

fn many_clusters() -> Vec<u8> {
    let fixture = test_fixtures::read(FIXTURE);
    assert_eq!(fixture[FIRST_CLUSTER_AT..][..4], CLUSTER_HEADER);
    let mut bytes = fixture[..FIRST_CLUSTER_AT].to_vec();
    for _ in 0..MANY_CLUSTERS {
        bytes.extend_from_slice(&EMPTY_CLUSTER);
    }
    bytes
}

#[test]
fn a_forward_only_walk_indexes_no_cluster_and_a_seekable_one_stops_at_the_cap() {
    let bytes = many_clusters();
    let large = limits();
    let forward = drive(&bytes, Source::ForwardOnly, large).expect("forward walk");
    assert_eq!(forward.indexed_clusters(), 0);
    let tight = limits().with_max_clusters(7);
    let seek = drive(&bytes, seekable(&bytes), tight).expect("seekable walk");
    assert_eq!(seek.indexed_clusters(), 7);
}

#[test]
fn a_typed_element_parse_respects_the_callers_depth() {
    let bytes = test_fixtures::read(FIXTURE);
    let tight = limits().with_max_depth(0);
    assert!(Element::parse_at(&bytes[FIRST_CLUSTER_AT..], &tight).is_err());
}

struct Probe<T>(core::marker::PhantomData<T>);

trait Fallback {
    fn is_default(&self) -> bool {
        false
    }
}

impl<T> Fallback for Probe<T> {}

impl<T: Default> Probe<T> {
    fn is_default(&self) -> bool {
        true
    }
}

#[test]
fn no_default_supplies_a_cap() {
    let limits: Probe<broadcast_matroska::Limits> = Probe(core::marker::PhantomData);
    let values: Probe<broadcast_matroska::LimitValues> = Probe(core::marker::PhantomData);
    assert!(!limits.is_default());
    assert!(!values.is_default());
}
