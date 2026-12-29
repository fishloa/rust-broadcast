//! RFC 4585 §4.2: the WHIP answer carries the feedback the offer named for the
//! chosen payload type (`a=rtcp-fb:<pt> nack pli`, and `<pt> nack`/`<pt> ccm
//! fir` when offered) and the wildcard `a=rtcp-fb:*` lines, in offer order, and
//! nothing the offer did not offer.

use crate::source::whip::render_answer_for_test;

const BASE: &str = "v=0\r\n\
o=- 0 0 IN IP4 127.0.0.1\r\n\
s=-\r\n\
t=0 0\r\n\
m=video 9 UDP/TLS/RTP/SAVPF 96 97\r\n\
c=IN IP4 0.0.0.0\r\n\
a=ice-ufrag:abcd\r\n\
a=ice-pwd:abcdefghijklmnopqrstuvwx\r\n\
a=fingerprint:sha-256 00:11:22:33:44:55:66:77:88:99:aa:bb:cc:dd:ee:ff:\
00:11:22:33:44:55:66:77:88:99:aa:bb:cc:dd:ee:ff\r\n\
a=setup:actpass\r\n\
a=mid:0\r\n\
a=rtcp-mux\r\n\
a=rtpmap:96 H264/90000\r\n\
a=fmtp:96 level-asymmetry-allowed=1;packetization-mode=1;profile-level-id=42e01f\r\n\
a=rtpmap:97 H264/90000\r\n";

fn answer_with(extra: &str) -> String {
    let offer = format!("{BASE}{extra}");
    render_answer_for_test(
        &offer,
        "127.0.0.1:54321".parse().unwrap(),
        "localufrag",
        "localpwdlocalpwdlocalpwd12",
        "00:11:22:33:44:55:66:77:88:99:aa:bb:cc:dd:ee:ff:\
         00:11:22:33:44:55:66:77:88:99:aa:bb:cc:dd:ee:ff",
        &["0 1 udp 2130706431 127.0.0.1 54321 typ host".to_string()],
    )
    .expect("render the answer")
}

fn rtcp_fb_lines(sdp: &str) -> Vec<&str> {
    sdp.lines()
        .filter(|l| l.starts_with("a=rtcp-fb:"))
        .collect()
}

#[test]
fn the_answer_echoes_rtcp_fb_nack_pli_for_the_chosen_payload_type() {
    let answer = answer_with("a=rtcp-fb:96 nack pli\r\na=rtcp-fb:97 nack pli\r\n");
    assert_eq!(rtcp_fb_lines(&answer), vec!["a=rtcp-fb:96 nack pli"]);
}

#[test]
fn the_answer_echoes_the_wildcard_rtcp_fb_lines() {
    let answer = answer_with("a=rtcp-fb:* nack pli\r\na=rtcp-fb:96 nack\r\n");
    assert_eq!(
        rtcp_fb_lines(&answer),
        vec!["a=rtcp-fb:* nack pli", "a=rtcp-fb:96 nack"]
    );
}

#[test]
fn the_answer_carries_no_rtcp_fb_when_the_offer_named_none() {
    let answer = answer_with("");
    assert!(rtcp_fb_lines(&answer).is_empty(), "{answer}");
}

#[test]
fn the_answer_carries_no_rtcp_fb_for_a_payload_type_it_did_not_choose() {
    let answer = answer_with("a=rtcp-fb:97 nack pli\r\n");
    assert!(rtcp_fb_lines(&answer).is_empty(), "{answer}");
}
