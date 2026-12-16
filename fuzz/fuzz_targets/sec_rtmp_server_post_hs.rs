#![no_main]

#[path = "../support/rtmp_post_hs.rs"]
mod post_handshake;

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = post_handshake::drive(data, test_harness::rtmp_server_config());
});
