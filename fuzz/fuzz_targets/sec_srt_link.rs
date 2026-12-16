#![no_main]

#[path = "../support/srt_link.rs"]
mod srt_support;

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = srt_support::drive(data);
});
