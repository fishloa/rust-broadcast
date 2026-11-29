//! Goldens for the RTP SDP and the HLS IV text, generated from unmodified
//! `main` (see `fixtures/golden/<topic>/PROVENANCE.md`). `GOLDEN_BLESS=<dir>`
//! writes; a run with `CI` set refuses to write.
#![cfg(feature = "std")]

use std::fs;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::path::Path;

use crate::sdp_session;

fn check(name: &str, actual: &str) {
    if let Ok(dir) = std::env::var("GOLDEN_BLESS") {
        assert!(
            std::env::var_os("CI").is_none(),
            "GOLDEN_BLESS rewrites committed goldens and is refused under CI"
        );
        fs::create_dir_all(&dir).expect("create golden dir");
        fs::write(Path::new(&dir).join(name), actual).expect("write golden");
        return;
    }
    let path = test_fixtures::path(name);
    let expected = fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {path:?}: {e}"));
    assert_eq!(actual, expected, "{name} differs from the golden output");
}

#[test]
fn rtp_session_sdp_matches_golden() {
    let ts = fs::read(test_fixtures::path("ts/h264-aac.ts")).expect("ts fixture");
    let media = test_harness::collect::media_from_ts(&ts[..]).expect("demux");
    let out = crate::rtp_run::packetise(&media, crate::rtp_run::stage(1400, 0x1234_5678));
    check(
        "golden/rtp/rtp-sdp-h264-aac.sdp",
        &sdp_session::local_session(out.medias),
    );
}

/// A parseable session whose only role is to give the test an `sdp_types::Media`.
const MEDIA_BLOCK_SESSION: &str = concat!(
    "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=x\r\nc=IN IP4 127.0.0.1\r\nt=0 0\r\n",
    "m=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\n",
    "a=fmtp:96 packetization-mode=1; profile-level-id=64000D; sprop-parameter-sets=Z2QADazZQUH7ARAAAAMAEAAAAwMg8UKZYA==,aOvjyyLA\r\n"
);

#[test]
fn connection_address_sdp_matches_golden() {
    let media: Vec<sdp_types::Media> = sdp_types::Session::parse(MEDIA_BLOCK_SESSION.as_bytes())
        .expect("parse media block")
        .medias;
    let v4 = sdp_session::session(media, IpAddr::V4(Ipv4Addr::new(203, 0, 113, 7)));
    let v6 = sdp_session::session(
        Vec::new(),
        IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1)),
    );
    check("golden/rtp/rtp-sdp-conn-v4.sdp", &v4);
    check("golden/rtp/rtp-sdp-conn-v6.sdp", &v6);
}

#[cfg(feature = "sample-aes")]
#[test]
fn hls_iv_text_matches_golden() {
    let mut text = String::new();
    for iv in [
        [0u8; 16],
        [0xff; 16],
        [
            0x00, 0x01, 0x0a, 0x0b, 0xa0, 0xb0, 0xf0, 0x0f, 0x10, 0x20, 0x30, 0x40, 0x50, 0x60,
            0x70, 0x80,
        ],
    ] {
        let key = broadcast_hls::MediaKey::parse(&format!(
            "METHOD=AES-128,URI=\"k\",IV=0x{}",
            broadcast_common::hex::hex_encode(&iv)
        ))
        .unwrap();
        let tag = key.to_tag_line().unwrap();
        let rendered = format!(
            "0x{}",
            broadcast_common::hex::hex_encode(&key.iv.expect("the key carries the IV"))
        );
        assert!(
            tag.ends_with(&rendered),
            "the tag's IV attribute is the hex text: {tag}"
        );
        text.push_str(&rendered);
        text.push('\n');
    }
    check("golden/hls/hls-iv.txt", &text);
}
