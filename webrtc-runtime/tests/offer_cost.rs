//! What reading one hostile offer costs: a body within the 64 KiB a signalling endpoint takes, whose `m=`
//! line names one payload type thousands of times, allocates a small multiple of its size.

#![cfg(feature = "media")]

use webrtc_runtime::offer::{Error, ParsedOffer};

#[global_allocator]
static ALLOC: test_alloc::ProcessProfile = test_alloc::ProcessProfile::new();

const OFFER_BYTES: usize = 64 << 10;
const ALLOCATED_PER_BYTE: usize = 64;

/// Half the body repeats payload type 1, the other half is the one `a=rtpmap` that names it.
fn offer() -> String {
    let formats = " 1".repeat(OFFER_BYTES / 4);
    let encoding = "x".repeat(OFFER_BYTES / 2 - 512);
    format!(
        "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\nm=video 9 UDP/TLS/RTP/SAVPF{formats}\r\n\
         a=ice-ufrag:abcd\r\na=ice-pwd:abcdefghijklmnopqrstuvwx\r\n\
         a=fingerprint:sha-256 {}\r\na=rtpmap:1 {encoding}\r\n",
        ["AB"; 32].join(":")
    )
}

#[test]
fn an_offer_costs_a_bounded_multiple_of_its_size() {
    let offer = offer();
    assert!(offer.len() <= OFFER_BYTES);
    let (cost, parsed) = ALLOC.measure(|| ParsedOffer::parse(&offer));
    let allocated = cost.bytes;
    assert_eq!(parsed.err(), Some(Error::NoH264));
    println!("{} B offer: {allocated} B allocated", offer.len());
    assert!(
        allocated <= ALLOCATED_PER_BYTE * offer.len(),
        "{allocated} B allocated for an offer of {} B",
        offer.len()
    );
}
