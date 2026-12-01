//! The `cross_origin_urls = false` pin compares RFC 6454 origins through the one
//! `broadcast_common::url_ref::same_origin`: a default port equals the explicit one, scheme and
//! host case do not matter, userinfo, path and query play no part.

use broadcast_common::url_ref::same_origin;
use url::Url;

fn same(a: &str, b: &str) -> bool {
    same_origin(&Url::parse(a).expect("a"), &Url::parse(b).expect("b"))
}

#[test]
fn the_pin_follows_origin_equality() {
    for (a, b, expected) in [
        (
            "http://cdn.test/a.mpd",
            "http://cdn.test:80/b/seg.m4s",
            true,
        ),
        (
            "https://cdn.test/a.mpd",
            "https://cdn.test:443/seg.m4s",
            true,
        ),
        ("HTTP://CDN.TEST/a.mpd", "http://cdn.test/seg.m4s", true),
        (
            "http://user:pw@cdn.test/a.mpd",
            "http://cdn.test/seg.m4s?x=1",
            true,
        ),
        (
            "http://cdn.test/a.mpd",
            "http://cdn.test:8080/seg.m4s",
            false,
        ),
        ("http://cdn.test/a.mpd", "https://cdn.test/seg.m4s", false),
        ("http://cdn.test/a.mpd", "http://other.test/seg.m4s", false),
        (
            "http://cdn.test/a.mpd",
            "http://cdn.test.evil.test/seg.m4s",
            false,
        ),
    ] {
        assert_eq!(same(a, b), expected, "{a} vs {b}");
    }
}
