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
fn an_offer_names_the_ssrcs_of_its_sender() {
    let named = |offer: &str| -> Vec<u32> {
        ParsedOffer::parse(offer)
            .expect("parse")
            .announced_ssrcs()
            .collect()
    };
    assert!(named(OFFER).is_empty());
    let offer = format!(
        "{OFFER}a=ssrc-group:FID 11 4294967295\r\na=ssrc:11 cname:x\r\n\
         a=ssrc:4294967295 cname:x\r\na=ssrc:4294967296 cname:x\r\na=ssrc:\r\n"
    );
    assert_eq!(named(&offer), [11, u32::MAX]);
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
    let audio_only = OFFER.replace("m=video 9", "m=audio 9");
    assert_eq!(err(&audio_only), Error::sections(1, 0));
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

#[test]
fn other_media_sections_are_kept_to_be_declined_in_place() {
    let offer = format!(
        "{}m=audio 9 UDP/TLS/RTP/SAVPF 111 9\r\na=mid:1\r\na=rtpmap:111 opus/48000/2\r\n\
         a=rtpmap:9 G722/8000\r\n",
        OFFER
    );
    let with_audio_first = OFFER.replace(
        "m=video",
        "m=audio 9 UDP/TLS/RTP/SAVPF 111 9\r\na=mid:1\r\na=rtpmap:111 opus/48000/2\r\n\
         a=rtpmap:9 G722/8000\r\nm=video",
    );
    for text in [offer, with_audio_first] {
        let parsed = ParsedOffer::parse(&text).expect("parse");
        assert_eq!(parsed.payload_type, 96);
        let [declined] = parsed.declined.as_slice() else {
            panic!("one declined section expected: {:?}", parsed.declined);
        };
        assert_eq!(declined.media_type, "audio");
        assert_eq!(declined.protocol, "UDP/TLS/RTP/SAVPF");
        assert_eq!(declined.format, "111");
        assert_eq!(declined.rtpmap.as_deref(), Some("111 opus/48000/2"));
        assert_eq!(declined.mid.as_deref(), Some("1"));
    }
}

#[test]
fn an_offer_with_two_video_sections_is_refused() {
    let two = format!("{OFFER}m=video 9 UDP/TLS/RTP/SAVPF 96\r\na=rtpmap:96 H264/90000\r\n");
    assert!(matches!(
        ParsedOffer::parse(&two),
        Err(Error::Sections {
            sections: 2,
            video: 2,
            ..
        })
    ));
}
