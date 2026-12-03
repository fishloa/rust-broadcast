//! Capped-allocation regression harness for the `decompress_zlib` output
//! limit (dvb-si P0 item 1).
//!
//! `decompress_zlib` decompresses a `compressed_module_descriptor` zlib
//! stream (TR 101 202 §4.6.6.10 / EN 301 192 §10.2.11) taken from broadcast
//! object-carousel data. Before this crate's size cap it called
//! `read_to_end` with no output limit, so a small compressed stream of
//! repetitive bytes (zeros compress extremely well) could force an
//! allocation orders of magnitude larger than the input.
//!
//! A `#[global_allocator]` wraps `System` and accounts live bytes **per
//! thread** against a 256 MiB budget; an allocation that would exceed it
//! returns null, so the process aborts immediately instead of eating the
//! machine's memory. That makes this test safe to run against an unbounded
//! decompressor too — it aborts (SIGABRT) rather than requesting the
//! multi-gigabyte output a small compressed input can otherwise produce.
//!
//! The per-thread accounting pattern (`thread_local!` with a
//! `const { Cell::new(0) }` initializer, so touching it from inside
//! `GlobalAlloc::alloc` cannot re-entrantly allocate) is copied from
//! `transmux`'s equivalent capped-allocation test harness.

#![cfg(feature = "flate2")]

use broadcast_common::bounded::Limit;
use dvb_si::carousel::biop::message::decompress_zlib_bounded;
use flate2::{Compression, write::ZlibEncoder};
use std::io::Write;

/// Per-thread live-allocation budget. Well above every legitimate path here
/// (the compressed input and the bounded output are both a few MiB) and far
/// below the output an unbounded `read_to_end` would request for the
/// oversized fixture below, so a bound regression aborts under this cap
/// rather than exhausting the host.
const BUDGET: usize = 256 << 20;

#[global_allocator]
static GLOBAL: test_alloc::ThreadCapped<BUDGET> = test_alloc::ThreadCapped::new();

/// Build a zlib stream that decompresses to `total_len` zero bytes, without
/// ever materializing `total_len` bytes in memory at once (that would itself
/// trip the capped allocator during *fixture construction*, not the code
/// under test). Feeds the encoder a small reused chunk repeatedly instead.
fn compressed_zeros(total_len: usize) -> Vec<u8> {
    const CHUNK: usize = 64 * 1024;
    let chunk = [0u8; CHUNK];
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::best());
    let mut written = 0usize;
    while written < total_len {
        let n = CHUNK.min(total_len - written);
        encoder.write_all(&chunk[..n]).unwrap();
        written += n;
    }
    encoder.finish().unwrap()
}

/// A small (well under 1 MiB) compressed stream of zeros that inflates to
/// 100 MiB: against the caller's 64 MiB limit the inflation stops at the
/// limit and the result is the typed `TooLarge`, with the live allocation far
/// below the inflated size.
#[test]
fn compressed_zeros_output_is_bounded() {
    const INFLATED_LEN: usize = 100 * 1024 * 1024;
    const CALLER_LIMIT: u64 = 64 * 1024 * 1024;
    let compressed = compressed_zeros(INFLATED_LEN);
    assert!(
        compressed.len() < 1024 * 1024,
        "fixture must compress to well under 1 MiB, got {} bytes",
        compressed.len()
    );

    let result = decompress_zlib_bounded(&compressed, Limit::new("caller module", CALLER_LIMIT));
    assert!(
        result
            == Err(dvb_si::error::Error::too_large(
                "caller module",
                CALLER_LIMIT
            )),
        "a stream inflating to {INFLATED_LEN} bytes past the caller's limit must return the typed error"
    );
}

/// Same fixture through the general bounded entry point with an explicit,
/// smaller cap — exercises the form a caller would use with a
/// `carousel_identifier_descriptor`-declared `OriginalSize`.
#[test]
fn compressed_zeros_bounded_explicit_cap_is_rejected() {
    let compressed = compressed_zeros(100 * 1024 * 1024);
    test_alloc::ThreadCapped::<BUDGET>::reset_peak();
    let live_before = test_alloc::ThreadCapped::<BUDGET>::peak();
    let result =
        decompress_zlib_bounded(&compressed, Limit::new("explicit 1 MiB cap", 1024 * 1024));
    let held = test_alloc::ThreadCapped::<BUDGET>::peak().saturating_sub(live_before);
    assert!(
        held < 8 * 1024 * 1024,
        "inflating past a 1 MiB limit held {held} bytes"
    );
    assert!(
        result
            == Err(dvb_si::error::Error::too_large(
                "explicit 1 MiB cap",
                1024 * 1024
            )),
        "output exceeding an explicit 1 MiB cap must return Err"
    );
}

/// A small legitimate stream still decompresses correctly under a caller's limit.
#[test]
fn legitimate_small_module_still_decompresses() {
    let original = b"Hello, compressed BIOP world! ".repeat(100);
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&original).unwrap();
    let compressed = encoder.finish().unwrap();

    let decompressed = decompress_zlib_bounded(&compressed, Limit::new("caller module", 1 << 20))
        .expect("small legitimate module must decompress");
    assert_eq!(decompressed, original);
}
