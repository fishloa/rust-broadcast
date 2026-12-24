#![cfg(feature = "rtsp2")]

//! What a parsed RTSP 2.0 header holds is proportional to its text. An `RTP-Info` stream with an
//! empty `url` means the request URI; a copy of that per stream once made 253 KB hold 562 MB.

use broadcast_core::Profile;
use rtsp_runtime::v2::{
    HeaderLimits, MediaProperties, MediaRange, Reading, RtpInfo, Supported, TransportOffer,
};

#[global_allocator]
static ALLOC: test_alloc::ProcessPeak = test_alloc::ProcessPeak::new();

const VALUE_BYTES: usize = 253 << 10;
const REQUEST_URI_BYTES: usize = 60 << 10;
/// Bytes held per byte of text: a one-character list element is a value of a few machine words.
const PER_BYTE: usize = 128;

fn limits() -> HeaderLimits {
    HeaderLimits::for_profile(Profile::Headend)
        .with_max_value_bytes(VALUE_BYTES)
        .with_max_list_items(VALUE_BYTES)
        .with_max_parameters(VALUE_BYTES)
}

fn held<T>(unit: &str, parse: impl FnOnce(&str) -> T) -> (usize, T) {
    let value = unit.repeat(VALUE_BYTES / unit.len());
    let value = value.trim_end_matches(',');
    let before = ALLOC.live();
    let (peak, parsed) = ALLOC.peak_during(|| parse(value));
    let now = ALLOC.live() - before;
    assert!(
        peak <= PER_BYTE * VALUE_BYTES,
        "{unit}: a peak of {peak} bytes"
    );
    (now, parsed)
}

#[test]
fn a_parsed_header_holds_bytes_in_proportion_to_its_text() {
    let limits = limits();
    let uri = format!("rtsp://h/{}", "a".repeat(REQUEST_URI_BYTES));
    let uri: url::Url = uri.parse().unwrap();

    let (bytes, info) = held("url=\"\" ssrc=00000001:x,", |value| {
        RtpInfo::parse(value, &limits, Reading::Strict).unwrap()
    });
    let streams = info.value().streams();
    assert!(streams.len() > 10_000);
    assert!(bytes <= 24 * VALUE_BYTES, "{bytes} bytes held");
    assert_eq!(streams[0].resolve(&uri).unwrap(), uri);
    assert!(info.value().to_string().len() <= 2 * VALUE_BYTES);

    let best = Reading::BestEffort;
    held("a,", |v| Supported::parse(v, &limits, best).is_ok());
    held("a b,", |v| Supported::parse(v, &limits, best).is_err());
    held("npt,", |v| MediaRange::parse(v, &limits, best).is_ok());
    held("x=y,", |v| MediaProperties::parse(v, &limits, best).is_ok());
    held("a;b,", |v| TransportOffer::parse(v, &limits, best).is_ok());
}
