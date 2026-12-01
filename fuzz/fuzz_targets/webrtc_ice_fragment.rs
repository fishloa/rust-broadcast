#![no_main]

use libfuzzer_sys::fuzz_target;
use webrtc_runtime::ice_fragment::{
    parse_fragment, plan_restart, render_restart_fragment, validate_restart, validate_trickle,
};

fuzz_target!(|data: &[u8]| {
    // A Trickle-ICE / ICE-restart SDP fragment arrives from any peer (RFC 8840
    // §4.4, RFC 9725 §4.3): parsing, validating and planning it must never
    // panic, and a planned restart's answer must itself parse back as a
    // fragment naming the credentials it was rendered from.
    let Ok(parsed) = parse_fragment(data) else {
        return;
    };
    let _ = validate_trickle(&parsed, "currentufrag");
    let _ = validate_restart(&parsed, "currentufrag");
    if let Ok(plan) = plan_restart(data, "currentufrag", &[], |len| "k".repeat(len)) {
        let answer = parse_fragment(plan.answer.as_bytes()).expect("a rendered answer parses");
        assert_eq!(
            answer.ufrag.as_deref(),
            Some(plan.restart.local_ufrag.as_str())
        );
        assert_eq!(answer.pwd.as_deref(), Some(plan.restart.local_pwd()));
    }
    let _ = render_restart_fragment("ufrag", "pwd", &parsed.candidates);
});
