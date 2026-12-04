//! Observe wire bytes and merge two in-memory byte inputs into one stream.

use broadcast_core::stage::Instant;
use bytes::Bytes;
use media_plane::{ByteMerge, ByteTap, MergePolicy, SourceId, TapItem, TapPoint};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut tap = ByteTap::new(TapPoint::Wire, 8)?;
    tap.record(Bytes::from_static(b"wire-a"), Instant::ZERO);
    tap.record(Bytes::from_static(b"wire-b"), Instant::ZERO);

    let mut merge = ByteMerge::new(MergePolicy::FirstArrival, 2, 8)?;
    merge.feed(SourceId::new(0), Bytes::from_static(b"a"), Instant::ZERO)?;
    merge.feed(SourceId::new(1), Bytes::from_static(b"b"), Instant::ZERO)?;

    let mut seen = Vec::new();
    while let Some(item) = tap.poll() {
        match item {
            TapItem::Data(bytes, _) => seen.push(bytes),
            TapItem::Lagged { skipped } => eprintln!("tap lagged by {skipped}"),
            _ => eprintln!("unexpected tap item"),
        }
    }
    let mut merged = Vec::new();
    while let Some((bytes, _)) = merge.poll() {
        merged.push(bytes);
    }
    println!("observed {} wire items, merged {:?}", seen.len(), merged);
    assert_eq!(seen.len(), 2);
    assert_eq!(merged, [Bytes::from_static(b"a"), Bytes::from_static(b"b")]);
    Ok(())
}
