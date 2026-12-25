use crate::support::udp_host::UdpHost;
use broadcast_client::{Config, Error, Event, Session, SourceKind};
use broadcast_core::Serialize;
use broadcast_core::stage::Instant;
use rtp_packet::{RtpPacket, Ssrc};
use url::Url;

/// The harness's microsecond clock as the session's `now`.
fn ts(us: u64) -> Instant {
    Instant::from_micros(us)
}

const URL: &str = "rtp://127.0.0.1:5004";
const SPROP: &str = "Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA==";
const H264_PAYLOAD_TYPE: u8 = 96;
const SSRC: u32 = 0xCAFE_BABE;
const CLOCK_HZ: u32 = 90_000;

fn sdp() -> String {
    format!(
        "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\nm=video 0 RTP/AVP 96\r\n\
         a=rtpmap:96 H264/90000\r\na=fmtp:96 packetization-mode=1;sprop-parameter-sets={SPROP}\r\n"
    )
}

fn config(sdp: Option<String>) -> Config {
    let mut c = test_harness::client::config().into_relay();
    c.kind = SourceKind::Rtp;
    c.udp.sdp = sdp;
    c
}

fn packet(seq: u16, timestamp: u32, payload_type: u8, marker: bool, nal: &[u8]) -> Vec<u8> {
    let wire = RtpPacket {
        marker,
        payload_type,
        sequence_number: seq.into(),
        timestamp,
        ssrc: Ssrc::new(SSRC),
        csrc: Vec::new(),
        extension: None,
        padding: None,
        payload: nal,
    };
    let mut bytes = vec![0u8; wire.serialized_len()];
    wire.serialize_into(&mut bytes).expect("serialize RTP");
    bytes
}

fn au(seq: u16, timestamp: u32, nal: &[u8]) -> Vec<u8> {
    packet(seq, timestamp, H264_PAYLOAD_TYPE, true, nal)
}

fn samples(host: &UdpHost) -> Vec<bool> {
    host.events
        .iter()
        .filter_map(|t| match &t.event {
            Event::Sample { sample, .. } => Some(sample.flags.is_sync),
            _ => None,
        })
        .collect()
}

#[test]
fn the_sdp_tracks_are_announced_when_the_socket_is_bound_before_any_packet() {
    let host = UdpHost::open(URL, config(Some(sdp())));
    let tracks: Vec<_> = host
        .events
        .iter()
        .filter_map(|t| match &t.event {
            Event::Tracks(specs) => Some(specs.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(tracks.len(), 1);
    assert_eq!(tracks[0].len(), 1);
    assert_eq!(tracks[0][0].timescale.get(), CLOCK_HZ);
    assert_eq!(host.session.payload_bytes(), 0);
}

const H264_SPS: [u8; 18] = [
    0x67, 0x42, 0x00, 0x29, 0xE2, 0x90, 0x14, 0x07, 0xB6, 0x02, 0xDC, 0x04, 0x04, 0x06, 0x90, 0x78,
    0x91, 0x15,
];
const H264_PPS: [u8; 4] = [0x68, 0xCE, 0x3C, 0x80];

/// Without `sprop-parameter-sets` the track waits for the in-band SPS and PPS and is then
/// announced with its real size and a record that carries them.
#[test]
fn an_h264_sdp_without_parameter_sets_is_announced_from_the_in_band_ones() {
    let sps = &H264_SPS[..];
    let sdp = "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\nm=video 0 RTP/AVP 96\r\n\
               a=rtpmap:96 H264/90000\r\n"
        .to_string();
    let mut host = UdpHost::open(URL, config(Some(sdp)));
    let announced = |host: &UdpHost| {
        host.events
            .iter()
            .filter_map(|t| match &t.event {
                Event::Tracks(specs) => Some(specs.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert!(
        announced(&host).is_empty(),
        "nothing a decoder could use yet"
    );
    host.datagram(&packet(1, 1000, H264_PAYLOAD_TYPE, false, sps));
    host.datagram(&packet(2, 1000, H264_PAYLOAD_TYPE, false, &H264_PPS));
    host.datagram(&packet(
        3,
        1000,
        H264_PAYLOAD_TYPE,
        true,
        &[0x65, 0xAA, 0xBB],
    ));
    for n in 1..=12u16 {
        host.datagram(&au(3 + n, 1000 + u32::from(n) * 3000, &[0x41, 0xAA, 0xBB]));
    }
    let tracks = announced(&host);
    assert_eq!(tracks.len(), 1);
    let transmux::pipeline::CodecConfig::Avc {
        config,
        width,
        height,
    } = &tracks[0][0].config
    else {
        panic!("expected an avcC config");
    };
    let (want_width, want_height) = transmux::avc_sps_dimensions(sps).expect("the SPS decodes");
    assert!(want_width > 0 && want_height > 0);
    assert_eq!((*width, *height), (want_width, want_height));
    assert_eq!(config.config.sps.len(), 1);
    assert_eq!(config.config.sps[0].get(), sps);
    assert_eq!(config.config.pps.len(), 1);
    assert_eq!(config.config.pps[0].get(), H264_PPS);
    assert!(samples(&host)[0], "the first delivered sample is the IDR");
}

/// Units that arrive while the parameter sets are missing are dropped, and that is reported once
/// per track, not per unit, and not at all once the sets have arrived.
#[test]
fn units_dropped_while_waiting_for_parameter_sets_are_reported_once() {
    let sdp = "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\nm=video 0 RTP/AVP 96\r\n\
               a=rtpmap:96 H264/90000\r\n"
        .to_string();
    let mut host = UdpHost::open(URL, config(Some(sdp)));
    for n in 0..16u16 {
        host.datagram(&au(1 + n, 1000 + u32::from(n) * 3000, &[0x41, 0xAA, 0xBB]));
    }
    host.close_socket();
    host.advance_to(host.now + 60_000_000);
    let reports: Vec<_> = damage_of(&host)
        .into_iter()
        .filter(|d| d.what().contains("until the parameter sets"))
        .collect();
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(
        reports[0].kind(),
        broadcast_core::damage::DamageKind::MediaUnitDropped
    );
    assert!(samples(&host).is_empty());
    assert_eq!(host.count(|e| matches!(e, Event::Tracks(_))), 0);
}

#[test]
fn only_an_sdp_session_announces_tracks() {
    let with_sdp = UdpHost::open(URL, config(Some(sdp())));
    assert_eq!(
        with_sdp.count(|e| matches!(e, Event::Tracks(_))),
        1,
        "the SDP declares the track"
    );
    let raw = UdpHost::open(URL, config(None));
    assert_eq!(
        raw.count(|e| matches!(e, Event::Tracks(_))),
        0,
        "a raw RTP session declares nothing before media arrives"
    );
}

#[test]
fn three_access_units_yield_two_completed_samples_idr_first() {
    let mut host = UdpHost::open(URL, config(Some(sdp())));
    host.datagram(&au(1, 1000, &[0x65, 0xAA, 0xBB]));
    host.datagram(&au(2, 4000, &[0x41, 0xAA, 0xBB]));
    host.datagram(&au(3, 7000, &[0x41, 0xCC, 0xDD]));
    assert_eq!(samples(&host), vec![true, false]);
    assert!(host.session.payload_bytes() > 0);
}

/// Packets after a gap that exhaust the depacketiser's reorder window
/// (`RtpStreamLimits::reorder_depth`), the point where a lost sequence number is decided.
const WINDOW_PAST_THE_GAP: u16 = 20;

fn damage_of(host: &UdpHost) -> Vec<broadcast_core::damage::Damage> {
    host.events
        .iter()
        .filter_map(|t| match &t.event {
            Event::Damage(damage) => Some(damage.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_clean_sequence_reports_no_damage() {
    let mut host = UdpHost::open(URL, config(Some(sdp())));
    host.datagram(&au(1, 1000, &[0x65, 0xAA, 0xBB]));
    host.datagram(&au(2, 4000, &[0x41, 0xAA, 0xBB]));
    host.datagram(&au(3, 7000, &[0x41, 0xCC, 0xDD]));
    assert!(damage_of(&host).is_empty());
}

#[test]
fn a_lost_sequence_number_is_one_report_at_the_gap_and_playback_continues() {
    let mut host = UdpHost::open(URL, config(Some(sdp())));
    host.datagram(&au(1, 1000, &[0x65, 0xAA, 0xBB]));
    for seq in 3..=WINDOW_PAST_THE_GAP {
        host.datagram(&au(seq, u32::from(seq) * 3000, &[0x41, 0xAA, 0xBB]));
    }
    let damage = damage_of(&host);
    assert_eq!(damage.len(), 2, "{damage:?}");
    assert_eq!(damage[0].what(), "RTP packet run (lost)");
    assert_eq!(damage[0].location().ordinal(), Some(2));
    // Packet 2 was a unit of its own or came before the next one's slice: not
    // known, so that unit plays and is named at a lower severity.
    assert_eq!(
        damage[1].severity(),
        broadcast_core::damage::Severity::Informational
    );
    let unit = damage[1].location();
    assert!(unit.track().is_some());
    let time = unit.media_time().expect("the unit is named by its time");
    assert_eq!((time.timescale().get(), time.start()), (90_000, 3 * 3000));
    assert!(
        !samples(&host).is_empty(),
        "playback continued past the gap"
    );
}

#[test]
fn a_payload_type_the_sdp_does_not_declare_is_ignored() {
    let mut host = UdpHost::open(URL, config(Some(sdp())));
    host.datagram(&packet(1, 1000, 111, true, &[0x65, 0xAA]));
    host.datagram(&packet(2, 4000, 111, true, &[0x41, 0xAA]));
    assert!(samples(&host).is_empty());
    assert_eq!(
        host.session.payload_bytes(),
        0,
        "an undeclared stream is not payload"
    );
}

#[test]
fn a_datagram_that_is_not_rtp_is_dropped_and_counted() {
    let mut host = UdpHost::open(URL, config(Some(sdp())));
    host.datagram(&[0x80, 0x60]);
    let stats = host.session.datagram_stats();
    assert_eq!((stats.datagrams, stats.malformed), (1, 1));
}

#[test]
fn a_reconnect_flushes_the_access_units_still_held() {
    let mut host = UdpHost::open(URL, config(Some(sdp())));
    host.datagram(&au(1, 1000, &[0x65, 0xAA]));
    host.datagram(&packet(2, 4000, H264_PAYLOAD_TYPE, false, &[0x41, 0xBB]));
    assert!(samples(&host).is_empty(), "nothing completed yet");
    host.close_socket();
    host.advance_to(host.now + 60_000_000);
    assert_eq!(
        samples(&host),
        vec![true],
        "the complete unit is flushed, the one without its end is not"
    );
    let damage = damage_of(&host);
    assert_eq!(damage.len(), 1, "{damage:?}");
    let time = damage[0]
        .location()
        .media_time()
        .expect("named by its time");
    assert_eq!(time.start(), 4000);
}

#[test]
fn an_sdp_needs_an_rtp_url_and_a_playable_media_section() {
    let open = |url: &str, sdp: &str| {
        Session::open(
            Url::parse(url).unwrap(),
            config(Some(sdp.to_string())),
            ts(0),
        )
    };
    let mut udp = config(Some(sdp()));
    udp.kind = SourceKind::Udp;
    assert!(matches!(
        Session::open(Url::parse("udp://127.0.0.1:5004").unwrap(), udp, ts(0)),
        Err(Error::InvalidConfig(
            broadcast_client::error::ConfigField::UdpSdp
        ))
    ));
    assert!(matches!(
        open(URL, "v=0\r\ns=-\r\nt=0 0\r\n"),
        Err(Error::InvalidConfig(
            broadcast_client::error::ConfigField::UdpSdp
        ))
    ));
    assert!(matches!(
        open(URL, "not an sdp"),
        Err(Error::InvalidConfig(
            broadcast_client::error::ConfigField::UdpSdp
        ))
    ));
}

#[test]
fn a_section_on_another_port_is_reported_and_never_announced() {
    let two = format!(
        "{}m=audio 5006 RTP/AVP 96\r\na=rtpmap:96 MPEG4-GENERIC/44100/2\r\n\
         a=fmtp:96 streamtype=5;profile-level-id=1;mode=AAC-hbr;sizelength=13;indexlength=3;\
         indexdeltalength=3;config=1210\r\n",
        sdp().replace("m=video 0", "m=video 5004")
    );
    let host = UdpHost::open(URL, config(Some(two)));
    let tracks: Vec<usize> = host
        .events
        .iter()
        .filter_map(|t| match &t.event {
            Event::Tracks(specs) => Some(specs.len()),
            _ => None,
        })
        .collect();
    assert_eq!(tracks, vec![1], "only the section this socket receives");
    let damage = damage_of(&host);
    assert_eq!(damage.len(), 1, "{damage:?}");
    assert_eq!(
        damage[0].kind(),
        broadcast_core::damage::DamageKind::TrackDropped
    );
}

#[test]
fn two_sections_this_socket_cannot_tell_apart_are_refused() {
    let two = format!(
        "{}m=audio 5004 RTP/AVP 96\r\na=rtpmap:96 MPEG4-GENERIC/44100/2\r\n\
         a=fmtp:96 streamtype=5;profile-level-id=1;mode=AAC-hbr;sizelength=13;indexlength=3;\
         indexdeltalength=3;config=1210\r\n",
        sdp().replace("m=video 0", "m=video 5004")
    );
    assert!(matches!(
        Session::open(Url::parse(URL).unwrap(), config(Some(two)), ts(0)),
        Err(Error::InvalidConfig(
            broadcast_client::error::ConfigField::UdpSdp
        ))
    ));
}

/// The captured H.265 packets and their SDP with `fmtp` in place of the stated parameters.
fn hevc(fmtp: &str) -> Option<(String, Vec<Vec<u8>>)> {
    let dump = test_fixtures::require_bytes("rtp/hevc/ffmpeg-hevc-bframes.rtpdump", "rtp_sdp")?;
    let mut packets = Vec::new();
    let mut rest = &dump[..];
    while let Some((len, tail)) = rest.split_first_chunk::<2>() {
        let (packet, tail) = tail.split_at(usize::from(u16::from_be_bytes(*len)));
        packets.push(packet.to_vec());
        rest = tail;
    }
    let sdp = format!(
        "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\nm=video 0 RTP/AVP 96\r\n\
         a=rtpmap:96 H265/90000\r\n{fmtp}"
    );
    Some((sdp, packets))
}

#[test]
fn an_h265_sdp_without_parameter_sets_is_announced_from_the_in_band_ones() {
    let Some((sdp, packets)) = hevc("") else {
        return;
    };
    let mut host = UdpHost::open(URL, config(Some(sdp)));
    let announcements = |host: &UdpHost| {
        host.events
            .iter()
            .filter_map(|t| match &t.event {
                Event::Tracks(specs) => Some(specs.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert!(
        announcements(&host).is_empty(),
        "nothing a decoder could use yet"
    );
    for packet in &packets {
        host.datagram(packet);
    }
    let tracks = announcements(&host);
    assert_eq!(tracks.len(), 1);
    let transmux::pipeline::CodecConfig::Hevc {
        config,
        width,
        height,
    } = &tracks[0][0].config
    else {
        panic!("expected an hvcC config");
    };
    assert_eq!((*width, *height), (640, 360));
    assert_eq!(config.config.arrays.len(), 3);
    let delivered = samples(&host).len();
    assert!(delivered > 60 && samples(&host)[0], "{delivered}");

    host.close_socket();
    host.advance_to(host.now + 60_000_000);
    let flushed = samples(&host).len();
    for packet in &packets {
        host.datagram(packet);
    }
    assert_eq!(announcements(&host).len(), 2, "announced again");
    assert_eq!(samples(&host).len(), flushed + delivered);
}

#[test]
fn an_sdp_whose_only_section_is_in_an_unsupported_rtp_mode_is_refused_by_name() {
    let Some((sdp, _)) = hevc("a=fmtp:96 sprop-max-don-diff=2\r\n") else {
        return;
    };
    let refused = Session::open(Url::parse(URL).unwrap(), config(Some(sdp)), ts(0));
    assert!(matches!(
        refused,
        Err(Error::UnsupportedRtpMode(
            transmux::UnsupportedRtpMode::H265DecodingOrder
        ))
    ));
}
