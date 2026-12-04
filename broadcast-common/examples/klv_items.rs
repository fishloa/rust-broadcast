//! Build a run of SMPTE ST 336 KLV triplets, then walk it back.
//!
//! Each item is a 16-byte Universal Label key, a BER-encoded length and the
//! value. A value of 128 bytes or more needs the long BER length form, which
//! the serializer picks for itself.
//!
//! Run with: `cargo run -p broadcast-common --example klv_items`

use broadcast_common::klv::{self, KlvError, KlvItem, UniversalLabel};
use broadcast_core::{ParsePrefix, Serialize};

const ITEM_KEY: UniversalLabel = [
    0x06, 0x0E, 0x2B, 0x34, 0x01, 0x01, 0x01, 0x02, 0x03, 0x01, 0x02, 0x10, 0x01, 0x00, 0x00, 0x00,
];

fn main() -> Result<(), KlvError> {
    let short_value = [0xAA; 4];
    let long_value = [0x55; 200];
    let mut stream = Vec::new();
    for item in [
        KlvItem::new(ITEM_KEY, &short_value),
        KlvItem::new(ITEM_KEY, &long_value),
    ] {
        stream.extend_from_slice(&item.try_to_bytes()?);
    }

    let mut lengths = Vec::new();
    klv::walk_klv_items(&stream, |offset, item| {
        println!(
            "offset {offset:>3}: key {:02X?}.. value {} bytes",
            &item.key[..4],
            item.value.len()
        );
        lengths.push(item.value.len());
        Ok(())
    })?;
    assert_eq!(lengths, [short_value.len(), long_value.len()]);

    let (first, consumed) = KlvItem::parse_prefix(&stream)?;
    assert_eq!(first.value, short_value);
    assert_eq!(consumed, ITEM_KEY.len() + 1 + short_value.len());
    Ok(())
}
