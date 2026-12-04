//! Gate a media URL with an HMAC-signed query instead of an `Authorization`
//! header, CDN style: the origin mints `exp`, `kid` and `sig` with
//! [`SignedUrlKeySet::sign`] and checks them with [`Verifier::signed_url`].
//!
//! The signature covers the method, the path and the whole query, so a
//! changed path, a changed parameter or a passed expiry is refused. Two keys
//! in the set let the origin rotate without breaking URLs already handed out.
//!
//! # Usage
//!
//! ```bash
//! cargo run --example signed_url -p broadcast-auth
//! ```

use broadcast_auth::{AuthResult, RequestContext, SignedUrlKeySet, Verifier};

const FAR_FUTURE: u64 = 4_000_000_000;
const PAST: u64 = 1_000_000_000;

fn main() -> Result<(), broadcast_auth::Error> {
    let keys = SignedUrlKeySet::new([
        ("2026-11".to_string(), vec![0x11; 32]),
        ("2026-12".to_string(), vec![0x22; 32]),
    ])?;
    let path = "/live/camera-1/media.m3u8";
    let query = keys.sign(
        "2026-12",
        "GET",
        path,
        &[("window", "60")],
        FAR_FUTURE,
        None,
    )?;
    let expired = keys.sign("2026-11", "GET", path, &[], PAST, None)?;
    println!("signed: {path}?{query}");

    let verifier = Verifier::signed_url(keys, jiff::Timestamp::now);
    let check = |uri: &str| verifier.verify(&RequestContext::new("GET", uri));

    let good = check(&format!("{path}?{query}"));
    let moved = check(&format!("/live/camera-2/media.m3u8?{query}"));
    let tampered = check(&format!(
        "{path}?{}",
        query.replace("window=60", "window=600")
    ));
    let late = check(&format!("{path}?{expired}"));
    println!(
        "as signed: {good:?}; other path: {moved:?}; edited query: {tampered:?}; expired: {late:?}"
    );
    assert_eq!(good, AuthResult::Ok);
    assert_ne!(moved, AuthResult::Ok);
    assert_ne!(tampered, AuthResult::Ok);
    assert_ne!(late, AuthResult::Ok);
    Ok(())
}
