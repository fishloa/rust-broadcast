#![no_main]

use dvb_ci_runtime::session::SessionLayer;
use dvb_ci_runtime::transport::{Transport, TransportBounds};
use libfuzzer_sys::fuzz_target;

const TCID: u8 = 1;
const MAX_SESSIONS: usize = 32;
const BOUNDS: TransportBounds = TransportBounds {
    poll_interval: core::time::Duration::from_millis(100),
    reply_timeout: core::time::Duration::from_secs(1),
    max_setup_attempts: 5,
    max_reassembly_len: 2 * 1024 * 1024,
    max_outbound_queue: 64,
};

fuzz_target!(|data: &[u8]| {
    let Some((&mode, frame)) = data.split_first() else {
        return;
    };

    let mut transport = Transport::new(TCID, BOUNDS);
    let _ = transport.init();
    let out = transport.on_frame(frame);
    for spdu in &out.spdus {
        let mut layer = SessionLayer::new(MAX_SESSIONS);
        let _ = layer.on_spdu(spdu, |_| mode & 1 == 0);
    }

    let mut layer = SessionLayer::new(MAX_SESSIONS);
    let _ = layer.on_spdu(frame, |_| mode & 1 == 0);
});
