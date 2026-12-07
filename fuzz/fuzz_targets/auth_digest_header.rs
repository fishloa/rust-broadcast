#![no_main]

use broadcast_auth::{DigestLimits, RequestContext, Verifier};
use libfuzzer_sys::fuzz_target;
use std::time::Duration;

// Fuzz `broadcast-auth`'s server-side Digest `Authorization` header parser:
// RFC 7235 auth-param parsing via `http-auth`'s `ChallengeParser`, quoted-pair
// unescaping, the RFC 7616 §3.4.4 `username*` (RFC 8187 ext-value) decoder, and
// the digest-uri normalisation check, all driven by an attacker-controlled
// header value. Must not panic on any input, however malformed.
fuzz_target!(|data: &[u8]| {
    let Ok(header) = core::str::from_utf8(data) else {
        return;
    };
    let Ok(verifier) = Verifier::digest(
        "admin",
        "pw",
        "r",
        DigestLimits::for_profile(broadcast_core::Profile::Headend)
            .with_nonce_lifetime(Duration::from_secs(3600))
            .with_nc_capacity(65_536),
        jiff::Timestamp::now,
    ) else {
        return;
    };
    let headers = [("authorization", header)];
    let _ = verifier.verify(&RequestContext::new("GET", "/x").with_headers(&headers));
});
