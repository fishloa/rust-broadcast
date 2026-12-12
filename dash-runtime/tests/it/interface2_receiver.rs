//! One test per Interface-2 receiving-entity rule (DASH-IF Live Media Ingest
//! v1.3 §5.3, §7.1.1, §7.1.2, Table 6, §7.3.4).

use bytes::Bytes;
use dash_runtime::ingest::interface2::receiver::{
    ALLOWED_METHODS, Admission, Receiver, ReceiverConfig, ReceiverConfigError, ReceiverLimits,
    Refusal, RequestHead, StoreFull,
};
use http::{Method, StatusCode};

fn limits() -> ReceiverLimits {
    ReceiverLimits::for_profile(broadcast_core::Profile::Server)
}

fn receiver_with(limits: ReceiverLimits, on_full: StoreFull) -> Receiver {
    Receiver::new(ReceiverConfig::new("/live", limits, on_full).expect("valid path"))
}

fn receiver() -> Receiver {
    receiver_with(limits(), StoreFull::Refuse)
}

fn put(rx: &mut Receiver, path: &str, body: &[u8]) -> Result<bool, Refusal> {
    let head = RequestHead::new(&Method::PUT, path);
    let Admission::Store(ticket) = rx.admit(&head)? else {
        panic!("PUT admitted as something else");
    };
    rx.store(ticket, Bytes::copy_from_slice(body))
        .map(|s| s.replaced)
}

fn admit(rx: &Receiver, method: &Method, path: &str) -> Result<Admission, Refusal> {
    rx.admit(&RequestHead::new(method, path))
}

#[test]
fn put_and_post_both_store_an_object() {
    let mut rx = receiver();
    for method in [Method::PUT, Method::POST] {
        let path = format!("/live/{}.m4s", method.as_str());
        let Ok(Admission::Store(ticket)) = admit(&rx, &method, &path) else {
            panic!("{method} must store");
        };
        let stored = rx
            .store(ticket, Bytes::from_static(b"seg"))
            .expect("stored");
        assert_eq!(stored.status(), StatusCode::OK);
        assert_eq!(rx.fetch(&path).expect("held").bytes().as_ref(), b"seg");
    }
}

#[test]
fn other_methods_are_405_with_the_allowed_list() {
    let rx = receiver();
    let refused = admit(&rx, &Method::PATCH, "/live/a.m4s").unwrap_err();
    assert_eq!(refused, Refusal::MethodNotAllowed);
    assert_eq!(refused.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(ALLOWED_METHODS, "PUT, POST, DELETE, GET, HEAD");
}

#[test]
fn a_path_outside_the_publishing_path_is_403() {
    let rx = receiver();
    for path in [
        "/other/a.m4s",
        "/livex/a.m4s",
        "/live",
        "/live/",
        "/live/../other/a.m4s",
        "/live/%2e%2E/a.m4s",
        "/live/./a.m4s",
        "/live//a.m4s",
        "/live/a%2Fb.m4s",
    ] {
        let refused = admit(&rx, &Method::PUT, path).unwrap_err();
        assert_eq!(refused, Refusal::OutsidePublishingPath, "{path}");
        assert_eq!(refused.status(), StatusCode::FORBIDDEN);
    }
    assert!(admit(&rx, &Method::PUT, "/live/sub/a.m4s").is_ok());
}

#[test]
fn a_root_publishing_path_takes_every_clean_path() {
    let rx = Receiver::new(ReceiverConfig::new("/", limits(), StoreFull::Refuse).unwrap());
    assert!(admit(&rx, &Method::PUT, "/a.m4s").is_ok());
    assert!(admit(&rx, &Method::PUT, "/x/y/a.m4s").is_ok());
    assert_eq!(
        admit(&rx, &Method::PUT, "/x/../a.m4s").unwrap_err(),
        Refusal::OutsidePublishingPath
    );
}

#[test]
fn an_invalid_publishing_path_is_refused() {
    for path in ["live", "/live?x", "/a//b", "/a/../b", "/a#f"] {
        assert_eq!(
            ReceiverConfig::new(path, limits(), StoreFull::Refuse).unwrap_err(),
            ReceiverConfigError::InvalidPublishingPath,
            "{path}"
        );
    }
    let config = ReceiverConfig::new("/live/", limits(), StoreFull::Refuse).unwrap();
    assert_eq!(config.publishing_path(), "/live");
}

#[test]
fn an_extension_table6_does_not_name_is_415() {
    let rx = receiver();
    for path in ["/live/a.webm", "/live/a", "/live/a.mpd.bak"] {
        let refused = admit(&rx, &Method::PUT, path).unwrap_err();
        assert_eq!(refused, Refusal::UnsupportedExtension, "{path}");
        assert_eq!(refused.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    }
}

#[test]
fn a_content_type_table6_does_not_permit_is_415_and_a_permitted_one_is_kept() {
    let mut rx = receiver();
    let head = RequestHead::new(&Method::PUT, "/live/a.m4s").with_content_type("audio/mp4");
    let refused = rx.admit(&head).unwrap_err();
    assert_eq!(refused, Refusal::ContentTypeMismatch);
    assert_eq!(refused.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);

    let head = RequestHead::new(&Method::PUT, "/live/a.mp4").with_content_type("application/mp4");
    let Ok(Admission::Store(ticket)) = rx.admit(&head) else {
        panic!("permitted type refused");
    };
    rx.store(ticket, Bytes::from_static(b"x")).unwrap();
    assert_eq!(
        rx.fetch("/live/a.mp4").unwrap().content_type(),
        "application/mp4"
    );
}

#[test]
fn an_object_without_a_content_type_is_served_with_the_table6_type() {
    let mut rx = receiver();
    put(&mut rx, "/live/a.m4s", b"x").unwrap();
    put(&mut rx, "/live/m.mpd", b"<MPD/>").unwrap();
    put(&mut rx, "/live/p.m3u8", b"#EXTM3U\n").unwrap();
    put(&mut rx, "/live/s.ts", b"x").unwrap();
    assert_eq!(
        rx.fetch("/live/a.m4s").unwrap().content_type(),
        "video/iso.segment"
    );
    assert_eq!(
        rx.fetch("/live/m.mpd").unwrap().content_type(),
        "application/dash+xml"
    );
    assert_eq!(
        rx.fetch("/live/p.m3u8").unwrap().content_type(),
        "application/vnd.apple.mpegurl"
    );
    assert_eq!(rx.fetch("/live/s.ts").unwrap().content_type(), "video/mp2t");
}

#[test]
fn an_oversized_object_is_400_from_the_head_and_from_the_body() {
    let mut rx = receiver_with(limits().with_max_object_bytes(4), StoreFull::Refuse);
    let head = RequestHead::new(&Method::PUT, "/live/a.m4s").with_content_length(5);
    let refused = rx.admit(&head).unwrap_err();
    assert!(matches!(refused, Refusal::ObjectTooLarge(_)));
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);

    let refused = put(&mut rx, "/live/a.m4s", b"12345").unwrap_err();
    assert!(matches!(refused, Refusal::ObjectTooLarge(_)));
    assert!(put(&mut rx, "/live/a.m4s", b"1234").is_ok());
}

#[test]
fn a_resent_path_overwrites_the_object() {
    let mut rx = receiver();
    assert!(!put(&mut rx, "/live/m.mpd", b"<MPD a='1'/>").unwrap());
    assert!(put(&mut rx, "/live/m.mpd", b"<MPD/>").unwrap());
    assert_eq!(rx.fetch("/live/m.mpd").unwrap().bytes().as_ref(), b"<MPD/>");
    assert_eq!(rx.len(), 1);
    assert_eq!(rx.stored_bytes(), 6);
}

#[test]
fn delete_answers_200_removes_the_object_and_its_emptied_folder() {
    let mut rx = receiver();
    put(&mut rx, "/live/v1/a.m4s", b"a").unwrap();
    put(&mut rx, "/live/v1/b.m4s", b"b").unwrap();
    put(&mut rx, "/live/top.m4s", b"t").unwrap();
    let Ok(Admission::Delete { path }) = admit(&rx, &Method::DELETE, "/live/v1/a.m4s") else {
        panic!("DELETE admitted as something else");
    };
    let deleted = rx.delete(&path);
    assert_eq!(deleted.status(), StatusCode::OK);
    assert!(deleted.existed);
    assert_eq!(deleted.folder_removed, None);
    assert_eq!(rx.fetch("/live/v1/a.m4s").unwrap_err(), Refusal::NotFound);

    let deleted = rx.delete("/live/v1/b.m4s");
    assert_eq!(deleted.folder_removed.as_deref(), Some("/live/v1"));

    let deleted = rx.delete("/live/top.m4s");
    assert!(deleted.existed);
    assert_eq!(
        deleted.folder_removed, None,
        "the publishing path is never removed"
    );
    assert!(rx.is_empty());
}

#[test]
fn delete_of_an_absent_object_still_answers_200() {
    let mut rx = receiver();
    let deleted = rx.delete("/live/never.m4s");
    assert!(!deleted.existed);
    assert_eq!(deleted.status(), StatusCode::OK);
}

#[test]
fn get_serves_a_held_object_and_404s_an_absent_one() {
    let mut rx = receiver();
    put(&mut rx, "/live/a.m4s", b"abc").unwrap();
    assert_eq!(
        admit(&rx, &Method::GET, "/live/a.m4s").unwrap(),
        Admission::Fetch {
            path: "/live/a.m4s".into(),
            head_only: false
        }
    );
    assert_eq!(
        admit(&rx, &Method::HEAD, "/live/a.m4s").unwrap(),
        Admission::Fetch {
            path: "/live/a.m4s".into(),
            head_only: true
        }
    );
    let missing = rx.fetch("/live/b.m4s").unwrap_err();
    assert_eq!(missing.status(), StatusCode::NOT_FOUND);
}

#[test]
fn a_full_store_refuses_with_507() {
    let mut rx = receiver_with(limits().with_max_objects(2), StoreFull::Refuse);
    put(&mut rx, "/live/a.m4s", b"a").unwrap();
    put(&mut rx, "/live/b.m4s", b"b").unwrap();
    let refused = put(&mut rx, "/live/c.m4s", b"c").unwrap_err();
    assert_eq!(refused, Refusal::StoreFull);
    assert_eq!(refused.status(), StatusCode::INSUFFICIENT_STORAGE);
    assert!(
        put(&mut rx, "/live/a.m4s", b"A").is_ok(),
        "an overwrite needs no room"
    );

    let mut rx = receiver_with(limits().with_max_stored_bytes(3), StoreFull::Refuse);
    put(&mut rx, "/live/a.m4s", b"aa").unwrap();
    assert_eq!(
        put(&mut rx, "/live/b.m4s", b"bb").unwrap_err(),
        Refusal::StoreFull
    );
}

/// The least recently written unnamed media goes first, and a folder's
/// newest manifest outlives the unnamed media under it.
#[test]
fn eviction_takes_the_least_recently_written_unnamed_media_or_manifest() {
    let mut rx = receiver_with(limits().with_max_objects(4), StoreFull::EvictOldestMedia);
    put(&mut rx, "/live/init.mp4", b"i").unwrap();
    put(&mut rx, "/live/s0.m4s", b"0").unwrap();
    put(&mut rx, "/live/s1.m4s", b"1").unwrap();
    let playlist =
        b"#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXT-X-MAP:URI=\"init.mp4\"\n#EXTINF:2,\ns1.m4s\n";
    put(&mut rx, "/live/p.m3u8", playlist).unwrap();

    let head = RequestHead::new(&Method::PUT, "/live/s2.m4s");
    let Ok(Admission::Store(ticket)) = rx.admit(&head) else {
        panic!()
    };
    let stored = rx.store(ticket, Bytes::from_static(b"2")).unwrap();
    assert_eq!(stored.evicted, vec!["/live/s0.m4s".to_owned()]);
    assert!(
        rx.fetch("/live/init.mp4").is_ok(),
        "the map the playlist names stays"
    );
    assert!(rx.fetch("/live/s1.m4s").is_ok(), "a listed segment stays");

    let stored = put_stored(&mut rx, "/live/s3.m4s", b"3");
    assert_eq!(
        stored.evicted,
        vec!["/live/s2.m4s".to_owned()],
        "the folder's newest playlist outlives unlisted media under it"
    );
    let stored = put_stored(&mut rx, "/live/s4.m4s", b"4");
    assert_eq!(stored.evicted, vec!["/live/s3.m4s".to_owned()]);
}

/// A manifest that is not its folder's newest goes oldest-first like media.
#[test]
fn an_older_manifest_of_a_folder_is_evicted_in_age_order() {
    let mut rx = receiver_with(limits().with_max_objects(3), StoreFull::EvictOldestMedia);
    put(&mut rx, "/live/a.m3u8", b"#EXTM3U\n").unwrap();
    put(&mut rx, "/live/b.m3u8", b"#EXTM3U\n").unwrap();
    put(&mut rx, "/live/s.m4s", b"s").unwrap();
    let stored = put_stored(&mut rx, "/live/t.m4s", b"t");
    assert_eq!(stored.evicted, vec!["/live/a.m3u8".to_owned()]);
}

fn put_stored(
    rx: &mut Receiver,
    path: &str,
    body: &[u8],
) -> dash_runtime::ingest::interface2::receiver::Stored {
    let Ok(Admission::Store(ticket)) = rx.admit(&RequestHead::new(&Method::PUT, path)) else {
        panic!("{path} not admitted")
    };
    rx.store(ticket, Bytes::copy_from_slice(body)).unwrap()
}

#[test]
fn eviction_keeps_the_initialization_segments_a_dash_mpd_names() {
    let Some(mpd) = test_fixtures::require_bytes(
        "dash/ingest-interface2/cap-dash/body-live__manifest.mpd",
        "eviction_keeps_the_initialization_segments_a_dash_mpd_names",
    ) else {
        return;
    };
    let mut rx = receiver_with(limits().with_max_objects(4), StoreFull::EvictOldestMedia);
    put(&mut rx, "/live/init-stream0.m4s", b"i0").unwrap();
    put(&mut rx, "/live/init-stream1.m4s", b"i1").unwrap();
    put(&mut rx, "/live/manifest.mpd", &mpd).unwrap();
    put(&mut rx, "/live/chunk-stream0-00001.m4s", b"c1").unwrap();
    put(&mut rx, "/live/manifest.mpd", &mpd).unwrap();
    put(&mut rx, "/live/chunk-stream0-00002.m4s", b"c2").unwrap();
    assert!(rx.fetch("/live/init-stream0.m4s").is_ok());
    assert!(rx.fetch("/live/init-stream1.m4s").is_ok());
    assert!(rx.fetch("/live/chunk-stream0-00001.m4s").is_err());
}

#[test]
fn eviction_with_nothing_evictable_is_507() {
    let mut rx = receiver_with(limits().with_max_objects(1), StoreFull::EvictOldestMedia);
    put(&mut rx, "/live/a.m4s", b"a").unwrap();
    let playlist = b"#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2,\na.m4s\n";
    assert_eq!(
        put(&mut rx, "/live/p.m3u8", playlist).unwrap_err(),
        Refusal::StoreFull,
        "the only other object is one the playlist names"
    );
    assert!(rx.fetch("/live/a.m4s").is_ok());
}

#[test]
fn an_hls_playlist_naming_objects_not_yet_received_is_stored_and_reported() {
    let mut rx = receiver();
    put(&mut rx, "/live/v/init.mp4", b"i").unwrap();
    put(&mut rx, "/live/v/s0.m4s", b"0").unwrap();
    let playlist = b"#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXT-X-MAP:URI=\"init.mp4\"\n\
#EXT-X-KEY:METHOD=AES-128,URI=\"k.key\"\n#EXTINF:2,\ns0.m4s\n#EXTINF:2,\ns1.m4s\n\
#EXTINF:2,\nhttp://cdn.example/elsewhere.m4s\n";
    let head = RequestHead::new(&Method::PUT, "/live/v/p.m3u8");
    let Ok(Admission::Store(ticket)) = rx.admit(&head) else {
        panic!()
    };
    let stored = rx.store(ticket, Bytes::from_static(playlist)).unwrap();
    assert_eq!(
        stored.missing_references,
        vec!["/live/v/k.key".to_owned(), "/live/v/s1.m4s".to_owned()]
    );
    assert!(!stored.manifest_unreadable);
    assert!(
        rx.fetch("/live/v/p.m3u8").is_ok(),
        "the order rule binds the source"
    );
}

#[test]
fn a_multivariant_playlist_and_a_dash_mpd_are_not_checked_for_order() {
    let mut rx = receiver();
    let master = b"#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1000\nv/p.m3u8\n";
    let head = RequestHead::new(&Method::PUT, "/live/master.m3u8");
    let Ok(Admission::Store(ticket)) = rx.admit(&head) else {
        panic!()
    };
    let stored = rx.store(ticket, Bytes::from_static(master)).unwrap();
    assert!(stored.missing_references.is_empty());

    let mpd = br#"<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="dynamic"><Period><AdaptationSet><SegmentTemplate initialization="i-$RepresentationID$.m4s" media="c-$RepresentationID$-$Number$.m4s"/><Representation id="0" bandwidth="1"/></AdaptationSet></Period></MPD>"#;
    let head = RequestHead::new(&Method::PUT, "/live/m.mpd");
    let Ok(Admission::Store(ticket)) = rx.admit(&head) else {
        panic!()
    };
    let stored = rx.store(ticket, Bytes::from_static(mpd)).unwrap();
    assert!(stored.missing_references.is_empty());
    assert!(!stored.manifest_unreadable);
}

#[test]
fn an_unreadable_manifest_is_stored_and_flagged() {
    let mut rx = receiver();
    let head = RequestHead::new(&Method::PUT, "/live/m.mpd");
    let Ok(Admission::Store(ticket)) = rx.admit(&head) else {
        panic!()
    };
    let stored = rx.store(ticket, Bytes::from_static(b"not xml")).unwrap();
    assert!(stored.manifest_unreadable);
    assert!(rx.fetch("/live/m.mpd").is_ok());
}

#[test]
fn deleting_a_manifest_releases_what_it_named_for_eviction() {
    let mut rx = receiver_with(limits().with_max_objects(3), StoreFull::EvictOldestMedia);
    put(&mut rx, "/live/s0.m4s", b"0").unwrap();
    put(&mut rx, "/live/s1.m4s", b"1").unwrap();
    let playlist = b"#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2,\ns0.m4s\n";
    put(&mut rx, "/live/p.m3u8", playlist).unwrap();
    put(&mut rx, "/live/s2.m4s", b"2").unwrap();
    assert!(rx.fetch("/live/s0.m4s").is_ok(), "named, so kept");
    assert!(rx.fetch("/live/s1.m4s").is_err());
    rx.delete("/live/p.m3u8");
    put(&mut rx, "/live/s3.m4s", b"3").unwrap();
    put(&mut rx, "/live/s4.m4s", b"4").unwrap();
    assert!(
        rx.fetch("/live/s0.m4s").is_err(),
        "no longer named, so evicted"
    );
}
