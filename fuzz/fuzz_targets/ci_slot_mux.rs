#![no_main]

#[path = "../support/slot_mux_script.rs"]
mod slot_mux_script;

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = slot_mux_script::drive_data(data);
});
