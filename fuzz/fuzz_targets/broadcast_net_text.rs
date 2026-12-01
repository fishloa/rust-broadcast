#![no_main]

use libfuzzer_sys::fuzz_target;

// The four text parsers of `broadcast-net` (#4560): an HTTP `Content-Range`, a `Range` request
// resolved against a representation length, an HTTP-date, and a guarded URL reference. None may
// panic on arbitrary text, and a selected span must lie inside the representation.
fuzz_target!(|data: &[u8]| {
    let Ok(text) = core::str::from_utf8(data) else {
        return;
    };
    let _ = broadcast_net::content_range::ContentRange::parse(text);
    let _ = broadcast_net::http_date::parse_http_date(text);

    let (first, second) = text.split_once('\n').unwrap_or((text, ""));
    let length = u64::try_from(second.len()).unwrap_or(u64::MAX);
    let selection = broadcast_net::range_request::select(Some(first), None, length);
    let body = vec![0u8; second.len()];
    if let Some(bytes) = selection.bytes(&body) {
        assert!(bytes.len() <= body.len());
    }

    if let Ok(base) = url::Url::parse("http://example.test/a/b/c.m3u8") {
        let _ = broadcast_net::url_ref::resolve(&base, text);
        let _ = broadcast_net::url_ref::resolve_http(&base, first);
    }
    let _ = broadcast_net::url_ref::resolve_str("http://example.test/a/", first);
});
