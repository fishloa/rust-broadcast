#![no_main]

use libfuzzer_sys::fuzz_target;

use dash_runtime::ingest::interface2::receiver::{
    Admission, Receiver, ReceiverConfig, ReceiverLimits, RequestHead, StoreFull,
};

const METHODS: [http::Method; 6] = [
    http::Method::PUT,
    http::Method::POST,
    http::Method::DELETE,
    http::Method::GET,
    http::Method::HEAD,
    http::Method::PATCH,
];

// Fuzz the DASH-IF Interface-2 receiving entity (#4538): a script of
// requests, each `method byte, path, 0xFF, content type, 0xFF, body, 0xFE`,
// against a small store that evicts or refuses. Hostile paths, media types,
// manifests (HLS and DASH bodies reach the playlist and MPD readers) and
// store pressure must never panic, and the store must stay within its bounds.
fuzz_target!(|data: &[u8]| {
    let Some((&policy, script)) = data.split_first() else {
        return;
    };
    let on_full = if policy & 1 == 0 {
        StoreFull::Refuse
    } else {
        StoreFull::EvictOldestMedia
    };
    let limits = ReceiverLimits::for_profile(broadcast_core::Profile::Embedded)
        .with_max_objects(8)
        .with_max_stored_bytes(4096)
        .with_max_object_bytes(2048);
    let Ok(config) = ReceiverConfig::new("/live", limits, on_full) else {
        return;
    };
    let mut rx = Receiver::new(config);
    for request in script.split(|b| *b == 0xFE) {
        let Some((&method, rest)) = request.split_first() else {
            continue;
        };
        let mut parts = rest.splitn(3, |b| *b == 0xFF);
        let path = String::from_utf8_lossy(parts.next().unwrap_or_default()).into_owned();
        let content_type = parts.next().map(|c| String::from_utf8_lossy(c).into_owned());
        let body = parts.next().unwrap_or_default();
        let method = &METHODS[usize::from(method) % METHODS.len()];
        let mut head = RequestHead::new(method, &path);
        if let Some(content_type) = content_type.as_deref() {
            head = head.with_content_type(content_type);
        }
        match rx.admit(&head) {
            Ok(Admission::Store(ticket)) => {
                let _ = rx.store(ticket, bytes::Bytes::copy_from_slice(body));
            }
            Ok(Admission::Delete { path }) => {
                let _ = rx.delete(&path);
            }
            Ok(Admission::Fetch { path, .. }) => {
                let _ = rx.fetch(&path);
            }
            Ok(_) | Err(_) => {}
        }
        assert!(rx.len() <= 8);
        assert!(rx.stored_bytes() <= 4096);
    }
});
