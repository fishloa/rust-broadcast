//! Reading a WHIP/WHEP offer: the values both routes take from it, typed
//! errors for what a route refuses, and the DTLS role chosen for it.

#![cfg(feature = "media")]

use webrtc_runtime::media::SetupRole;
use webrtc_runtime::offer::{Error, ParsedOffer, negotiate_setup};

const FINGERPRINT: &str = "sha-256 00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:\
00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF";

const OFFER: &str = "v=0\r\n\
o=- 0 0 IN IP4 127.0.0.1\r\n\
s=-\r\n\
t=0 0\r\n\
m=video 9 UDP/TLS/RTP/SAVPF 97 96\r\n\
c=IN IP4 0.0.0.0\r\n\
a=ice-ufrag:abcd\r\n\
a=ice-pwd:abcdefghijklmnopqrstuvwx\r\n\
a=fingerprint:sha-256 00:11:22:33:44:55:66:77:88:99:aa:bb:cc:dd:ee:ff:\
00:11:22:33:44:55:66:77:88:99:aa:bb:cc:dd:ee:ff\r\n\
a=setup:actpass\r\n\
a=mid:0\r\n\
a=rtcp-mux\r\n\
a=rtpmap:97 rtx/90000\r\n\
a=rtpmap:96 H264/90000\r\n\
a=candidate:2 1 udp 1694498815 198.51.100.7 6000 typ srflx raddr 192.0.2.1 rport 5000\r\n\
a=candidate:1 1 udp 2130706431 10.0.0.5 54321 typ host\r\n";

#[test]
fn an_offer_yields_the_values_both_routes_answer_from() {
    let parsed = ParsedOffer::parse(OFFER).expect("parse");
    assert_eq!(parsed.remote_ufrag, "abcd");
    assert_eq!(parsed.remote_pwd, "abcdefghijklmnopqrstuvwx");
    assert_eq!(parsed.remote_fingerprint, FINGERPRINT);
    assert_eq!(parsed.mid, "0");
    assert_eq!(parsed.setup.as_deref(), Some("actpass"));
    assert_eq!(parsed.payload_type, 96, "the rtx payload type is skipped");
    assert_eq!(parsed.rtpmap, "96 H264/90000");
    assert_eq!(
        parsed.candidates,
        [
            "2 1 udp 1694498815 198.51.100.7 6000 typ srflx raddr 192.0.2.1 rport 5000",
            "1 1 udp 2130706431 10.0.0.5 54321 typ host",
        ]
    );
}

#[test]
fn ice_credentials_fall_back_to_the_session_and_a_media_pair_wins() {
    let session_level = OFFER
        .replace(
            "a=ice-ufrag:abcd\r\na=ice-pwd:abcdefghijklmnopqrstuvwx\r\n",
            "",
        )
        .replace(
            "t=0 0\r\n",
            "t=0 0\r\na=ice-ufrag:sess\r\na=ice-pwd:sessionsessionsessionss\r\n",
        );
    let parsed = ParsedOffer::parse(&session_level).expect("parse");
    assert_eq!(parsed.remote_ufrag, "sess");
    let both = OFFER.replace("t=0 0\r\n", "t=0 0\r\na=ice-ufrag:decoy\r\n");
    assert_eq!(
        ParsedOffer::parse(&both).expect("parse").remote_ufrag,
        "abcd"
    );
}

#[test]
fn what_a_route_refuses_is_a_typed_error() {
    let err = |offer: &str| ParsedOffer::parse(offer).expect_err("refused");
    assert_eq!(
        err(&OFFER.replace("a=ice-ufrag:abcd\r\n", "")),
        Error::NoIceUfrag
    );
    assert_eq!(
        err(&OFFER.replace("a=ice-pwd:abcdefghijklmnopqrstuvwx\r\n", "")),
        Error::NoIcePwd
    );
    assert_eq!(
        err(&OFFER.replace("a=fingerprint:", "a=other:")),
        Error::NoFingerprint
    );
    assert_eq!(err(&OFFER.replace("H264", "VP8")), Error::NoH264);
    let with_audio = OFFER.replace("m=video 9", "m=audio 9 UDP/TLS/RTP/SAVPF 111\r\nm=video 9");
    assert_eq!(
        err(&with_audio),
        Error::Sections {
            sections: 2,
            video: 1
        }
    );
    assert!(matches!(err("not sdp"), Error::Parse(_)));
}

#[test]
fn the_role_chosen_is_the_complement_of_an_explicit_offer() {
    assert_eq!(negotiate_setup(Some("active")), SetupRole::Passive);
    assert_eq!(negotiate_setup(Some("passive")), SetupRole::Active);
    assert_eq!(negotiate_setup(Some("actpass")), SetupRole::Passive);
    assert_eq!(negotiate_setup(None), SetupRole::Passive);
}

#[test]
fn the_ice_password_never_renders_in_debug() {
    let parsed = ParsedOffer::parse(OFFER).expect("parse");
    assert!(!format!("{parsed:?}").contains("abcdefghijklmnopqrstuvwx"));
}
