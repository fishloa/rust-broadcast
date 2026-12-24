//! An H.265-only RTSP source (RFC 7798) plays its captured packets, and a
//! codec the client cannot play still ends in one fatal `UnsupportedCodec`.

use crate::support;

use broadcast_client::{ErrorKind, Event};
use support::rtsp_host::{BASE_URL, Host, MediaFixture, SEC, Server, samples_of};

const IDLE_SECS: u64 = 120;

fn errors(events: &[Event]) -> Vec<(ErrorKind, bool)> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Error { kind, fatal } => Some((kind.clone(), *fatal)),
            _ => None,
        })
        .collect()
}

#[test]
fn an_hevc_only_sdp_plays_its_captured_packets() {
    let fixture = MediaFixture::hevc_capture();
    assert!(!fixture.sdp.is_empty(), "the capture's SDP");
    assert_eq!(fixture.tracks.len(), 1);
    let mut host = Host::new(
        BASE_URL,
        test_harness::client::config(),
        Server::new(&fixture.sdp),
    );
    host.connect();
    host.deliver_all(&fixture.frames());
    host.advance(IDLE_SECS * SEC);
    let events = host.events();
    let fatal: Vec<_> = errors(&events).into_iter().filter(|(_, f)| *f).collect();
    assert!(fatal.is_empty(), "{fatal:?}");
    let samples = samples_of(&events);
    assert!(
        samples.len() > 1,
        "the H.265 stream yields samples: {}",
        samples.len()
    );
    let dts: Vec<i64> = samples
        .iter()
        .filter_map(|(_, s)| s.timing.and_then(|t| t.dts()))
        .collect();
    assert!(
        dts.windows(2).all(|w| w[0] < w[1]),
        "decode times strictly increase: {dts:?}"
    );
}

#[test]
fn an_unsupported_codec_still_ends_with_one_fatal_unsupported_codec() {
    let sdp = "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\n\
        m=video 0 RTP/AVP 96\r\na=rtpmap:96 MPV/90000\r\na=control:trackID=1\r\n";
    let mut host = Host::new(
        BASE_URL,
        test_harness::client::config(),
        Server::new(sdp),
    );
    host.connect();
    host.advance(IDLE_SECS * SEC);
    let events = host.events();
    let fatal: Vec<_> = errors(&events).into_iter().filter(|(_, f)| *f).collect();
    assert_eq!(
        fatal,
        vec![(
            ErrorKind::UnsupportedCodec {
                fourcc: "MPV".to_string()
            },
            true
        )]
    );
}
