#![no_main]

use broadcast_auth::{AuthResult, RequestContext, SignedUrlKeySet, Verifier};
use libfuzzer_sys::fuzz_target;

const PATH: &str = "/stream/media.m3u8";
const RESERVED: [&str; 4] = ["exp", "kid", "sig", "ip"];
const FAR_FUTURE: u64 = 4_000_000_000;

fn verifier() -> Verifier {
    let keys = SignedUrlKeySet::new([("fuzz-kid".to_string(), vec![0x42u8; 32])]).unwrap();
    Verifier::signed_url(keys, jiff::Timestamp::now)
}

fn verdict(verifier: &Verifier, method: &str, query: &str) -> AuthResult {
    let uri = format!("{PATH}?{query}");
    verifier.verify(&RequestContext::new(method, &uri))
}

// Two properties of `broadcast-auth`'s signed URLs. First, arbitrary query
// bytes never panic the verifier (the peer address is attached so the IP
// scoping path runs too). Second, a token minted over parameters taken from
// the input verifies, and changing any one parameter, adding one, dropping
// one, or using another method makes it fail.
fuzz_target!(|data: &[u8]| {
    let Ok(text) = core::str::from_utf8(data) else {
        return;
    };
    let verifier = verifier();
    let peer: std::net::SocketAddr = "203.0.113.7:9999".parse().unwrap();
    let uri = format!("{PATH}?{text}");
    let _ = verifier.verify(&RequestContext::new("GET", &uri).with_peer_addr(peer));

    let params: Vec<(&str, &str)> = text
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .filter(|(k, _)| !RESERVED.contains(k))
        .take(6)
        .collect();
    let keys = SignedUrlKeySet::new([("fuzz-kid".to_string(), vec![0x42u8; 32])]).unwrap();
    let minted = keys
        .sign("fuzz-kid", "GET", PATH, &params, FAR_FUTURE, None)
        .unwrap();
    assert_eq!(verdict(&verifier, "GET", &minted), AuthResult::Ok);
    assert_ne!(verdict(&verifier, "HEAD", &minted), AuthResult::Ok);

    let (original_unsigned, original_sig) = minted.rsplit_once("&sig=").unwrap();
    let tampered = |changed: &[(&str, &str)]| {
        let q = keys
            .sign("fuzz-kid", "GET", PATH, changed, FAR_FUTURE, None)
            .unwrap();
        let (unsigned, _) = q.rsplit_once("&sig=").unwrap();
        if unsigned != original_unsigned {
            let grafted = format!("{unsigned}&sig={original_sig}");
            assert_ne!(verdict(&verifier, "GET", &grafted), AuthResult::Ok);
        }
    };
    let mut changed: Vec<(&str, &str)> = params.clone();
    changed.push(("fuzz-added", "1"));
    tampered(&changed);
    for index in 0..params.len() {
        let mut dropped = params.clone();
        dropped.remove(index);
        tampered(&dropped);
        let mut edited: Vec<(String, String)> = params
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        edited[index].1.push('x');
        let edited: Vec<(&str, &str)> = edited
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        tampered(&edited);
    }
});
