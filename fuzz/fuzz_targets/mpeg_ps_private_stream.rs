#![no_main]

use broadcast_core::{Parse, Serialize};
use libfuzzer_sys::fuzz_target;
use mpeg_ps::private_stream::PrivateStream1Header;

fuzz_target!(|data: &[u8]| {
    let Ok(header) = PrivateStream1Header::parse(data) else {
        return;
    };
    let wire = header
        .try_to_bytes()
        .expect("a parsed header serializes");
    assert_eq!(wire.as_slice(), &data[..header.serialized_len()]);
    assert_eq!(PrivateStream1Header::parse(&wire), Ok(header));
    let _ = header.is_consistent(data.len());
    let _ = header.first_access_unit_offset();
});
