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
    let mut host = Host::new(BASE_URL, test_harness::client::config(), Server::new(sdp));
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

fn capture_with_fmtp(rewrite: impl Fn(&str) -> Option<String>) -> MediaFixture {
    let mut fixture = MediaFixture::hevc_capture();
    fixture.sdp = fixture
        .sdp
        .lines()
        .filter_map(|line| match line.strip_prefix("a=fmtp:96 ") {
            Some(parameters) => {
                rewrite(parameters).map(|parameters| format!("a=fmtp:96 {parameters}"))
            }
            None => Some(line.to_string()),
        })
        .filter(|line| !line.is_empty())
        .map(|line| line + "\r\n")
        .collect();
    fixture
}

/// Each sample's bytes, presentation time and sync flag.
fn media(events: &[Event]) -> Vec<(Vec<u8>, Option<i64>, bool)> {
    samples_of(events)
        .iter()
        .map(|(_, s)| {
            (
                s.data.to_vec(),
                s.timing.and_then(|t| t.pts()),
                s.flags.is_sync,
            )
        })
        .collect()
}

fn play(sdp: &str, frames: &[Vec<u8>]) -> Vec<Event> {
    let mut host = Host::new(BASE_URL, test_harness::client::config(), Server::new(sdp));
    host.connect();
    host.deliver_all(frames);
    host.advance(SEC);
    host.events()
}

fn announced(events: &[Event]) -> Vec<(u16, u16, Vec<u8>)> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::Tracks(specs) => Some(specs),
            _ => None,
        })
        .flatten()
        .map(|spec| match &spec.config {
            transmux::pipeline::CodecConfig::Hevc {
                config,
                width,
                height,
            } => (
                *width,
                *height,
                config
                    .config
                    .arrays
                    .iter()
                    .map(|array| array.nal_unit_type)
                    .collect(),
            ),
            other => panic!("expected an hvcC config, got {other:?}"),
        })
        .collect()
}

#[test]
fn an_sdp_without_parameter_sets_announces_the_track_from_the_in_band_ones() {
    let stated = MediaFixture::hevc_capture();
    let want = play(&stated.sdp, &stated.frames());
    assert_eq!(announced(&want), [(640, 360, vec![32, 33, 34])]);
    for rewrite in [None, Some("profile-id=1".to_string())] {
        let fixture = capture_with_fmtp(|_| rewrite.clone());
        let events = play(&fixture.sdp, &fixture.frames());
        assert!(errors(&events).is_empty(), "{:?}", errors(&events));
        assert_eq!(
            announced(&events),
            [(640, 360, vec![32, 33, 34])],
            "one announcement, with the parameter sets: {}",
            fixture.sdp
        );
        assert_eq!(media(&events), media(&want));
        let times: Vec<(i64, i64)> = samples_of(&events)
            .iter()
            .filter_map(|(_, s)| s.timing.and_then(|t| Some((t.dts()?, t.pts()?))))
            .collect();
        assert_eq!(times.len(), samples_of(&events).len());
        assert!(times.windows(2).all(|w| w[0].0 < w[1].0), "{times:?}");
        assert!(times.iter().all(|(dts, pts)| dts <= pts), "{times:?}");
        let tracks = events.iter().position(|e| matches!(e, Event::Tracks(_)));
        let sample = events
            .iter()
            .position(|e| matches!(e, Event::Sample { .. }));
        assert!(tracks < sample, "the track is announced before its samples");
    }
}

#[test]
fn an_h265_section_in_an_unsupported_rtp_mode_ends_with_one_fatal_error_that_names_it() {
    use transmux::UnsupportedRtpMode;
    for (parameter, mode) in [
        (
            "sprop-max-don-diff=2",
            UnsupportedRtpMode::H265DecodingOrder,
        ),
        ("tx-mode=MRST", UnsupportedRtpMode::H265MultiStream),
    ] {
        let fixture = capture_with_fmtp(|stated| Some(format!("{parameter}; {stated}")));
        let mut host = Host::new(
            BASE_URL,
            test_harness::client::config(),
            Server::new(&fixture.sdp),
        );
        host.connect();
        host.advance(IDLE_SECS * SEC);
        let events = host.events();
        assert!(samples_of(&events).is_empty(), "{parameter}");
        let errors = errors(&events);
        let track_id = broadcast_core::ids::TrackId::new(1);
        assert_eq!(
            errors,
            [
                (
                    ErrorKind::TrackDropped {
                        track_id,
                        stream_type: None,
                        fourcc: None,
                    },
                    false
                ),
                (ErrorKind::UnsupportedRtpMode { track_id, mode }, true),
            ],
            "{parameter}"
        );
        assert!(errors[1].0.is_permanent());
        assert_eq!(errors[1].0.name(), "unsupported_rtp_mode");
        assert_eq!(
            host.actions
                .iter()
                .filter(|a| matches!(a, broadcast_client::Action::TcpConnect { .. }))
                .count(),
            1,
            "the session must not dial again"
        );
    }
}

#[test]
fn an_unsupported_rtp_mode_beside_a_playable_section_is_named_and_the_rest_plays() {
    let fixture = MediaFixture::load();
    let sdp = format!(
        "{}m=video 0 RTP/AVP 98\r\na=rtpmap:98 H265/90000\r\n\
         a=fmtp:98 sprop-max-don-diff=1\r\na=control:trackID=9\r\n",
        fixture.sdp
    );
    let events = play(&sdp, &fixture.frames());
    let track_id = broadcast_core::ids::TrackId::new(3);
    assert_eq!(
        errors(&events),
        [
            (
                ErrorKind::TrackDropped {
                    track_id,
                    stream_type: None,
                    fourcc: None,
                },
                false
            ),
            (
                ErrorKind::UnsupportedRtpMode {
                    track_id,
                    mode: transmux::UnsupportedRtpMode::H265DecodingOrder,
                },
                false
            ),
        ]
    );
    assert!(!samples_of(&events).is_empty());
}

/// `0x64` repeated reads as a PACI inside a PACI at every offset.
#[test]
fn a_packet_of_nested_pacis_does_not_end_the_session() {
    let fixture = MediaFixture::hevc_capture();
    let mut frames = fixture.frames();
    let mut nested = fixture.tracks[0].packets[0][..12].to_vec();
    nested[1] |= 0x80;
    nested.extend_from_slice(&[0x64, 0x01]);
    nested.resize(usize::from(u16::MAX), 0x64);
    let first_unit = fixture.tracks[0]
        .packets
        .iter()
        .position(|p| p[1] & 0x80 != 0)
        .expect("a marker");
    let lost = fixture.tracks[0].packets[first_unit][2..4].to_vec();
    nested[2..4].copy_from_slice(&lost);
    frames[first_unit] = support::rtsp_host::interleaved(0, &nested);
    let clean = samples_of(&play(&fixture.sdp, &fixture.frames())).len();
    let events = play(&fixture.sdp, &frames);
    assert_eq!(samples_of(&events).len(), clean - 1);
}

fn waiting_reports(events: &[Event]) -> Vec<broadcast_core::damage::Damage> {
    events
        .iter()
        .filter_map(|event| match event {
            Event::Damage(damage) if damage.what().contains("until the parameter sets") => {
                Some(damage.clone())
            }
            _ => None,
        })
        .collect()
}

/// Access units that arrive before the sets a decoder needs are dropped, and that is reported
/// once, not per unit.
#[test]
fn access_units_dropped_while_waiting_for_parameter_sets_are_reported_once() {
    let mut fixture = capture_with_fmtp(|_| None);
    let Some(track) = fixture.tracks.first_mut() else {
        return;
    };
    let first_unit_end = track
        .packets
        .iter()
        .position(|p| p[1] & 0x80 != 0)
        .expect("a marker");
    track.packets.drain(..=first_unit_end);
    let events = play(&fixture.sdp, &fixture.frames());
    let reports = waiting_reports(&events);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(
        reports[0].kind(),
        broadcast_core::damage::DamageKind::MediaUnitDropped
    );
    assert_eq!(announced(&events), [(640, 360, vec![32, 33, 34])]);
    assert!(!samples_of(&events).is_empty(), "plays from the next IRAP");
}
