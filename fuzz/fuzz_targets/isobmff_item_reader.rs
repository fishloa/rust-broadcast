#![no_main]

#[path = "../support/isobmff_limits.rs"]
mod isobmff_limits;

use isobmff::Limits;
use isobmff::item_reader::{ItemReader, ItemReaderConfig, ItemStep};
use libfuzzer_sys::fuzz_target;

fn fuzz_limits() -> Limits {
    isobmff_limits::base()
        .with_max_moov_bytes(1 << 20)
        .with_max_metadata_item_bytes(1 << 20)
        .with_max_items(1 << 12)
        .with_max_properties(1 << 12)
        .with_max_references(1 << 12)
        .with_max_item_ranges(1 << 12)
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
                let start = usize::try_from(range.offset()).unwrap_or(usize::MAX);
                let end = usize::try_from(range.end().expect("range end")).unwrap_or(usize::MAX);
                if reader
                    .supply(range.offset(), data.get(start..end).unwrap_or(&[]))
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
                    assert!(item.data_len() <= limits.max_metadata_item_bytes);
                    assert!(item.data_ranges().len() as u64 <= limits.max_item_ranges);
                    let held: u64 = item.data_ranges().iter().map(|range| range.len()).sum();
                    assert!(held <= limits.max_metadata_item_bytes);
                }
                // What the reader accepts, it re-emits byte for byte. A model
                // that dropped bytes no box describes refuses to re-emit, and
                // only after having reported the drop.
                match apply_plan(&image, data) {
                    Some(reemitted) => {
                        assert_eq!(reemitted, data, "re-emitted bytes differ from the source")
                    }
                    None => assert!(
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

/// The re-emit plan applied to the whole fuzz input.
fn apply_plan(image: &isobmff::item_reader::StillImage, data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    for op in image.reemit_plan().ok()? {
        match op {
            isobmff::item_reader::ReemitOp::Bytes(bytes) => out.extend_from_slice(&bytes),
            isobmff::item_reader::ReemitOp::Copy(range) => {
                let start = usize::try_from(range.offset()).ok()?;
                let end = start.checked_add(usize::try_from(range.len()).ok()?)?;
                out.extend_from_slice(data.get(start..end)?);
            }
            _ => return None,
        }
    }
    Some(out)
}
