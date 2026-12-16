//! Content-key hygiene in the CENC decrypt stage (#4937).
//!
//! Keys live only in `KeyMap` entries, each a `Zeroizing` value that wipes
//! itself wherever the map moves, splits or replaces it. No test reads freed
//! heap memory: the guarantee is a type-level one plus a `Debug` check.

#![cfg(feature = "cenc")]

use zeroize::{ZeroizeOnDrop, Zeroizing};

use transmux::cenc_decrypt::{CencDecryptStage, KeyMap};

const KEY: [u8; 16] = *b"SEC4-CONTENT-KEY";
const KID: [u8; 16] = [0x11; 16];

fn assert_zeroize_on_drop<T: ZeroizeOnDrop>() {}

#[test]
fn every_key_holder_zeroizes_on_drop() {
    assert_zeroize_on_drop::<Zeroizing<[u8; 16]>>();
    assert_zeroize_on_drop::<KeyMap>();
    assert_zeroize_on_drop::<CencDecryptStage>();
}

#[test]
fn debug_output_never_prints_content_keys() {
    let keys = KeyMap::new().with_key(KID, KEY);
    let stage = CencDecryptStage::new(keys.clone(), 1 << 20);
    let shown = format!("{keys:?} {stage:?}");
    assert!(!shown.as_bytes().windows(KEY.len()).any(|w| w == KEY));
    assert!(!shown.contains(std::str::from_utf8(&KEY).expect("printable key")));
}
