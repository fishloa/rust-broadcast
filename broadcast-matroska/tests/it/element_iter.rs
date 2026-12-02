//! A walk that skips errors ends: every truncation of a real file's first
//! cluster is walked to `None` with the errors counted, never repeated.

use broadcast_core::ParsePrefix;
use broadcast_matroska::ebml::{ElementHeader, ElementIter};

use crate::caps::limits;

const FIXTURE: &str = "mkv/vp9-opus.webm";
const FIRST_CLUSTER_AT: usize = 668;

#[test]
fn a_walk_collecting_until_none_ends_on_every_truncation_of_a_cluster() {
    let bytes = test_fixtures::read(FIXTURE);
    let cluster = &bytes[FIRST_CLUSTER_AT..];
    let (header, header_len) = ElementHeader::parse_prefix(cluster).expect("cluster header");
    let declared = header.payload_len().expect("sized cluster");
    let payload_len = usize::try_from(declared)
        .expect("fits")
        .min(cluster.len() - header_len);
    let payload = &cluster[header_len..header_len + payload_len];

    let mut whole = 0usize;
    for cut in 0..=payload.len() {
        let mut walker = ElementIter::new(&payload[..cut], limits());
        let mut items = 0usize;
        let mut errors = 0usize;
        while let Some(item) = walker.next() {
            items += 1;
            errors += usize::from(item.is_err());
            assert!(items <= cut + 1, "cut {cut}: the walk does not end");
        }
        assert!(errors <= 1, "cut {cut}: {errors} errors");
        assert!(walker.next().is_none(), "cut {cut}: not fused");
        if cut == payload.len() {
            whole = items;
            assert_eq!(errors, 0, "the whole cluster walks clean");
        }
    }
    assert!(whole > 1, "the cluster holds several elements");
}
