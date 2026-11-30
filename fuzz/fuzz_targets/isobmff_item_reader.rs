#![no_main]

#[path = "../support/isobmff_limits.rs"]
mod isobmff_limits;

use isobmff::item_reader::{ItemReader, ItemReaderConfig, ItemStep};
use isobmff::Limits;
use libfuzzer_sys::fuzz_target;

fn fuzz_limits() -> Limits {
    Limits { max_moov_bytes: 1 << 20, max_metadata_item_bytes: 1 << 20, max_items: 1 << 12, max_properties: 1 << 12, max_references: 1 << 12, max_item_ranges: 1 << 12, ..isobmff_limits::base() }
}

const MAX_STEPS: usize = 1 << 16;

fuzz_target!(|data: &[u8]| {
    let config = ItemReaderConfig::new(isobmff_limits::base())
        .with_total_len(Some(data.len() as u64))
        .with_limits(fuzz_limits());
    let mut reader = ItemReader::new(config);
    for _ in 0..MAX_STEPS {
        match reader.step() {
            Ok(ItemStep::Need(range)) => {
                let start = usize::try_from(range.offset).unwrap_or(usize::MAX);
                let end = usize::try_from(range.end()).unwrap_or(usize::MAX);
                if reader
                    .supply(range.offset, data.get(start..end).unwrap_or(&[]))
                    .is_err()
                {
                    break;
                }
            }
            Ok(ItemStep::Loaded(image)) => {
                // No item's data resolves past the caller's bounds, so copying
                // it out allocates no more than they allow.
                let limits = fuzz_limits();
                for item in image.items() {
                    assert!(item.data_len() <= limits.max_metadata_item_bytes());
                    assert!(item.data_ranges().len() as u64 <= limits.max_item_ranges());
                    if let Ok(bytes) = image.data_bytes(item.id(), data) {
                        assert!(bytes.len() as u64 <= limits.max_metadata_item_bytes());
                    }
                }
                // What the reader accepts, it re-emits byte for byte. A model
                // that dropped bytes no box describes refuses to re-emit, and
                // only after having reported the drop.
                match image.reemit_into(data) {
                    Ok(reemitted) => {
                        assert_eq!(reemitted, data, "re-emitted bytes differ from the source")
                    }
                    Err(_) => assert!(
                        !image.structure_findings().is_empty(),
                        "a model that cannot re-emit must say why"
                    ),
                }
            }
            Ok(ItemStep::Done) | Err(_) => break,
            Ok(_) => break,
        }
    }
});
